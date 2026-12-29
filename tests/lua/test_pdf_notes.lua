-- PDF notları, seçim/çizim kipleri, yer imleri ve SyncTeX Lua akışı (sahte `vim.rpcnotify`).
local nvgui = require("nvgui")
local pdf = require("nvgui.pdf")
local commands = require("nvgui.commands")

local uv, api = vim.uv, vim.api
local passed, failed, tests = 0, 0, {}
local recorded, notices = {}, {}
local state_dir, work_dir
local orig_stdpath = vim.fn.stdpath
local orig_mpack_encode = vim.mpack.encode

local function test(name, fn) tests[#tests + 1] = { name = name, fn = fn } end
local function eq(a, b, msg)
  if not vim.deep_equal(a, b) then
    error((msg or "eşitlik") .. ": beklenen=" .. vim.inspect(b) .. " gelen=" .. vim.inspect(a), 2)
  end
end
local function ok(c, msg) if not c then error(msg or "koşul sağlanmadı", 2) end end
local function write(path, data)
  local f = assert(io.open(path, "wb"))
  f:write(data)
  f:close()
  return path
end
local function read(path)
  local f = io.open(path, "rb")
  if not f then return nil end
  local d = f:read("*a")
  f:close()
  return d
end

local function reset()
  nvgui._detach()
  vim.mpack.encode = orig_mpack_encode
  recorded, notices = {}, {}
  state_dir, work_dir = vim.fn.tempname(), vim.fn.tempname() .. " çalışma `dizini'"
  vim.fn.mkdir(state_dir, "p")
  vim.fn.mkdir(work_dir, "p")
  state_dir, work_dir = uv.fs_realpath(state_dir), uv.fs_realpath(work_dir)
  vim.fn.stdpath = function(what)
    if what == "state" then return state_dir end
    return orig_stdpath(what)
  end
  vim.rpcnotify = function(_, _, kind, payload)
    recorded[#recorded + 1] = { kind = kind, payload = vim.deepcopy(payload) }
    return 1
  end
  vim.notify = function(msg, level) notices[#notices + 1] = { msg = tostring(msg), level = level } end
  vim.cmd("silent! only!")
  local fresh = api.nvim_create_buf(true, false)
  api.nvim_win_set_buf(0, fresh)
  for _, b in ipairs(api.nvim_list_bufs()) do
    if b ~= fresh then pcall(api.nvim_buf_delete, b, { force = true }) end
  end
  nvgui.setup({ pdf = { cmd = "/bin/true", reload = false, remember = false } })
  nvgui._attach(42, { canvas = true })
  recorded = {}
end

local function canvas_msgs(kind)
  local out = {}
  for _, ev in ipairs(recorded) do
    if ev.kind == "canvas_message" then
      local m = vim.mpack.decode(ev.payload.data)
      if not kind or m.type == kind then out[#out + 1] = m end
    end
  end
  return out
end
local function last(list) return list[#list] end
local function pointer_events()
  local out = {}
  for _, ev in ipairs(recorded) do
    if ev.kind == "canvas_pointer" then out[#out + 1] = ev.payload end
  end
  return out
end
local function emit(buf, msg) nvgui._on_message(buf, vim.mpack.encode(msg)) end
local function key(lhs)
  local m = vim.fn.maparg(lhs, "n", false, true)
  ok(m and m.callback, "eşleme yok: " .. lhs)
  m.callback()
end
local function has_map(lhs) return vim.fn.maparg(lhs, "n", false, true).buffer == 1 end
local function noticed(text)
  for _, n in ipairs(notices) do
    if n.msg:find(text, 1, true) then return true end
  end
  return false
end

local function open(path, fingerprint)
  local handle = assert(pdf.attach(api.nvim_get_current_win(), path))
  local id = last(canvas_msgs("open")).id
  emit(handle.buf, { type = "loaded", id = id, path = path, pages = 5, title = "Deneme", fingerprint = fingerprint, ms = 1 })
  return handle
end
local function notes_file(path) return state_dir .. "/nvgui/pdf-notes/" .. vim.fn.sha256(path) .. ".json" end
local function saved(path) return vim.json.decode(read(notes_file(path))).items end

local function select_text(handle, text, page)
  emit(handle.buf, { type = "selection", page = page or 2, color = 5, width = 1, text = text, rects = { { 10, 20, 110, 8 } }, points = {} })
end

test("kipler: sürükleme üreticiye gider, renk tuşları ve y yalnız kipte", function()
  reset()
  local path = write(work_dir .. "/-a b.pdf", "%PDF-1.4\n")
  local h = open(path, "f1")
  eq(pointer_events(), { { buf = h.buf, drag = false } }, "açılışta sürükleme yönlendirilmez")
  ok(not has_map("1") and not has_map("y") and has_map("yy"), "kip dışında 1/y eşlenmemeli")
  key("v")
  eq(last(pointer_events()), { buf = h.buf, drag = true })
  eq(last(canvas_msgs("tool")), { type = "tool", mode = "select", color = 1, width = 2 })
  ok(has_map("1") and has_map("y"), "seçim kipinde 1 ve y")
  ok(vim.wo.winbar:find("[seçim]", 1, true), "winbar kipi gösterir: " .. vim.wo.winbar)
  key("3")
  eq(last(canvas_msgs("tool")).color, 3)
  key("D")
  ok(not has_map("y"), "çizim kipinde y yok")
  key(">")
  key(">")
  key("<lt>")
  eq(last(canvas_msgs("tool")), { type = "tool", mode = "draw", color = 3, width = 3 })
  key("<Esc>")
  eq(last(pointer_events()).drag, false)
  ok(not has_map("1") and not has_map("y"))
end)

test("vurgu, kopyalama, çizim, silme, geri alma; özgün PDF değişmez, yeniden açılışta yüklenir", function()
  reset()
  local path = write(work_dir .. "/Ölçüm \"raporu\".pdf", "%PDF-1.4\nözgün\n")
  local h = open(path, "f1")
  key("H")
  ok(noticed("Önce metin seçin"))
  key("v")
  select_text(h, "seçili metin")
  eq(last(canvas_msgs("notes")).items[1].color, 5, "seçim boyanır")
  vim.fn.setreg("a", "")
  api.nvim_feedkeys('"ay', "mx", false)
  eq(vim.fn.getreg("a"), "seçili metin")
  key("2")
  select_text(h, "seçili metin")
  key("H")
  eq(saved(path)[1].kind, "highlight")
  eq(saved(path)[1].color, 2)
  eq(saved(path)[1].page, 2)
  key("D")
  emit(h.buf, { type = "draw", page = 1, color = 4, width = 6, points = { { 1, 1 }, { 50, 50 } }, rects = {}, text = "" })
  emit(h.buf, { type = "draw", page = 1, color = 4, width = 6, points = { { 1, 1 } }, rects = {}, text = "" })
  eq(#saved(path), 2, "tek noktalık tık çizim sayılmaz")
  key("<Esc>")
  emit(h.buf, { type = "draw", page = 1, color = 4, width = 6, points = { { 9, 9 }, { 50, 50 } }, rects = {}, text = "" })
  eq(#saved(path), 3, "kipten çıkınca gelen çizim kaybolmamalı")
  key("u")
  eq(#saved(path), 2)
  key("D")
  eq(saved(path)[2].width, 6)
  eq(read(path), "%PDF-1.4\nözgün\n", "özgün PDF yazılmamalı")
  eq(vim.fn.getfperm(notes_file(path)), "rw-------")

  key("X")
  eq(last(pointer_events()), { buf = h.buf, drag = true, sample = "erase" })
  emit(h.buf, { type = "erase", page = 1, x = 25, y = 25 })
  eq(#saved(path), 1, "imleç altındaki çizim silinmeli")
  emit(h.buf, { type = "erase", page = 1, x = 400, y = 400 })
  ok(noticed("Burada not yok"))
  key("u")
  eq(#saved(path), 2, "geri al")
  key("u")
  eq(#saved(path), 1)
  emit(h.buf, { type = "erase", page = 2, x = 50, y = 15 })
  eq(#saved(path), 0)
  key("u")
  eq(#saved(path), 1)

  h:close()
  recorded = {}
  open(path, "f1")
  local items = last(canvas_msgs("notes")).items
  eq(#items, 1)
  eq(items[1].color, 2)
  eq(items[1].rects, { { 10, 20, 110, 8 } })
end)

test("yer imleri ve M listesi: Enter gider, dd siler, q kapatır", function()
  reset()
  local path = write(work_dir .. "/y.pdf", "%PDF-1.4\n")
  local h = open(path, "f1")
  local pdf_win = api.nvim_get_current_win()
  emit(h.buf, { type = "page", page = 3, frac = 0, scale = 1 })
  key("ma")
  emit(h.buf, { type = "page", page = 5, frac = 0, scale = 1 })
  key("mb")
  key("`a")
  eq(last(canvas_msgs("goto")), { type = "goto", page = 3, frac = 0 })
  key("`z")
  ok(noticed("Yer imi bulunamadı"))
  key("ma")
  eq(#saved(path), 2, "aynı harf yer imini taşır")
  key("M")
  local list_win = api.nvim_get_current_win()
  ok(list_win ~= pdf_win)
  eq(api.nvim_buf_get_lines(0, 0, -1, false), { "s. 5  Yer imi b", "s. 5  Yer imi a" })
  api.nvim_feedkeys("dd", "mx", false)
  eq(api.nvim_buf_get_lines(0, 0, -1, false), { "s. 5  Yer imi a" })
  recorded = {}
  key("<CR>")
  eq(last(canvas_msgs("goto")).page, 5)
  ok(not api.nvim_win_is_valid(list_win))
  api.nvim_set_current_win(pdf_win)
  key("M")
  list_win = api.nvim_get_current_win()
  h:close()
  ok(not api.nvim_win_is_valid(list_win), "PDF kapanınca liste de kapanır")
end)

test("taşınan dosya parmak iziyle bulunur; değişen PDF'te notlar korunur ve uyarılır", function()
  reset()
  local path = write(work_dir .. "/eski.pdf", "%PDF-1.4\n")
  local h = open(path, "parmak")
  key("mq")
  h:close()
  local moved = work_dir .. "/yeni ad.pdf"
  assert(uv.fs_rename(path, moved))
  notices = {}
  h = open(moved, "parmak")
  eq(saved(moved)[1].key, "q")
  h:close()
  notices = {}
  h = open(moved, "başka")
  eq(saved(moved)[1].key, "q")
  ok(noticed("PDF değişti"))
  eq(#last(canvas_msgs("notes")).items, 0)
  h:close()
  write(notes_file(moved), "{bozuk")
  notices = {}
  h = open(moved, "başka")
  key("ma")
  eq(read(notes_file(moved)), "{bozuk", "bozuk kayıt ezilmez")
  ok(noticed("Not dosyası bozuk"))
  h:close()
end)

test("başka belge yüklenirken eski belgenin notlarına yazılmaz", function()
  reset()
  local a = write(work_dir .. "/a.pdf", "%PDF-1.4\n")
  local b = write(work_dir .. "/b.pdf", "%PDF-1.4\n2\n")
  local h = open(a, "a")
  key("v")
  h:set(b)
  eq(last(pointer_events()).drag, false, "kip sıfırlanır")
  key("mz")
  eq(uv.fs_stat(notes_file(a)), nil)
  h:close()
end)

test("Telescope önizlemesinde not ve kaynak tuşları yok", function()
  reset()
  local path = write(work_dir .. "/p.pdf", "%PDF-1.4\n")
  local h = assert(pdf.attach(api.nvim_get_current_win(), path, { preview = true }))
  for _, lhs in ipairs({ "v", "D", "H", "M", "X", "c", "gs" }) do ok(not has_map(lhs), lhs) end
  h:close()
end)

test("SyncTeX ileri: PDF kapalıysa açar, yüklenince sorar, bölge 1 sn vurgulanır", function()
  reset()
  write(work_dir .. "/ana.pdf", "%PDF-1.4\n")
  vim.fn.mkdir(work_dir .. "/bölüm", "p")
  local tex = write(work_dir .. "/bölüm/alt.tex", "% !TEX root = ../ana.tex\nbir\niki üç\n")
  vim.cmd.edit(vim.fn.fnameescape(tex))
  local src = api.nvim_get_current_win()
  api.nvim_win_set_cursor(src, { 3, 2 })
  commands.execute({ "synctex" })
  eq(api.nvim_get_current_win(), src, "odak kaynakta kalır")
  eq(#api.nvim_tabpage_list_wins(0), 2)
  eq(#canvas_msgs("forward"), 0, "yüklenmeden sorulmaz")
  local pdf_win
  for _, w in ipairs(api.nvim_list_wins()) do if w ~= src then pdf_win = w end end
  local buf = api.nvim_win_get_buf(pdf_win)
  local open_id = last(canvas_msgs("open"))
  eq(open_id.path, work_dir .. "/ana.pdf")
  emit(buf, { type = "loaded", id = open_id.id, path = open_id.path, pages = 4, title = "", fingerprint = "s", ms = 1 })
  local req = last(canvas_msgs("forward"))
  eq({ req.path, req.line, req.col }, { tex, 3, 3 })
  recorded = {}
  emit(buf, { type = "forward", request = req.request - 1, x = 0, y = 0.5, mark = { page = 3, color = 5, width = 2, rects = {}, points = {}, text = "" } })
  eq(#canvas_msgs(), 0, "eski yanıt yok sayılır")
  emit(buf, { type = "forward", request = req.request, x = 0.1, y = 0.5, mark = { page = 3, color = 5, width = 2, rects = { { 1, 2, 3, 4 } }, points = {}, text = "" } })
  eq(last(canvas_msgs("goto")).page, 3)
  eq(#last(canvas_msgs("notes")).items, 1)
  ok(vim.wait(2000, function() return #last(canvas_msgs("notes")).items == 0 end, 20), "vurgu sönmeli")
  commands.execute({ "synctex" })
  eq(#api.nvim_tabpage_list_wins(0), 2, "açık PDF penceresi yeniden kullanılır")
end)

test("SyncTeX geri: açık dosya penceresi, yoksa son düzenleme penceresi", function()
  reset()
  local path = write(work_dir .. "/g.pdf", "%PDF-1.4\n")
  local a = write(work_dir .. "/a.tex", "1\n2\n3\n4\n")
  local b = write(work_dir .. "/b boşluk.tex", "1\n2\n3\n")
  vim.cmd.edit(vim.fn.fnameescape(a))
  local edit = api.nvim_get_current_win()
  vim.cmd("vsplit")
  local pdf_win = api.nvim_get_current_win()
  local h = open(path, "g")
  key("gs")
  eq(last(pointer_events()), { buf = h.buf, drag = false, sample = "reverse" })
  emit(h.buf, { type = "reverse", path = a, line = 3 })
  eq(api.nvim_get_current_win(), edit)
  eq(api.nvim_win_get_cursor(edit), { 3, 0 })
  api.nvim_set_current_win(pdf_win)
  emit(h.buf, { type = "reverse", path = b, line = 99 })
  eq(api.nvim_get_current_win(), edit, "son düzenleme penceresi")
  eq(api.nvim_buf_get_name(0), b)
  eq(api.nvim_win_get_cursor(0)[1], 3)
  api.nvim_set_current_win(pdf_win)
  emit(h.buf, { type = "reverse", path = work_dir .. "/yok.tex", line = 1 })
  ok(noticed("Kaynak bulunamadı"))
  emit(h.buf, { type = "notice", message = "SyncTeX verisi yok" })
  ok(noticed("SyncTeX verisi yok"))
  h:close()
end)

test("SyncTeX hedefi: aynı adlı pdf, tek synctex.gz, veri yoksa kısa ileti", function()
  reset()
  local sync = require("nvgui.synctex")
  local tex = write(work_dir .. "/x.tex", "a\n")
  vim.cmd.edit(vim.fn.fnameescape(tex))
  local _, err = sync.target(0)
  eq(err, "PDF bulunamadı")
  write(work_dir .. "/derleme.synctex.gz", "")
  write(work_dir .. "/derleme.pdf", "%PDF-1.4\n")
  eq(sync.target(0), work_dir .. "/derleme.pdf")
  write(work_dir .. "/öteki.synctex", "")
  _, err = sync.target(0)
  eq(err, "Birden çok SyncTeX belgesi var")
  write(work_dir .. "/x.pdf", "%PDF-1.4\n")
  eq(sync.target(0), work_dir .. "/x.pdf")
end)

test("c: kaynak bilgisi istenir, yanıtla alıntı eklenir; eski yanıt yok sayılır", function()
  reset()
  local path = write(work_dir .. "/kaynak.pdf", "%PDF-1.4\n")
  local md = write(work_dir .. "/not.md", "giriş\n")
  vim.cmd.edit(vim.fn.fnameescape(md))
  local mdbuf = api.nvim_get_current_buf()
  vim.cmd("vsplit")
  local h = open(path, "k")
  key("c")
  ok(noticed("Önce metin seçin"))
  key("v")
  select_text(h, "uzun ke-\nlime", 4)
  key("c")
  local first = last(canvas_msgs("citation"))
  key("c")
  local second = last(canvas_msgs("citation"))
  ok(second.request > first.request)
  emit(h.buf, { type = "citation", request = first.request, info = "" })
  eq(api.nvim_buf_get_lines(mdbuf, 0, -1, false), { "giriş" })
  emit(h.buf, { type = "citation", request = second.request, info = "" })
  eq(api.nvim_buf_get_lines(mdbuf, 0, -1, false), { "giriş", "", "> uzun kelime", "", "— [Deneme, s. 4](kaynak.pdf#page=4)" })
  h:close()
end)

test("dışarıdan değişen not dosyasında ekleme, yer imi güncelleme, silme ve geri alma korunur", function()
  reset()
  local path = write(work_dir .. "/iki_pencere.pdf", "%PDF-1.4\n")
  local h = open(path, "f1")
  local pdf_win = api.nvim_get_current_win()
  local function ext_write(items)
    local raw = vim.json.encode({ version = 1, path = path, fingerprint = "f1", items = items })
    local tmp = notes_file(path) .. ".ext"
    write(tmp, raw)
    assert(uv.fs_rename(tmp, notes_file(path)))
  end
  vim.fn.mkdir(vim.fs.dirname(notes_file(path)), "p", 448)
  ext_write({ { kind = "bookmark", key = "b", page = 4 } })
  emit(h.buf, { type = "page", page = 2, frac = 0, scale = 1 })
  key("ma")
  local items = saved(path)
  eq(#items, 2, "sonradan oluşan dış dosyadaki not korunmalı")
  eq(items[1].key, "b")
  eq(items[1].page, 4)
  eq(items[2].key, "a")
  eq(items[2].page, 2)

  local n3 = { kind = "highlight", color = 1, page = 1, rects = { { 1, 2, 30, 10 } }, text = "dis" }
  ext_write({ n3, { kind = "bookmark", key = "b", page = 4 }, { kind = "bookmark", key = "a", page = 2 } })
  emit(h.buf, { type = "page", page = 5, frac = 0, scale = 1 })
  key("ma")
  items = saved(path)
  eq(#items, 3, "yer imi güncellemesi dış notu korumalı")
  eq(items[1].text, "dis")
  eq(items[2].key, "b")
  eq(items[3].key, "a")
  eq(items[3].page, 5)

  local n4 = { kind = "highlight", color = 3, page = 3, rects = { { 5, 5, 20, 12 } }, text = "yeni dis" }
  key("M")
  local list_win = api.nvim_get_current_win()
  local list_buf = api.nvim_win_get_buf(list_win)
  api.nvim_win_set_cursor(list_win, { 2, 0 })
  ext_write({ n4, n3, { kind = "bookmark", key = "b", page = 4 }, { kind = "bookmark", key = "a", page = 5 } })
  api.nvim_feedkeys("dd", "mx", false)
  items = saved(path)
  eq(#items, 3, "kaymış indekste yalnız hedef not silinmeli")
  eq(items[1].text, "yeni dis")
  eq(items[2].text, "dis")
  eq(items[3].key, "a")
  eq(api.nvim_buf_get_lines(list_buf, 0, -1, false), { "s. 3  yeni dis", "s. 1  dis", "s. 5  Yer imi a" })

  key("q")
  api.nvim_set_current_win(pdf_win)
  ext_write({ n4, n3, { kind = "bookmark", key = "a", page = 5 }, { kind = "bookmark", key = "c", page = 1 } })
  key("u")
  items = saved(path)
  eq(#items, 5, "geri alma dışarıdan eklenen c notunu korumalı")
  local by_key = {}
  for _, it in ipairs(items) do if it.key then by_key[it.key] = it.page end end
  eq(by_key, { a = 5, b = 4, c = 1 })

  key("u")
  items = saved(path)
  eq(#items, 5, "ikinci geri alma da dış notları korumalı")
  by_key = {}
  for _, it in ipairs(items) do if it.key then by_key[it.key] = it.page end end
  eq(by_key, { a = 2, b = 4, c = 1 })

  key("M")
  api.nvim_win_set_cursor(0, { 5, 0 })
  ext_write({ n4 })
  notices = {}
  api.nvim_feedkeys("dd", "mx", false)
  ok(noticed("Not zaten silinmiş"))
  eq(#saved(path), 1, "zaten silinmiş not başka notu silmemeli")
  eq(saved(path)[1].text, "yeni dis")
  eq(api.nvim_buf_get_lines(0, 0, -1, false), { "s. 3  yeni dis" })
  key("q")
  api.nvim_set_current_win(pdf_win)

  local bad = notes_file(path) .. ".bad"
  write(bad, "{bozuk")
  assert(uv.fs_rename(bad, notes_file(path)))
  notices = {}
  key("mz")
  eq(read(notes_file(path)), "{bozuk", "bozuk dış dosya ezilmez")
  ok(noticed("Not dosyası bozuk"))
  h:close()
end)

test("msgpack 16 MiB - 4096 sınırı: aşan not yazılmaz, tam sınır kabul edilir", function()
  reset()
  local path = write(work_dir .. "/sinir.pdf", "%PDF-1.4\n")
  local h = open(path, "s1")
  local limit = 16 * 1024 * 1024 - 4096
  local seen
  local function run_case(mode)
    seen = 0
    select_text(h, "kısa")
    vim.mpack.encode = function(v)
      if type(v) == "table" and v.type == "notes" then
        seen = seen + 1
        if seen == 1 then
          if mode == "over" then
            eq(#v.items, 1)
            eq(v.items[1].color, 1)
            eq(v.items[1].rects, { { 10, 20, 110, 8 } })
            return string.rep("x", limit + 1)
          elseif mode == "exact" then
            return string.rep("x", limit)
          elseif mode == "err" then
            error("kodlama hatası")
          end
        end
      end
      return orig_mpack_encode(v)
    end
    key("H")
    vim.mpack.encode = orig_mpack_encode
  end
  key("v")
  run_case("over")
  ok(seen == 1)
  ok(noticed("Not sınırı aşıldı"), "sınırı aşan reddedilmeli")
  eq(uv.fs_stat(notes_file(path)), nil, "sınırı aşan not diske yazılmamalı")
  notices = {}
  run_case("err")
  ok(seen == 1)
  ok(noticed("Not sınırı aşıldı"), "kodlama hatası reddedilmeli")
  eq(uv.fs_stat(notes_file(path)), nil)
  notices = {}
  run_case("exact")
  ok(seen >= 1)
  ok(not noticed("Not sınırı aşıldı"), "tam sınır kabul edilmeli")
  eq(#saved(path), 1)
  h:close()
end)

test("açık not listesi PDF penceresindeki değişikliklerle yenilenir; dd ve Enter doğru notu seçer", function()
  reset()
  local path = write(work_dir .. "/liste.pdf", "%PDF-1.4\n")
  local h = open(path, "l1")
  local pdf_win = api.nvim_get_current_win()
  key("v")
  select_text(h, "bir", 1)
  key("H")
  emit(h.buf, { type = "page", page = 2, frac = 0, scale = 1 })
  key("mb")
  emit(h.buf, { type = "page", page = 4, frac = 0, scale = 1 })
  key("mc")
  key("M")
  local list_win = api.nvim_get_current_win()
  local list_buf = api.nvim_win_get_buf(list_win)
  eq(api.nvim_buf_get_lines(list_buf, 0, -1, false), { "s. 1  bir", "s. 2  Yer imi b", "s. 4  Yer imi c" })
  api.nvim_set_current_win(pdf_win)
  emit(h.buf, { type = "erase", page = 1, x = 50, y = 15 })
  eq(api.nvim_buf_get_lines(list_buf, 0, -1, false), { "s. 2  Yer imi b", "s. 4  Yer imi c" })
  emit(h.buf, { type = "page", page = 5, frac = 0, scale = 1 })
  key("mb")
  eq(api.nvim_buf_get_lines(list_buf, 0, -1, false), { "s. 4  Yer imi c", "s. 5  Yer imi b" })
  key("u")
  eq(api.nvim_buf_get_lines(list_buf, 0, -1, false), { "s. 2  Yer imi b", "s. 4  Yer imi c" })
  api.nvim_set_current_win(list_win)
  api.nvim_win_set_cursor(list_win, { 1, 0 })
  api.nvim_feedkeys("dd", "mx", false)
  eq(api.nvim_buf_get_lines(list_buf, 0, -1, false), { "s. 4  Yer imi c" })
  eq(saved(path)[1].key, "c")
  recorded = {}
  key("<CR>")
  eq(last(canvas_msgs("goto")).page, 4)
  ok(not api.nvim_win_is_valid(list_win))
  api.nvim_set_current_win(pdf_win)
  h:close()

  local path2 = write(work_dir .. "/liste2.pdf", "%PDF-1.4\n")
  local h2 = open(path2, "l2")
  pdf_win = api.nvim_get_current_win()
  key("ma")
  key("M")
  list_win = api.nvim_get_current_win()
  api.nvim_set_current_win(pdf_win)
  key("u")
  ok(not api.nvim_win_is_valid(list_win), "son not silinince liste kapanır")
  key("ma")
  key("M")
  list_win = api.nvim_get_current_win()
  local other = api.nvim_create_buf(true, false)
  api.nvim_win_set_buf(list_win, other)
  api.nvim_set_current_win(pdf_win)
  h2:close()
  ok(api.nvim_win_is_valid(list_win), "başka buffer gösteren pencere kapatılmamalı")
end)

for _, t in ipairs(tests) do
  local good, err = pcall(t.fn)
  vim.fn.stdpath = orig_stdpath
  vim.mpack.encode = orig_mpack_encode
  if good then
    passed = passed + 1
    print("PASS: " .. t.name)
  else
    failed = failed + 1
    print("FAIL: " .. t.name .. "\n  " .. tostring(err))
  end
end
print(string.format("\nSonuç: %d geçti, %d kaldı", passed, failed))
if failed > 0 then os.exit(1) end
