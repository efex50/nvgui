-- Sahte `vim.rpcnotify` ile nvgui Lua köprüsünün kapsamlı birim/tümleşim testleri.
local nvgui = require("nvgui")
local commands = require("nvgui.commands")
local lifecycle = require("nvgui.lifecycle")

local passed = 0
local failed = 0
local tests = {}

local function test(name, fn)
  tests[#tests + 1] = { name = name, fn = fn }
end

local function assert_eq(actual, expected, msg)
  if actual ~= expected then
    error(
      string.format("%s: beklenen=%s, gelen=%s", msg or "eşitlik hatası", vim.inspect(expected), vim.inspect(actual)),
      2
    )
  end
end

local function assert_true(cond, msg)
  if not cond then
    error(msg or "koşul sağlanmadı", 2)
  end
end

local function assert_int(v, msg)
  assert_eq(type(v), "number", (msg or "değer") .. " sayı olmalı")
  assert_eq(math.floor(v), v, (msg or "değer") .. " tamsayı olmalı")
  assert_true(v > 0, (msg or "değer") .. " pozitif olmalı")
end

local function assert_throws(fn, substr, msg)
  local ok, err = pcall(fn)
  if ok then
    error(msg or "hata fırlatılmalıydı", 2)
  end
  if substr and not tostring(err):find(substr, 1, true) then
    error(string.format("beklenen hata '%s', gelen '%s'", substr, tostring(err)), 2)
  end
end

local orig_rpcnotify = vim.rpcnotify
local orig_notify = vim.notify
local recorded = {}
local ui_notices = {}

local function reset_env()
  nvgui._detach()
  recorded = {}
  ui_notices = {}

  vim.rpcnotify = function(chan, method, kind, payload)
    if chan == 0 then
      error("KANAL 0'A YAYIN YASAK!")
    end
    recorded[#recorded + 1] = {
      chan = chan,
      method = method,
      kind = kind,
      payload = vim.deepcopy(payload),
    }
    return 1
  end

  vim.notify = function(msg, level)
    ui_notices[#ui_notices + 1] = { msg = tostring(msg), level = level }
  end

  -- Tek pencere / tek sekme durumuna dön.
  vim.cmd("silent! tabonly!")
  vim.cmd("silent! only!")
  local fresh = vim.api.nvim_create_buf(true, true)
  local cur_win = vim.api.nvim_get_current_win()
  vim.api.nvim_win_set_buf(cur_win, fresh)
  for _, b in ipairs(vim.api.nvim_list_bufs()) do
    if b ~= fresh and vim.api.nvim_buf_is_valid(b) then
      pcall(vim.api.nvim_buf_delete, b, { force = true })
    end
  end

  -- Varsayılan ayarlara dön.
  nvgui.setup({
    escape = { "<C-\\>", "<Esc><Esc>" },
    escape_timeout = 300,
    click_to_focus = true,
    keymaps = true,
    handlers = {},
  })

  recorded = {}
  ui_notices = {}
  drain()
end

function drain(timeout_ms)
  vim.wait(timeout_ms or 50, function()
    return false
  end, 5)
end

local function wait_for(pred, timeout_ms, msg)
  local ok = vim.wait(timeout_ms or 300, pred, 5)
  assert_true(ok, msg or "koşul zaman aşımına uğradı")
end

local function filter_events(kind, chan)
  local out = {}
  for _, ev in ipairs(recorded) do
    if ev.kind == kind and (chan == nil or ev.chan == chan) then
      out[#out + 1] = ev
    end
  end
  return out
end

local function check_all_envelopes()
  for _, ev in ipairs(recorded) do
    assert_int(ev.chan, "rpcnotify kanal kimliği")
    assert_eq(ev.method, "nvgui", "rpcnotify method")
  end
end

local function feed_keys(keys)
  local tc = vim.api.nvim_replace_termcodes(keys, true, false, true)
  vim.api.nvim_feedkeys(tc, "tx", false)
end

-- ---------------------------------------------------------------------------
-- 1. Kanal güvenliği, _attach, idempotency, tek GUI, _detach
-- ---------------------------------------------------------------------------
test("kanal 0 ve geçersiz kanallar reddedilir, bağlı değilken yayın yok", function()
  reset_env()
  assert_throws(function()
    nvgui._attach(0)
  end, "geçersiz")
  assert_throws(function()
    nvgui._attach(-5)
  end, "geçersiz")
  assert_throws(function()
    nvgui._attach(1.5)
  end, "geçersiz")
  assert_throws(function()
    nvgui._attach(math.huge)
  end, "geçersiz")
  assert_throws(function()
    nvgui._attach("10")
  end, "geçersiz")

  vim.cmd("new")
  drain()
  assert_eq(#recorded, 0, "bağlı değilken bildirim gitmemeli")
end)

test("_attach tam snapshot, idempotency, tek GUI değişimi ve güvenli _detach", function()
  reset_env()
  local w1 = vim.api.nvim_get_current_win()
  local b1 = vim.api.nvim_win_get_buf(w1)

  vim.cmd("tabnew")
  local w2 = vim.api.nvim_get_current_win()
  local b2 = vim.api.nvim_win_get_buf(w2)

  local bf = vim.api.nvim_create_buf(false, true)
  local wf = vim.api.nvim_open_win(bf, false, {
    relative = "editor",
    row = 0,
    col = 0,
    width = 10,
    height = 4,
  })

  local res = nvgui._attach(10, { graphics = true })
  assert_eq(res.protocol_version, 1, "protocol_version")
  assert_eq(type(res.uis), "table", "uis tablo olmalı")
  assert_eq(type(res.surfaces), "table", "surfaces tablo olmalı")

  local wb = filter_events("win_buf", 10)
  assert_eq(#wb, 3, "tüm sekmeler ve float dahil 3 win_buf")
  local map = {}
  for _, ev in ipairs(wb) do
    assert_int(ev.payload.win, "win")
    assert_int(ev.payload.buf, "buf")
    map[ev.payload.win] = ev.payload.buf
  end
  assert_eq(map[w1], b1, "w1 eşlemesi")
  assert_eq(map[w2], b2, "w2 eşlemesi")
  assert_eq(map[wf], bf, "float eşlemesi")

  -- İkinci çağrı idempotent: yeni win_buf üretmez.
  recorded = {}
  local res2 = nvgui._attach(10, { graphics = true, extra = 1 })
  assert_eq(res2.protocol_version, 1)
  assert_eq(#filter_events("win_buf", 10), 0, "idempotent _attach tekrar snapshot atmamalı")

  -- Yeni GUI eskisinin yerini alır.
  recorded = {}
  nvgui._attach(20, { graphics = true })
  assert_eq(#filter_events("win_buf", 10), 0, "eski kanala bildirim gitmemeli")
  assert_eq(#filter_events("win_buf", 20), 3, "yeni kanal tam snapshot almalı")

  -- Eski kanalın _detach çağrısı yeni kanalı ayırmamalı.
  assert_eq(nvgui._detach(10), false, "eski kanal detach başarısız dönmeli")
  assert_true(nvgui.is_attached(), "yeni kanal bağlı kalmalı")

  recorded = {}
  vim.cmd("split")
  assert_eq(#filter_events("win_buf", 10), 0, "eski kanala split bildirimi gitmemeli")
  assert_eq(#filter_events("win_buf", 20), 1, "yeni kanala split bildirimi gitmeli")

  assert_eq(nvgui._detach(20), true, "aktif kanal detach")
  assert_true(not nvgui.is_attached(), "ayrıldıktan sonra bağlı olmamalı")
  check_all_envelopes()
end)

-- ---------------------------------------------------------------------------
-- 2. sync.lua senaryoları
-- ---------------------------------------------------------------------------
test("sync: :new (noautocmd'siz), nvim_win_set_buf, sekme, float, :bw, iki split", function()
  reset_env()
  nvgui._attach(7, {})
  recorded = {}

  -- :new (noautocmd yok): WinNew anında önceki buffer, ardından yeni buffer bildirilir;
  -- ardışık aynı (win, buf) çifti asla tekrarlanmaz.
  local base_win = vim.api.nvim_get_current_win()
  vim.cmd("new")
  local new_win = vim.api.nvim_get_current_win()
  local new_buf = vim.api.nvim_win_get_buf(new_win)
  local wb = filter_events("win_buf")
  assert_true(#wb >= 1, ":new en az bir win_buf üretmeli")
  assert_eq(wb[#wb].payload.win, new_win)
  assert_eq(wb[#wb].payload.buf, new_buf)
  for i = 2, #wb do
    local prev, cur = wb[i - 1].payload, wb[i].payload
    assert_true(prev.win ~= cur.win or prev.buf ~= cur.buf, "ardışık aynı win_buf olmamalı")
  end

  -- nvim_win_set_buf (geçerli olmayan pencere)
  recorded = {}
  local other_buf = vim.api.nvim_create_buf(true, true)
  vim.api.nvim_win_set_buf(base_win, other_buf)
  wb = filter_events("win_buf")
  assert_eq(#wb, 1, "nvim_win_set_buf tek diff üretmeli")
  assert_eq(wb[1].payload.win, base_win)
  assert_eq(wb[1].payload.buf, other_buf)

  -- Aynı buffer iki split'te
  recorded = {}
  vim.api.nvim_win_set_buf(new_win, other_buf)
  wb = filter_events("win_buf")
  assert_eq(#wb, 1, "ikinci split aynı buffer'ı almalı")
  assert_eq(wb[1].payload.win, new_win)
  assert_eq(wb[1].payload.buf, other_buf)

  -- Split'lerden biri kapanınca sadece onun win_closed'ı gider
  recorded = {}
  vim.api.nvim_win_close(new_win, true)
  local wc = filter_events("win_closed")
  assert_eq(#wc, 1, "tek win_closed")
  assert_eq(wc[1].payload.win, new_win)
  drain()
  assert_eq(#filter_events("win_buf"), 0, "kapanan pencere geri eklenmemeli")

  -- Sekme açma eski pencereyi kapatmaz
  recorded = {}
  vim.cmd("tabnew")
  local tab_win = vim.api.nvim_get_current_win()
  local tab_buf = vim.api.nvim_win_get_buf(tab_win)
  wb = filter_events("win_buf")
  assert_true(#wb >= 1, "sekme en az bir win_buf üretmeli")
  assert_eq(wb[#wb].payload.win, tab_win)
  assert_eq(wb[#wb].payload.buf, tab_buf)
  for i = 2, #wb do
    local prev, cur = wb[i - 1].payload, wb[i].payload
    assert_true(prev.win ~= cur.win or prev.buf ~= cur.buf, "sekme: ardışık aynı win_buf olmamalı")
  end
  assert_eq(#filter_events("win_closed"), 0, "sekme değişince eski pencere kapanmamalı")

  -- Float açma ve kapama
  recorded = {}
  local fbuf = vim.api.nvim_create_buf(false, true)
  local fwin = vim.api.nvim_open_win(fbuf, false, {
    relative = "editor",
    row = 1,
    col = 1,
    width = 12,
    height = 4,
  })
  wb = filter_events("win_buf")
  assert_true(#wb >= 1, "float en az bir win_buf üretmeli")
  assert_eq(wb[#wb].payload.win, fwin)
  assert_eq(wb[#wb].payload.buf, fbuf)
  for i = 2, #wb do
    local prev, cur = wb[i - 1].payload, wb[i].payload
    assert_true(prev.win ~= cur.win or prev.buf ~= cur.buf, "float: ardışık aynı win_buf olmamalı")
  end

  recorded = {}
  vim.api.nvim_win_close(fwin, true)
  wc = filter_events("win_closed")
  assert_eq(#wc, 1, "float win_closed")
  assert_eq(wc[1].payload.win, fwin)

  -- :bw -> vim.schedule sonrası buf_wiped
  recorded = {}
  local wipe_buf = vim.api.nvim_create_buf(true, true)
  vim.api.nvim_win_set_buf(tab_win, wipe_buf)
  recorded = {}
  vim.cmd("bwipeout! " .. wipe_buf)
  wait_for(function()
    return #filter_events("buf_wiped") >= 1
  end, 300, ":bw buf_wiped göndermeli")
  local bw = filter_events("buf_wiped")
  assert_eq(bw[1].payload.buf, wipe_buf)
  assert_int(bw[1].payload.buf, "buf_wiped buf tamsayı")

  check_all_envelopes()
end)

test("sync: geçersiz kanal hatasında otomatik detach olur", function()
  reset_env()
  nvgui._attach(99, {})
  vim.rpcnotify = function()
    error("Invalid channel id: 99")
  end
  vim.cmd("new")
  assert_true(not nvgui.is_attached(), "geçersiz kanal sonrası detach olmalı")
end)

-- ---------------------------------------------------------------------------
-- 3. lifecycle.lua & _on_state & hata yalıtımı
-- ---------------------------------------------------------------------------
test("lifecycle: proxy buffer özellikleri, durum metni, exit ve listener hata yalıtımı", function()
  reset_env()
  nvgui._attach(11, {})

  local c = nvgui.canvas({
    argv = { "nvgui-canvas-triangle", "--fast" },
    name = "ucgen",
    cwd = "/tmp",
    placement = "vsplit",
  })

  local buf_name = vim.api.nvim_buf_get_name(c.buf)
  assert_eq(buf_name, "nvgui://" .. c.buf .. "/ucgen", "benzersiz buffer adı")
  assert_eq(vim.bo[c.buf].buftype, "nofile")
  assert_eq(vim.bo[c.buf].bufhidden, "hide")
  assert_eq(vim.bo[c.buf].swapfile, false)
  assert_eq(vim.bo[c.buf].modifiable, false)

  local meta = vim.b[c.buf].nvgui
  assert_eq(meta.kind, "canvas")
  assert_eq(meta.state, "Initializing")
  assert_eq(meta.argv[1], "nvgui-canvas-triangle")

  -- _attach cevabı surfaces listesini içerir
  local snap = nvgui._attach(12, {})
  assert_eq(#snap.surfaces, 1)
  assert_eq(snap.surfaces[1].buf, c.buf)
  assert_eq(snap.surfaces[1].kind, "canvas")
  assert_eq(snap.surfaces[1].cwd, "/tmp")
  assert_eq(snap.surfaces[1].argv[2], "--fast")

  local states = {}
  local exits = {}
  c:on("state", function()
    error("ilk state listener hatası")
  end):on("state", function(st, info)
    states[#states + 1] = { state = st, info = info }
  end):on("exit", function()
    error("ilk exit listener hatası")
  end):on("exit", function(st, info)
    exits[#exits + 1] = { state = st, info = info }
  end)

  assert_eq(nvgui._on_state(c.buf, "Ready", { width = 1280, height = 720 }), true)
  assert_eq(vim.b[c.buf].nvgui.state, "Ready")
  assert_eq(#states, 1, "hatalı dinleyici sonrakini engellememeli")
  assert_eq(states[1].state, "Ready")
  assert_eq(#exits, 0, "Ready exit tetiklememeli")

  local lines = table.concat(vim.api.nvim_buf_get_lines(c.buf, 0, -1, false), "\n")
  assert_true(lines:find("nvgui%-canvas%-triangle") ~= nil, "uygulama metinde olmalı")
  assert_true(lines:find("Ready") ~= nil, "durum metinde olmalı")
  assert_true(lines:find("1280x720") ~= nil, "çözünürlük metinde olmalı")
  assert_eq(vim.bo[c.buf].modifiable, false, "güncelleme sonrası nomodifiable kalmalı")

  -- Çözünürlük bilgisi olmayan sonraki durum son çözünürlüğü korur
  nvgui._on_state(c.buf, "Suspended", {})
  local lines2 = table.concat(vim.api.nvim_buf_get_lines(c.buf, 0, -1, false), "\n")
  assert_true(lines2:find("Suspended") ~= nil)
  assert_true(lines2:find("1280x720") ~= nil, "son çözünürlük korunmalı")

  -- Failed -> state + exit
  nvgui._on_state(c.buf, "Failed", { error = "çöktü", code = 2 })
  assert_eq(#states, 3)
  assert_eq(#exits, 1, "Failed exit tetiklemeli")
  assert_eq(exits[1].state, "Failed")
  assert_eq(exits[1].info.code, 2)
  drain()

  -- Bilinmeyen buffer güvenli şekilde false döner
  assert_eq(nvgui._on_state(99999, "Ready", {}), false)
  check_all_envelopes()
end)

-- ---------------------------------------------------------------------------
-- 4. canvas.lua: viewport, iki split bağımsızlığı, mesaj, tuşlar, sayı öneki
-- ---------------------------------------------------------------------------
test("canvas: create_canvas, send, _on_message, iki split bağımsız viewport", function()
  reset_env()
  nvgui._attach(15, {})

  local c = nvgui.canvas({
    argv = { "my-canvas" },
    name = "demo",
    cwd = "/work",
    placement = "current",
  })

  local cc = filter_events("create_canvas")
  assert_eq(#cc, 1)
  assert_eq(cc[1].payload.buf, c.buf)
  assert_eq(cc[1].payload.argv[1], "my-canvas")
  assert_eq(cc[1].payload.cwd, "/work")

  -- send (ikili veri dahil)
  recorded = {}
  local payload = "\0\1\2hi\255"
  c:send(payload)
  local cm = filter_events("canvas_message")
  assert_eq(#cm, 1)
  assert_eq(cm[1].payload.buf, c.buf)
  assert_eq(cm[1].payload.data, payload)

  -- _on_message + hata yalıtımı
  local got = {}
  c:on("message", function()
    error("bozuk message callback")
  end):on("message", function(data)
    got[#got + 1] = data
  end)
  assert_eq(nvgui._on_message(c.buf, "hello"), true)
  assert_eq(#got, 1)
  assert_eq(got[1], "hello")
  drain()

  -- Aynı canvas iki split'te
  local w1 = vim.api.nvim_get_current_win()
  vim.cmd("vsplit")
  local w2 = vim.api.nvim_get_current_win()
  vim.api.nvim_win_set_buf(w2, c.buf)

  recorded = {}
  vim.api.nvim_set_current_win(w1)
  c:pan(10, 20)
  local v1 = c:view(w1)
  local v2 = c:view(w2)
  assert_eq(v1.scroll_x, 10)
  assert_eq(v1.scroll_y, 20)
  assert_eq(v2.scroll_x, 0)
  assert_eq(v2.scroll_y, 0)

  local vps = filter_events("viewport")
  assert_eq(#vps, 1)
  assert_eq(vps[1].payload.win, w1)
  assert_eq(vps[1].payload.scroll_x, 10)
  assert_eq(vps[1].payload.scroll_y, 20)
  assert_eq(vps[1].payload.zoom, 1)

  -- Değişmeyen değer tekrar bildirim yollamaz
  recorded = {}
  c:pan(0, 0)
  assert_eq(#filter_events("viewport"), 0, "değişmeyen viewport bildirilmemeli")

  -- İkinci split bağımsız zoom
  vim.api.nvim_set_current_win(w2)
  c:zoom(2.5)
  assert_eq(c:view(w1).zoom, 1)
  assert_eq(c:view(w2).zoom, 2.5)
  vps = filter_events("viewport")
  assert_eq(#vps, 1)
  assert_eq(vps[1].payload.win, w2)
  assert_eq(vps[1].payload.zoom, 2.5)

  -- fit & reset
  c:fit()
  assert_eq(c:view(w2).zoom, 1)
  assert_eq(c:view(w2).scroll_x, 0)
  assert_eq(c:view(w2).scroll_y, 0)

  c:pan(5, 5):zoom(0.001)
  assert_true(c:view(w2).zoom > 0, "zoom pozitif aralıkta sıkıştırılmalı")
  c:reset()
  assert_eq(c:view(w2).zoom, 1)
  assert_eq(c:view(w2).scroll_x, 0)

  -- Kapatma ve buf_wiped
  recorded = {}
  assert_true(c:close())
  wait_for(function()
    return #filter_events("buf_wiped") == 1
  end, 300, "canvas close buf_wiped göndermeli")
  assert_eq(lifecycle.get(c.buf), nil, "surface kaydı silinmeli")
  check_all_envelopes()
end)

test("canvas: autocmd içinde silinen buffer sonradan kapatılınca GUI'ye bildirilir", function()
  reset_env()
  nvgui._attach(7, { owner = false })
  local c = nvgui.canvas({ argv = { "true" }, placement = "vsplit" })
  -- Seçiciler önizleme buffer'ını autocmd içinden siler; BufWipeout iç içe tetiklenmez.
  vim.api.nvim_create_autocmd("User", {
    pattern = "NvguiSil",
    once = true,
    callback = function()
      vim.api.nvim_buf_delete(c.buf, { force = true })
      recorded = {}
      c:close()
    end,
  })
  vim.api.nvim_exec_autocmds("User", { pattern = "NvguiSil" })
  assert_eq(#filter_events("buf_wiped"), 1, "üretici GUI'de sahipsiz kalmamalı")
  assert_eq(lifecycle.get(c.buf), nil)
end)

test("canvas: autocmd içinde ya da noautocmd ile silinen buffer eşitleme olayı beklemeden bildirilir", function()
  reset_env()
  nvgui._attach(7, { owner = false })
  local win = vim.api.nvim_get_current_win()
  for _, silme in ipairs({ "autocmd", "noautocmd" }) do
    local c = nvgui.canvas({ argv = { "true" }, placement = "vsplit" })
    -- Buffer hiçbir pencerede değilken silinir; ardından BufEnter gibi bir olay gelmez.
    vim.api.nvim_win_close(c.win, true)
    vim.api.nvim_set_current_win(win)
    drain()
    recorded = {}
    if silme == "autocmd" then
      vim.api.nvim_create_autocmd("User", {
        pattern = "NvguiSil",
        once = true,
        callback = function()
          vim.api.nvim_buf_delete(c.buf, { force = true })
        end,
      })
      vim.api.nvim_exec_autocmds("User", { pattern = "NvguiSil" })
    else
      vim.cmd("noautocmd bwipeout! " .. c.buf)
    end
    wait_for(function()
      return #filter_events("buf_wiped") >= 1
    end, 300, silme .. ": üretici GUI'de sahipsiz kalmamalı")
  end
end)

test("canvas: varsayılan tuşlar, sayı önekleri, fare tekeri ve keymaps=false", function()
  reset_env()
  nvgui._attach(16, {})
  local c = nvgui.canvas({ argv = { "prod" }, placement = "current" })

  feed_keys("3l")
  assert_eq(c:view().scroll_x, 120, "3l sağa 3 adım")
  feed_keys("10h")
  assert_eq(c:view().scroll_x, -280, "10h (0 öneki bozmamalı)")
  feed_keys("2j")
  assert_eq(c:view().scroll_y, 80, "2j")
  feed_keys("k")
  assert_eq(c:view().scroll_y, 40, "k")
  feed_keys("<C-d>")
  assert_eq(c:view().scroll_y, 240, "<C-d>")
  feed_keys("<C-u>")
  assert_eq(c:view().scroll_y, 40, "<C-u>")
  feed_keys("<ScrollWheelDown>")
  assert_eq(c:view().scroll_y, 80, "fare tekeri aşağı")
  feed_keys("<ScrollWheelUp>")
  assert_eq(c:view().scroll_y, 40, "fare tekeri yukarı")

  feed_keys("2+")
  assert_true(math.abs(c:view().zoom - (1.25 ^ 2)) < 1e-9, "2+ zoom")
  feed_keys("-")
  assert_true(math.abs(c:view().zoom - 1.25) < 1e-9, "- zoom")
  feed_keys("=")
  assert_eq(c:view().zoom, 1, "= sığdır")
  assert_eq(c:view().scroll_x, 0)

  c:pan(33, 44):zoom(2)
  feed_keys("0")
  assert_eq(c:view().scroll_x, 0, "0 sıfırla")
  assert_eq(c:view().scroll_y, 0)
  assert_eq(c:view().zoom, 1)

  -- keymaps = false ile varsayılan tuşlar kurulmamalı
  nvgui.setup({ keymaps = false })
  local c2 = nvgui.canvas({ argv = { "prod2" }, placement = "split" })
  local maps = vim.api.nvim_buf_get_keymap(c2.buf, "n")
  assert_eq(#maps, 0, "keymaps=false iken canvas buffer mapping olmamalı")
end)

-- ---------------------------------------------------------------------------
-- 5. wayland.lua: spawn, focus, i/<CR>, keymaps=false
-- ---------------------------------------------------------------------------
test("wayland: spawn, placement, focus ve i/<CR> tuşları", function()
  reset_env()
  nvgui._attach(17, {})

  local w = nvgui.spawn({ argv = { "foot" }, placement = "tab", focus = false })
  local sp = filter_events("spawn_wayland")
  assert_eq(#sp, 1)
  assert_eq(sp[1].payload.buf, w.buf)
  assert_eq(sp[1].payload.argv[1], "foot")
  assert_eq(#filter_events("focus"), 0, "focus=false iken focus gitmemeli")
  assert_eq(#vim.api.nvim_list_tabpages(), 2, "tab placement yeni sekme açmalı")

  recorded = {}
  feed_keys("i")
  local fo = filter_events("focus")
  assert_eq(#fo, 1, "i focus göndermeli")
  assert_eq(fo[1].payload.buf, w.buf)

  recorded = {}
  feed_keys("<CR>")
  fo = filter_events("focus")
  assert_eq(#fo, 1, "<CR> focus göndermeli")
  assert_eq(fo[1].payload.buf, w.buf)

  recorded = {}
  local w2 = nvgui.spawn({ argv = { "zathura", "a.pdf" }, placement = "split", focus = true })
  assert_eq(#filter_events("focus"), 1, "focus=true focus göndermeli")
  assert_eq(filter_events("focus")[1].payload.buf, w2.buf)

  nvgui.setup({ keymaps = false })
  local w3 = nvgui.spawn({ argv = { "mpv" }, placement = "vsplit" })
  assert_eq(#vim.api.nvim_buf_get_keymap(w3.buf, "n"), 0, "keymaps=false iken wayland mapping olmamalı")
  check_all_envelopes()
end)

-- ---------------------------------------------------------------------------
-- 6. commands.lua: :Nvgui alt komutları, handler'lar, hata ve tamamlama
-- ---------------------------------------------------------------------------
test("commands: GUI bağlı değilken anlaşılır hata", function()
  reset_env()
  for _, cmd in ipairs({
    "Nvgui open foo.pdf",
    "Nvgui run foot",
    "Nvgui canvas prod",
    "Nvgui triangle",
  }) do
    ui_notices = {}
    vim.cmd(cmd)
    assert_true(#ui_notices >= 1, cmd .. " hata bildirmeli")
    assert_eq(ui_notices[1].level, vim.log.levels.ERROR)
    assert_true(ui_notices[1].msg:find("bağlı değil") ~= nil, "anlaşılır hata mesajı: " .. ui_notices[1].msg)
  end
  assert_eq(#lifecycle.list(), 0, "bağlı değilken surface oluşmamalı")
end)

test("ayarlar GUI'ye iletilir: attach yanıtı ve sonradan setup()", function()
  reset_env()
  local snap = nvgui._attach(77)
  assert_eq(snap.config.escape[2], "<Esc><Esc>")
  assert_eq(snap.config.click_to_focus, true)
  assert_eq(snap.config.ime, false)
  recorded = {}
  nvgui.setup({ escape = "jk", escape_timeout = 200, click_to_focus = false, ime = true })
  local seen
  for _, n in ipairs(recorded) do
    if n.kind == "config" then
      seen = n.payload
    end
  end
  assert(seen, "config bildirimi bekleniyordu")
  assert_eq(seen.escape[1], "jk")
  assert_eq(#seen.escape, 1)
  assert_eq(seen.escape_timeout, 200)
  assert_eq(seen.click_to_focus, false)
  assert_eq(seen.ime, true)
  assert_throws(function()
    nvgui.setup({ ime = "false" })
  end, "ime true veya false")
  nvgui.setup({ ime = false })
  assert_eq(recorded[#recorded].payload.ime, false)
  nvgui.setup({ ime = true })
  nvgui.setup({})
  assert_eq(recorded[#recorded].payload.ime, true, "başka ayar ime değerini sıfırlamamalı")
  assert(not pcall(nvgui.setup, { escape = {} }))
  assert(not pcall(nvgui.setup, { escape_timeout = -1 }))
end)

test("open: türü uzantıdan ve içerikten seçer", function()
  reset_env()
  nvgui.setup({ handlers = {} })
  local open = require("nvgui.open")
  local dir = vim.fn.tempname()
  vim.fn.mkdir(dir)
  local function file(name, data)
    local f = assert(io.open(dir .. "/" .. name, "wb"))
    f:write(data)
    f:close()
    return dir .. "/" .. name
  end
  assert_eq(open.kind(dir), "directory")
  assert_eq(open.kind(file("a.PNG", "x")), "image")
  assert_eq(open.kind(file("uzantisiz", "\137PNG\r\n\26\n\0")), "image")
  assert_eq(open.kind(file("belge", "%PDF-1.7\n\0")), "pdf")
  assert_eq(open.kind(file("a.mkv", "")), "video")
  assert_eq(open.kind(file("a.flac", "")), "music")
  assert_eq(open.kind(file("kod.ts", "const a = 1\n")), "text")
  assert_eq(open.kind(file("yayin.ts", "G\0\1")), "video")
  assert_eq(open.kind(file("arsiv", "ab\0c")), "binary")
  assert_eq(open.kind(file("bos", "")), "text")

  -- Metin GUI olmadan da açılır; ters tırnak kabukta çalışmaz, `%` ve `#` açılmaz.
  local odd = file("a `touch " .. "x`%#.txt", "merhaba\n")
  vim.cmd("Show " .. odd)
  assert_eq(vim.api.nvim_buf_get_name(0), odd)
  assert_eq(vim.api.nvim_buf_get_lines(0, 0, 1, false)[1], "merhaba")

  -- Resim GUI ister; bağlıyken geçerli pencerede görüntüleyici açar.
  ui_notices = {}
  vim.cmd("Show " .. dir .. "/uzantisiz")
  assert_true(ui_notices[1].msg:find("bağlı değil") ~= nil)
  nvgui._attach(21, {})
  recorded = {}
  vim.cmd("Show " .. dir .. "/uzantisiz")
  assert_eq(filter_events("create_canvas")[1].payload.argv[1]:match("[^/]+$"), "nvgui-image")
  recorded = {}
  vim.cmd("Show " .. dir .. "/belge")
  assert_eq(filter_events("create_canvas")[1].payload.argv[1]:match("[^/]+$"), "nvgui-pdf")
  ui_notices = {}
  vim.cmd("Show " .. dir .. "/yok.png")
  assert_true(ui_notices[1].msg:find("dosya yok") ~= nil)

  -- Bilinmeyen ikili dosya ve web adresi sistem uygulamasına gider.
  local opened, orig = {}, vim.ui.open
  vim.ui.open = function(t)
    opened[#opened + 1] = t
  end
  vim.cmd("Show " .. dir .. "/arsiv")
  vim.cmd("Show https://example.org/a")
  vim.ui.open = orig
  assert_eq(opened[1], dir .. "/arsiv")
  assert_eq(opened[2], "https://example.org/a")

  vim.fn.delete(dir, "rf")
end)

test("commands: open, run, canvas, triangle, typst, list, close ve tamamlama", function()
  reset_env()
  nvgui._attach(21, {})

  -- özel handler + varsayılanı kapatma
  nvgui.setup({
    handlers = {
      png = { "imv" },
      [".TXT"] = function(p)
        return { "viewer", p }
      end,
      pdf = false,
    },
  })
  recorded = {}
  vim.cmd("Nvgui open pic.png")
  assert_eq(filter_events("spawn_wayland")[1].payload.argv[1], "imv")

  recorded = {}
  vim.cmd("Nvgui open notes.txt")
  assert_eq(filter_events("spawn_wayland")[1].payload.argv[1], "viewer")

  local sp

  -- run, canvas, triangle
  recorded = {}
  vim.cmd("Nvgui run foot -e sh")
  sp = filter_events("spawn_wayland")
  assert_eq(#sp, 1)
  assert_eq(sp[1].payload.argv[1], "foot")
  assert_eq(sp[1].payload.argv[2], "-e")
  assert_eq(sp[1].payload.argv[3], "sh")

  recorded = {}
  vim.cmd("Nvgui canvas my-prod --port 9")
  local cc = filter_events("create_canvas")
  assert_eq(#cc, 1)
  assert_eq(cc[1].payload.argv[1], "my-prod")
  assert_eq(cc[1].payload.argv[2], "--port")
  assert_eq(cc[1].payload.argv[3], "9")

  recorded = {}
  vim.cmd("Nvgui triangle")
  cc = filter_events("create_canvas")
  assert_eq(#cc, 1)
  assert_eq(cc[1].payload.argv[1], "nvgui-canvas-triangle")
  local tri_buf = cc[1].payload.buf

  -- tamamlama
  local sub_all = commands.complete("", "Nvgui ", 6)
  for _, sub in ipairs({ "open", "run", "canvas", "list", "close" }) do
    assert(vim.tbl_contains(sub_all, sub), sub)
  end
  assert_eq(commands.complete("col", "Nvgui col", 9)[1], "color")
  assert_eq(commands.complete("di", "Nvgui di", 8)[1], "diff")
  local sub_tr = commands.complete("tr", "Nvgui tr", 8)
  assert_eq(#sub_tr, 1)
  assert_eq(sub_tr[1], "triangle")
  local close_comp = commands.complete(tostring(tri_buf), "Nvgui close " .. tri_buf, #"Nvgui close " + #tostring(tri_buf))
  assert_eq(close_comp[1], tostring(tri_buf))

  -- list
  ui_notices = {}
  vim.cmd("Nvgui list")
  assert_true(#ui_notices >= 1)
  assert_true(ui_notices[1].msg:find("nvgui%-canvas%-triangle") ~= nil)

  -- close <buf> ve close (geçerli)
  vim.cmd("Nvgui close " .. tri_buf)
  wait_for(function()
    return not vim.api.nvim_buf_is_valid(tri_buf)
  end, 300)

  local cur_buf = vim.api.nvim_get_current_buf()
  assert_true(lifecycle.get(cur_buf) ~= nil)
  vim.cmd("Nvgui close")
  wait_for(function()
    return not vim.api.nvim_buf_is_valid(cur_buf)
  end, 300)

  check_all_envelopes()
end)

-- ---------------------------------------------------------------------------
-- Çalıştırıcı
-- ---------------------------------------------------------------------------
for _, t in ipairs(tests) do
  local ok, err = pcall(t.fn)
  if ok then
    passed = passed + 1
    print("PASS: " .. t.name)
  else
    failed = failed + 1
    print("FAIL: " .. t.name .. "\n  " .. tostring(err))
  end
end

vim.rpcnotify = orig_rpcnotify
vim.notify = orig_notify

print(string.format("Sonuç: %d geçti, %d başarısız", passed, failed))
if failed > 0 then
  vim.cmd("cquit 1")
end
