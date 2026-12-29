-- Sahte GUI kanalıyla `lua/nvgui/markdown.lua`: aynı pencerede önizleme/metin geçişi.
local nvgui = require("nvgui")
local markdown = require("nvgui.markdown")

local tests = {}
local function test(name, fn)
  tests[#tests + 1] = { name = name, fn = fn }
end

local function eq(actual, expected, msg)
  if not vim.deep_equal(actual, expected) then
    error(string.format("%s: beklenen=%s gelen=%s", msg or "eşitlik", vim.inspect(expected), vim.inspect(actual)), 2)
  end
end

local function ok(cond, msg)
  if not cond then
    error(msg or "koşul sağlanmadı", 2)
  end
end

local recorded, notices = {}, {}
vim.rpcnotify = function(chan, _, kind, payload)
  assert(chan ~= 0, "kanal 0 yasak")
  recorded[#recorded + 1] = { kind = kind, payload = vim.deepcopy(payload) }
  return 1
end
vim.notify = function(msg)
  notices[#notices + 1] = tostring(msg)
end

local root = vim.fn.tempname() .. " md `x` 'ç'"
vim.fn.mkdir(root, "p")

local function reset()
  nvgui._detach()
  for _, win in ipairs(vim.api.nvim_list_wins()) do
    if vim.api.nvim_win_get_config(win).relative ~= "" then
      vim.api.nvim_win_close(win, true)
    end
  end
  vim.cmd("silent! tabonly!")
  vim.cmd("silent! only!")
  vim.cmd("enew!")
  local keep = vim.api.nvim_get_current_buf()
  for _, b in ipairs(vim.api.nvim_list_bufs()) do
    if b ~= keep then
      pcall(vim.api.nvim_buf_delete, b, { force = true })
    end
  end
  markdown.setup({ auto = true, cmd = "true", debounce_ms = 10, max_bytes = 1024 * 1024 })
  nvgui._attach(42, {})
  vim.wait(30)
  recorded, notices = {}, {}
end

local function settle()
  vim.wait(60)
end

local function file(name, lines)
  local path = root .. "/" .. name
  vim.fn.writefile(lines, path)
  return path
end

local function open(path, extra)
  vim.cmd("edit " .. (extra or "") .. " " .. vim.fn.fnameescape(path))
  settle()
  return vim.api.nvim_get_current_buf(), vim.api.nvim_get_current_win()
end

--- GUI'ye bildirilen son win -> buf eşlemesi.
local shown = {}
local function shown_buf(win)
  for _, ev in ipairs(recorded) do
    if ev.kind == "win_buf" then
      shown[ev.payload.win] = ev.payload.buf
    end
  end
  return shown[win]
end

local function producer_messages()
  local out = {}
  for _, ev in ipairs(recorded) do
    if ev.kind == "canvas_message" then
      out[#out + 1] = vim.mpack.decode(ev.payload.data)
    end
  end
  return out
end

local function last(kind)
  local found
  for _, m in ipairs(producer_messages()) do
    if m.type == kind then
      found = m
    end
  end
  return found
end

local function producer(session, msg)
  nvgui._on_message(session.canvas.buf, vim.mpack.encode(msg))
end

local function keys(s)
  vim.api.nvim_feedkeys(vim.api.nvim_replace_termcodes(s, true, true, true), "mx", false)
  settle()
end

local function lines(buf)
  return vim.api.nvim_buf_get_lines(buf, 0, -1, false)
end

local DOC = { "# Bir", "", "iki", "", "üç", "dört", "beş" }

test("GUI yoksa hiçbir şey değişmez", function()
  nvgui._detach()
  local buf = open(file("yok.md", DOC))
  eq(markdown.get(buf), nil)
  eq(vim.fn.maparg("i", "n"), "")
  eq(vim.fn.maparg("<Esc>", "n"), "")
end)

test("açılınca önizleme; pencerede ve listede dosyanın kendisi", function()
  local path = file("aç.md", DOC)
  local buf, win = open(path)
  local session = markdown.get(buf)
  ok(session, "oturum yok")
  eq(markdown.mode(win), "preview")
  eq(vim.api.nvim_get_current_buf(), buf)
  eq(vim.api.nvim_buf_get_name(0), path)
  eq(shown_buf(win), session.canvas.buf, "GUI canvas'ı görmeli")
  ok(not vim.bo[session.canvas.buf].buflisted, "proxy listelenmemeli")
  eq(last("source").text, table.concat(DOC, "\n"))
  local create
  for _, ev in ipairs(recorded) do
    create = ev.kind == "create_canvas" and ev.payload or create
  end
  eq(create.argv, { "true", "--markdown", "--", path })
end)

test("i/yaz/Esc/dd/Esc döngüsü ve canlı güncelleme", function()
  local buf, win = open(file("döngü.md", DOC))
  local session = markdown.get(buf)
  keys("i")
  eq(markdown.mode(win), "text")
  eq(shown_buf(win), buf, "metin görünmeli")
  keys("<Esc><Esc>")
  eq(markdown.mode(win), "preview")
  keys("iXY<Esc>")
  eq(markdown.mode(win), "text", "ilk Esc metinde kalır")
  eq(lines(buf)[1], "XY# Bir")
  keys("jjdd")
  eq(#lines(buf), 6)
  keys("u")
  eq(#lines(buf), 7)
  keys("dd<Esc>")
  eq(markdown.mode(win), "preview")
  eq(shown_buf(win), session.canvas.buf)
  eq(last("source").text, table.concat(lines(buf), "\n"), "kaydedilmemiş son metin")
  eq(last("cursor").byte, vim.api.nvim_buf_get_offset(buf, vim.fn.line(".") - 1) + vim.fn.col(".") - 1)
  ok(vim.bo[buf].modified)
end)

test("a, A, o, <CR> ve kullanıcının Esc eşlemesi", function()
  local count = 0
  vim.keymap.set("n", "<Esc>", function()
    count = count + 1
  end)
  local buf, win = open(file("esc.md", DOC))
  keys("o<Esc>")
  eq(#lines(buf), 8)
  eq(count, 0, "insert'teki Esc normal eşlemeyi çalıştırmaz")
  eq(markdown.mode(win), "text")
  keys("<Esc>")
  eq(count, 1, "önce kullanıcının eşlemesi")
  eq(markdown.mode(win), "preview")
  keys("<CR>")
  eq(markdown.mode(win), "text")
  eq(vim.api.nvim_get_mode().mode, "n")
  vim.cmd("normal! gg0")
  vim.wait(20)
  keys("<Esc>")
  keys("A!<Esc>")
  eq(lines(buf)[1], "# Bir!")
  vim.keymap.del("n", "<Esc>")
  vim.keymap.set("n", "<Esc>", ":let g:md_esc = 1<CR>", { silent = true })
  keys("<Esc>")
  eq(vim.g.md_esc, 1, "rhs eşlemesi")
  eq(markdown.mode(win), "preview")
  vim.keymap.del("n", "<Esc>")
end)

test("buffer'ın kendi eşlemeleri geri gelir", function()
  local buf = open(file("harita.md", DOC))
  eq(vim.fn.maparg("j", "n", false, true).desc, "nvgui markdown")
  keys("i<Esc>")
  eq(vim.fn.maparg("j", "n"), "", "metinde önizleme tuşu kalmamalı")
  vim.keymap.set("n", "j", "gj", { buffer = buf })
  keys("<Esc>")
  eq(vim.fn.maparg("j", "n", false, true).desc, "nvgui markdown")
  keys("<CR>")
  eq(vim.fn.maparg("j", "n"), "gj")
end)

test("satır istenen açılışlar metindir", function()
  local path = file("satır.md", DOC)
  local _, win = open(path, "+5")
  eq(markdown.mode(win), "text")
  keys("<Esc>")
  eq(markdown.mode(win), "preview", "Esc ile önizlemeye")
  -- Önizlemedeyken atlama (arama, quickfix) metni gösterir.
  vim.api.nvim_win_set_cursor(win, { 3, 0 })
  vim.api.nvim_exec_autocmds("CursorMoved", {})
  eq(markdown.mode(win), "text")

  reset()
  vim.fn.setqflist({ { filename = file("qf.md", DOC), lnum = 6 } })
  vim.cmd("cfirst")
  settle()
  eq(markdown.mode(), "text")
end)

test("açılmaması gereken durumlar", function()
  local function none(msg)
    ok(markdown.mode() ~= "preview", msg)
    eq(next(vim.tbl_filter(function(ev)
      return ev.kind == "create_canvas"
    end, recorded)), nil, msg)
  end
  local big = {}
  for i = 1, 30000 do
    big[i] = string.rep("x", 40)
  end
  open(file("büyük.md", big))
  none("1 MB üstü")

  reset()
  open(file("COMMIT.md", DOC), "+setfiletype\\ gitcommit")
  vim.bo.filetype = "gitcommit"

  reset()
  markdown.setup({ auto = false })
  local _, win = open(file("kapalı.md", DOC))
  none("auto=false")
  eq(vim.fn.maparg("<Esc>", "n"), "")
  vim.cmd("Nvgui markdown")
  eq(markdown.mode(win), "preview")
  vim.cmd("Nvgui markdown")
  eq(markdown.mode(win), "text")
  keys("<Esc>")
  eq(markdown.mode(win), "preview", "elle açılan pencerede Esc döner")

  reset()
  local buf = vim.fn.bufadd(file("yüzen.md", DOC))
  vim.fn.bufload(buf)
  vim.api.nvim_open_win(buf, true, { relative = "editor", row = 1, col = 1, width = 20, height = 5 })
  settle()
  none("floating")

  reset()
  vim.cmd("enew")
  vim.bo.buftype = "nofile"
  vim.bo.filetype = "markdown"
  settle()
  none("buftype")
end)

test("diff modunda metin", function()
  local a, b = file("d1.md", DOC), file("d2.md", { "x" })
  local _, win = open(a)
  vim.cmd("diffthis")
  vim.api.nvim_exec_autocmds("OptionSet", { pattern = "diff" })
  eq(markdown.mode(win), "text")
  vim.cmd("vert diffsplit " .. vim.fn.fnameescape(b))
  settle()
  eq(markdown.mode(), nil)
end)

test("bölme: biri metin biri önizleme; tıklama metne gider", function()
  local buf, left = open(file("böl.md", DOC))
  vim.cmd("vsplit")
  settle()
  local right = vim.api.nvim_get_current_win()
  eq(markdown.mode(right), "preview", "bölme durumu devralır")
  keys("<CR>")
  eq(markdown.mode(right), "text")
  eq(markdown.mode(left), "preview")
  local session = markdown.get(buf)
  eq(shown_buf(left), session.canvas.buf)
  eq(shown_buf(right), buf)
  vim.api.nvim_set_current_win(left)
  settle()
  producer(session, { type = "jump", path = session.path, line = 4, col = 0 })
  eq(vim.api.nvim_get_current_win(), right)
  eq(vim.api.nvim_win_get_cursor(right), { 5, 0 })
  -- Metin penceresindeki imleç önizlemeye iletilir, kaydırma yanıtı uygulanır.
  recorded = {}
  vim.api.nvim_exec_autocmds("CursorMoved", { buffer = buf })
  settle()
  eq(last("cursor").byte, vim.api.nvim_buf_get_offset(buf, 4))
  producer(session, { type = "scroll", y = 120 })
  eq(require("nvgui.canvas")._view(session.canvas.buf, left).scroll_y, 120)
end)

test("tek tık imleci taşır, çift tık metni açar; görünen satır kullanılır", function()
  local buf, win = open(file("tık.md", DOC))
  local session = markdown.get(buf)
  producer(session, { type = "jump", path = session.path, line = 5, col = 0 })
  eq(markdown.mode(win), "preview")
  vim.api.nvim_exec_autocmds("CursorMoved", {})
  eq(markdown.mode(win), "preview", "tıklama atlama sayılmaz")
  producer(session, { type = "jump", path = session.path, line = 5, col = 0 })
  eq(markdown.mode(win), "text")
  eq(vim.api.nvim_win_get_cursor(win), { 6, 0 })
  keys("<Esc>")
  producer(session, { type = "view", first = 2, last = 3 })
  keys("<CR>")
  eq(vim.api.nvim_win_get_cursor(win), { 3, 0 }, "görünmeyen imleç görünen satıra")
end)

test("uyarılar tanıya ve winbar'a yazılır, metinde kalkar", function()
  local buf, win = open(file("uyarı.md", DOC))
  local session = markdown.get(buf)
  producer(session, {
    type = "diagnostics",
    items = { { line = 2, message = "formül %s\nçevrilemedi", severity = "warning" } },
  })
  eq(#vim.diagnostic.get(buf), 1)
  ok(vim.wo[win].winbar:find("3. satır", 1, true), vim.wo[win].winbar)
  keys("<CR>")
  eq(vim.wo[win].winbar, "")
end)

test(":w, :bd ve süreç ölümü", function()
  local path = file("yaz.md", DOC)
  local buf = open(path)
  local session = markdown.get(buf)
  vim.api.nvim_buf_set_lines(buf, 0, 1, false, { "# Yeni" })
  vim.wait(60)
  ok(last("source").text:find("# Yeni", 1, true), "önizlemede canlı güncelleme")
  ok(not pcall(vim.cmd, "bdelete"), "kaydedilmemiş buffer silinmemeli")
  vim.cmd("write")
  eq(vim.fn.readfile(path)[1], "# Yeni")
  vim.cmd("bdelete")
  settle()
  eq(markdown.get(buf), nil)
  ok(not vim.api.nvim_buf_is_valid(session.canvas.buf), "canvas silinmeli")
  eq(vim.fn.maparg("<ScrollWheelUp>", "n"), "")

  local buf2, win2 = open(file("öl.md", DOC))
  local s2 = markdown.get(buf2)
  require("nvgui")._on_state(s2.canvas.buf, "Failed", { error = "x" })
  settle()
  eq(markdown.get(buf2), nil)
  eq(markdown.mode(win2), "text")
  eq(shown_buf(win2), buf2)
end)

test("önizlemede düzenleme tuşları metni değiştirmez; dış düzenleme ve leader çalışır", function()
  local here = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h")
  local path = file("kilit.md", DOC)
  local child = vim.fn.jobstart(
    { vim.v.progpath, "--clean", "-n", "--embed", "--headless", "-u", "NONE", "--cmd", "set rtp+=" .. vim.fn.fnamemodify(here, ":h:h") },
    { rpc = true }
  )
  local function lua(code, ...)
    return vim.rpcrequest(child, "nvim_exec_lua", code, { ... })
  end
  local function input(s)
    vim.rpcrequest(child, "nvim_input", s)
    vim.wait(25)
  end
  local function state()
    return lua([[return { lines = vim.api.nvim_buf_get_lines(0, 0, -1, false), tick = vim.b.changedtick,
      mode = require("nvgui.markdown").mode(), vim = vim.api.nvim_get_mode().mode, modified = vim.bo.modified,
      modifiable = vim.bo.modifiable, undo = vim.fn.undotree().seq_cur }]])
  end
  local good, err = pcall(function()
    lua("dofile(...)", here .. "/markdown_keys_child.lua")
    lua("vim.cmd.edit(vim.fn.fnameescape(...))", path)
    vim.wait(100)
    -- Geri alınacak ve yinelenecek bir değişiklik ile dolu yazmaç ve makro.
    lua([[vim.api.nvim_buf_set_lines(0, -1, -1, false, { "altı 7" })
      vim.fn.setreg('"', "YAPIŞTIR\n", "l") vim.fn.setreg("q", "ddx")]])
    vim.wait(50)
    local before = state()
    eq(before.mode, "preview")
    -- Her dizi ayrı; sonunda <Esc> bekleyen komutu bırakır.
    local sequences = {
      "dd", "dw", "D", "x", "X", "cc", "cw", "C", "s", "S", "rz", "R", "p", "P", '"qp', "J", "~", ">>", "<lt><lt>",
      "==", "guu", "gUU", "g~~", "gJ", "gp", "gP", "&", "g&", ".", "u", "U", "<C-r>", "<C-a>", "<C-x>", "<Del>",
      "gi", "gI", "gR", "gqq", "gww", "gcc", "]<Space>", "[<Space>", "!!", "vd", "Vd", "<C-v>x", "gvd", "@q", "Q",
      "3dd", '"add', "g??", "gwip", "z=", "g<C-a>",
      "ciw", "diw", "daw", "cit", "ci(", "ct.", "viw", "vip", "Vjd", "vjjd", "gwip", "gqap", "guiw", "g?iw", ">ip", "d3w",
      "3rz", "@@", "gcip", "!ip",
    }
    for _, seq in ipairs(sequences) do
      lua("notices = {}")
      input(seq)
      input("<Esc>")
      local now = state()
      eq(now.lines, before.lines, seq .. " metni değiştirdi")
      eq(now.tick, before.tick, seq .. " changedtick")
      eq({ now.mode, now.vim, now.modifiable, now.modified, now.undo }, { "preview", "n", true, true, before.undo }, seq)
      ok(not lua("return vim.v.errmsg"):find("E21", 1, true), seq .. ": ham E21")
    end
    lua("notices = {}")
    input("dd")
    ok(lua("return notices[1]"):find("önizlemede metin değişmez", 1, true))
    lua("notices = {}")
    -- Eşlenmemiş düzenleme komutu (ex: `gr{char}`) kilide takılır.
    input("grz")
    input("<Esc>")
    vim.wait(50)
    eq(state().lines, before.lines)
    ok((lua("return notices[1]") or ""):find("önizlemede metin değişmez", 1, true), "kilit iletisi yok")

    -- Arama ve kopyalama.
    lua("vim.fn.setreg('\"', '')")
    input("yy")
    eq(lua("return vim.fn.getreg('\"')"), "# Bir\n")
    -- Tekerlek: kullanıcının eşlemesi yerine önizleme kayar.
    lua([[_G.panned = 0 local s = require("nvgui.markdown").get() s.canvas.pan = function() panned = panned + 1 end]])
    lua("vim.api.nvim_input_mouse('wheel', 'down', '', 0, 2, 2)")
    vim.wait(60)
    eq(lua("return { panned, user }"), { 1, 0 })

    -- Leader eşlemesi ve komutlar metni değiştirebilir, mod önizleme kalır.
    input("sf")
    vim.wait(50)
    eq(lua("return user"), 1, "leader eşlemesi çalışmadı")
    eq(state().lines[#state().lines], "leader")
    input(":%s/leader/komut/<CR>")
    vim.wait(50)
    eq({ state().lines[#state().lines], state().mode }, { "komut", "preview" })
    input(":w<CR>")
    vim.wait(50)
    eq({ state().modified, vim.fn.readfile(path)[#before.lines + 1] }, { false, "komut" })
    lua("vim.api.nvim_buf_set_lines(0, -1, -1, false, { 'api' })")
    eq(state().lines[#state().lines], "api")
    input(":e!<CR>")
    vim.wait(80)
    eq(state().lines[#state().lines], "komut")

    -- Aynı buffer'ın metin bölmesi düzenlenebilir; undo sağlam.
    input(":vsplit<CR>")
    vim.wait(80)
    input(":1<CR>")
    vim.wait(50)
    eq(state().mode, "text")
    input("0iZ<Esc>")
    eq(state().lines[1]:sub(1, 1), "Z")
    input("u")
    eq(state().lines[1], "# Bir")
    input("dd")
    eq(state().lines[1], "")
    input("u")
    input("<C-w>w")
    vim.wait(50)
    eq(state().mode, "preview")
    input("dd")
    eq({ state().lines[1], state().modifiable }, { "# Bir", true })
    input("<C-w>w")
    vim.wait(50)
    input("x")
    eq(state().lines[1], " Bir")
  end)
  vim.fn.jobstop(child)
  if not good then
    error(err, 0)
  end
end)

test(":Nvgui zoom: önizleme büyütülmüş sekmede de önizleme", function()
  local buf, win = open(file("buyut.md", DOC))
  eq(markdown.mode(win), "preview")
  vim.cmd("runtime plugin/nvgui.lua")
  require("nvgui.zoom").toggle()
  settle()
  local big = vim.api.nvim_get_current_win()
  ok(big ~= win)
  eq(markdown.mode(big), "preview")
  eq(shown_buf(big), markdown.get(buf).canvas.buf)
  keys("i")
  keys("<Esc>")
  require("nvgui.zoom").toggle()
  settle()
  eq(vim.api.nvim_get_current_win(), win)
  eq(markdown.mode(win), "preview")
end)

test(":e +120 metin açar ve imleç 120'de", function()
  local long = {}
  for i = 1, 200 do
    long[i] = "satır " .. i
  end
  local buf, win = open(file("uzun.md", long), "+120")
  eq(markdown.mode(win), "text")
  eq(vim.api.nvim_win_get_cursor(win)[1], 120)
  eq(markdown.get(buf), nil)
end)

test("dışa aktarım: argümanlar, kaydedilmemiş metin, hata", function()
  local script = root .. "/sahte üretici"
  local seen = root .. "/görülen"
  vim.fn.writefile({
    "#!/bin/sh",
    'printf "%s\\n" "$@" > "' .. seen:gsub("`", "\\`") .. '"',
    'out="$4"; cat > "$out"',
  }, script)
  vim.fn.setfperm(script, "rwxr-xr-x")
  local path = file("-dışa 'a'.md", DOC)
  local buf = open(path)
  markdown.setup({ cmd = script })
  vim.api.nvim_buf_set_lines(buf, 0, 1, false, { "kaydedilmedi" })
  local out = root .. "/çıktı dosyası.pdf"
  eq(markdown.command({ "export", out:match("^(.-) [^ ]*$"), out:match(" ([^ ]*)$") }), out)
  ok(vim.wait(3000, function()
    return notices[#notices] and notices[#notices]:find("PDF yazıldı", 1, true)
  end), vim.inspect(notices))
  eq(vim.fn.readfile(out)[1], "kaydedilmedi")
  eq(vim.fn.readfile(seen), { "--markdown", "--stdin", "--pdf", out, "--", path })
  eq(markdown.export(root .. "/a.md"), false, ".pdf dışı reddedilir")
  eq(vim.fn.readfile(path), DOC)
end)

test("sync.notify: replaced ve boş tablo empty_dict gönderir", function()
  local sync = require("nvgui.sync")
  local orig = vim.rpcnotify
  local sent = {}
  vim.rpcnotify = function(chan, method, kind, payload)
    sent[#sent + 1] = { chan = chan, method = method, kind = kind, payload = payload }
    return 1
  end
  local good, err = pcall(function()
    local empty_bin = vim.mpack.encode(vim.empty_dict())
    eq(sync.notify("replaced"), true)
    eq(sync.notify("replaced", {}), true)
    eq(sync.notify("win_buf", { win = 1, buf = 2 }), true)
    eq(#sent, 3)
    eq(sent[1].kind, "replaced")
    eq(vim.mpack.encode(sent[1].payload), empty_bin, "nil payload empty_dict olmalı")
    eq(sent[2].kind, "replaced")
    eq(vim.mpack.encode(sent[2].payload), empty_bin, "boş tablo empty_dict olmalı")
    eq(sent[3].payload, { win = 1, buf = 2 })
  end)
  vim.rpcnotify = orig
  if not good then
    error(err, 0)
  end
end)

test("önizleme açıldıktan sonra eklenen buffer-local eşleme korunur", function()
  local buf, win = open(file("sonra_harita.md", DOC))
  local called = 0
  local custom = function()
    called = called + 1
  end
  local custom2 = function()
    called = called + 10
  end
  eq(vim.fn.maparg("k", "n", false, true).desc, "nvgui markdown")
  vim.keymap.set("n", "j", custom, { buffer = buf, desc = "kullanıcı" })
  keys("i<Esc>")
  eq(markdown.mode(win), "text")
  eq(vim.fn.maparg("k", "n"), "", "bizim eşlememiz kalkmalı")
  eq(vim.fn.maparg("j", "n", false, true).callback, custom, "sonradan eklenen eşleme korunmalı")
  keys("j")
  eq(called, 1)
  keys("<Esc>")
  eq(markdown.mode(win), "preview")
  eq(vim.fn.maparg("k", "n", false, true).desc, "nvgui markdown")
  eq(vim.fn.maparg("j", "n", false, true).desc, "nvgui markdown")
  vim.keymap.set("n", "l", custom2, { buffer = buf, desc = "kullanıcı2" })
  -- `:bdelete` buffer eşlemelerini zaten siler; önizleme kapanınca geri gelmeliler.
  markdown.edit(win)
  settle()
  local after_j, after_l
  vim.api.nvim_buf_call(buf, function()
    after_j = vim.fn.maparg("j", "n", false, true)
    after_l = vim.fn.maparg("l", "n", false, true)
  end)
  eq(after_j.callback, custom, "kapanışta kaydedilen eşleme geri gelmeli")
  eq(after_l.callback, custom2, "kapanışta sonradan eklenen eşleme korunmalı")
end)

test("remap=true <Esc> ve <ScrollWheelDown> E223 üretmez", function()
  local prev_esc = vim.g.md_remap_esc
  local prev_buf_esc = vim.g.md_buf_esc
  local prev_wheel = vim.g.md_remap_wheel
  local prev_getmousepos = vim.fn.getmousepos
  local good, err = pcall(function()
    vim.g.md_remap_esc = 0
    vim.g.md_buf_esc = 0
    vim.g.md_remap_wheel = 0

    vim.keymap.set("n", "<Esc>", "<Cmd>let g:md_remap_esc = g:md_remap_esc + 1<CR><Esc>", { remap = true })
    local buf, win = open(file("remap_esc.md", DOC))
    keys("i<Esc>")
    eq(markdown.mode(win), "text")
    vim.v.errmsg = ""
    keys("<Esc>")
    ok(not vim.v.errmsg:find("E223", 1, true), "global Esc E223: " .. vim.v.errmsg)
    eq(vim.g.md_remap_esc, 1)
    eq(markdown.mode(win), "preview")
    eq(vim.fn.maparg("<Esc>", "n", false, true).noremap, 0, "global Esc remap=true geri gelmeli")
    vim.keymap.del("n", "<Esc>")

    vim.keymap.set(
      "n",
      "<Esc>",
      "<Cmd>let g:md_buf_esc = g:md_buf_esc + 1<CR><Esc>",
      { buffer = buf, remap = true }
    )
    keys("i<Esc>")
    eq(markdown.mode(win), "text")
    vim.v.errmsg = ""
    keys("<Esc>")
    ok(not vim.v.errmsg:find("E223", 1, true), "buffer Esc E223: " .. vim.v.errmsg)
    eq(vim.g.md_buf_esc, 1)
    eq(markdown.mode(win), "preview")
    local b_esc = vim.fn.maparg("<Esc>", "n", false, true)
    eq({ b_esc.buffer, b_esc.noremap }, { 1, 0 }, "buffer Esc geri gelmeli")

    local long = {}
    for i = 1, 40 do
      long[i] = "satır " .. i
    end
    vim.cmd("vsplit | enew")
    local other = vim.api.nvim_get_current_win()
    vim.api.nvim_buf_set_lines(0, 0, -1, false, long)
    vim.api.nvim_win_set_cursor(other, { 1, 0 })
    vim.api.nvim_set_current_win(win)
    settle()
    vim.fn.getmousepos = function()
      return { winid = other }
    end
    vim.keymap.set(
      "n",
      "<ScrollWheelDown>",
      "<Cmd>let g:md_remap_wheel = g:md_remap_wheel + 1<CR><ScrollWheelDown>",
      { remap = true }
    )
    vim.v.errmsg = ""
    keys("<ScrollWheelDown>")
    ok(not vim.v.errmsg:find("E223", 1, true), "ScrollWheelDown E223: " .. vim.v.errmsg)
    eq(vim.g.md_remap_wheel, 1)
    local g_wheel
    for _, m in ipairs(vim.api.nvim_get_keymap("n")) do
      if m.lhs == "<ScrollWheelDown>" then
        g_wheel = m
      end
    end
    ok(g_wheel ~= nil, "global ScrollWheelDown geri gelmeli")
    eq(g_wheel.noremap, 0, "global ScrollWheelDown remap=true kalmalı")
    eq(vim.fn.maparg("<ScrollWheelDown>", "n", false, true).desc, "nvgui markdown")
  end)
  vim.fn.getmousepos = prev_getmousepos
  pcall(vim.keymap.del, "n", "<Esc>")
  pcall(vim.keymap.del, "n", "<ScrollWheelDown>")
  vim.g.md_remap_esc = prev_esc
  vim.g.md_buf_esc = prev_buf_esc
  vim.g.md_remap_wheel = prev_wheel
  if not good then
    error(err, 0)
  end
end)

test("iptal edilen operatör operatorfunc'ı geri yükler", function()
  local prev = vim.go.operatorfunc
  local prev_fn = _G.md_test_op
  local noop = "v:lua.require'nvgui.markdown'._noop"
  local good, err = pcall(function()
    _G.md_test_op = function() end
    vim.go.operatorfunc = "v:lua.md_test_op"
    open(file("opfunc.md", DOC))
    local op = vim.fn.maparg("d", "n", false, true).callback
    ok(type(op) == "function", "d eşlemesi olmalı")

    eq(op(), "g@")
    eq(vim.go.operatorfunc, noop)
    vim.api.nvim_exec_autocmds("SafeState", {})
    eq(vim.go.operatorfunc, "v:lua.md_test_op", "SafeState operatorfunc'ı geri yüklemeli")

    eq(op(), "g@")
    eq(vim.go.operatorfunc, noop)
    nvgui._detach(42)
    eq(vim.go.operatorfunc, "v:lua.md_test_op", "guard(false) operatorfunc'ı geri yüklemeli")
  end)
  vim.go.operatorfunc = prev
  _G.md_test_op = prev_fn
  if not good then
    error(err, 0)
  end
end)

test("canvas._on_viewport yalnızca penceredeki etkin buffer'ı günceller", function()
  local canvas = require("nvgui.canvas")
  local win = vim.api.nvim_get_current_win()
  local cv1 = canvas.new({ argv = { "true" }, placement = "current" })
  cv1:pan(50, 60, win)
  eq(cv1:view(win), { scroll_x = 50, scroll_y = 60, zoom = 1.0 })

  local cv2 = canvas.new({ argv = { "true" }, placement = "current" })
  eq(require("nvgui.sync").win_buf(win), cv2.buf)
  eq(nvgui._on_viewport(win, 12, 34, 2.0), true)
  eq(cv2:view(win), { scroll_x = 12, scroll_y = 34, zoom = 2.0 })
  eq(cv1:view(win), { scroll_x = 50, scroll_y = 60, zoom = 1.0 }, "eski canvas ezilmemeli")

  vim.cmd("enew")
  nvgui.sync()
  eq(nvgui._on_viewport(win, 99, 88, 3.0), false, "sıradan buffer'da güncellenmemeli")
  eq(cv2:view(win), { scroll_x = 12, scroll_y = 34, zoom = 2.0 })
  eq(cv1:view(win), { scroll_x = 50, scroll_y = 60, zoom = 1.0 })
end)

test("uyarı varken bölünen pencerede uyarı winbar'ı temizlenir", function()
  local buf, left = open(file("uyari_bol.md", DOC))
  local session = markdown.get(buf)
  producer(session, {
    type = "diagnostics",
    items = { { line = 1, message = "uyarı", severity = "warning" } },
  })
  ok(vim.wo[left].winbar:find("2. satır", 1, true), vim.wo[left].winbar)
  vim.cmd("vsplit")
  settle()
  local right = vim.api.nvim_get_current_win()
  ok(vim.wo[right].winbar:find("2. satır", 1, true), vim.wo[right].winbar)
  keys("<CR>")
  eq(markdown.mode(right), "text")
  eq(vim.wo[right].winbar, "", "yeni bölmede winbar temizlenmeli")
  ok(vim.wo[left].winbar:find("2. satır", 1, true), "diğer bölmede uyarı kalmalı")

  vim.api.nvim_set_current_win(left)
  vim.cmd("vsplit")
  vim.cmd("diffthis")
  settle()
  local diff_win = vim.api.nvim_get_current_win()
  eq(vim.wo[diff_win].winbar, "", "diff bölmesinde winbar temizlenmeli")
end)

test("diff, süreç çökmesi ve Esc buffer değişimi metin Esc'ini yanlış çalıştırmaz", function()
  local _, win = open(file("md7_diff.md", DOC))
  keys("i<Esc>")
  eq(markdown.mode(win), "text")
  eq(vim.fn.maparg("<Esc>", "n", false, true).desc, "nvgui markdown")
  vim.cmd("diffthis")
  vim.api.nvim_exec_autocmds("OptionSet", { pattern = "diff" })
  eq(vim.fn.maparg("<Esc>", "n"), "", "diff'te Esc kalkmalı")
  keys("<Esc>")
  eq(markdown.mode(win), "text")
  vim.cmd("diffoff!")

  reset()
  local buf2, left = open(file("md7_cok.md", DOC))
  vim.cmd("vsplit")
  settle()
  local right = vim.api.nvim_get_current_win()
  local s2 = markdown.get(buf2)
  require("nvgui")._on_state(s2.canvas.buf, "Failed", { error = "boom" })
  settle()
  eq(markdown.get(buf2), nil)
  eq(markdown.mode(left), "text")
  eq(markdown.mode(right), "text")
  eq(vim.fn.maparg("<Esc>", "n"), "", "çökme sonrası Esc kalkmalı")
  keys("<Esc>")
  eq(markdown.get(buf2), nil, "çökme sonrası Esc önizlemeyi yeniden açmamalı")

  reset()
  markdown.setup({ auto = false })
  local b2 = open(file("md7_b.md", DOC))
  eq(markdown.get(b2), nil)
  local b1, w = open(file("md7_a.md", DOC))
  ok(markdown.preview(w), "elle önizleme açılmalı")
  local good, err = pcall(function()
    vim.keymap.set("n", "<Esc>", function()
      vim.api.nvim_win_set_buf(0, b2)
    end)
    keys("i<Esc>")
    eq(vim.api.nvim_get_current_buf(), b1)
    eq(markdown.mode(w), "text")
    keys("<Esc>")
    eq(vim.api.nvim_get_current_buf(), b2)
    eq(markdown.get(b2), nil, "yeni buffer önizlemeye geçmemeli")
  end)
  pcall(vim.keymap.del, "n", "<Esc>")
  if not good then
    error(err, 0)
  end
end)

test("GUI ayrılınca önizleme tuşları ve kilit kalkar, bağlanınca geri gelir ve kaynak gönderilir", function()
  local buf, win = open(file("detach.md", DOC))
  local session = markdown.get(buf)
  ok(session, "oturum olmalı")
  eq(vim.fn.maparg("j", "n", false, true).desc, "nvgui markdown")
  ok(#vim.api.nvim_get_autocmds({ group = "nvgui_markdown_lock" }) > 0, "kilit aktif olmalı")

  vim.api.nvim_buf_set_lines(buf, 0, 1, false, { "# Kaydedilmemiş" })
  eq(nvgui._detach(42), true)
  eq(vim.fn.maparg("j", "n"), "", "ayrıkken önizleme tuşu kalkmalı")
  eq(vim.fn.maparg("i", "n"), "", "ayrıkken i eşlemesi kalkmalı")
  eq(#vim.api.nvim_get_autocmds({ group = "nvgui_markdown_lock" }), 0, "ayrıkken kilit kalkmalı")

  vim.api.nvim_buf_set_lines(buf, 0, 1, false, { "# Ayrıkken düzenlendi" })
  vim.api.nvim_win_set_cursor(win, { 3, 0 })
  vim.api.nvim_exec_autocmds("CursorMoved", {})

  recorded = {}
  nvgui._attach(99, {})
  settle()
  eq(markdown.mode(win), "preview", "bağlanınca önizleme korunmalı")
  eq(vim.fn.maparg("j", "n", false, true).desc, "nvgui markdown", "önizleme tuşu geri gelmeli")
  ok(#vim.api.nvim_get_autocmds({ group = "nvgui_markdown_lock" }) > 0, "kilit geri gelmeli")
  eq(last("source").text, table.concat(lines(buf), "\n"), "kaydedilmemiş metin gönderilmeli")
  eq(lines(buf)[1], "# Ayrıkken düzenlendi")
end)

local failed = 0
for _, t in ipairs(tests) do
  reset()
  local good, err = pcall(t.fn)
  if good then
    print("OK: " .. t.name)
  else
    failed = failed + 1
    print("HATA: " .. t.name .. ": " .. tostring(err))
  end
end
vim.fn.delete(root, "rf")
if failed > 0 then
  os.exit(1)
end
