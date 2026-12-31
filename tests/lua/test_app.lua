-- nvgui uygulama kiti (`lua/nvgui/app`) kapsamlı testleri.
local api = vim.api
local app_kit = require("nvgui.app")
local input = require("nvgui.app.input")
local layout = require("nvgui.app.layout")
local screen = require("nvgui.app.screen")

local passed = 0
local failed = 0
local tests = {}

local function test(name, fn)
  tests[#tests + 1] = { name = name, fn = fn }
end

local function eq(actual, expected, msg)
  if not vim.deep_equal(actual, expected) then
    error(
      string.format("%s: beklenen=%s, gelen=%s", msg or "eşitlik hatası", vim.inspect(expected), vim.inspect(actual)),
      2
    )
  end
end

local function ok(cond, msg)
  if not cond then
    error(msg or "koşul sağlanmadı", 2)
  end
end

local function codepoints(s)
  return vim.fn.str2list(s)
end

local function ph_cps(id, row, col)
  return { 0x10EEEE, 0x0300 + id, 0x0300 + row, 0x0300 + math.floor(col / 112), 0x0300 + (col % 112) }
end

local function split_line_cells(line)
  return vim.fn.split(line, "\\zs")
end

local function term_lines(buf)
  return api.nvim_buf_get_lines(buf, 0, -1, false)
end

local function wait_term(ms)
  vim.wait(ms or 40, function()
    return false
  end)
end

local function reset_editor(w, h)
  vim.cmd("silent! tabonly!")
  vim.cmd("silent! only!")
  local fresh = api.nvim_create_buf(true, true)
  api.nvim_win_set_buf(0, fresh)
  if w then
    vim.o.columns = math.max(w, 12)
  end
  if h then
    vim.o.lines = math.max(h + 2, 6)
  end
  if w then
    api.nvim_win_set_width(0, w)
  end
  if h then
    api.nvim_win_set_height(0, h)
  end
  -- Eski test buffer'larını temizle.
  for _, b in ipairs(api.nvim_list_bufs()) do
    if b ~= fresh and api.nvim_buf_is_valid(b) then
      pcall(api.nvim_buf_delete, b, { force = true })
    end
  end
  return fresh
end

local function listed_buf_count()
  local n = 0
  for _, b in ipairs(api.nvim_list_bufs()) do
    if api.nvim_buf_is_valid(b) and vim.bo[b].buflisted then
      n = n + 1
    end
  end
  return n
end

local function make_source_buf()
  local b = api.nvim_create_buf(false, true)
  vim.bo[b].buflisted = false
  return b
end

local function with_fake_sync(fn)
  local sync = require("nvgui.sync")
  local orig_notify = sync.notify
  local orig_rpc = vim.rpcnotify
  local orig_send = api.nvim_chan_send
  local events = {}
  local chan_sends = {}
  local notifies = {}

  vim.rpcnotify = function(chan, method, kind, payload)
    if method == "nvgui" then
      events[#events + 1] = { op = "notify", chan = chan, kind = kind, payload = vim.deepcopy(payload) }
      notifies[#notifies + 1] = { kind = kind, payload = vim.deepcopy(payload) }
    end
    return 1
  end
  sync.notify = function(kind, payload)
    if not sync.is_attached() then
      return false
    end
    events[#events + 1] = { op = "notify", kind = kind, payload = vim.deepcopy(payload) }
    notifies[#notifies + 1] = { kind = kind, payload = vim.deepcopy(payload) }
    return true
  end
  api.nvim_chan_send = function(chan, data)
    events[#events + 1] = { op = "chan_send", chan = chan, data = data }
    chan_sends[#chan_sends + 1] = data
    return orig_send(chan, data)
  end

  local good, err = pcall(fn, {
    sync = sync,
    events = events,
    notifies = notifies,
    chan_sends = chan_sends,
    clear_logs = function()
      for k in pairs(events) do events[k] = nil end
      for k in pairs(notifies) do notifies[k] = nil end
      for k in pairs(chan_sends) do chan_sends[k] = nil end
    end,
  })

  sync._detach()
  sync.notify = orig_notify
  vim.rpcnotify = orig_rpc
  api.nvim_chan_send = orig_send

  if not good then
    error(err, 0)
  end
end

-- 1. Yükleme izolasyonu: nvgui bağlı değilken ve öteki modüller setup edilmeden.
test("düz TUI'da bağımsız yüklenir ve image modülünü zorlamaz", function()
  local root = vim.fn.getcwd()
  local probe = vim.fn.system({
    "nvim", "--clean", "-n", "--headless", "--noplugin", "-u", "NONE",
    "--cmd", "set rtp+=" .. root,
    "-l", "/dev/stdin",
  }, [[
    local app_kit = require("nvgui.app")
    assert(package.loaded["nvgui.image"] == nil, "nvgui.image yüklenmemeli")
    assert(package.loaded["nvgui.ffvideo"] == nil, "nvgui.ffvideo yüklenmemeli")
    assert(package.loaded["nvgui"] == nil, "nvgui yüklenmemeli")
    local app = app_kit.new({ title = "tui", placement = "current", enter = false })
    app:surface({ alt = "YOK", row = 0, col = 0, rows = 3, cols = 10 })
    app:commit()
    assert(package.loaded["nvgui.image"] == nil, "alt durumunda nvgui.image yüklenmemeli")
    app:close()
    print("ISOLATED_OK")
  ]])
  eq(vim.v.shell_error, 0, "izole yükleme başarısız: " .. probe)
  ok(probe:find("ISOLATED_OK", 1, true) ~= nil, probe)

  reset_editor(30, 8)
  local before_bufs = listed_buf_count()
  local before_wins = #api.nvim_list_wins()
  local app = app_kit.new({ title = "tui", placement = "current", enter = false })
  local w1 = app:window({ row = 0, col = 0, rows = 6, cols = 20, border = "single", title = "A" })
  w1:window({ row = 0, col = 0, rows = 3, cols = 10 })
  local s = w1:surface({ alt = "YOK", row = 1, col = 0, rows = 3, cols = 18 })
  app:commit()
  wait_term()
  eq(listed_buf_count(), before_bufs + 1, "listelenen buffer sayısı en çok 1 artmalı")
  eq(#api.nvim_list_wins(), before_wins, "iç pencereler nvim pencere sayısını artırmamalı")
  eq(vim.bo[app.buf].scrollback, 1, "scrollback 1 olmalı")
  local lines = term_lines(app.buf)
  ok(table.concat(lines, "\n"):find("YOK", 1, true) ~= nil, "alt metni görünmeli")
  s:remove()
  app:close()
  ok(app:closed())
end)

-- 2. z ve örtme (yüzey < metin < yüzey) ve menü boşlukları.
test("z sırası (yüzey < metin < yüzey) ve opak menü boşlukları", function()
  reset_editor(12, 4)
  with_fake_sync(function(ctx)
    ctx.sync._attach(42, {})
    local src1 = make_source_buf()
    local src2 = make_source_buf()
    local app = app_kit.new({ enter = false })
    ctx.clear_logs()

    local s1 = app:surface({ source = src1, row = 0, col = 0, rows = 4, cols = 12, z = 0 })
    local menu = app:window({ row = 1, col = 2, rows = 2, cols = 6, z = 5 })
    menu:put(0, 0, "A  B")
    local s2 = app:surface({ source = src2, row = 1, col = 4, rows = 1, cols = 2, z = 10 })

    app:commit()
    wait_term()

    local lines = term_lines(app.buf)
    local row1 = split_line_cells(lines[2])
    -- col 0..1: s1 (id 1)
    eq(codepoints(row1[1]), ph_cps(s1.id, 1, 0), "s1 sol")
    eq(codepoints(row1[2]), ph_cps(s1.id, 1, 1), "s1 sol 2")
    -- col 2: 'A' (menu)
    eq(row1[3], "A", "menü A")
    -- col 3: ' ' (menünün opak boşluğu, s1'i örter!)
    eq(row1[4], " ", "menü opak boşluğu")
    -- col 4..5: s2 (id 2, menu'nun üstünde)
    eq(codepoints(row1[5]), ph_cps(s2.id, 0, 0), "s2 üstte 0")
    eq(codepoints(row1[6]), ph_cps(s2.id, 0, 1), "s2 üstte 1")
    -- col 6..7: '  ' (menünün kalan opak boşlukları)
    eq(row1[7], " ", "menü boşluk 6")
    eq(row1[8], " ", "menü boşluk 7")
    -- col 8: s1 geri görünür
    eq(codepoints(row1[9]), ph_cps(s1.id, 1, 8), "s1 sağ")

    -- Alt satırda menü boşluğu s1'i tamamen örtmeli
    local row2 = split_line_cells(lines[3])
    eq(codepoints(row2[2]), ph_cps(s1.id, 2, 1), "s1 satır 2 sol")
    for c = 3, 8 do
      eq(row2[c], " ", "menü alt boşluk col=" .. c)
    end
    eq(codepoints(row2[9]), ph_cps(s1.id, 2, 8), "s1 satır 2 sağ")

    -- Fare hit-test yüzeye değil altındaki pencereye (menu / root) gitmeli
    local mouse_ev
    app:on("mouse", function(ev) mouse_ev = ev end)
    app._decoder:feed("\27[<0;5;2M") -- 1-based col=5, row=2 -> 0-based col=4, row=1 (s2 üzerinde, ama ebeveyni root!)
    eq(mouse_ev.win, app:root(), "yüzeydeki fare olayı ebeveyn pencereye gitmeli")
    eq(mouse_ev.local_row, 1)
    eq(mouse_ev.local_col, 4)

    -- Menü içi tıklama (col=3, row=2 -> 0-based col=2, row=1)
    app._decoder:feed("\27[<0;3;2M")
    eq(mouse_ev.win, menu, "menü tıklaması menu'yu vermeli")
    eq(mouse_ev.local_row, 0)
    eq(mouse_ev.local_col, 0)

    app:close()
    api.nvim_buf_delete(src1, { force = true })
    api.nvim_buf_delete(src2, { force = true })
  end)
end)

-- 3. İç içe kırpma + negatif konum + tam yer tutucu kod noktaları (col >= 112).
test("iç içe kırpma, negatif konum ve col div/mod 112 kod noktaları", function()
  reset_editor(12, 5)
  with_fake_sync(function(ctx)
    ctx.sync._attach(42, {})
    local src = make_source_buf()
    local app = app_kit.new({ enter = false })
    local parent = app:window({ row = 1, col = 2, rows = 4, cols = 8, border = "single" })
    -- İç boyut: 2 satır x 6 sütun, ekran origin (2, 3)
    eq({ parent:size() }, { 2, 6 })
    eq(parent.lines, 2)
    eq(parent.columns, 6)

    -- Negatif konumlu çocuk pencere: (row=-1, col=-1, rows=3, cols=4) -> görünür alan (2..3, 3..5)
    local child = parent:window({ row = -1, col = -1, rows = 3, cols = 4, z = 1 })
    child:put(1, 1, "XYZW") -- satır 0, sütun 0'a düşer
    child:put(2, 0, "12345") -- satır 1'e düşer, 4. ve 5. karakterler kırpılır

    -- Yüzey col = -113, rows = 1, cols = 120 -> ebeveynin iç (row=0, col=3..5) hücrelerinde
    -- yüzey yerel sütunu 116, 117, 118 olmalı (div 112 = 1, mod 112 = 4, 5, 6)!
    local surf = parent:surface({ source = src, row = 0, col = -113, rows = 1, cols = 120, z = 0 })

    app:commit()
    wait_term()
    local lines = term_lines(app.buf)
    local r2 = split_line_cells(lines[3]) -- ekran satır 2 (ebeveyn iç satır 0)
    -- col 2: sol kenarlık '│'
    eq(r2[3], "│")
    -- col 3..5: child satır 1 -> 'XYZW' (col 0..2 görünür, 'W' kırpılır!)
    eq(r2[4], "X")
    eq(r2[5], "Y")
    eq(r2[6], "Z")
    -- col 6..8: surf (ebeveyn iç col 3..5 -> yerel col 116, 117, 118)
    eq(codepoints(r2[7]), ph_cps(surf.id, 0, 116), "col=116 kod noktaları")
    eq(codepoints(r2[8]), ph_cps(surf.id, 0, 117), "col=117 kod noktaları")
    eq(codepoints(r2[9]), ph_cps(surf.id, 0, 118), "col=118 kod noktaları")
    -- col 9: sağ kenarlık '│'
    eq(r2[10], "│")

    -- Child alt satır: col=-1 nedeniyle '1' kırpılır, '234' görünür ('5' sağdan kırpılır)
    local r3 = split_line_cells(lines[4])
    eq(r3[4], "2")
    eq(r3[5], "3")
    eq(r3[6], "4")

    -- Birim doğrulama: doğrudan placeholder(id=7, row=9, col=227) -> 227 = 2*112 + 3
    eq(codepoints(screen.placeholder(7, 9, 227)), { 0x10EEEE, 0x0307, 0x0309, 0x0302, 0x0303 })
    eq(screen.placeholder(0, 0, 0), nil)
    eq(screen.placeholder(112, 0, 0), nil)
    eq(screen.placeholder(1, 112, 0), nil)

    app:close()
    api.nvim_buf_delete(src, { force = true })
  end)
end)

-- 4. Geniş karakter kenarı + birleşen karakter + denetim/U+10EEEE zararsızlaştırma.
test("geniş karakter yarım örtme, birleşen karakter ve ESC/U+10EEEE zararsızlaştırma", function()
  reset_editor(12, 5)
  local app = app_kit.new({ enter = false })
  local bg = app:window({ row = 0, col = 0, rows = 5, cols = 12, z = 0 })
  bg:put(0, 0, "a中b")       -- a(0) 中(1..2) b(3)
  bg:put(1, 0, "e\204\129Z") -- e+U+0301(0) Z(1)
  bg:put(2, 0, "x\27[31my")  -- ESC zararsızlaştırılmalı
  bg:put(3, 0, vim.fn.nr2char(0x10EEEE) .. vim.fn.nr2char(0x0301) .. "K")
  bg:put(4, 0, "01234567890中") -- son sütunda geniş karakter -> boşluk olmalı

  -- Üst pencere '中' karakterinin yalnız SAĞ yarısını (col=2) örter -> sol yarısı (col=1) boşluk olmalı!
  local cover_right = app:window({ row = 0, col = 2, rows = 1, cols = 1, z = 2 })
  cover_right:put(0, 0, "!")

  -- Birleşen karakteri tamamen üstteki pencereyle değiştirirken taban karakterle gitmeli
  bg:put(1, 4, "c中d") -- c(4) 中(5..6) d(7)
  local cover_left = app:window({ row = 1, col = 5, rows = 1, cols = 1, z = 2 })
  cover_left:put(0, 0, "#") -- '中' sol yarısı örtüldü -> sağ yarısı (col=6) boşluk olmalı!

  app:commit()
  wait_term()

  local lines = term_lines(app.buf)
  local r0 = split_line_cells(lines[1])
  eq(r0[1], "a")
  eq(r0[2], " ", "sağ yarısı örtülen geniş karakter boşluk olmalı")
  eq(r0[3], "!")
  eq(r0[4], "b")

  local r1 = split_line_cells(lines[2])
  eq(codepoints(r1[1]), { 101, 0x0301 }, "birleşen karakter taban karakterle gitmeli")
  eq(r1[2], "Z")
  eq(r1[5], "c")
  eq(r1[6], "#")
  eq(r1[7], " ", "sol yarısı örtülen geniş karakter boşluk olmalı")
  eq(r1[8], "d")

  ok(not lines[3]:find("\27", 1, true), "ESC zararsızlaştırılmalı")
  ok(lines[3]:find("[31my", 1, true) ~= nil, "metin kısmı kalmalı")
  eq(codepoints(split_line_cells(lines[4])[1])[1], 0xFFFD, "ham U+10EEEE engellenmeli")
  eq(vim.fn.strdisplaywidth(lines[5]), 12, "son sütundaki geniş karakter satırı taşırmamalı")
  eq(split_line_cells(lines[5])[12], " ", "son sütuna sığmayan geniş karakter boşluk olmalı")

  app:close()
end)

-- 5. Layout yuvarlama, min/max, percent, gap, win alanı, center, inset.
test("layout rows/cols/center/inset yuvarlama, min ve max", function()
  local area = { row = 2, col = 3, rows = 10, cols = 20 }
  local a, b, c = layout.rows(area, { { flex = 1 }, { flex = 1 }, { flex = 1 } })
  eq({ a.rows, b.rows, c.rows }, { 4, 3, 3 }, "flex 1/1/1 toplam 10")
  eq({ a.row, b.row, c.row }, { 2, 6, 9 })

  local p1, p2 = layout.cols({ row = 0, col = 0, rows = 5, cols = 11 }, {
    { percent = 50 },
    { percent = 50 },
  })
  eq({ p1.cols, p2.cols }, { 6, 5 }, "percent 50/50 toplam 11")

  local g1, g2, g3 = layout.cols({ row = 0, col = 0, rows = 5, cols = 12 }, {
    { size = 2 },
    { flex = 1, max = 3 },
    { flex = 1 },
  }, { gap = 1 })
  eq({ g1.cols, g2.cols, g3.cols }, { 2, 3, 5 }, "gap=1 + max=3")
  eq({ g1.col, g2.col, g3.col }, { 0, 3, 7 })

  local m1, m2 = layout.rows({ row = 0, col = 0, rows = 10, cols = 10 }, {
    { flex = 1, min = 7 },
    { flex = 1 },
  })
  eq({ m1.rows, m2.rows }, { 7, 3 }, "min=7")

  local x1, x2 = layout.rows({ row = 0, col = 0, rows = 10, cols = 10 }, {
    { flex = 1, min = 7 },
    { flex = 1, max = 2 },
  })
  eq({ x1.rows, x2.rows }, { 8, 2 }, "min ve max aynı anda")

  -- Window verilirse (0,0)'dan kendi iç boyutu kullanılır.
  reset_editor(20, 10)
  local app = app_kit.new({ enter = false })
  local win = app:window({ row = 1, col = 2, rows = 8, cols = 14, border = "rounded" })
  -- Alan yetmezse taşmaz: önce esnek pay, sonra alt sınırlar sondan kısılır.
  local t1, t2, t3 = layout.cols({ row = 0, col = 0, rows = 5, cols = 20 }, { { size = 15 }, { percent = 50, min = 3 }, { flex = 1 } })
  eq({ t1.cols, t2.cols, t3.cols }, { 15, 5, 0 })
  local d1, d2 = layout.cols({ row = 0, col = 0, rows = 5, cols = 6 }, { { size = 5, min = 5 }, { size = 5, min = 5 } })
  eq({ d1.cols, d2.cols }, { 5, 1 })
  local lr1, lr2 = layout.rows(win, { { size = 2 }, { flex = 1 } })
  eq(lr1, { row = 0, col = 0, rows = 2, cols = 12 })
  eq(lr2, { row = 2, col = 0, rows = 4, cols = 12 })
  eq(layout.center(win, 2, 4), { row = 2, col = 4, rows = 2, cols = 4 })
  eq(layout.inset(lr2, 1, 2, 1, 3), { row = 3, col = 3, rows = 2, cols = 7 })
  app:close()
end)

-- 6. embed bildirim sırası, tek nvim_chan_send, ?2026h/l ve OSC/APC yok.
test("embed bildirimi işaretten ÖNCE gönderilir ve çıktı tek CSI ?2026h/l paketindedir", function()
  reset_editor(12, 4)
  with_fake_sync(function(ctx)
    ctx.sync._attach(42, {})
    local src = make_source_buf()
    local app = app_kit.new({ enter = false })
    ctx.clear_logs()

    local s = app:surface({ source = src, row = 0, col = 0, rows = 2, cols = 4 })
    app:commit()

    eq(#ctx.events, 2, "embed ve tek chan_send olmalı")
    eq(ctx.events[1].op, "notify")
    eq(ctx.events[1].kind, "embed")
    eq(ctx.events[1].payload, { app = app.buf, id = s.id, source = src, rows = 2, cols = 4 })
    eq(ctx.events[2].op, "chan_send")
    local pkt = ctx.events[2].data
    ok(vim.startswith(pkt, "\27[?2026h"), "CSI ?2026h ile başlamalı")
    ok(vim.endswith(pkt, "\27[?2026l"), "CSI ?2026l ile bitmeli")
    ok(not pkt:find("\27]", 1, true), "OSC olmamalı")
    ok(not pkt:find("\27_", 1, true), "APC olmamalı")
    ok(pkt:find(screen.placeholder(s.id, 0, 0), 1, true) ~= nil, "işaret pakette olmalı")

    -- Aynı kareyi tekrar commit -> çıktı yok
    ctx.clear_logs()
    app:commit()
    eq(#ctx.chan_sends, 0, "değişiklik yoksa chan_send çağrılmamalı")

    -- Gizleme -> embed_remove işaretten önce
    ctx.clear_logs()
    s:hide()
    app:commit()
    eq(ctx.events[1].op, "notify")
    eq(ctx.events[1].kind, "embed_remove")
    eq(ctx.events[1].payload, { app = app.buf, id = s.id })
    eq(ctx.events[2].op, "chan_send")

    -- Geri göster + boyut değiştir -> embed güncellenir
    ctx.clear_logs()
    s:show()
    s:resize(3, 5)
    app:commit()
    eq(ctx.events[1].kind, "embed")
    eq(ctx.events[1].payload.rows, 3)
    eq(ctx.events[1].payload.cols, 5)

    -- Kapanışta embed_remove gönderilmeli
    ctx.clear_logs()
    app:close()
    eq(ctx.notifies[1].kind, "embed_remove")
    eq(ctx.notifies[1].payload.id, s.id)
    api.nvim_buf_delete(src, { force = true })
  end)
end)

-- 7. Parçalı girdi (UTF-8, CSI, CSI-u, SGR fare, bracketed paste, ESC zaman aşımı).
test("parçalı girdi çözücüsü UTF-8, CSI, CSI-u, SGR fare, paste ve ESC zaman aşımını doğru çözer", function()
  local got = {}
  local dec = input.new({
    esc_timeout_ms = 25,
    emit = function(ev, payload)
      got[#got + 1] = { ev = ev, payload = payload }
    end,
  })

  -- Bölünmüş UTF-8: 'ş' (0xC5 0x9F) ve '中' (0xE4 0xB8 0xAD)
  dec:feed("\197")
  eq(#got, 0)
  dec:feed("\159\228")
  eq(#got, 1)
  eq(got[1], { ev = "key", payload = { key = "ş", text = "ş" } })
  dec:feed("\184\173")
  eq(got[2], { ev = "key", payload = { key = "中", text = "中" } })

  -- Bölünmüş CSI ve CSI-u
  dec:feed("\27[1;")
  dec:feed("5A")
  eq(got[3], { ev = "key", payload = { key = "<C-Up>" } })
  dec:feed("\27[110")
  dec:feed(";5u")
  eq(got[4], { ev = "key", payload = { key = "<C-n>" } })
  dec:feed("\27[351;1u")
  eq(got[5], { ev = "key", payload = { key = "ş", text = "ş" } })

  -- Bölünmüş SGR fare (press, release, drag, wheel)
  dec:feed("\27[<0;")
  dec:feed("5;3M")
  eq(got[6], { ev = "mouse", payload = { kind = "press", button = "left", row = 2, col = 4 } })
  dec:feed("\27[<0;5;3m")
  eq(got[7], { ev = "mouse", payload = { kind = "release", button = "left", row = 2, col = 4 } })
  dec:feed("\27[<32;6;3M")
  eq(got[8], { ev = "mouse", payload = { kind = "drag", button = "left", row = 2, col = 5 } })
  dec:feed("\27[<65;6;3M")
  eq(got[9], { ev = "mouse", payload = { kind = "wheel", button = "down", row = 2, col = 5, dy = 1 } })

  -- Bölünmüş bracketed paste (bitiş işareti ortadan bölünmüş)
  dec:feed("\27[20")
  dec:feed("0~merhaba ")
  dec:feed("dünya\27[20")
  eq(#got, 9, "paste bitişi gelmeden olay çıkmamalı")
  dec:feed("1~")
  eq(got[10], { ev = "paste", payload = { text = "merhaba dünya" } })

  -- Tek ESC zaman aşımı
  dec:feed("\27")
  eq(#got, 10)
  vim.wait(120, function()
    return #got >= 11
  end)
  eq(got[11], { ev = "key", payload = { key = "<Esc>" } })

  -- Normalize ve Tab/Space/Ctrl
  eq(input.normalize_key("<space>"), "<Space>")
  eq(input.normalize_key("<tab>"), "<Tab>")
  eq(input.normalize_key("<c-n>"), "<C-n>")
  eq(input.normalize_key("ş"), "ş")

  dec:close()
end)

-- 8. Gerçek terminalde <Space> bind + <C-\><C-n> sonrası leader.
test("gerçek terminalde <Space> bind ve <C-\\><C-n> sonrası leader çalışır", function()
  reset_editor(40, 12)
  local root = vim.fn.getcwd()
  local out_path = os.tmpname()
  local script = string.format([[
    vim.g.mapleader = " "
    local leader_hits = 0
    vim.keymap.set("n", "<leader>x", function() leader_hits = leader_hits + 1 end)
    local app_kit = require("nvgui.app")
    local app = app_kit.new({ title = "term-test", placement = "current", enter = true })
    local space_hits = 0
    local modes = {}
    app:on("mode", function(ev) modes[#modes + 1] = ev.mode end)
    app:bind("<Space>", function() space_hits = space_hits + 1 end)
    local tab_keys = {}
    app:on("key", function(ev) tab_keys[#tab_keys + 1] = ev.key end)
    vim.defer_fn(function()
      vim.api.nvim_feedkeys(vim.api.nvim_replace_termcodes(" \t<C-\\><C-n> x", true, false, true), "m", false)
      vim.defer_fn(function()
        vim.fn.writefile({ vim.json.encode({
          space_hits = space_hits,
          leader_hits = leader_hits,
          tab_keys = tab_keys,
          modes = modes,
          mode = vim.api.nvim_get_mode().mode,
        }) }, %q)
        app:close()
        vim.cmd("qa!")
      end, 150)
    end, 120)
  ]], out_path)

  local term_buf = api.nvim_create_buf(false, true)
  api.nvim_win_set_buf(0, term_buf)
  local done = false
  local exit_code = -1
  vim.fn.jobstart({
    "nvim", "--clean", "-n", "-u", "NONE",
    "--cmd", "set rtp+=" .. root,
    "-c", "lua " .. script:gsub("\n", " "),
  }, {
    term = true,
    on_exit = function(_, code)
      exit_code = code
      done = true
    end,
  })
  local ok_wait = vim.wait(10000, function() return done end)
  local raw = vim.fn.filereadable(out_path) == 1 and table.concat(vim.fn.readfile(out_path), "\n") or ""
  pcall(vim.fn.delete, out_path)
  if api.nvim_buf_is_valid(term_buf) then
    pcall(api.nvim_buf_delete, term_buf, { force = true })
  end
  ok(ok_wait, "alt nvim zaman aşımına uğradı")
  eq(exit_code, 0, "alt nvim çıkış kodu: " .. raw)
  local res = vim.json.decode(raw)
  eq(res.space_hits, 1, "<Space> bind tetiklenmeli")
  eq(res.leader_hits, 1, "<C-\\><C-n> sonrası leader çalışmalı")
  eq(res.tab_keys, { "<Tab>" }, "Tab kitaplıkça yutulmamalı, key olayı olarak gelmeli")
  eq(res.modes, { "app", "normal" }, "mode olayları")
end)

-- 9. Boyut değişimi, pencere seçenekleri geri yükleme ve kapanış/bufwipe temizliği.
test("boyut değişimi, yerel pencere seçenekleri, close idempotency ve bufwipe temizliği", function()
  local other = reset_editor(30, 10)
  local win = api.nvim_get_current_win()
  vim.wo[win].number = true
  vim.wo[win].relativenumber = true
  vim.wo[win].signcolumn = "yes"
  vim.wo[win].foldcolumn = "2"
  vim.wo[win].cursorline = true
  vim.wo[win].list = true
  vim.wo[win].wrap = true
  vim.wo[win].spell = true

  local app = app_kit.new({ enter = false })
  eq(vim.wo[win].number, false)
  eq(vim.wo[win].relativenumber, false)
  eq(vim.wo[win].signcolumn, "no")
  eq(vim.wo[win].foldcolumn, "0")
  eq(vim.wo[win].cursorline, false)
  eq(vim.wo[win].list, false)
  eq(vim.wo[win].wrap, false)
  eq(vim.wo[win].spell, false)

  local resized = {}
  app:on("resize", function(ev) resized[#resized + 1] = ev end)
  vim.cmd("vsplit | enew")
  api.nvim_set_current_win(win)
  api.nvim_win_set_width(win, 20)
  api.nvim_win_set_height(win, 6)
  api.nvim_exec_autocmds("WinResized", {})
  wait_term()
  eq({ app:size() }, { 6, 20 })
  eq(resized[#resized], { rows = 6, cols = 20 })

  -- Başka buffer'a geçince eski pencere seçenekleri geri gelmeli.
  api.nvim_win_set_buf(win, other)
  eq(vim.wo[win].number, true)
  eq(vim.wo[win].relativenumber, true)
  eq(vim.wo[win].signcolumn, "yes")
  eq(vim.wo[win].foldcolumn, "2")
  eq(vim.wo[win].cursorline, true)
  eq(vim.wo[win].list, true)
  eq(vim.wo[win].wrap, true)
  eq(vim.wo[win].spell, true)

  -- close idempotent olmalı
  local close_count = 0
  app:on("close", function() close_count = close_count + 1 end)
  app:close()
  app:close()
  eq(close_count, 1)
  ok(app:closed())

  -- bufwipe aynı temizliği yapmalı
  local app2 = app_kit.new({ enter = false })
  local wiped_closes = 0
  app2:on("close", function() wiped_closes = wiped_closes + 1 end)
  api.nvim_buf_delete(app2.buf, { force = true })
  eq(wiped_closes, 1)
  ok(app2:closed())
end)

-- 10. Callback hatası uygulamayı çökertmez + image/video gizli kaynak ve attach/detach.
test("callback hatası yakalanır; invalidate birleşir; image/video gizli kaynak yaşam döngüsü", function()
  reset_editor(24, 6)
  local errs = {}
  local render_calls = 0
  local app = app_kit.new({
    enter = false,
    on_error = function(msg) errs[#errs + 1] = msg end,
  })
  local w = app:window({ row = 0, col = 0, rows = 4, cols = 20 })
  app:render(function()
    render_calls = render_calls + 1
    w:put(0, 0, "ok")
    if render_calls == 1 then
      error("render patladı")
    end
  end)
  app:invalidate()
  app:invalidate()
  wait_term(50)
  eq(render_calls, 1, "invalidate tek döngüde birleşmeli")
  ok(#errs == 1 and errs[1]:find("render patladı", 1, true) ~= nil)
  eq(term_lines(app.buf)[1]:sub(1, 2), "ok", "hata sonrası çizim sürmeli")

  app:bind("x", function() error("bind patladı") end)
  app._decoder:feed("x")
  ok(#errs == 2 and errs[2]:find("bind patladı", 1, true) ~= nil)
  app:close()

  -- Gizli image ve video kaynakları + detach/attach/UIEnter/UILeave
  with_fake_sync(function(ctx)
    local tmp_img = os.tmpname() .. ".png"
    local f = assert(io.open(tmp_img, "wb"))
    f:write("\137PNG\r\n\26\n")
    f:close()

    ctx.sync._attach(42, {})
    local a = app_kit.new({ enter = false })
    local before_listed = listed_buf_count()
    local img_s = a:surface({ image = tmp_img, cmd = "/bin/true", row = 0, col = 0, rows = 2, cols = 6, alt = "RESIM" })
    local vid_s = a:surface({ video = tmp_img, cmd = "/bin/true", row = 2, col = 0, rows = 2, cols = 6, alt = "VIDEO", paused = true })
    a:commit()
    wait_term()

    eq(listed_buf_count(), before_listed, "gizli image/video buffer'ları listelenmemeli")
    local img_buf = img_s:_source_buf()
    local vid_buf = vid_s:_source_buf()
    ok(img_buf ~= nil and not vim.bo[img_buf].buflisted)
    ok(vid_buf ~= nil and not vim.bo[vid_buf].buflisted)
    eq(codepoints(split_line_cells(term_lines(a.buf)[1])[1]), ph_cps(img_s.id, 0, 0))
    eq(codepoints(split_line_cells(term_lines(a.buf)[3])[1]), ph_cps(vid_s.id, 0, 0))

    -- set_image yeni kaynak açar: eski resim yeni içeriğin yanında bir an bile kalmaz
    img_s:set_image(tmp_img)
    ok(not api.nvim_buf_is_valid(img_buf))
    img_buf = img_s:_source_buf()
    ok(img_buf ~= nil and api.nvim_buf_is_valid(img_buf))

    -- play/pause JSON iletisi üretir (ready sonrası kuyruk boşalır)
    ctx.clear_logs()
    require("nvgui.canvas")._on_message(vid_buf, vim.json.encode({
      v = 1, id = 0, seq = 0, kind = "ready", value = 1234,
    }))
    vid_s:play()
    vid_s:pause()
    local vid_cmds = {}
    for _, n in ipairs(ctx.notifies) do
      if n.kind == "canvas_message" and n.payload.buf == vid_buf then
        vid_cmds[#vid_cmds + 1] = vim.json.decode(n.payload.data).cmd
      end
    end
    ok(#vid_cmds >= 3, "open + pause=false + pause=true bekleniyor")
    eq(vid_cmds[1].open.pause, true, "ilk açılış paused=true olmalı")
    eq(vid_cmds[#vid_cmds - 1], { pause = false })
    eq(vid_cmds[#vid_cmds], { pause = true })

    -- Detach -> alt metni çizilmeli, sahip olunan gizli buffer'lar kapanmalı
    ctx.sync._detach(42)
    a:commit()
    wait_term()
    ok(table.concat(term_lines(a.buf), "\n"):find("RESIM", 1, true) ~= nil)
    ok(not api.nvim_buf_is_valid(img_buf))
    ok(not api.nvim_buf_is_valid(vid_buf))

    -- Yeniden bağlanma -> kaynaklar tekrar açılır, embed yeniden gönderilir
    ctx.clear_logs()
    ctx.sync._attach(99, {})
    a:commit()
    wait_term()
    local img_buf2 = img_s:_source_buf()
    ok(img_buf2 ~= nil and api.nvim_buf_is_valid(img_buf2))
    eq(codepoints(split_line_cells(term_lines(a.buf)[1])[1]), ph_cps(img_s.id, 0, 0))

    -- TTY takeover simülasyonu (UIEnter -> alt, UILeave -> embed ve işaretler geri gelir)
    ctx.clear_logs()
    a:_on_sync_event("ui_enter", 1)
    a:commit()
    wait_term()
    ok(table.concat(term_lines(a.buf), "\n"):find("RESIM", 1, true) ~= nil)
    ctx.clear_logs()
    a:_on_sync_event("ui_leave", 1)
    a:commit()
    wait_term()
    local saw_embed = false
    for _, n in ipairs(ctx.notifies) do
      if n.kind == "embed" and n.payload.id == img_s.id then saw_embed = true end
    end
    ok(saw_embed, "UILeave sonrası embed yeniden gönderilmeli")
    eq(codepoints(split_line_cells(term_lines(a.buf)[1])[1]), ph_cps(img_s.id, 0, 0))

    -- Üretici hatası -> alt metni gösterilmeli
    require("nvgui.canvas")._on_message(img_buf2, vim.mpack.encode({
      type = "error", id = 1, path = tmp_img, message = "bozuk",
    }))
    a:commit()
    wait_term()
    ok(table.concat(term_lines(a.buf), "\n"):find("RESIM", 1, true) ~= nil)

    -- Kapanışta gizli kaynaklar silinmeli
    local vid_buf2 = vid_s:_source_buf()
    a:close()
    ok(not api.nvim_buf_is_valid(img_buf2))
    ok(vid_buf2 == nil or not api.nvim_buf_is_valid(vid_buf2))
    pcall(vim.fn.delete, tmp_img)
  end)
end)

-- 11. win:write kaydırma, stil (hex/vurgu grubu), son sütun işaret ve focus/cursor.
test("win:write kaydırma, stil çözümleme, focus/cursor ve son sütun işareti", function()
  reset_editor(12, 4)
  with_fake_sync(function(ctx)
    ctx.sync._attach(42, {})
    local src = make_source_buf()
    local app = app_kit.new({ enter = false })
    local w = app:window({ row = 0, col = 0, rows = 3, cols = 6, bg = "#102030" })
    api.nvim_set_hl(0, "NvguiTestAccent", { fg = "#abcdef", bold = true })
    w:write("satir1\nsatir2\nsatir3\nsatir4", "NvguiTestAccent")
    w:cursor(2, 5)
    app:focus(w)
    eq(app:focused(), w)
    local s = app:surface({ source = src, row = 0, col = 11, rows = 1, cols = 1 })
    ctx.clear_logs()
    app:commit()
    wait_term()
    local pkt = ctx.chan_sends[#ctx.chan_sends]
    ok(pkt:find("38;2;171;205;239", 1, true) ~= nil, "vurgu grubu fg RBG")
    ok(pkt:find("48;2;16;32;48", 1, true) ~= nil, "pencere bg RGB")
    ok(pkt:find("\27[?25h", 1, true) ~= nil, "odaklı imleç gösterilmeli")
    local lines = term_lines(app.buf)
    eq(lines[1]:sub(1, 6), "satir2")
    eq(lines[2]:sub(1, 6), "satir3")
    eq(lines[3]:sub(1, 6), "satir4")
    eq(codepoints(split_line_cells(lines[1])[12]), ph_cps(s.id, 0, 0), "son sütun işareti sarmamalı")
    -- Odaklı pencere kapatılınca odak düşmeli
    w:close()
    eq(app:focused(), nil)
    app:close()
    api.nvim_buf_delete(src, { force = true })
  end)
end)

-- 12. Demo dosyası sözdizimi ve yükleme duman testi (? yardım ve q kapanış).
test("examples/app-kit/demo.lua hatasız çalışır, ? ile menü açar ve q ile kapanır", function()
  reset_editor(60, 20)
  local before_wins = #api.nvim_list_wins()
  local demo_app = dofile("examples/app-kit/demo.lua")
  wait_term(50)
  eq(#api.nvim_list_wins(), before_wins)
  local text = table.concat(term_lines(demo_app.buf), "\n")
  ok(text:find("Dosyalar", 1, true) ~= nil)
  ok(text:find("Önizleme", 1, true) ~= nil)
  demo_app._decoder:feed("?")
  demo_app:commit()
  wait_term(40)
  ok(table.concat(term_lines(demo_app.buf), "\n"):find("Yardım", 1, true) ~= nil)
  demo_app._decoder:feed("q")
  ok(demo_app:closed(), "q uygulamayı kapatmalı")
end)

for _, t in ipairs(tests) do
  local good, err = pcall(t.fn)
  if good then
    passed = passed + 1
    print("OK: " .. t.name)
  else
    failed = failed + 1
    print("HATA: " .. t.name .. "\n  " .. tostring(err))
  end
end

print(string.format("\nSonuç: %d geçti, %d başarısız", passed, failed))
if failed > 0 then
  os.exit(1)
end
