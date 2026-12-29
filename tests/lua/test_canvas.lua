-- canvas({ script = }), request() ve hata kancası.
local nvgui = require("nvgui")

local sent = {}
vim.rpcnotify = function(_, _, kind, payload)
  sent[#sent + 1] = { kind = kind, payload = vim.deepcopy(payload) }
  return 1
end
nvgui._attach(5, {})

local function check(cond, msg)
  if not cond then
    error(msg or "koşul sağlanmadı", 2)
  end
end

local function fails(fn, text)
  local ok, err = pcall(fn)
  check(not ok and tostring(err):find(text, 1, true), "beklenen hata: " .. text .. ", gelen: " .. tostring(err))
end

local function wait(pred, msg)
  check(vim.wait(1000, pred, 5), msg)
end

local function last(kind)
  for i = #sent, 1, -1 do
    if sent[i].kind == kind then
      return sent[i].payload
    end
  end
end

local dir = vim.fn.tempname()
vim.fn.mkdir(dir, "p")
local failures = 0
local function test(name, fn)
  local ok, err = pcall(fn)
  if ok then
    print("PASS: " .. name)
  else
    failures = failures + 1
    print("FAIL: " .. name .. "\n  " .. tostring(err))
  end
end

test("script: tuhaf dosya adları argv öğesi olarak gider, SDK PYTHONPATH'te", function()
  for _, name in ipairs({ "boş luk.py", "tırnak'\".py", "`id`.py", "-baş.py", "$HOME.py" }) do
    local path = dir .. "/" .. name
    vim.fn.writefile({ "" }, path)
    local canvas = nvgui.canvas({ script = path, args = { "--a b" }, placement = "current" })
    local argv = last("create_canvas").argv
    check(argv[1] == "env" and argv[2]:find("^PYTHONPATH=") and argv[3] == "python3", vim.inspect(argv))
    check(argv[4] == path and argv[5] == "--a b", "yol değişti: " .. vim.inspect(argv))
    local sdk = argv[2]:match("^PYTHONPATH=([^:]+)")
    check(vim.fn.filereadable(sdk .. "/nvgui_canvas/__init__.py") == 1, "SDK bulunamadı: " .. sdk)
    check(canvas.name == name, canvas.name)
    canvas:close()
  end
  -- Göreli ve `-` ile başlayan yol mutlak yola çevrilir.
  local old = vim.fn.getcwd()
  vim.cmd.cd(dir)
  local canvas = nvgui.canvas({ script = "-baş.py" })
  check(last("create_canvas").argv[4] == vim.fn.fnamemodify(dir .. "/-baş.py", ":p"))
  canvas:close()
  vim.cmd.cd(old)
end)

test("script: geçersiz seçenekler", function()
  local path = dir .. "/a.py"
  vim.fn.writefile({ "" }, path)
  fails(function()
    nvgui.canvas({ script = dir .. "/yok.py" })
  end, "okunamıyor")
  fails(function()
    nvgui.canvas({ script = path, argv = { "x" } })
  end, "birlikte")
  fails(function()
    nvgui.canvas({ script = path, python = "yok-böyle-python" })
  end, "Python bulunamadı")
  fails(function()
    nvgui.canvas({ script = path, on_error = 1 })
  end, "on_error")
  fails(function()
    nvgui.canvas({ script = "" })
  end, "script")
end)

local function new_canvas()
  return nvgui.canvas({ argv = { "üretici" }, placement = "current" })
end

test("request: yanıt tam bir kez, message dinleyicisine düşmez", function()
  local canvas = new_canvas()
  local messages, replies = {}, {}
  canvas:on("message", function(d)
    messages[#messages + 1] = d
  end)
  canvas:request("soru\0ikili", function(err, data)
    replies[#replies + 1] = { err, data }
  end)
  local payload = last("canvas_message").data
  local id, body = payload:match("nvgui%-req:(%d+)\n(.*)$")
  check(payload:byte(1) == 0 and body == "soru\0ikili", vim.inspect(payload))
  nvgui._on_message(canvas.buf, "\0nvgui-res:" .. id .. "\ncevap\nsatır")
  nvgui._on_message(canvas.buf, "\0nvgui-res:" .. id .. "\nyinelenen")
  nvgui._on_message(canvas.buf, "düz")
  wait(function()
    return #replies == 1
  end, "yanıt gelmedi")
  vim.wait(30)
  check(#replies == 1 and replies[1][1] == nil and replies[1][2] == "cevap\nsatır", vim.inspect(replies))
  check(#messages == 1 and messages[1] == "düz", vim.inspect(messages))
  canvas:close()
end)

test("request: zaman aşımı; geç yanıt yok sayılır; yeni istek karışmaz", function()
  local canvas = new_canvas()
  local first, second = {}, {}
  canvas:request("1", function(err, data)
    first[#first + 1] = err or data
  end, { timeout = 30 })
  local old = last("canvas_message").data:match("req:(%d+)")
  wait(function()
    return #first == 1
  end, "zaman aşımı gelmedi")
  check(first[1] == "zaman aşımı")
  canvas:request("2", function(err, data)
    second[#second + 1] = err or data
  end)
  local new = last("canvas_message").data:match("req:(%d+)")
  nvgui._on_message(canvas.buf, "\0nvgui-res:" .. old .. "\neski")
  nvgui._on_message(canvas.buf, "\0nvgui-res:" .. new .. "\nyeni")
  wait(function()
    return #second == 1
  end)
  vim.wait(30)
  check(#first == 1 and second[1] == "yeni", vim.inspect({ first, second }))
  fails(function()
    canvas:request("x", function() end, { timeout = 0 })
  end, "timeout")
  fails(function()
    canvas:request("x")
  end, "geri çağrı")
  canvas:close()
end)

test("request: üretici ölünce ve buffer silinince bekleyenler hata alır", function()
  local got = {}
  local function cb(err)
    got[#got + 1] = err
  end
  local canvas = new_canvas()
  canvas:request("a", cb)
  nvgui._on_state(canvas.buf, "Disconnected", { exited = true, code = 0 })
  wait(function()
    return #got == 1
  end)
  canvas:request("b", cb)
  wait(function()
    return #got == 2
  end)
  check(got[2] == "üretici çalışmıyor", got[2])
  local other = new_canvas()
  other:request("c", cb)
  other:close()
  wait(function()
    return #got == 3
  end)
  check(got[3] ~= nil)
  canvas:close()
end)

test("on_error: başarısızlık ve sıfır olmayan çıkış; temiz çıkışta susar", function()
  local errors = {}
  local function run(state, info)
    local canvas = nvgui.canvas({
      argv = { "p" },
      placement = "current",
      on_error = function(s, i)
        errors[#errors + 1] = s .. ":" .. tostring(i.error or i.code)
      end,
    })
    nvgui._on_state(canvas.buf, state, info)
    canvas:close()
  end
  run("Failed", { error = "bozuk" })
  run("Disconnected", { exited = true, code = 3 })
  run("Disconnected", { exited = true, code = 0 })
  run("Disconnected", { exited = true })
  run("Ready", {})
  check(vim.deep_equal(errors, { "Failed:bozuk", "Disconnected:3" }), vim.inspect(errors))
end)

local function get_requests_table(canvas)
  local i = 1
  while true do
    local name, val = debug.getupvalue(canvas.request, i)
    if not name then
      return nil
    end
    if name == "requests" then
      return val
    end
    i = i + 1
  end
end

local function count_kind(kind)
  local n = 0
  for _, ev in ipairs(sent) do
    if ev.kind == kind then
      n = n + 1
    end
  end
  return n
end

test("_on_viewport: aynı pencerede geçişte yalnızca etkin canvas'ı günceller", function()
  local sync = require("nvgui.sync")
  local lifecycle = require("nvgui.lifecycle")
  local win = vim.api.nvim_get_current_win()
  local cv_a = new_canvas()
  cv_a:pan(11, 22, win)
  local cv_b = new_canvas()
  cv_b:pan(33, 44, win)

  -- sync_wins sonrası win_buf(win) == cv_b.buf iken yalnızca cv_b güncellenir.
  sync.sync_wins()
  check(sync.win_buf(win) == cv_b.buf, "win_buf güncel değil")
  check(nvgui._on_viewport(win, 100, 200, 2.0) == true)
  check(vim.deep_equal(cv_b:view(win), { scroll_x = 100, scroll_y = 200, zoom = 2.0 }), vim.inspect(cv_b:view(win)))
  check(vim.deep_equal(cv_a:view(win), { scroll_x = 11, scroll_y = 22, zoom = 1.0 }), "eski canvas ezildi")

  -- sync.win_buf(win) henüz güncellenmemiş/temizken penceredeki etkin canvas güncellenir.
  local orig_win_buf = sync.win_buf
  local plain
  local ok, err = pcall(function()
    sync.win_buf = function(w)
      if w == win then
        return nil
      end
      return orig_win_buf(w)
    end
    check(nvgui._on_viewport(win, 300, 400, 3.0) == true)
    check(vim.deep_equal(cv_b:view(win), { scroll_x = 300, scroll_y = 400, zoom = 3.0 }), vim.inspect(cv_b:view(win)))
    check(vim.deep_equal(cv_a:view(win), { scroll_x = 11, scroll_y = 22, zoom = 1.0 }), "eski canvas ezildi")

    -- Geçersiz pencerede false döner ve hiçbir canvas'ı ezmez.
    check(nvgui._on_viewport(999999, 1, 2, 4.0) == false)
    check(vim.deep_equal(cv_a:view(win), { scroll_x = 11, scroll_y = 22, zoom = 1.0 }))
    check(vim.deep_equal(cv_b:view(win), { scroll_x = 300, scroll_y = 400, zoom = 3.0 }))

    -- Sıradan buffer'da false döner ve eski canvas'ları ezmez.
    vim.cmd("enew")
    plain = vim.api.nvim_get_current_buf()
    check(nvgui._on_viewport(win, 5, 6, 5.0) == false)
    check(vim.deep_equal(cv_a:view(win), { scroll_x = 11, scroll_y = 22, zoom = 1.0 }))
    check(vim.deep_equal(cv_b:view(win), { scroll_x = 300, scroll_y = 400, zoom = 3.0 }))
  end)
  sync.win_buf = orig_win_buf
  if plain and vim.api.nvim_buf_is_valid(plain) then
    pcall(vim.api.nvim_buf_delete, plain, { force = true })
  end
  if not ok then
    cv_a:close()
    cv_b:close()
    error(err, 0)
  end

  -- active wayland yüzeyi ise canvas viewport almaz.
  local wl = lifecycle.create_proxy({ kind = "wayland", argv = { "w" } })
  vim.api.nvim_win_set_buf(win, wl.buf)
  sync.sync_wins()
  check(sync.win_buf(win) == wl.buf)
  check(nvgui._on_viewport(win, 7, 8, 2.5) == false, "wayland yüzeyi canvas viewport almamalı")
  check(vim.deep_equal(cv_a:view(win), { scroll_x = 11, scroll_y = 22, zoom = 1.0 }))
  check(vim.deep_equal(cv_b:view(win), { scroll_x = 300, scroll_y = 400, zoom = 3.0 }))

  lifecycle.close(wl.buf)
  cv_a:close()
  cv_b:close()
end)

test("canvas.new: lifecycle.place hatasında create_canvas gitmez ve proxy temizlenir", function()
  local lifecycle = require("nvgui.lifecycle")
  local before_surfaces = #lifecycle.list()
  local before_creates = count_kind("create_canvas")
  local placed_buf

  local orig_place = lifecycle.place
  lifecycle.place = function(buf)
    placed_buf = buf
    error("E565: test yerleştirme hatası", 0)
  end
  local ok, err = pcall(nvgui.canvas, { argv = { "üretici" }, placement = "vsplit" })
  lifecycle.place = orig_place

  check(not ok and tostring(err):find("E565", 1, true), "beklenen hata gelmedi: " .. tostring(err))
  check(count_kind("create_canvas") == before_creates, "place hatasında create_canvas gönderilmemeli")
  check(placed_buf ~= nil and not vim.api.nvim_buf_is_valid(placed_buf), "proxy buffer silinmeli")
  check(#lifecycle.list() == before_surfaces, "yetim surface kaldı")
end)

test("canvas.new: sync.notify başarısız olunca hata fırlatır ve proxy temizlenir", function()
  local lifecycle = require("nvgui.lifecycle")
  local before_surfaces = #lifecycle.list()
  local failed_buf

  local orig_notify = vim.rpcnotify
  vim.rpcnotify = function(chan, method, kind, payload)
    if kind == "create_canvas" then
      failed_buf = payload.buf
      error("kanal yazılamadı")
    end
    return orig_notify(chan, method, kind, payload)
  end
  local ok, err = pcall(nvgui.canvas, { argv = { "üretici" }, placement = "current" })
  vim.rpcnotify = orig_notify

  check(not ok and tostring(err):find("kanal yazılamadı", 1, true), "beklenen hata gelmedi: " .. tostring(err))
  check(failed_buf ~= nil and not vim.api.nvim_buf_is_valid(failed_buf), "proxy buffer silinmeli")
  check(#lifecycle.list() == before_surfaces, "yetim surface kaldı")
end)

test("request: silinmiş buffer ve tüm sonlanma durumlarında timer/kayıt sızmaz", function()
  local canvas = new_canvas()
  local reqs = get_requests_table(canvas)
  check(reqs ~= nil, "requests tablosu bulunamadı")
  local orig_new_timer = vim.uv.new_timer
  local timers = 0

  local ok, err = pcall(function()
    vim.uv.new_timer = function(...)
      timers = timers + 1
      return orig_new_timer(...)
    end

    local cases = {
      { "Closed", {} },
      { "Exited", {} },
      { "Closing", {} },
      { "failed", {} },
      { "Ready", { exited = true } },
    }
    for _, case in ipairs(cases) do
      local got = {}
      local before_msgs = count_kind("canvas_message")
      local before_timers = timers
      nvgui._on_state(canvas.buf, case[1], case[2])
      canvas:request("x", function(e)
        got[#got + 1] = e
      end, { timeout = 5000 })
      check(timers == before_timers, case[1] .. ": gereksiz timer açıldı")
      check(reqs[canvas.buf] == nil, case[1] .. ": requests[buf] sızdı")
      check(count_kind("canvas_message") == before_msgs, case[1] .. ": canvas_message gönderilmemeli")
      wait(function()
        return #got == 1
      end, case[1] .. " durumunda hemen hata gelmedi")
      check(got[1] == "üretici çalışmıyor", case[1] .. ": " .. vim.inspect(got))
    end

    -- Önce sweep çalışmadan hemen sonra, ardından close sonrasında sızıntı olmaz.
    local deleted = new_canvas()
    local deleted_buf = deleted.buf
    vim.api.nvim_buf_delete(deleted_buf, { force = true })
    local got = {}
    local before_timers = timers
    local before_msgs = count_kind("canvas_message")
    deleted:request("sonra", function(e)
      got[#got + 1] = e
    end, { timeout = 5000 })
    check(timers == before_timers, "silinmiş buffer'da gereksiz timer açıldı")
    check(reqs[deleted_buf] == nil, "silinmiş buffer'da requests[buf] sızdı")
    check(count_kind("canvas_message") == before_msgs, "silinmiş buffer'da canvas_message gönderilmemeli")
    wait(function()
      return #got == 1
    end, "silinmiş buffer'da hemen hata gelmedi")
    check(got[1] == "üretici çalışmıyor", vim.inspect(got))

    deleted:close()
    local got2 = {}
    local before_timers2 = timers
    deleted:request("sonra2", function(e)
      got2[#got2 + 1] = e
    end, { timeout = 5000 })
    check(timers == before_timers2, "kapalı buffer'da gereksiz timer açıldı")
    check(reqs[deleted_buf] == nil, "kapalı buffer'da requests[buf] sızdı")
    check(count_kind("canvas_message") == before_msgs, "kapalı buffer'da canvas_message gönderilmemeli")
    wait(function()
      return #got2 == 1
    end, "kapalı buffer'da hemen hata gelmedi")
    check(got2[1] == "üretici çalışmıyor", vim.inspect(got2))
  end)
  vim.uv.new_timer = orig_new_timer
  canvas:close()
  if not ok then
    error(err, 0)
  end
end)

test("request: restart tetiklenince bekleyen istek hemen hata alır", function()
  local lifecycle = require("nvgui.lifecycle")
  local canvas = new_canvas()
  local reqs = get_requests_table(canvas)
  check(reqs ~= nil, "requests tablosu bulunamadı")
  local got = {}
  canvas:request("bekle", function(err)
    got[#got + 1] = err
  end, { timeout = 5000 })
  check(reqs[canvas.buf] ~= nil, "bekleyen istek kaydedilmeli")
  check(lifecycle.restart(canvas.buf) == true, "restart başarısız")
  wait(function()
    return #got == 1
  end, "restart sonrası bekleyen istek hata almadı")
  check(got[1] == "üretici yeniden başlatıldı", vim.inspect(got))
  check(reqs[canvas.buf] == nil, "restart sonrası requests[buf] temizlenmeli")
  canvas:close()
end)

vim.fn.delete(dir, "rf")
if failures > 0 then
  vim.cmd("cquit 1")
end
