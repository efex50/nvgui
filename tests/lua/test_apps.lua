-- Başlatma profilleri, yeniden başlatma, uygulama yöneticisi, günlük ve stats (sahte GUI kanalı).
local nvgui = require("nvgui")
local lifecycle = require("nvgui.lifecycle")
local profiles = require("nvgui.profiles")
local manager = require("nvgui.manager")
local stats = require("nvgui.stats")

local sent, notices = {}, {}
vim.rpcnotify = function(_, _, kind, payload)
  sent[#sent + 1] = { kind = kind, payload = vim.deepcopy(payload) }
  return 1
end
vim.notify = function(msg)
  notices[#notices + 1] = tostring(msg)
end

local function of(kind)
  return vim.tbl_filter(function(m)
    return m.kind == kind
  end, sent)
end

local function eq(actual, expected, msg)
  if not vim.deep_equal(actual, expected) then
    error((msg or "eşit değil") .. ": beklenen " .. vim.inspect(expected) .. ", gelen " .. vim.inspect(actual), 2)
  end
end

local function ok(cond, msg)
  if not cond then
    error(msg or "koşul sağlanmadı", 2)
  end
end

local function text(buf)
  return table.concat(vim.api.nvim_buf_get_lines(buf, 0, -1, false), "\n")
end

local function press(key)
  vim.api.nvim_feedkeys(vim.api.nvim_replace_termcodes(key, true, false, true), "xt", false)
end

local failed, passed = 0, 0
local function test(name, fn)
  for _, entry in ipairs(lifecycle.list()) do
    lifecycle.close(entry.buf)
  end
  vim.cmd("silent! tabonly!")
  vim.cmd("silent! only!")
  vim.cmd("silent! %bwipeout!")
  sent, notices = {}, {}
  local good, why = pcall(fn)
  if good then
    passed = passed + 1
    print("PASS: " .. name)
  else
    failed = failed + 1
    print("FAIL: " .. name .. "\n  " .. tostring(why))
  end
end

nvgui.setup({})
nvgui._attach(21, {})

test("profil doğrulaması hatalı girdiyi reddeder, eskisini korur", function()
  profiles.setup({ sag = { argv = { "a" } } })
  for _, bad in ipairs({
    { ["a b"] = { argv = { "x" } } },
    { a = { argv = {} } },
    { a = { argv = "x" } },
    { a = { argv = { "x", 1 } } },
    { a = { argv = { "x\0" } } },
    { a = { argv = { "x" }, env = { ["1A"] = "v" } } },
    { a = { argv = { "x" }, env = { ["A-B"] = "v" } } },
    { a = { argv = { "x" }, env = { A = "v\0" } } },
    { a = { argv = { "x" }, env = { A = true } } },
    { a = { argv = { "x" }, cwd = "a\0b" } },
    { a = { argv = { "x" }, placement = "yukari" } },
  }) do
    ok(not pcall(profiles.setup, bad), vim.inspect(bad))
  end
  eq(profiles.complete("@"), { "@sag" })
  ok(not pcall(nvgui.setup, { profiles = 3 }))
end)

test("run: tırnaklı ve boşluklu argümanlar, profil, ~ ve env", function()
  local secret = "cok-gizli-deger-42"
  nvgui.setup({
    profiles = {
      ["yz-1"] = {
        argv = { "prog", "-x" },
        cwd = "~",
        env = { SIR = secret, SIL = false },
        placement = "split",
      },
    },
  })
  local function argv_of(cmd)
    sent = {}
    vim.cmd(cmd)
    local spawn = of("spawn_wayland")[1]
    ok(spawn, cmd .. " başlatmadı: " .. vim.inspect(notices))
    return spawn.payload.argv, spawn.payload
  end
  eq(argv_of('Nvgui run prog "a b"'), { "prog", "a b" })
  eq(argv_of("Nvgui run prog a\\ b"), { "prog", "a b" })
  eq(argv_of("Nvgui run prog it's x\\y"), { "prog", "it's", "x\\y" })
  eq(argv_of([[Nvgui run sh -c 'echo "$1"' --ad="iki söz" ""]]), { "sh", "-c", 'echo "$1"', "--ad=iki söz", "" })
  eq(argv_of("Nvgui run prog `id` $HOME % # -tire ğüş"), { "prog", "`id`", "$HOME", "%", "#", "-tire", "ğüş" })
  local argv, payload = argv_of('Nvgui run @yz-1 "ek arg" son')
  eq(argv, { "prog", "-x", "ek arg", "son" })
  eq(payload.cwd, vim.uv.os_homedir())
  eq(payload.env, { SIR = secret, SIL = false })

  -- env değeri hiçbir kullanıcı yüzeyine çıkmaz.
  local buf = payload.buf
  lifecycle._on_state(buf, "Failed", { error = "olmadı", generation = 1 })
  notices = {}
  vim.cmd("Nvgui list")
  local shown = text(buf) .. vim.inspect(lifecycle.list()) .. vim.inspect(nvgui.list()) .. table.concat(notices)
  ok(not shown:find(secret, 1, true), "env değeri göründü")

  notices = {}
  vim.cmd('Nvgui run prog "acik')
  ok(table.concat(notices):find("kapanmamış tırnak"), vim.inspect(notices))
  notices, sent = {}, {}
  vim.cmd("Nvgui run @yok")
  ok(table.concat(notices):find("tanımlı değil"))
  eq(#of("spawn_wayland"), 0)
  local commands = require("nvgui.commands")
  eq(commands.complete("@y", "Nvgui run @y", 12), { "@yz-1" })
end)

local function spawn(name)
  nvgui.spawn({ argv = { name or "app" }, placement = "split" })
  return of("spawn_wayland")[#of("spawn_wayland")].payload.buf
end

test("yeniden başlatma: r yalnızca duranda, komut çalışanda da, eski nesil yok sayılır", function()
  local buf = spawn()
  vim.api.nvim_set_current_win(vim.fn.win_findbuf(buf)[1])
  lifecycle._on_state(buf, "Ready", { generation = 1 })
  press("r")
  eq(#of("restart"), 0, "çalışan uygulamada r bir şey yaptı")
  for _, state in ipairs({ "Failed", "Disconnected" }) do
    local generation = lifecycle.get(buf).generation
    lifecycle._on_state(buf, state, { generation = generation, code = 1, tail = "son satır" })
    ok(text(buf):find("r ile yeniden başlat") and text(buf):find("son satır"))
    sent = {}
    press("r")
    eq(#of("restart"), 1)
    eq(of("restart")[1].payload.buf, buf)
    eq(vim.api.nvim_get_current_buf(), buf)
    eq(lifecycle.get(buf).state, "Initializing")
    -- Eski neslin gecikmiş olayı yeniyi etkilemez.
    ok(not lifecycle._on_state(buf, "Failed", { generation = generation }))
    eq(lifecycle.get(buf).state, "Initializing")
  end
  lifecycle._on_state(buf, "Ready", { generation = lifecycle.get(buf).generation })
  sent = {}
  vim.cmd("Nvgui restart")
  vim.cmd("Nvgui restart " .. buf)
  ok(nvgui.restart(buf))
  eq(#of("restart"), 3)

  notices = {}
  vim.cmd("Nvgui restart abc")
  ok(table.concat(notices):find("bulunamadı"))
  lifecycle.get(buf).managed = "video oynatıcı"
  ok(not nvgui.restart(buf))
  lifecycle.get(buf).managed = nil

  -- Yeniden bağlanan GUI'nin nesli 1'den başlar.
  lifecycle.get_surfaces()
  ok(lifecycle._on_state(buf, "Ready", { generation = 1 }))

  nvgui._detach()
  notices = {}
  ok(not nvgui.restart(buf))
  ok(table.concat(notices):find("bağlı değil"))
  nvgui._attach(21, {})
end)

test("yönetici: güncellenir, imleç aynı öğede kalır, tuşlar çalışır, temizlenir", function()
  local first, second = spawn("bir"), spawn("iki")
  vim.cmd("Nvgui manager")
  local panel = vim.api.nvim_get_current_buf()
  eq(vim.bo[panel].filetype, "nvgui_manager")
  ok(text(panel):find("bir") and text(panel):find("iki"))
  local function goto_item(pattern)
    for i, line in ipairs(vim.api.nvim_buf_get_lines(panel, 0, -1, false)) do
      if line:find(pattern) then
        vim.api.nvim_win_set_cursor(0, { i, 0 })
        return
      end
    end
    error("satır yok: " .. pattern)
  end
  local function current()
    return vim.api.nvim_get_current_line()
  end
  goto_item("iki")
  press("g?")
  ok(text(panel):find("Enter odaklan") and current():find("iki"), current())
  press("g?")
  lifecycle._on_state(second, "Ready", { generation = 1, width = 640, height = 480, pid = 4242 })
  ok(current():find("iki") and current():find("Ready") and current():find("640x480") and current():find("4242"), current())

  press("r")
  eq(of("restart")[1].payload.buf, second)
  press("l")
  eq(of("log")[1].payload.buf, second)
  local request = of("log")[1].payload.request
  manager.on_log(request - 1, second, "eski yanıt")
  eq(vim.api.nvim_get_current_buf(), panel)
  manager.on_log(request, second, "bir\niki satır")
  ok(text(0):find("iki satır"))
  manager.on_log(request, second, "tekrar")
  press("q")
  vim.api.nvim_set_current_win(vim.fn.win_findbuf(panel)[1])

  -- <CR> görünen pencereye gider, gizliyse split açar.
  goto_item("iki")
  press("<CR>")
  eq(vim.api.nvim_get_current_buf(), second)
  vim.api.nvim_win_close(0, false)
  vim.api.nvim_set_current_win(vim.fn.win_findbuf(panel)[1])
  goto_item("iki")
  press("<CR>")
  eq(vim.api.nvim_get_current_buf(), second)
  vim.api.nvim_set_current_win(vim.fn.win_findbuf(panel)[1])

  goto_item("bir")
  press("d")
  ok(not lifecycle.get(first))
  ok(text(panel):find("Kapananlar") and text(panel):find("bir  #" .. first))
  goto_item("bir  #")
  sent = {}
  press("r")
  press("d")
  eq(#sent, 0)
  press("l")
  eq(of("log")[1].payload.buf, first)
  press("R")
  press("q")
  ok(not vim.api.nvim_buf_is_valid(panel))
  manager.refresh()
  for i = 1, 25 do
    lifecycle.close(spawn("k" .. i))
  end
  eq(#lifecycle.closed(), 20)
end)

test("stats: istek yalnızca açıkken, eski yanıt yok sayılır, iki kez kapanır", function()
  local buf = spawn("olculen")
  lifecycle._on_state(buf, "Ready", { generation = 1 })
  vim.cmd("Nvgui stats")
  eq(of("stats")[1].payload.active, true)
  local panel
  for _, win in ipairs(vim.api.nvim_list_wins()) do
    if vim.bo[vim.api.nvim_win_get_buf(win)].filetype == "nvgui_stats" then
      panel = vim.api.nvim_win_get_buf(win)
    end
  end
  ok(panel)
  ok(vim.wait(2500, function()
    return #of("stats") >= 2
  end), "saniyelik istek yok")
  local last = of("stats")[#of("stats")].payload.request
  local data = {
    request = last,
    fps = 60,
    avg = 1,
    p95 = 2,
    worst = 3,
    rss = 2048,
    active = 0,
    hidden = 1,
    surfaces = { { buf = buf, visible = false, fps = 7, rss = vim.NIL } },
  }
  stats.update(vim.tbl_extend("force", data, { request = last - 1, fps = 1 }))
  ok(not text(panel):find("FPS"))
  stats.update(data)
  ok(text(panel):find("60 FPS") and text(panel):find("Gizli 1") and text(panel):find("olculen"))
  ok(text(panel):find("(gizli)", 1, true) and text(panel):find("7 FPS") and text(panel):find("2.0 MiB"))
  vim.cmd("Nvgui stats")
  eq(of("stats")[#of("stats")].payload.active, false)
  ok(not vim.api.nvim_buf_is_valid(panel))
  stats.close()
  stats.update(data)
  local count = #of("stats")
  vim.wait(1300)
  eq(#of("stats"), count, "kapalıyken istek")
  ok(not pcall(vim.api.nvim_get_autocmds, { group = "nvgui_stats" }), "autocmd grubu kaldı")

  vim.cmd("Nvgui stats")
  vim.api.nvim_exec_autocmds("VimLeavePre", {})
  eq(of("stats")[#of("stats")].payload.active, false)
  vim.cmd("Nvgui stats")
  nvgui._detach()
  nvgui._attach(21, {})
  eq(#vim.tbl_filter(function(w)
    return vim.bo[vim.api.nvim_win_get_buf(w)].filetype == "nvgui_stats"
  end, vim.api.nvim_list_wins()), 0)
end)

test("yeniden başlayan typst ve pdf üreticisine içerik yeniden gönderilir", function()
  local dir = vim.fn.tempname()
  vim.fn.mkdir(dir, "p")
  local typ, pdf = dir .. "/a.typ", dir .. "/a.pdf"
  vim.fn.writefile({ "= Başlık" }, typ)
  vim.fn.writefile({ "%PDF-1.4" }, pdf)
  local function crash_and_restart(buf)
    lifecycle._on_state(buf, "Disconnected", { generation = lifecycle.get(buf).generation, code = 1, exited = true })
    sent = {}
    vim.api.nvim_set_current_win(vim.fn.win_findbuf(buf)[1])
    press("r")
    eq(#of("restart"), 1)
    eq(sent[1].kind, "restart", "ileti eski nesle gitti")
    local messages = {}
    for _, m in ipairs(of("canvas_message")) do
      eq(m.payload.buf, buf)
      messages[#messages + 1] = vim.mpack.decode(m.payload.data)
    end
    return messages
  end

  vim.cmd.edit(typ)
  require("nvgui.typst").open(vim.api.nvim_get_current_buf())
  local preview = of("create_canvas")[1].payload.buf
  local messages = crash_and_restart(preview)
  eq(messages[1].type, "source")
  ok(messages[1].text:find("Başlık"), vim.inspect(messages[1]))

  vim.cmd("new")
  require("nvgui.pdf").attach(vim.api.nvim_get_current_win(), pdf)
  local viewer = of("create_canvas")[#of("create_canvas")].payload.buf
  messages = crash_and_restart(viewer)
  eq(messages[#messages].type, "open")
  eq(messages[#messages].path, pdf)
  lifecycle.close(preview)
  lifecycle.close(viewer)
  vim.fn.delete(dir, "rf")
end)

test("lifecycle.close geçersiz buffer için buf_wiped bildirir ve canvas viewport'unu temizler", function()
  local cv = nvgui.canvas({ argv = { "cv" }, placement = "split" })
  local buf, win = cv.buf, cv.win
  cv:pan(12, 34, win)
  -- Autocmd içindeymiş gibi BufWipeout tetiklemeden sil.
  vim.cmd("noautocmd bwipeout! " .. buf)
  ok(not vim.api.nvim_buf_is_valid(buf))
  ok(lifecycle.is_proxy(buf))
  sent = {}
  ok(lifecycle.close(buf))
  local wiped = of("buf_wiped")
  eq(#wiped, 1)
  eq(wiped[1].payload.buf, buf)
  ok(not lifecycle.is_proxy(buf))
  ok(not lifecycle.close(buf))
  local canvas = require("nvgui.canvas")
  eq(canvas._view(buf, win), { scroll_x = 0.0, scroll_y = 0.0, zoom = 1.0 })
  canvas._on_buf_wiped(buf)
end)

test("silinmiş proxy buffer'da restart, place ve yöneticide r/<CR> temiz davranır", function()
  local buf = spawn("olu")
  vim.cmd("noautocmd bwipeout! " .. buf)
  ok(not vim.api.nvim_buf_is_valid(buf))
  ok(lifecycle.is_proxy(buf))
  local wins_before = #vim.api.nvim_list_wins()
  ok(not pcall(lifecycle.place, buf, "split"))
  eq(#vim.api.nvim_list_wins(), wins_before)
  sent, notices = {}, {}
  ok(not lifecycle.restart(buf))
  eq(#of("restart"), 0)
  eq(#of("buf_wiped"), 1)
  eq(of("buf_wiped")[1].payload.buf, buf)
  ok(not lifecycle.is_proxy(buf))
  ok(table.concat(notices):find("bulunamadı"), vim.inspect(notices))

  local function open_and_wipe(name)
    local b = spawn(name)
    vim.cmd("Nvgui manager")
    local p = vim.api.nvim_get_current_buf()
    for i, line in ipairs(vim.api.nvim_buf_get_lines(p, 0, -1, false)) do
      if line:find(name, 1, true) then
        vim.api.nvim_win_set_cursor(0, { i, 0 })
        break
      end
    end
    vim.cmd("noautocmd bwipeout! " .. b)
    return b, p
  end
  local b1 = open_and_wipe("olu-r")
  sent, notices = {}, {}
  press("r")
  eq(#of("restart"), 0)
  eq(#of("buf_wiped"), 1)
  eq(of("buf_wiped")[1].payload.buf, b1)
  ok(not lifecycle.is_proxy(b1))
  ok(table.concat(notices):find("bulunamadı"), vim.inspect(notices))

  local b2, p2 = open_and_wipe("olu-cr")
  local mgr_wins = #vim.api.nvim_list_wins()
  sent, notices = {}, {}
  press("<CR>")
  eq(#vim.api.nvim_list_wins(), mgr_wins)
  eq(vim.api.nvim_get_current_buf(), p2)
  eq(#of("buf_wiped"), 1)
  eq(of("buf_wiped")[1].payload.buf, b2)
  ok(not lifecycle.is_proxy(b2))
  ok(table.concat(notices):find("bulunamadı"), vim.inspect(notices))
end)

test("kapanmış canvas'ta açık pencere ile viewport metotları sızmaz ve başka yüzeyi kaydırmaz", function()
  local cv1 = nvgui.canvas({ argv = { "cv1" }, placement = "current" })
  local win, buf1 = cv1.win, cv1.buf
  cv1:close()
  ok(not vim.api.nvim_buf_is_valid(buf1))
  local cv2 = nvgui.canvas({ argv = { "cv2" }, placement = "current" })
  eq(cv2.win, win)
  sent = {}
  cv1:pan(10, 20, win)
  cv1:zoom(2.0, win)
  cv1:fit(win)
  cv1:reset(win)
  eq(cv1:view(win), { scroll_x = 0.0, scroll_y = 0.0, zoom = 1.0 })
  eq(#of("viewport"), 0)
  eq(cv2:view(win), { scroll_x = 0.0, scroll_y = 0.0, zoom = 1.0 })
  -- Açık pencere başka buffer gösterirken geçerli canvas da kaydırılmaz.
  local cv3 = nvgui.canvas({ argv = { "cv3" }, placement = "split" })
  sent = {}
  cv3:pan(5, 5, win)
  cv3:zoom(3.0, win)
  cv3:fit(win)
  cv3:reset(win)
  eq(cv3:view(win), { scroll_x = 0.0, scroll_y = 0.0, zoom = 1.0 })
  eq(#of("viewport"), 0)
  cv3:pan(5, 5, 999999)
  eq(#of("viewport"), 0)
end)

test("wayland.spawn ve canvas.new bildirim ve yerleştirme hatalarında geri alır", function()
  local orig_notify = vim.rpcnotify
  local orig_place = lifecycle.place
  local good, err = pcall(function()
    for _, case in ipairs({
      { label = "wayland", fn = function() return nvgui.spawn({ argv = { "w-err" }, placement = "split" }) end },
      { label = "canvas", fn = function() return nvgui.canvas({ argv = { "c-err" }, placement = "split" }) end },
    }) do
      nvgui._attach(21, {})
      local before_wins = #vim.api.nvim_list_wins()
      local before_surfaces = #lifecycle.list()
      vim.rpcnotify = function() error("Invalid channel id: 21") end
      local ok_call = pcall(case.fn)
      vim.rpcnotify = orig_notify
      ok(not ok_call, case.label .. " notify hatasında başarısız olmalı")
      eq(#lifecycle.list(), before_surfaces, case.label .. " proxy sızdı")
      eq(#vim.api.nvim_list_wins(), before_wins, case.label .. " split açıldı")
    end

    nvgui._attach(21, {})
    lifecycle.place = function() error("E11: komut satırı penceresinde geçersiz") end
    for _, case in ipairs({
      { label = "wayland", fn = function() return nvgui.spawn({ argv = { "w-place" }, placement = "split" }) end },
      { label = "canvas", fn = function() return nvgui.canvas({ argv = { "c-place" }, placement = "split" }) end },
    }) do
      sent = {}
      local before_surfaces = #lifecycle.list()
      local ok_call, call_err = pcall(case.fn)
      ok(not ok_call, case.label .. " place hatasında başarısız olmalı")
      ok(tostring(call_err):find("E11", 1, true), tostring(call_err))
      eq(#lifecycle.list(), before_surfaces, case.label .. " proxy geri alınmadı")
      eq(#of("buf_wiped"), 1, case.label .. " buf_wiped gönderilmedi")
    end
  end)
  vim.rpcnotify = orig_notify
  lifecycle.place = orig_place
  nvgui._attach(21, {})
  if not good then error(err, 0) end
end)

test("stats.update geçersiz veya değiştirilmiş panel buffer'ında durur", function()
  local function open_stats()
    sent = {}
    vim.cmd("Nvgui stats")
    for _, win in ipairs(vim.api.nvim_list_wins()) do
      local buf = vim.api.nvim_win_get_buf(win)
      if vim.bo[buf].filetype == "nvgui_stats" then
        return win, buf
      end
    end
    error("stats paneli açılmadı")
  end
  local function sample(req)
    return { request = req, fps = 60, avg = 1, p95 = 2, worst = 3, rss = 1024, active = 0, hidden = 0, surfaces = {} }
  end

  local _, buf1 = open_stats()
  local req1 = of("stats")[#of("stats")].payload.request
  vim.cmd("noautocmd bwipeout! " .. buf1)
  sent = {}
  stats.update(sample(req1))
  eq(#of("stats"), 1)
  eq(of("stats")[1].payload.active, false)
  ok(not pcall(vim.api.nvim_get_autocmds, { group = "nvgui_stats" }))

  local win2, buf2 = open_stats()
  local req2 = of("stats")[#of("stats")].payload.request
  local other = vim.api.nvim_create_buf(false, true)
  vim.bo[buf2].bufhidden = "hide"
  local prev_ei = vim.o.eventignore
  vim.o.eventignore = "all"
  local swapped, swap_err = pcall(vim.api.nvim_win_set_buf, win2, other)
  vim.o.eventignore = prev_ei
  if not swapped then error(swap_err, 0) end
  vim.api.nvim_win_set_height(win2, 5)
  sent = {}
  stats.update(sample(req2))
  eq(#of("stats"), 1)
  eq(of("stats")[1].payload.active, false)
  eq(vim.api.nvim_win_get_height(win2), 5)
  eq(text(other), "")
  ok(not pcall(vim.api.nvim_get_autocmds, { group = "nvgui_stats" }))
end)

test("profiles ayrıştırıcısı çift tırnak kaçışlarını ve bitişik tırnakları doğru çözer", function()
  local function argv_of(cmd)
    sent = {}
    vim.cmd(cmd)
    local spawn_ev = of("spawn_wayland")[1]
    ok(spawn_ev, cmd .. " başlatmadı: " .. vim.inspect(notices))
    return spawn_ev.payload.argv
  end
  eq(argv_of([[Nvgui run sh -c "echo \'x\' a\ b"]]), { "sh", "-c", [[echo \'x\' a\ b]] })
  eq(argv_of([[Nvgui run prog "a\"b\\c"]]), { "prog", [[a"b\c]] })
  eq(argv_of([[Nvgui run prog "a b""c d"]]), { "prog", "a bc d" })
  eq(argv_of([[Nvgui run prog "a"'b'"c"]]), { "prog", "abc" })
  eq(argv_of([[Nvgui run prog --ad="a b""c d"]]), { "prog", "--ad=a bc d" })
end)

test("manager.open eski panelin BufWipeout olayında yeni paneli sıfırlamaz", function()
  local buf = spawn("izlenen")
  local panel1 = manager.open()
  vim.bo[panel1].bufhidden = "hide"
  local win1 = vim.fn.win_findbuf(panel1)[1]
  local other = vim.api.nvim_create_buf(false, true)
  local prev_ei = vim.o.eventignore
  vim.o.eventignore = "all"
  local swapped, swap_err = pcall(vim.api.nvim_win_set_buf, win1, other)
  vim.o.eventignore = prev_ei
  if not swapped then error(swap_err, 0) end
  ok(vim.api.nvim_buf_is_valid(panel1))
  eq(#vim.fn.win_findbuf(panel1), 0)

  local panel2 = manager.open()
  ok(panel2 ~= panel1)
  ok(vim.api.nvim_buf_is_valid(panel2))
  sent = {}
  ok(manager.log(buf))
  local req = of("log")[1].payload.request

  vim.api.nvim_buf_delete(panel1, { force = true })
  lifecycle._on_state(buf, "Ready", { generation = 1, width = 800, height = 600 })
  ok(text(panel2):find("800x600", 1, true), text(panel2))
  manager.on_log(req, buf, "gunluk satiri")
  eq(vim.bo[vim.api.nvim_get_current_buf()].filetype, "nvgui_log")
  ok(text(0):find("gunluk satiri", 1, true))
end)

print(string.format("Sonuç: %d geçti, %d kaldı", passed, failed))
if failed > 0 then
  vim.cmd("cquit 1")
end
