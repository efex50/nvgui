-- Sahte `vim.rpcnotify` ile `lua/nvgui/pdf.lua`, `:Nvgui pdf` ve Telescope PDF önizleme testleri.
local nvgui = require("nvgui")
local commands = require("nvgui.commands")
local image = require("nvgui.image")
local pdf = require("nvgui.pdf")

local uv = vim.uv or vim.loop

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

local function assert_contains(haystack, needle, msg)
  if type(haystack) ~= "string" or not haystack:find(needle, 1, true) then
    error(string.format("%s: '%s' içinde '%s' bulunamadı", msg or "içerik hatası", tostring(haystack), needle), 2)
  end
end

local function assert_not_contains(haystack, needle, msg)
  if type(haystack) == "string" and haystack:find(needle, 1, true) then
    error(string.format("%s: '%s' içinde '%s' olmamalıydı", msg or "içerik hatası", tostring(haystack), needle), 2)
  end
end

local PDF_NS = vim.api.nvim_create_namespace("nvgui_pdf")
local FAKE_BIN = "/bin/true"
local recorded = {}
local notices = {}
local tmp_dirs = {}
local tmp_files = {}

local orig_stdpath = vim.fn.stdpath
local orig_inputsecret = vim.fn.inputsecret
local orig_setreg = vim.fn.setreg
local orig_has = vim.fn.has
local orig_ui_input = vim.ui.input
local orig_ui_select = vim.ui.select
local orig_ui_open = vim.ui.open
local orig_wo = vim.wo

local current_state_dir = nil

