-- Sahte `vim.rpcnotify` ile `lua/nvgui/typst.lua` ve `:Nvgui typst` testleri.
local nvgui = require("nvgui")
local typst = require("nvgui.typst")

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

local recorded = {}
local notices = {}

local function reset_env()
  nvgui._detach()
  recorded = {}
  notices = {}
  typst.setup({ follow_cursor = true, debounce_ms = 30, cmd = "nvgui-typst" })

  vim.rpcnotify = function(chan, method, kind, payload)
    if chan == 0 then
      error("KANAL 0 YASAK")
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
    notices[#notices + 1] = { msg = tostring(msg), level = level }
  end

  vim.cmd("silent! tabonly!")
  vim.cmd("silent! only!")
  local fresh = vim.api.nvim_create_buf(true, true)
  vim.api.nvim_win_set_buf(vim.api.nvim_get_current_win(), fresh)
  for _, b in ipairs(vim.api.nvim_list_bufs()) do
    if b ~= fresh and vim.api.nvim_buf_is_valid(b) then
      pcall(vim.api.nvim_buf_delete, b, { force = true })
    end
  end

  nvgui._attach(42, { canvas = true })
  recorded = {}
  notices = {}
end

local function wait_for(pred, timeout_ms, msg)
  local ok = vim.wait(timeout_ms or 500, pred, 5)
  assert_true(ok, msg or "zaman aşımı")
end

local function filter_events(kind)
  local out = {}
  for _, ev in ipairs(recorded) do
    if ev.kind == kind then
      out[#out + 1] = ev
    end
  end
  return out
end

local function make_typ_buf(path, lines)
  local buf = vim.api.nvim_get_current_buf()
  vim.api.nvim_buf_set_name(buf, path)
  vim.bo[buf].filetype = "typst"
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
  return buf, vim.api.nvim_get_current_win()
end

test("open: .typ olmayan buffer reddedilir", function()
  reset_env()
  local buf = vim.api.nvim_get_current_buf()
  vim.api.nvim_buf_set_name(buf, "/tmp/nvgui_not_typst.txt")
  vim.cmd("Nvgui typst")
  assert_eq(#filter_events("create_canvas"), 0)
  assert_true(#notices >= 1)
end)

test("open: sağda vsplit açar, odak kaynakta kalır, ikinci çağrı aynı önizlemeyi gösterir", function()
  reset_env()
  local path = "/tmp/nvgui_sample.typ"
  local src_buf, src_win = make_typ_buf(path, { "= Merhaba", "Dünya" })

  vim.cmd("Nvgui typst")

  local cc = filter_events("create_canvas")
  assert_eq(#cc, 1)
  assert_eq(cc[1].payload.argv[1], "nvgui-typst")
  assert_eq(cc[1].payload.argv[2], vim.fn.fnamemodify(path, ":p"))

  -- Odak kaynak pencerede kalmalı.
  assert_eq(vim.api.nvim_get_current_win(), src_win)
  assert_eq(vim.api.nvim_get_current_buf(), src_buf)

  local session = typst.get(src_buf)
  assert_true(session ~= nil)
  assert_eq(session.follow_cursor, true)
  local preview_win = session.canvas.win
  assert_true(vim.api.nvim_win_is_valid(preview_win))
  assert_eq(vim.api.nvim_win_get_buf(preview_win), session.canvas.buf)

  -- Önizleme penceresi sağda olmalı (col > src col).
  local src_pos = vim.api.nvim_win_get_position(src_win)
  local prev_pos = vim.api.nvim_win_get_position(preview_win)
  assert_true(prev_pos[2] > src_pos[2], "önizleme sağda vsplit olmalı")

  -- İkinci çağrı yeni canvas yaratmaz; kapalı pencere varsa yeniden açar.
  vim.api.nvim_win_close(preview_win, true)
  assert_true(not vim.api.nvim_win_is_valid(preview_win))
  vim.cmd("Nvgui typst")
  assert_eq(#filter_events("create_canvas"), 1, "ikinci çağrı yeni canvas açmamalı")
  assert_true(vim.api.nvim_win_is_valid(session.canvas.win))
  assert_eq(vim.api.nvim_win_get_buf(session.canvas.win), session.canvas.buf)
  assert_eq(vim.api.nvim_get_current_win(), src_win)
end)

test("debounce: art arda değişiklikler 30 ms içinde tek source mesajına birleşir", function()
  reset_env()
  local path = "/tmp/nvgui_debounce.typ"
  local src_buf = make_typ_buf(path, { "ilk" })
  vim.cmd("Nvgui typst")
  recorded = {}

  vim.api.nvim_buf_set_lines(src_buf, 0, -1, false, { "bir" })
  vim.api.nvim_buf_set_lines(src_buf, 0, -1, false, { "iki" })
  vim.api.nvim_buf_set_lines(src_buf, 0, -1, false, { "son hâl şğüöç" })

  wait_for(function()
    return #filter_events("canvas_message") >= 1
  end, 300, "birleştirilmiş source mesajı gelmedi")

  vim.wait(60, function()
    return false
  end, 5)

  local msgs = filter_events("canvas_message")
  assert_eq(#msgs, 1, "tek birleştirilmiş mesaj bekleniyordu")
  local decoded = vim.mpack.decode(msgs[1].payload.data)
  assert_eq(decoded.type, "source")
  assert_eq(decoded.path, vim.fn.fnamemodify(path, ":p"))
  assert_eq(decoded.text, "son hâl şğüöç")
end)

test("diagnostics: hata vim.diagnostic'e yazılır, düzelince temizlenir", function()
  reset_env()
  local path = vim.fn.fnamemodify("/tmp/nvgui_diag.typ", ":p")
  local src_buf = make_typ_buf(path, { "#let x = (" })
  vim.cmd("Nvgui typst")
  local session = typst.get(src_buf)
  local ns = vim.api.nvim_create_namespace("nvgui_typst")

  nvgui._on_message(
    session.canvas.buf,
    vim.mpack.encode({
      type = "diagnostics",
      items = {
        {
          path = path,
          line = 0,
          col = 9,
          end_line = 0,
          end_col = 10,
          severity = "error",
          message = "kapanmayan parantez",
        },
      },
    })
  )

  local diags = vim.diagnostic.get(src_buf, { namespace = ns })
  assert_eq(#diags, 1)
  assert_eq(diags[1].lnum, 0)
  assert_eq(diags[1].col, 9)
  assert_eq(diags[1].severity, vim.diagnostic.severity.ERROR)
  assert_eq(diags[1].message, "kapanmayan parantez")

  -- Hata düzelince boş liste temizlemeli.
  nvgui._on_message(
    session.canvas.buf,
    vim.mpack.encode({ type = "diagnostics", items = {} })
  )
  assert_eq(#vim.diagnostic.get(src_buf, { namespace = ns }), 0)
end)

test("jump: kaynak penceredeki imleci taşır, pencere yoksa yeniden açar", function()
  reset_env()
  local path = vim.fn.fnamemodify("/tmp/nvgui_jump.typ", ":p")
  local src_buf, src_win = make_typ_buf(path, { "satır 0", "şğüö satır 1", "satır 2" })
  vim.cmd("Nvgui typst")
  local session = typst.get(src_buf)

  nvgui._on_message(
    session.canvas.buf,
    vim.mpack.encode({ type = "jump", path = path, line = 1, col = 4 })
  )
  assert_eq(vim.api.nvim_get_current_win(), src_win)
  assert_eq(vim.api.nvim_win_get_cursor(src_win)[1], 2)
  assert_eq(vim.api.nvim_win_get_cursor(src_win)[2], 4)

  -- Kaynak pencereyi kapatıp tekrar jump yolla: makul davranıp buffer'ı tekrar açmalı.
  vim.api.nvim_win_close(src_win, true)
  nvgui._on_message(
    session.canvas.buf,
    vim.mpack.encode({ type = "jump", path = path, line = 2, col = 3 })
  )
  assert_eq(vim.api.nvim_get_current_buf(), src_buf)
  local cur_pos = vim.api.nvim_win_get_cursor(vim.api.nvim_get_current_win())
  assert_eq(cur_pos[1], 3)
  assert_eq(cur_pos[2], 3)
end)

test("scroll: viewport RPC bildirimi ile scroll_y ayarlanır", function()
  reset_env()
  local path = vim.fn.fnamemodify("/tmp/nvgui_scroll.typ", ":p")
  local src_buf = make_typ_buf(path, { "= Test" })
  vim.cmd("Nvgui typst")
  local session = typst.get(src_buf)
  recorded = {}

  nvgui._on_message(
    session.canvas.buf,
    vim.mpack.encode({ type = "scroll", y = 420.5 })
  )
  local vps = filter_events("viewport")
  assert_eq(#vps, 1)
  assert_eq(vps[1].payload.scroll_y, 420.5)
  assert_eq(session.canvas:view(session.canvas.win).scroll_y, 420.5)
end)

test("follow_cursor: açıkken imleç gönderir, kapalıyken göndermez", function()
  reset_env()
  local path = vim.fn.fnamemodify("/tmp/nvgui_cursor.typ", ":p")
  local src_buf, src_win = make_typ_buf(path, { "abcd", "efgh" })
  vim.cmd("Nvgui typst")
  local session = typst.get(src_buf)
  recorded = {}

  vim.api.nvim_win_set_cursor(src_win, { 2, 2 })
  vim.api.nvim_exec_autocmds("CursorMoved", { buffer = src_buf })
  wait_for(function()
    return #filter_events("canvas_message") >= 1
  end, 300, "cursor mesajı gelmedi")
  local msgs = filter_events("canvas_message")
  local decoded = vim.mpack.decode(msgs[1].payload.data)
  assert_eq(decoded.type, "cursor")
  assert_eq(decoded.byte, 7) -- "abcd\n" (5) + "ef" (2) = 7

  typst.set_follow_cursor(false, src_buf)
  recorded = {}
  vim.api.nvim_win_set_cursor(src_win, { 1, 1 })
  vim.api.nvim_exec_autocmds("CursorMoved", { buffer = src_buf })
  vim.wait(60, function()
    return false
  end, 5)
  assert_eq(#filter_events("canvas_message"), 0, "follow_cursor=false iken cursor gitmemeli")
  assert_eq(session.follow_cursor, false)
end)

test("kaynak buffer silinince önizleme kapanır", function()
  reset_env()
  local path = vim.fn.fnamemodify("/tmp/nvgui_close.typ", ":p")
  local src_buf = make_typ_buf(path, { "= Kapan" })
  vim.cmd("Nvgui typst")
  local session = typst.get(src_buf)
  local canvas_buf = session.canvas.buf

  vim.api.nvim_buf_delete(src_buf, { force = true })
  wait_for(function()
    return not vim.api.nvim_buf_is_valid(canvas_buf)
  end, 300, "önizleme buffer'ı kapanmalıydı")
  assert_eq(typst.get(src_buf), nil)
end)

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

print(string.format("\nSonuç: %d geçti, %d kaldı", passed, failed))
if failed > 0 then
  os.exit(1)
end