local function make_tmp_dir(tag)
  local base = os.tmpname()
  pcall(os.remove, base)
  local dir = string.format("%s_nvgui_pdf_%s_%d_%d", base, tag or "d", uv.os_getpid(), math.random(1, 1e6))
  assert_true(vim.fn.mkdir(dir, "p") == 1, "geçici dizin oluşturulamadı: " .. dir)
  tmp_dirs[#tmp_dirs + 1] = dir
  return vim.fn.fnamemodify(dir, ":p"):gsub("/$", "")
end

local function make_tmp_file_in(dir, name, bytes)
  local path = dir .. "/" .. name
  local f = assert(io.open(path, "wb"))
  f:write(bytes or "%PDF-1.4\n%fake-pdf\n%%EOF\n")
  f:close()
  tmp_files[#tmp_files + 1] = path
  return vim.fn.fnamemodify(path, ":p")
end

local function make_tmp_file(ext, bytes)
  local base = os.tmpname()
  pcall(os.remove, base)
  local path = base .. "." .. ext
  local f = assert(io.open(path, "wb"))
  f:write(bytes or "%PDF-1.4\n%fake-pdf\n%%EOF\n")
  f:close()
  tmp_files[#tmp_files + 1] = path
  return vim.fn.fnamemodify(path, ":p")
end

local function read_file_bytes(path)
  local f = io.open(path, "rb")
  if not f then
    return nil
  end
  local data = f:read("*a")
  f:close()
  return data
end

local function cleanup_all()
  for i = #tmp_files, 1, -1 do
    pcall(os.remove, tmp_files[i])
    tmp_files[i] = nil
  end
  for i = #tmp_dirs, 1, -1 do
    pcall(vim.fn.delete, tmp_dirs[i], "rf")
    tmp_dirs[i] = nil
  end
end

local function restore_globals()
  vim.fn.stdpath = orig_stdpath
  vim.fn.inputsecret = orig_inputsecret
  vim.fn.setreg = orig_setreg
  vim.fn.has = orig_has
  vim.ui.input = orig_ui_input
  vim.ui.select = orig_ui_select
  vim.ui.open = orig_ui_open
  vim.wo = orig_wo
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

local function decode_canvas_msgs()
  local out = {}
  for _, ev in ipairs(filter_events("canvas_message")) do
    out[#out + 1] = vim.mpack.decode(ev.payload.data)
  end
  return out
end

local function emit_msg(buf, tbl)
  nvgui._on_message(buf, vim.mpack.encode(tbl))
end

local function extmark_text(buf)
  local marks = vim.api.nvim_buf_get_extmarks(buf, PDF_NS, 0, -1, { details = true })
  local parts = {}
  for _, m in ipairs(marks) do
    local d = m[4]
    if d and type(d.virt_text) == "table" then
      for _, chunk in ipairs(d.virt_text) do
        parts[#parts + 1] = chunk[1]
      end
    end
  end
  return table.concat(parts, "")
end

local function wait_for(pred, timeout_ms, msg)
  local ok = vim.wait(timeout_ms or 1000, pred, 10)
  assert_true(ok, msg or "zaman aşımı")
end

local function drain(ms)
  vim.wait(ms or 30, function()
    return false
  end, 5)
end

local function reset_env(attach, state_dir)
  nvgui._detach()
  restore_globals()
  recorded = {}
  notices = {}

  current_state_dir = state_dir or make_tmp_dir("state")
  vim.fn.stdpath = function(what)
    if what == "state" then
      return current_state_dir
    end
    return orig_stdpath(what)
  end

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
  vim.go.winbar = ""
  local fresh = vim.api.nvim_create_buf(true, true)
  local cur_win = vim.api.nvim_get_current_win()
  vim.api.nvim_win_set_buf(cur_win, fresh)
  vim.wo[cur_win][0].winbar = ""
  for _, b in ipairs(vim.api.nvim_list_bufs()) do
    if b ~= fresh and vim.api.nvim_buf_is_valid(b) then
      pcall(vim.api.nvim_buf_delete, b, { force = true })
    end
  end

  nvgui.setup({
    pdf = {
      cmd = FAKE_BIN,
      auto_open = true,
      telescope = true,
      remember = true,
      reload = true,
    },
    image = {
      auto_open = true,
      telescope = true,
    },
  })
  image.setup({ cmd = FAKE_BIN })

  if attach ~= false then
    nvgui._attach(42, { canvas = true })
  end

  recorded = {}
  notices = {}
  drain(20)
end

local function invoke_map(lhs)
  local m = vim.fn.maparg(lhs, "n", false, true)
  assert_true(m and type(m.callback) == "function", "tuş eşlemesi bulunamadı: " .. lhs)
  m.callback()
end

local function count_winbar_writes(fn)
  local writes = {}
  local real_wo = orig_wo
  vim.wo = setmetatable({}, {
    __index = function(_, win)
      local win_tbl = real_wo[win]
      return setmetatable({}, {
        __index = function(_, k)
          if k == 0 then
            local loc_tbl = win_tbl[0]
            return setmetatable({}, {
              __index = function(_, opt)
                return loc_tbl[opt]
              end,
              __newindex = function(_, opt, val)
                if opt == "winbar" then
                  writes[#writes + 1] = { win = win, scope = "local", value = val }
                end
                loc_tbl[opt] = val
              end,
            })
          end
          return win_tbl[k]
        end,
        __newindex = function(_, k, val)
          if k == "winbar" then
            writes[#writes + 1] = { win = win, scope = "default", value = val }
          end
          win_tbl[k] = val
        end,
      })
    end,
  })
  local ok, err = pcall(fn)
  vim.wo = real_wo
  if not ok then
    error(err, 0)
  end
  return writes
end

local function state_json_path()
  return current_state_dir .. "/nvgui/pdf.json"
end

test("supported, available ve init.lua varsayılan pdf ayarları", function()
  local cfg = nvgui.get_config()
  assert_eq(type(cfg.pdf), "table")
  assert_eq(cfg.pdf.cmd, "nvgui-pdf")
  assert_eq(cfg.pdf.auto_open, true)
  assert_eq(cfg.pdf.telescope, true)
  assert_eq(cfg.pdf.remember, true)
  assert_eq(cfg.pdf.reload, true)

  reset_env(false)
  assert_true(pdf.supported("belge.pdf"))
  assert_true(pdf.supported("/tmp/RAPOR.PDF"))
  assert_true(not pdf.supported("resim.png"))
  assert_true(not pdf.supported("metin.txt"))
  assert_true(not pdf.supported(""))
  assert_true(not pdf.supported(nil))

  assert_eq(pdf.available(), false, "nvgui dışında available=false olmalı")
  nvgui._attach(42, { canvas = true })
  pdf.setup({ cmd = "/tmp/kesinlikle_olmayan_nvgui_pdf_ikilisi" })
  assert_eq(pdf.available(), false)
  pdf.setup({ cmd = FAKE_BIN })
  assert_eq(pdf.available(), true)

  nvgui.setup({ pdf = { remember = false, reload = false } })
  cfg = nvgui.get_config()
  assert_eq(cfg.pdf.remember, false)
  assert_eq(cfg.pdf.reload, false)
  assert_eq(cfg.pdf.auto_open, true)
end)

test("attach: tek süreç/canvas yeniden kullanımı, artan id ve float odak korunması", function()
  reset_env()
  local p1 = vim.fn.fnamemodify("/tmp/nvgui_pdf_one.pdf", ":p")
  local p2 = vim.fn.fnamemodify("/tmp/nvgui_pdf_two.pdf", ":p")

  local base_win = vim.api.nvim_get_current_win()
  local placeholder = vim.api.nvim_create_buf(true, true)
  local float_win = vim.api.nvim_open_win(placeholder, false, {
    relative = "editor",
    row = 1,
    col = 1,
    width = 40,
    height = 12,
    focusable = false,
  })

  local h1 = pdf.attach(float_win, p1, { reload = false })
  assert_true(h1 ~= nil)
  assert_eq(vim.api.nvim_get_current_win(), base_win, "odak float'a kaymamalı")
  assert_eq(vim.api.nvim_win_get_buf(float_win), h1.buf)

  local cc = filter_events("create_canvas")
  assert_eq(#cc, 1)
  assert_eq(cc[1].payload.argv[1], FAKE_BIN)

  local msgs = decode_canvas_msgs()
  assert_eq(#msgs, 1)
  assert_eq(msgs[1].type, "open")
  assert_eq(msgs[1].id, 1)
  assert_eq(msgs[1].path, p1)
  assert_eq(msgs[1].password, nil)

  -- İkinci attach aynı pencerede yeni süreç açmaz.
  local h2 = pdf.attach(float_win, p2)
  assert_eq(h2.buf, h1.buf)
  assert_eq(#filter_events("create_canvas"), 1, "ikinci attach yeni canvas açmamalı")
  msgs = decode_canvas_msgs()
  assert_eq(#msgs, 2)
  assert_eq(msgs[2].type, "open")
  assert_eq(msgs[2].id, 2)
  assert_eq(msgs[2].path, p2)

  assert_true(h1:set(p1))
  assert_eq(#filter_events("create_canvas"), 1)
  msgs = decode_canvas_msgs()
  assert_eq(#msgs, 3)
  assert_eq(msgs[3].id, 3)
  assert_eq(msgs[3].path, p1)

  h1:close()
  assert_true(not vim.api.nvim_buf_is_valid(h1.buf))
  assert_eq(h1:set(p2), false)
  if vim.api.nvim_win_is_valid(float_win) then
    vim.api.nvim_win_close(float_win, true)
  end
end)

test(":Nvgui pdf [dosya], tamamlama ve ters tırnaklı ad güvenliği", function()
  reset_env()
  local dir = make_tmp_dir("bt")
  local old_cwd = vim.fn.getcwd()
  vim.fn.chdir(dir)
  local ok_run, err_run = pcall(function()
    local bt_name = "rapor`touch kabuk_calisti`.pdf"
    local bt_path = make_tmp_file_in(dir, bt_name, "%PDF-1.4")

    vim.cmd("Nvgui pdf " .. bt_path)
    assert_eq(#filter_events("create_canvas"), 1)
    local msgs = decode_canvas_msgs()
    assert_eq(msgs[1].type, "open")
    assert_eq(msgs[1].path, bt_path)
    assert_eq(vim.fn.filereadable(dir .. "/kabuk_calisti"), 0, "ters tırnaklı dosya adı kabukta çalışmamalı")

    local sub = commands.complete("pd", "Nvgui pd", 8)
    assert_eq(#sub, 1)
    assert_eq(sub[1], "pdf")
  end)
  vim.fn.chdir(old_cwd)
  if not ok_run then
    error(err_run, 0)
  end
end)

test("auto_open, _on_attach, :w PDF ezmez, auto_open=false ve nvgui dışı davranış", function()
  local pdf_bytes = "%PDF-1.4\norijinal-icerik\n%%EOF\n"
  local p = make_tmp_file("pdf", pdf_bytes)

  -- 1) nvgui içinde auto_open=true
  reset_env(true)
  vim.cmd("edit " .. vim.fn.fnameescape(p))
  local shown = vim.api.nvim_get_current_buf()
  assert_eq(vim.bo[shown].buftype, "nofile")
  assert_eq(#filter_events("create_canvas"), 1)

  local ok_w = pcall(vim.cmd, "write")
  local ok_wf = pcall(vim.cmd, "write!")
  assert_eq(ok_w, false)
  assert_eq(ok_wf, false)
  assert_eq(read_file_bytes(p), pdf_bytes)

  wait_for(function()
    return vim.fn.bufnr(p) == -1
  end, 500, "ham pdf buffer'ı temizlenmeli")

  -- 2) nvgui belge.pdf başlangıcı (_on_attach)
  reset_env(false)
  vim.cmd("edit " .. vim.fn.fnameescape(p))
  assert_eq(#filter_events("create_canvas"), 0)
  assert_eq(vim.bo[vim.api.nvim_get_current_buf()].buftype, "")
  nvgui._attach(42, { canvas = true })
  wait_for(function()
    return #filter_events("create_canvas") == 1
  end, 500, "_on_attach açık pdf'i açmalı")
  assert_eq(decode_canvas_msgs()[1].path, p)

  -- 3) auto_open=false
  reset_env(true)
  nvgui.setup({ pdf = { auto_open = false } })
  vim.cmd("edit " .. vim.fn.fnameescape(p))
  assert_eq(#filter_events("create_canvas"), 0)
  assert_eq(vim.bo[vim.api.nvim_get_current_buf()].buftype, "")

  -- 4) nvgui dışı
  reset_env(false)
  nvgui.setup({ pdf = { auto_open = true } })
  vim.cmd("edit " .. vim.fn.fnameescape(p))
  assert_eq(#filter_events("create_canvas"), 0)
  assert_eq(vim.bo[vim.api.nvim_get_current_buf()].buftype, "")
end)

test("winbar: ad, sayfa/toplam, ölçek, arama, % kaçışı, pencere-yerel ve yalnızca değişince yazma", function()
  reset_env()
  local win = vim.api.nvim_get_current_win()
  vim.go.winbar = "GLOBAL_WB"
  vim.wo[win][0].winbar = "ESKI_WB"
  local p = vim.fn.fnamemodify("/tmp/rapor_100%.pdf", ":p")

  local h = pdf.attach(win, p, { reload = false })
  emit_msg(h.buf, { type = "loaded", id = 1, path = p, pages = 14, title = "T", ms = 12 })

  local writes = count_winbar_writes(function()
    emit_msg(h.buf, { type = "page", page = 2, frac = 0.1, scale = 1.25 })
    -- Yalnızca frac değiştiğinde winbar metni aynı olduğundan yazma olmamalı.
    emit_msg(h.buf, { type = "page", page = 2, frac = 0.7, scale = 1.25 })
    emit_msg(h.buf, { type = "matches", id = 999, query = "ESKI", count = 5, current = 1, done = true })
  end)
  assert_eq(#writes, 1, "aynı winbar metni tekrar yazılmamalı")
  assert_eq(writes[1].scope, "local", "winbar pencere-yerel (vim.wo[win][0]) yazılmalı")
  assert_eq(vim.go.winbar, "GLOBAL_WB", "global winbar değişmemeli")
  assert_contains(vim.wo[win].winbar, "rapor_100%%.pdf")
  assert_contains(vim.wo[win].winbar, "2/14")
  assert_contains(vim.wo[win].winbar, "125%%")

  -- Arama sonucu (% karakterli)
  vim.ui.input = function(_, cb)
    cb("100% test")
  end
  invoke_map("/")
  emit_msg(h.buf, { type = "matches", id = 1, query = "100% test", count = 14, current = 2, done = false })
  assert_contains(vim.wo[win].winbar, '"100%% test" 2/14')

  -- Eski arama id'si yok sayılmalı.
  emit_msg(h.buf, { type = "matches", id = 0, query = "BAYAT", count = 1, current = 1, done = true })
  assert_not_contains(vim.wo[win].winbar, "BAYAT")

  h:close()
  assert_eq(vim.wo[win].winbar, "ESKI_WB")
end)

test("eski loaded/error id yok sayılır; bozuk dosya yalnızca hata metni gösterir", function()
  reset_env()
  local win = vim.api.nvim_get_current_win()
  local p1 = vim.fn.fnamemodify("/tmp/bad_one.pdf", ":p")
  local p2 = vim.fn.fnamemodify("/tmp/good_two.pdf", ":p")

  local h = pdf.attach(win, p1, { reload = false })
  assert_true(h:set(p2)) -- id = 2
  emit_msg(h.buf, { type = "error", id = 1, path = p1, kind = "open", message = "ESKI HATA" })
  emit_msg(h.buf, { type = "loaded", id = 1, path = p1, pages = 999, title = "ESKI", ms = 1 })
  assert_eq(extmark_text(h.buf), "")
  assert_not_contains(vim.wo[win].winbar, "999")
  assert_not_contains(vim.wo[win].winbar, "ESKI HATA")

  emit_msg(h.buf, { type = "error", id = 2, path = p2, kind = "open", message = "bozuk 100% PDF\nbaşlık yok" })
  assert_contains(extmark_text(h.buf), "bozuk 100% PDF başlık yok")
  assert_contains(vim.wo[win].winbar, "bozuk 100%% PDF başlık yok")
  assert_not_contains(vim.wo[win].winbar, "/999")

  h:close()
end)

test("tuşlar: kaydırma, gg/[sayı]G/G, J/K, 0/=, arama n/N/<Esc>, g?, q ve üretici scroll/pan/zoom", function()
  reset_env()
  local win = vim.api.nvim_get_current_win()
  local p = vim.fn.fnamemodify("/tmp/keys.pdf", ":p")
  local h = pdf.attach(win, p, { reload = false })
  emit_msg(h.buf, { type = "loaded", id = 1, path = p, pages = 10, title = "Keys", ms = 5 })
  emit_msg(h.buf, { type = "page", page = 3, frac = 0.0, scale = 1.0 })

  -- Kaydırma tuşları (canvas + <Space>/<S-Space>)
  recorded = {}
  invoke_map("j")
  invoke_map("k")
  invoke_map("h")
  invoke_map("l")
  invoke_map("+")
  invoke_map("-")
  invoke_map("<C-d>")
  invoke_map("<C-u>")
  invoke_map("<C-f>")
  invoke_map("<C-b>")
  invoke_map("<Space>")
  invoke_map("<S-Space>")
  assert_true(#filter_events("viewport") >= 10, "kaydırma/zoom tuşları viewport olayı üretmeli")

  -- 0 ve = sığdırmalı (zoom = 1.0, scroll = 0,0)
  recorded = {}
  invoke_map("+")
  invoke_map("0")
  invoke_map("+")
  invoke_map("=")
  local vps = filter_events("viewport")
  assert_eq(vps[2].payload.zoom, 1.0)
  assert_eq(vps[2].payload.scroll_y, 0.0)
  assert_eq(vps[4].payload.zoom, 1.0)
  assert_eq(vps[4].payload.scroll_y, 0.0)

  -- Sayfa gitme: gg, 4G, G, J, K
  recorded = {}
  vim.api.nvim_feedkeys("gg", "x", false)
  vim.api.nvim_feedkeys("4G", "x", false)
  vim.api.nvim_feedkeys("G", "x", false)
  vim.api.nvim_feedkeys("J", "x", false)
  emit_msg(h.buf, { type = "page", page = 5, frac = 0.0, scale = 1.0 })
  vim.api.nvim_feedkeys("J", "x", false)
  vim.api.nvim_feedkeys("K", "x", false)
  local msgs = decode_canvas_msgs()
  assert_eq(msgs[1].type, "goto")
  assert_eq(msgs[1].page, 1)
  assert_eq(msgs[2].page, 4)
  assert_eq(msgs[3].page, 10)
  assert_eq(msgs[4].page, 4) -- hala page=3 iken J -> 4
  assert_eq(msgs[5].page, 6)
  assert_eq(msgs[6].page, 4)

  -- Arama: /, n, N, <Esc>
  recorded = {}
  vim.ui.input = function(_, cb)
    cb("sorgu")
  end
  invoke_map("/")
  invoke_map("n")
  invoke_map("N")
  invoke_map("<Esc>")
  msgs = decode_canvas_msgs()
  assert_eq(msgs[1].type, "search")
  assert_eq(msgs[1].query, "sorgu")
  assert_eq(msgs[1].id, 1)
  assert_eq(msgs[2].type, "search_step")
  assert_eq(msgs[2].dir, 1)
  assert_eq(msgs[3].type, "search_step")
  assert_eq(msgs[3].dir, -1)
  assert_eq(msgs[4].type, "search")
  assert_eq(msgs[4].query, "")
  assert_eq(msgs[4].id, 2)

  -- Üreticiden scroll / pan / zoom (0 = sığdır)
  recorded = {}
  emit_msg(h.buf, { type = "scroll", y = 350 })
  emit_msg(h.buf, { type = "pan", dx = 25, dy = -50 })
  emit_msg(h.buf, { type = "zoom", factor = 2.0 })
  emit_msg(h.buf, { type = "zoom", factor = 0 })
  -- Geçersiz değerler yok sayılmalı.
  emit_msg(h.buf, { type = "scroll", y = 0 / 0 })
  emit_msg(h.buf, { type = "zoom", factor = -1 })
  vps = filter_events("viewport")
  assert_eq(vps[1].payload.scroll_y, 350)
  assert_eq(vps[2].payload.scroll_x, 25)
  assert_eq(vps[2].payload.scroll_y, 300)
  assert_eq(vps[3].payload.zoom, 2.0)
  assert_eq(vps[4].payload.zoom, 1.0)
  assert_eq(#vps, 4)

  -- g? yardım
  notices = {}
  invoke_map("g?")
  assert_true(#notices >= 1)
  assert_contains(notices[#notices].msg, "nvgui pdf")

  -- q kapatır
  invoke_map("q")
  assert_true(not vim.api.nvim_buf_is_valid(h.buf))
end)

test("o içindekiler: boş bildirimi, solda dar pencere, girinti, sağda sayfa, başlangıç imleci, <CR> ve q", function()
  reset_env()
  local win = vim.api.nvim_get_current_win()
  local p = vim.fn.fnamemodify("/tmp/outline.pdf", ":p")
  local h = pdf.attach(win, p, { reload = false })
  emit_msg(h.buf, { type = "loaded", id = 1, path = p, pages = 20, title = "Book", ms = 5 })
  emit_msg(h.buf, { type = "page", page = 7, frac = 0.0, scale = 1.0 })

  -- Boş içindekiler -> bildirim, yeni pencere açılmaz.
  notices = {}
  local wins_before = #vim.api.nvim_list_wins()
  invoke_map("o")
  assert_eq(decode_canvas_msgs()[#decode_canvas_msgs()].type, "outline")
  emit_msg(h.buf, { type = "outline", items = {} })
  assert_eq(#vim.api.nvim_list_wins(), wins_before)
  assert_contains(notices[#notices].msg, "boş")

  -- Dolu içindekiler -> solda dar, düzenlenemez, imleç geçerli bölümde (sayfa <= 7 -> satır 2)
  invoke_map("o")
  emit_msg(h.buf, {
    type = "outline",
    items = {
      { title = "Giriş", level = 0, page = 1 },
      { title = "Bölüm 1", level = 0, page = 5 },
      { title = "Alt 1.1", level = 1, page = 9 },
      { title = "Sonuç", level = 0, page = 15 },
    },
  })
  local outline_win = vim.api.nvim_get_current_win()
  local outline_buf = vim.api.nvim_get_current_buf()
  assert_true(outline_win ~= win)
  assert_eq(vim.bo[outline_buf].modifiable, false)
  local pos_out = vim.api.nvim_win_get_position(outline_win)
  local pos_pdf = vim.api.nvim_win_get_position(win)
  assert_true(pos_out[2] < pos_pdf[2], "içindekiler PDF'in solunda olmalı")

  local lines = vim.api.nvim_buf_get_lines(outline_buf, 0, -1, false)
  assert_eq(#lines, 4)
  assert_true(vim.startswith(lines[1], "Giriş"))
  assert_true(vim.startswith(lines[3], "  Alt 1.1"), "level=1 girinti olmalı")
  assert_true(lines[4]:match("15$") ~= nil, "sayfa no sağda olmalı")
  assert_eq(vim.api.nvim_win_get_cursor(outline_win)[1], 2, "imleç geçerli bölümde başlamalı")

  -- <CR> satır 3'e atlar (sayfa 9) ve odağı PDF'e döndürür.
  vim.api.nvim_win_set_cursor(outline_win, { 3, 0 })
  recorded = {}
  invoke_map("<CR>")
  local msgs = decode_canvas_msgs()
  assert_eq(msgs[1].type, "goto")
  assert_eq(msgs[1].page, 9)
  assert_eq(vim.api.nvim_get_current_win(), win)

  -- q içindekileri kapatır.
  vim.api.nvim_set_current_win(outline_win)
  invoke_map("q")
  assert_true(not vim.api.nvim_win_is_valid(outline_win))
  assert_eq(vim.api.nvim_get_current_win(), win)

  h:close()
end)

test("t sayfa metni (sayfa değişince sabit) ve yy kayıt seçimi (varsayılan + pano / açık kayıt)", function()
  reset_env()
  local win = vim.api.nvim_get_current_win()
  local p = vim.fn.fnamemodify("/tmp/text.pdf", ":p")
  local h = pdf.attach(win, p, { reload = false })
  emit_msg(h.buf, { type = "loaded", id = 1, path = p, pages = 5, title = "Text", ms = 2 })
  emit_msg(h.buf, { type = "page", page = 2, frac = 0.0, scale = 1.0 })

  -- `t`: altta düzenlenemez scratch buffer
  recorded = {}
  invoke_map("t")
  assert_eq(decode_canvas_msgs()[1].type, "text")
  assert_eq(decode_canvas_msgs()[1].page, 2)
  emit_msg(h.buf, { type = "text", page = 2, text = "Birinci satır\nİkinci satır" })

  local text_win = vim.api.nvim_get_current_win()
  local text_buf = vim.api.nvim_get_current_buf()
  assert_true(text_win ~= win)
  assert_eq(vim.bo[text_buf].modifiable, false)
  assert_eq(vim.bo[text_buf].buftype, "nofile")
  assert_true(vim.api.nvim_win_get_position(text_win)[1] > vim.api.nvim_win_get_position(win)[1], "metin altta olmalı")
  assert_eq(vim.api.nvim_buf_get_lines(text_buf, 0, -1, false)[1], "Birinci satır")

  -- Sayfa değişince kendiliğinden değişmemeli.
  emit_msg(h.buf, { type = "page", page = 4, frac = 0.0, scale = 1.0 })
  assert_eq(vim.api.nvim_buf_get_lines(text_buf, 0, -1, false)[1], "Birinci satır")

  -- `yy` varsayılan: `"` ve pano varsa `+`
  local regs = {}
  vim.fn.setreg = function(r, v)
    regs[r] = v
  end
  vim.fn.has = function(feat)
    if feat == "clipboard" then
      return 1
    end
    return orig_has(feat)
  end

  vim.api.nvim_set_current_win(win)
  invoke_map("yy")
  emit_msg(h.buf, { type = "text", page = 4, text = "Dördüncü sayfa metni" })
  assert_eq(regs['"'], "Dördüncü sayfa metni")
  assert_eq(regs["+"], "Dördüncü sayfa metni")

  -- `yy` açık kayıt `"ayy`: yalnızca `a`
  regs = {}
  vim.api.nvim_feedkeys('"ayy', "x", false)
  emit_msg(h.buf, { type = "text", page = 4, text = "Özel kayıt metni" })
  assert_eq(regs["a"], "Özel kayıt metni")
  assert_eq(regs['"'], nil)
  assert_eq(regs["+"], nil)

  invoke_map("q")
  assert_true(not vim.api.nvim_win_is_valid(text_win), "PDF kapanınca metin penceresi kapanmalı")
end)

test("f bağlantılar ve open_url: yalnızca http/https/mailto ve tam URL onayı sonrası vim.ui.open", function()
  reset_env()
  local win = vim.api.nvim_get_current_win()
  local p = vim.fn.fnamemodify("/tmp/links.pdf", ":p")
  local h = pdf.attach(win, p, { reload = false })
  emit_msg(h.buf, { type = "loaded", id = 1, path = p, pages = 10, title = "Links", ms = 1 })

  local opened = {}
  local prompts = {}
  vim.ui.open = function(url)
    opened[#opened + 1] = url
  end

  -- 1) Güvenli olmayan şemalar reddedilir, onay bile sorulmaz.
  local select_calls = 0
  vim.ui.select = function(_, _, _)
    select_calls = select_calls + 1
  end
  emit_msg(h.buf, { type = "open_url", url = "javascript:alert(1)" })
  emit_msg(h.buf, { type = "open_url", url = "file:///etc/passwd" })
  emit_msg(h.buf, { type = "open_url", url = "https://evil.com\nhttps://good.com" })
  assert_eq(select_calls, 0)
  assert_eq(#opened, 0)

  -- 2) İptal edilirse vim.ui.open çağrılmaz.
  local long_url = "https://example.com/" .. string.rep("uzun_yol_", 15) .. "son"
  vim.ui.select = function(_, opts, cb)
    prompts[#prompts + 1] = opts.prompt
    cb("İptal", 2)
  end
  emit_msg(h.buf, { type = "open_url", url = long_url })
  assert_contains(prompts[#prompts], long_url, "onay ekranı URL'i tam göstermeli")
  assert_eq(#opened, 0)

  -- 3) Onaylanınca vim.ui.open tam URL ile çağrılır (mailto dahil).
  vim.ui.select = function(_, opts, cb)
    prompts[#prompts + 1] = opts.prompt
    cb("Evet, aç", 1)
  end
  emit_msg(h.buf, { type = "open_url", url = "mailto:test@example.org" })
  assert_eq(opened[1], "mailto:test@example.org")

  -- 4) `f` sayfadaki bağlantılar: iç bağlantı goto, dış bağlantı onay + open.
  recorded = {}
  invoke_map("f")
  assert_eq(decode_canvas_msgs()[1].type, "links")
  vim.ui.select = function(items, opts, cb)
    if items[1] and items[1].page then
      cb(items[1], 1)
    else
      prompts[#prompts + 1] = opts.prompt
      cb("Evet, aç", 1)
    end
  end
  emit_msg(h.buf, {
    type = "links",
    page = 1,
    items = {
      { label = "Bölüm 3", page = 3 },
      { label = "Site", url = "https://example.org/doc" },
    },
  })
  assert_eq(decode_canvas_msgs()[2].type, "goto")
  assert_eq(decode_canvas_msgs()[2].page, 3)

  -- Dış bağlantı seçimi
  vim.ui.select = function(items, opts, cb)
    if items[2] and items[2].url then
      cb(items[2], 2)
    else
      prompts[#prompts + 1] = opts.prompt
      cb("Evet, aç", 1)
    end
  end
  invoke_map("f")
  emit_msg(h.buf, {
    type = "links",
    page = 1,
    items = {
      { label = "Bölüm 3", page = 3 },
      { label = "Site", url = "https://example.org/doc" },
    },
  })
  assert_eq(opened[2], "https://example.org/doc")
  assert_contains(prompts[#prompts], "https://example.org/doc")

  h:close()
end)

test("remember: kapanış ve VimLeavePre'de atomik yazma, geri yükleme, bozuk JSON, 500 sınır, preview=true", function()
  local state_dir = make_tmp_dir("rem")
  reset_env(true, state_dir)
  local win = vim.api.nvim_get_current_win()
  local p = vim.fn.fnamemodify("/tmp/remember_doc.pdf", ":p")

  -- 1) Kaydırmada diske yazılmamalı.
  local h = pdf.attach(win, p, { reload = false })
  emit_msg(h.buf, { type = "loaded", id = 1, path = p, pages = 20, title = "R", ms = 1 })
  emit_msg(h.buf, { type = "page", page = 7, frac = 0.4, scale = 1.5 })
  emit_msg(h.buf, { type = "zoom", factor = 1.5 })
  assert_eq(read_file_bytes(state_json_path()), nil, "kaydırmada pdf.json yazılmamalı")

  -- 2) Kapanışta atomik yazma (.tmp kalmaz).
  h:close()
  local raw = read_file_bytes(state_json_path())
  assert_true(raw ~= nil, "kapanışta pdf.json yazılmalı")
  local decoded = vim.json.decode(raw)
  assert_eq(decoded[p].page, 7)
  assert_true(math.abs(decoded[p].frac - 0.4) < 1e-6)
  assert_true(math.abs(decoded[p].zoom - 1.5) < 1e-6)
  assert_true(type(decoded[p].t) == "number")
  assert_eq(#vim.fn.glob(state_dir .. "/nvgui/*.tmp", false, true), 0, "geçici dosya kalmamalı")

  -- 3) Yeniden açışta geri yüklenir.
  local h2 = pdf.attach(win, p, { reload = false })
  recorded = {}
  emit_msg(h2.buf, { type = "loaded", id = 1, path = p, pages = 20, title = "R", ms = 1 })
  local vps = filter_events("viewport")
  assert_true(#vps >= 1 and math.abs(vps[1].payload.zoom - 1.5) < 1e-6, "zoom geri yüklenmeli")
  local msgs = decode_canvas_msgs()
  assert_eq(msgs[1].type, "goto")
  assert_eq(msgs[1].page, 7)
  assert_true(math.abs(msgs[1].frac - 0.4) < 1e-6)

  -- 4) VimLeavePre de yazar.
  emit_msg(h2.buf, { type = "page", page = 12, frac = 0.25, scale = 1.5 })
  vim.api.nvim_exec_autocmds("VimLeavePre", {})
  decoded = vim.json.decode(read_file_bytes(state_json_path()))
  assert_eq(decoded[p].page, 12)
  h2:close()

  -- 5) Bozuk JSON sessizce boş sayılır.
  local bad_dir = make_tmp_dir("badjson")
  vim.fn.mkdir(bad_dir .. "/nvgui", "p")
  local bad_f = assert(io.open(bad_dir .. "/nvgui/pdf.json", "wb"))
  bad_f:write("{bozuk json!!")
  bad_f:close()
  reset_env(true, bad_dir)
  win = vim.api.nvim_get_current_win()
  local hb = pdf.attach(win, p, { reload = false })
  recorded = {}
  emit_msg(hb.buf, { type = "loaded", id = 1, path = p, pages = 5, title = "B", ms = 1 })
  assert_eq(#decode_canvas_msgs(), 0, "bozuk json sessizce boş sayılmalı")
  hb:close()

  -- 6) En fazla 500 girdi; en eskiler düşer.
  local cap_dir = make_tmp_dir("cap")
  vim.fn.mkdir(cap_dir .. "/nvgui", "p")
  local seed = {}
  for i = 1, 505 do
    seed[string.format("/tmp/doc_%03d.pdf", i)] = { page = 2, frac = 0, zoom = 1.0, t = i }
  end
  local cf = assert(io.open(cap_dir .. "/nvgui/pdf.json", "wb"))
  cf:write(vim.json.encode(seed))
  cf:close()
  reset_env(true, cap_dir)
  win = vim.api.nvim_get_current_win()
  local hc = pdf.attach(win, p, { reload = false })
  emit_msg(hc.buf, { type = "loaded", id = 1, path = p, pages = 5, title = "C", ms = 1 })
  emit_msg(hc.buf, { type = "page", page = 3, frac = 0, scale = 1.0 })
  hc:close()
  local capped = vim.json.decode(read_file_bytes(state_json_path()))
  local count = 0
  for _ in pairs(capped) do
    count = count + 1
  end
  assert_eq(count, 500)
  assert_eq(capped["/tmp/doc_001.pdf"], nil, "en eski kayıt düşmeli")
  assert_eq(capped["/tmp/doc_006.pdf"], nil, "6. en eski kayıt da düşmeli")
  assert_true(capped["/tmp/doc_007.pdf"] ~= nil)
  assert_true(capped[p] ~= nil)

  -- 7) preview=true yer hatırlamaz ve kaydetmez.
  reset_env(true, state_dir)
  win = vim.api.nvim_get_current_win()
  local hp = pdf.attach(win, p, { preview = true })
  recorded = {}
  emit_msg(hp.buf, { type = "loaded", id = 1, path = p, pages = 20, title = "P", ms = 1 })
  assert_eq(#decode_canvas_msgs(), 0, "preview kayıtlı yere gitmemeli")
  emit_msg(hp.buf, { type = "page", page = 19, frac = 0.9, scale = 1.0 })
  hp:close()
  decoded = vim.json.decode(read_file_bytes(state_json_path()))
  assert_eq(decoded[p].page, 12, "preview pdf.json'u güncellememeli")
end)

test("parola: en fazla 3 deneme, boş iptal, gizlilik, reload'da bellekten kullanım, preview'da 'şifreli'", function()
  reset_env()
  local win = vim.api.nvim_get_current_win()
  local p = vim.fn.fnamemodify("/tmp/secret.pdf", ":p")

  -- 1) 3 yanlış deneme sonra durmalı; parola hiçbir yerde görünmemeli.
  local prompts = {}
  local answers = { "yanlis1", "yanlis2", "yanlis3", "fazla4" }
  vim.fn.inputsecret = function(prompt)
    prompts[#prompts + 1] = prompt
    return answers[#prompts]
  end

  local h = pdf.attach(win, p, { reload = false })
  emit_msg(h.buf, { type = "error", id = 1, path = p, kind = "password", message = "parola gerekli" })
  wait_for(function()
    return #decode_canvas_msgs() == 2
  end, 500)
  emit_msg(h.buf, { type = "error", id = 2, path = p, kind = "password", message = "yanlış" })
  wait_for(function()
    return #decode_canvas_msgs() == 3
  end, 500)
  emit_msg(h.buf, { type = "error", id = 3, path = p, kind = "password", message = "yanlış" })
  wait_for(function()
    return #decode_canvas_msgs() == 4
  end, 500)
  emit_msg(h.buf, { type = "error", id = 4, path = p, kind = "password", message = "yanlış" })
  drain(30)
  assert_eq(#prompts, 3, "en fazla 3 parola denemesi sorulmalı")
  assert_eq(#decode_canvas_msgs(), 4)
  assert_contains(extmark_text(h.buf), "3 deneme")
  for _, secret in ipairs(answers) do
    assert_not_contains(vim.wo[win].winbar, secret)
    assert_not_contains(extmark_text(h.buf), secret)
    for _, n in ipairs(notices) do
      assert_not_contains(n.msg, secret)
    end
  end
  h:close()

  -- 2) Boş parola vazgeçer.
  prompts = {}
  recorded = {}
  vim.fn.inputsecret = function(prompt)
    prompts[#prompts + 1] = prompt
    return ""
  end
  local h2 = pdf.attach(win, p, { reload = false })
  emit_msg(h2.buf, { type = "error", id = 1, path = p, kind = "password", message = "parola gerekli" })
  wait_for(function()
    return #prompts == 1
  end, 500)
  drain(30)
  assert_eq(#decode_canvas_msgs(), 1, "boş parolada tekrar open gitmemeli")
  assert_contains(extmark_text(h2.buf), "parola girilmedi")
  h2:close()

  -- 3) Doğru parola bellekten yeniden yüklemede kullanılır ve pdf.json'a yazılmaz.
  prompts = {}
  recorded = {}
  vim.fn.inputsecret = function(prompt)
    prompts[#prompts + 1] = prompt
    return "gizli-anahtar"
  end
  local h3 = pdf.attach(win, p, { reload = false })
  emit_msg(h3.buf, { type = "error", id = 1, path = p, kind = "password", message = "parola gerekli" })
  wait_for(function()
    return #decode_canvas_msgs() == 2
  end, 500)
  assert_eq(decode_canvas_msgs()[2].password, "gizli-anahtar")
  emit_msg(h3.buf, { type = "loaded", id = 2, path = p, pages = 4, title = "Secret", ms = 3 })
  invoke_map("r")
  assert_eq(#decode_canvas_msgs(), 3)
  assert_eq(decode_canvas_msgs()[3].password, "gizli-anahtar")
  assert_eq(#prompts, 1, "yeniden yüklemede tekrar parola sorulmamalı")
  h3:close()
  local saved_raw = read_file_bytes(state_json_path()) or ""
  assert_not_contains(saved_raw, "gizli-anahtar")

  -- 4) preview=true (Telescope) parola sormaz, "şifreli" yazar.
  prompts = {}
  local h4 = pdf.attach(win, p, { preview = true })
  emit_msg(h4.buf, { type = "error", id = 1, path = p, kind = "password", message = "parola gerekli" })
  drain(30)
  assert_eq(#prompts, 0, "preview'da parola sorulmamalı")
  assert_contains(extmark_text(h4.buf), "şifreli")
  assert_contains(vim.wo[win].winbar, "şifreli")
  h4:close()
end)

test("reload: dizin izleme (atomik rename), 200ms geciktirme, yer korunur, bozuk ara sürüm ve kapanınca durma", function()
  reset_env()
  local dir = make_tmp_dir("watch")
  local target = make_tmp_file_in(dir, "doc.pdf", "%PDF-v1")
  local win = vim.api.nvim_get_current_win()

  local h = pdf.attach(win, target)
  emit_msg(h.buf, { type = "loaded", id = 1, path = target, pages = 10, title = "Doc", ms = 5 })
  emit_msg(h.buf, { type = "page", page = 6, frac = 0.5, scale = 1.2 })
  emit_msg(h.buf, { type = "zoom", factor = 1.5 })

  -- Kısa aralıkla iki atomik rename -> 200ms debounce ile tek reload.
  recorded = {}
  local tmp1 = dir .. "/doc.tmp1"
  local f1 = assert(io.open(tmp1, "wb"))
  f1:write("%PDF-v2-yarim")
  f1:close()
  assert_true(uv.fs_rename(tmp1, target))

  drain(50)
  local tmp2 = dir .. "/doc.tmp2"
  local f2 = assert(io.open(tmp2, "wb"))
  f2:write("%PDF-v2-tam")
  f2:close()
  assert_true(uv.fs_rename(tmp2, target))

  wait_for(function()
    return #decode_canvas_msgs() >= 1
  end, 1500, "atomik rename yeniden yükleme tetiklemeli")
  drain(80)
  local msgs = decode_canvas_msgs()
  assert_eq(#msgs, 1, "hızlı ardışık rename tek open olarak birleşmeli")
  assert_eq(msgs[1].type, "open")
  assert_eq(msgs[1].id, 2)
  assert_eq(msgs[1].path, target)

  -- Bozuk ara sürüm: hata görünür ama eski belge bilgisi (6/10) kalır.
  emit_msg(h.buf, { type = "error", id = 2, path = target, kind = "open", message = "yarım PDF" })
  assert_contains(extmark_text(h.buf), "yarım PDF")
  assert_contains(vim.wo[win].winbar, "6/10")
  assert_contains(vim.wo[win].winbar, "yarım PDF")

  -- Sonraki başarılı yeniden yükleme hatayı temizler ve yeri korur.
  recorded = {}
  emit_msg(h.buf, { type = "open_url", url = "javascript:nope" }) -- ilgisiz mesaj zararsız
  invoke_map("r") -- id = 3
  emit_msg(h.buf, { type = "loaded", id = 3, path = target, pages = 10, title = "Doc", ms = 4 })
  assert_eq(extmark_text(h.buf), "")
  assert_not_contains(vim.wo[win].winbar, "yarım PDF")
  local reload_msgs = decode_canvas_msgs()
  assert_eq(reload_msgs[1].type, "open")
  assert_eq(reload_msgs[2].type, "goto")
  assert_eq(reload_msgs[2].page, 6)
  assert_true(math.abs(reload_msgs[2].frac - 0.5) < 1e-6)
  assert_eq(#filter_events("viewport"), 0, "yeniden yüklemede zoom/kaydırma sıfırlanmamalı")

  -- Kapanınca izleyici kapanır.
  h:close()
  recorded = {}
  local tmp3 = dir .. "/doc.tmp3"
  local f3 = assert(io.open(tmp3, "wb"))
  f3:write("%PDF-v3")
  f3:close()
  assert_true(uv.fs_rename(tmp3, target))
  drain(350)
  assert_eq(#decode_canvas_msgs(), 0, "kapanınca fs izleyicisi durmalı")

  -- reload=false iken izleme yapılmaz.
  local h_no = pdf.attach(win, target, { reload = false })
  recorded = {}
  local tmp4 = dir .. "/doc.tmp4"
  local f4 = assert(io.open(tmp4, "wb"))
  f4:write("%PDF-v4")
  f4:close()
  assert_true(uv.fs_rename(tmp4, target))
  drain(350)
  assert_eq(#decode_canvas_msgs(), 0, "reload=false iken izleyici çalışmamalı")
  h_no:close()
end)

test("Telescope PDF uzantısı: tek süreç, preview modu, metin/resim geçişi ve kapanış temizliği", function()
  reset_env()
  local pdf1 = make_tmp_file("pdf", "1")
  local pdf2 = make_tmp_file("pdf", "2")
  local png = make_tmp_file("png", "img")
  local txt = make_tmp_file("txt", "metin")

  local orig_calls = {}
  local fake_config = {
    values = {
      buffer_previewer_maker = function(filepath, bufnr, opts)
        orig_calls[#orig_calls + 1] = { filepath = filepath, bufnr = bufnr, winid = opts and opts.winid }
        vim.api.nvim_buf_set_lines(bufnr, 0, -1, false, { "ORIG:" .. filepath })
      end,
    },
  }
  local fake_telescope = {
    register_extension = function(spec)
      return spec
    end,
    load_extension = function(name)
      local ext = require("telescope._extensions." .. name)
      ext.setup({}, fake_config.values)
      return ext
    end,
  }

  local saved_tel = package.loaded["telescope"]
  local saved_cfg = package.loaded["telescope.config"]
  local saved_ext = package.loaded["telescope._extensions.nvgui"]
  package.loaded["telescope"] = fake_telescope
  package.loaded["telescope.config"] = fake_config
  package.loaded["telescope._extensions.nvgui"] = nil

  local ok_run, err_run = pcall(function()
    fake_telescope.load_extension("nvgui")
    local maker = fake_config.values.buffer_previewer_maker

    local pbuf = vim.api.nvim_create_buf(false, true)
    local pwin = vim.api.nvim_open_win(pbuf, false, {
      relative = "editor",
      row = 1,
      col = 1,
      width = 40,
      height = 12,
      focusable = false,
    })

    -- pdf1 -> pdf2 tek canvas ve tek süreç.
    maker(pdf1, pbuf, { winid = pwin })
    local pdf_cbuf = vim.api.nvim_win_get_buf(pwin)
    maker(pdf2, pbuf, { winid = pwin })
    assert_eq(vim.api.nvim_win_get_buf(pwin), pdf_cbuf)
    assert_eq(#filter_events("create_canvas"), 1)

    -- Telescope önizlemesinde parola sorulmaz, "şifreli" yazılır.
    local asked = 0
    vim.fn.inputsecret = function()
      asked = asked + 1
      return "x"
    end
    emit_msg(pdf_cbuf, { type = "error", id = 2, path = pdf2, kind = "password", message = "kilitli" })
    drain(30)
    assert_eq(asked, 0)
    assert_contains(vim.wo[pwin].winbar, "şifreli")

    -- Metin dosyasına geçince gizlenir ve özgün önizleyici çalışır.
    maker(txt, pbuf, { winid = pwin })
    assert_eq(vim.api.nvim_win_get_buf(pwin), pbuf)
    assert_eq(#orig_calls, 1)
    assert_eq(orig_calls[1].filepath, txt)

    -- Resim dosyasına geçince PDF canvas kapanır, resim canvas açılır.
    maker(png, pbuf, { winid = pwin })
    local img_cbuf = vim.api.nvim_win_get_buf(pwin)
    assert_true(not vim.api.nvim_buf_is_valid(pdf_cbuf), "resme geçince eski PDF canvas kapanmalı")
    assert_true(img_cbuf ~= pdf_cbuf)
    assert_eq(#filter_events("create_canvas"), 2)

    -- Picker kapanınca temizlenir.
    vim.api.nvim_win_close(pwin, true)
    wait_for(function()
      return not vim.api.nvim_buf_is_valid(img_cbuf)
    end, 500)

    -- pdf.telescope = false iken özgün önizleyici çalışır.
    nvgui.setup({ pdf = { telescope = false } })
    orig_calls = {}
    recorded = {}
    local pbuf2 = vim.api.nvim_create_buf(false, true)
    local pwin2 = vim.api.nvim_open_win(pbuf2, false, {
      relative = "editor",
      row = 1,
      col = 1,
      width = 40,
      height = 12,
      focusable = false,
    })
    maker(pdf1, pbuf2, { winid = pwin2 })
    assert_eq(#filter_events("create_canvas"), 0)
    assert_eq(#orig_calls, 1)
    vim.api.nvim_win_close(pwin2, true)
  end)

  package.loaded["telescope"] = saved_tel
  package.loaded["telescope.config"] = saved_cfg
  package.loaded["telescope._extensions.nvgui"] = saved_ext

  if not ok_run then
    error(err_run, 0)
  end
end)

for _, t in ipairs(tests) do
  local ok, err = pcall(t.fn)
  restore_globals()
  if ok then
    passed = passed + 1
    print("PASS: " .. t.name)
  else
    failed = failed + 1
    print("FAIL: " .. t.name .. "\n  " .. tostring(err))
  end
end

cleanup_all()
print(string.format("\nSonuç: %d geçti, %d kaldı", passed, failed))
if failed > 0 then
  os.exit(1)
end
