-- :Nvgui diff: gerçek git deposu, sahte GUI bağlantısı.
local gui = require("nvgui")
local api, uv = vim.api, vim.uv
local notes, sent = {}, {}
vim.notify = function(msg) table.insert(notes, msg) end

local root = vim.fn.tempname() .. " depo"
vim.fn.mkdir(root .. "/alt klasör", "p")
root = uv.fs_realpath(root)
local function git(...)
  local out = vim.system({ "git", "-C", root, ... }, { env = { GIT_CONFIG_GLOBAL = "/dev/null" } }):wait()
  assert(out.code == 0, table.concat({ ... }, " ") .. ": " .. out.stderr)
  return out.stdout
end
local function write(rel, data)
  local f = assert(io.open(root .. "/" .. rel, "wb"))
  f:write(data)
  f:close()
end
local function read(path)
  local f = assert(io.open(path, "rb"), path)
  local data = f:read("*a")
  f:close()
  return data
end

git("init", "-q", "-b", "main")
git("config", "user.name", "t")
git("config", "user.email", "t@example.invalid")
local weird = "alt klasör/boş luk `touch PATLADI` 'tek' \"çift\" şğİ.png"
write("a.png", "BIR\0\r\n\255")
write("-eksi.png", "eksi-1")
write(weird, "tuhaf-1")
write("silinen.png", "silinecek")
write("tasinan.png", string.rep("taşınan içerik\n", 20))
write("lfs.png", "version https://git-lfs.github.com/spec/v1\noid sha256:00\nsize 1\n")
write("not.txt", "metin")
write(".gitattributes", "*.png diff=iz\n")
git("add", "-A")
git("commit", "-q", "-m", "bir")
write("a.png", "IKI\0\n")
git("commit", "-q", "-a", "-m", "iki")
write("a.png", "ÜÇ çalışma ağacı")
write("-eksi.png", "eksi-2")
write(weird, "tuhaf-2")
assert(os.remove(root .. "/silinen.png"))
git("mv", "tasinan.png", "yeni ad.png")
write("yeni.png", "yeni dosya")

-- textconv ve dış diff çalıştırılırsa iz bırakır; GIT_* ortamı dikkate alınmamalı.
git("config", "diff.iz.textconv", "touch " .. root .. "/CALISTI; cat")
git("config", "diff.external", "touch " .. root .. "/CALISTI")
vim.env.GIT_DIR = "/yok"
vim.env.GIT_EXTERNAL_DIFF = "touch " .. root .. "/CALISTI"

vim.cmd("cd " .. vim.fn.fnameescape(root))
vim.cmd("Nvgui diff a.png")
assert(notes[#notes]:find("GUI bağlı değil"), vim.inspect(notes))
vim.rpcnotify = function(_, _, kind, payload)
  table.insert(sent, { kind, payload })
  return 1
end
gui._attach(42, { canvas = true })

local function last(kind)
  for i = #sent, 1, -1 do
    if sent[i][1] == kind then
      return sent[i][2]
    end
  end
end
local function keys(k)
  api.nvim_feedkeys(vim.keycode(k), "mx", false)
end
local function opened(args)
  local before, tabs = #notes, #api.nvim_list_tabpages()
  sent = {}
  require("nvgui.diff").open(args)
  assert(#notes == before, vim.inspect(notes))
  local payload = assert(last("create_canvas"), "canvas açılmadı")
  assert(#api.nvim_list_tabpages() == tabs + 1)
  assert(last("canvas_drag").enabled)
  assert(payload.argv[1] == "nvgui-diff" and #payload.argv == 3, vim.inspect(payload.argv))
  return payload.argv[2], payload.argv[3], payload.buf
end
local function close(key, tmpfile)
  keys(key)
  assert(vim.wait(1000, function() return #gui.list() == 0 end), "canvas kapanmadı")
  assert(vim.wait(1000, function() return #api.nvim_list_tabpages() == 1 end) or key == ":q<CR>")
  if tmpfile then
    assert(vim.wait(1000, function() return not uv.fs_stat(vim.fs.dirname(tmpfile)) end), "geçici dizin kaldı")
  end
end
local function refused(args, part)
  local before = #notes
  sent = {}
  require("nvgui.diff").open(args)
  assert(#notes == before + 1 and notes[#notes]:find(part, 1, true), part .. " / " .. vim.inspect(notes))
  assert(not notes[#notes]:find("\n"), "çok satırlı ileti")
  assert(not last("create_canvas") and #api.nvim_list_tabpages() == 1)
end

-- HEAD ↔ çalışma ağacı.
local old, new = opened({ "a.png" })
assert(read(old) == "IKI\0\n" and new == root .. "/a.png")
assert(uv.fs_stat(vim.fs.dirname(old)).mode % 512 == tonumber("700", 8))
close("q", old)

-- Tek sürüm ve iki sürüm.
old, new = opened({ "HEAD~1", "a.png" })
assert(read(old) == "BIR\0\r\n\255" and new == root .. "/a.png")
close("<Esc>", old)
old, new = opened({ "HEAD~1", "HEAD", "a.png" })
assert(read(old) == "BIR\0\r\n\255" and read(new) == "IKI\0\n" and new ~= root .. "/a.png")
close("q", old)

-- Geçerli dosya, komut satırından; `q` yerine :q de sekmeyi ve süreci kapatır.
vim.cmd("edit -eksi.png")
old, new = opened({})
assert(read(old) == "eksi-1" and new == root .. "/-eksi.png")
close(":q<CR>", old)
old = opened({ "-eksi.png" })
assert(read(old) == "eksi-1")
close("q", old)
old, new = opened({ weird })
assert(read(old) == "tuhaf-1" and read(new) == "tuhaf-2")
close("q", old)
assert(not uv.fs_stat(root .. "/PATLADI") and not uv.fs_stat(root .. "/alt klasör/PATLADI"))

-- Başka klasörden, mutlak yolla.
vim.cmd("cd /")
old = opened({ root .. "/a.png" })
assert(read(old) == "IKI\0\n")
close("q", old)
vim.cmd("cd " .. vim.fn.fnameescape(root))

-- Silinen, yeni ve yeniden adlandırılan dosya.
old, new = opened({ "silinen.png" })
assert(read(old) == "silinecek" and new == "-")
close("q", old)
old, new = opened({ "yeni.png" })
assert(old == "-" and new == root .. "/yeni.png")
close("q")
for _, name in ipairs({ "yeni ad.png", "tasinan.png" }) do
  old, new = opened({ name })
  assert(read(old):find("taşınan") and new == root .. "/yeni ad.png", old .. " " .. new)
  close("q", old)
end

-- Tuşlar üreticiye gider, durum winbar'a yazılır.
local buf
old, new, buf = opened({ "a.png" })
sent = {}
keys("123<Tab>hjklJK+-zZ0=")
keys("i<CR>gGG<C-d>")
local got = {}
for _, m in ipairs(sent) do
  assert(m[1] == "canvas_message", "beklenmeyen bildirim " .. m[1])
  got[#got + 1] = m[2].data
end
assert(table.concat(got, " ") == "1 2 3 Tab h j k l J K + - z Z 0 0", table.concat(got, " "))
gui._on_message(buf, vim.json.encode({ view = 3, percent = 12.5, threshold = 20, page = 2, pages = 3, missing = "old", error = vim.NIL }))
local bar = vim.wo.winbar
for _, part in ipairs({ "3 fark", "%%12.50 değişti", "eşik 20", "sayfa 2/3", "HEAD: bu sürümde yok", "HEAD ↔ çalışma ağacı" }) do
  assert(bar:find(part, 1, true), part .. " yok: " .. bar)
end
gui._on_message(buf, "bozuk{")
assert(vim.wo.winbar == bar)
close("q", old)

-- Resim görüntüleyicideyken geçerli dosya.
vim.cmd("Nvgui image a.png")
assert(vim.wait(500, function() return require("nvgui.image").path(api.nvim_get_current_win()) ~= nil end))
sent = {}
require("nvgui.diff").open({})
assert(last("create_canvas").argv[3] == root .. "/a.png", vim.inspect(notes))
keys("q")
assert(vim.wait(1000, function() return #gui.list() == 1 end))
vim.cmd("bwipeout!")

refused({ "not.txt" }, "Desteklenmeyen tür")
refused({ "yok-boyle-surum", "a.png" }, "Sürüm bulunamadı")
refused({ "--output=/tmp/x", "a.png" }, "Sürüm bulunamadı")
refused({ "hic.png" }, "iki sürümde de yok")
refused({ "lfs.png" }, "Git LFS")
refused({ "/tmp/depo-disi.png" }, "git")
vim.cmd("enew")
refused({}, "dosya yok")

-- Alt modül.
vim.env.GIT_DIR, vim.env.GIT_EXTERNAL_DIFF = nil, nil
local sub = root .. "/modul.png"
git("init", "-q", sub)
local function subgit(...)
  assert(vim.system({ "git", "-C", sub, "-c", "user.name=t", "-c", "user.email=t@e.invalid", ... }, {
    env = { GIT_CONFIG_GLOBAL = "/dev/null", GIT_DIR = sub .. "/.git" },
  }):wait().code == 0)
end
subgit("commit", "-q", "--allow-empty", "-m", "s1")
git("add", "modul.png")
git("commit", "-q", "-m", "alt modül")
subgit("commit", "-q", "--allow-empty", "-m", "s2")
refused({ "modul.png" }, "Alt modül modul.png")
assert(not uv.fs_stat(root .. "/CALISTI"), "textconv ya da dış diff çalıştı")

-- clean/process/required filtreleri çalıştırılmamalı ve required=true hata vermemeli.
do
  local froot = vim.fn.tempname() .. "-filter"
  vim.fn.mkdir(froot, "p")
  froot = uv.fs_realpath(froot)
  local function fgit(...)
    local out = vim.system({ "git", "-C", froot, ... }, { env = { GIT_CONFIG_GLOBAL = "/dev/null" } }):wait()
    assert(out.code == 0, table.concat({ ... }, " ") .. ": " .. out.stderr)
    return out.stdout
  end
  local function fwrite(rel, data)
    local f = assert(io.open(froot .. "/" .. rel, "wb"))
    f:write(data)
    f:close()
  end
  local function shq(s)
    return "'" .. s:gsub("'", "'\\''") .. "'"
  end
  local ok, err = pcall(function()
    fgit("init", "-q", "-b", "main")
    fgit("config", "user.name", "t")
    fgit("config", "user.email", "t@example.invalid")
    fwrite(".gitattributes", table.concat({
      "clean.png filter=evil",
      "eski-clean.png filter=evil",
      "yeni-clean.png filter=evil",
      "proc.png filter=evil2",
    }, "\n") .. "\n")
    fwrite("clean.png", "clean-1")
    fwrite("proc.png", "proc-1")
    fwrite("eski-clean.png", string.rep("tasinan-clean\n", 20))
    fgit("add", "-A")
    fgit("commit", "-q", "-m", "bir")
    fgit("mv", "eski-clean.png", "yeni-clean.png")
    fgit("config", "filter.evil.clean", "touch " .. shq(froot .. "/CLEAN_RAN") .. "; cat")
    fgit("config", "filter.evil.required", "true")
    fgit("config", "filter.evil2.process", "touch " .. shq(froot .. "/PROC_RAN") .. "; exit 1")
    fgit("config", "filter.evil2.required", "true")
    -- Dosya stat'ı indeksten farklılaştırılır (boyut ve içerik değişir).
    fwrite("clean.png", "clean-22")
    fwrite("proc.png", "proc-22")
    fwrite("yeni-clean.png", string.rep("tasinan-clean\n", 20) .. "x")

    local o1, n1 = opened({ froot .. "/clean.png" })
    assert(read(o1) == "clean-1" and n1 == froot .. "/clean.png")
    close("q", o1)
    local o2, n2 = opened({ froot .. "/proc.png" })
    assert(read(o2) == "proc-1" and n2 == froot .. "/proc.png")
    close("q", o2)
    -- required=true hata verseydi rename bulunamaz ve o3 == "-" olurdu.
    local o3, n3 = opened({ froot .. "/yeni-clean.png" })
    assert(o3 ~= "-" and read(o3):find("tasinan-clean", 1, true) and n3 == froot .. "/yeni-clean.png", o3 .. " " .. n3)
    close("q", o3)
    assert(not uv.fs_stat(froot .. "/CLEAN_RAN"), "clean filtresi çalıştı")
    assert(not uv.fs_stat(froot .. "/PROC_RAN"), "process filtresi çalıştı")
  end)
  vim.fn.delete(froot, "rf")
  assert(ok, err)
end

-- Boyut sınırını aşan blob git show çağrılmadan reddedilir; GIT_NO_LAZY_FETCH=1 ayarlı olmalı.
do
  local diff = require("nvgui.diff")
  local real_system = vim.system
  local real_max = diff._max_bytes
  local calls = {}
  vim.system = function(cmd, opts)
    if cmd[1] == "git" then
      calls[#calls + 1] = { cmd = cmd, env = opts and opts.env or {} }
    end
    return real_system(cmd, opts)
  end
  local ok, err = pcall(function()
    vim.env.GIT_NO_LAZY_FETCH = "0"
    diff._max_bytes = 3
    refused({ "a.png" }, "boyut sınırını aşıyor")
  end)
  vim.system = real_system
  diff._max_bytes = real_max
  vim.env.GIT_NO_LAZY_FETCH = nil
  assert(ok, err)
  assert(#calls > 0, "git çağrısı yakalanmadı")
  local saw_ls_tree_l = false
  for _, call in ipairs(calls) do
    assert(call.env.GIT_NO_LAZY_FETCH == "1", "GIT_NO_LAZY_FETCH eksik: " .. vim.inspect(call.cmd))
    local sub
    for i = 1, #call.cmd - 1 do
      if call.cmd[i] == "core.fsmonitor=false" then
        sub = call.cmd[i + 1]
        break
      end
    end
    assert(sub ~= "show", "boyut sınırı aşılınca git show çağrılmamalı")
    if sub == "ls-tree" then
      for i = 1, #call.cmd do
        if call.cmd[i] == "-l" then
          saw_ls_tree_l = true
          break
        end
      end
    end
  end
  assert(saw_ls_tree_l, "ls-tree -l çağrılmadı")
end

-- uv.fs_write kısmi yazma döndürse de geçici dosyanın tüm içeriği yazılmalı.
do
  local real_write = uv.fs_write
  local writes = 0
  uv.fs_write = function(fd, chunk, offset)
    writes = writes + 1
    local part = #chunk > 2 and chunk:sub(1, 2) or chunk
    return real_write(fd, part, offset)
  end
  local o
  local ok, err = pcall(function()
    o = opened({ "a.png" })
    assert(writes == 3, "beklenen kısmi yazma sayısı 3, gelen: " .. writes)
    assert(read(o) == "IKI\0\n")
  end)
  uv.fs_write = real_write
  if o and #gui.list() > 0 then
    close("q", o)
  end
  assert(ok, err)
end

-- Pencere başka buffer'a geçtiğinde gelen durum mesajı o pencerenin winbar'ını ezmemeli.
do
  local o, _, cbuf = opened({ "a.png" })
  local win = api.nvim_get_current_win()
  local other = api.nvim_create_buf(false, true)
  local ok, err = pcall(function()
    api.nvim_win_set_buf(win, other)
    vim.wo[win][0].winbar = "baska"
    gui._on_message(cbuf, vim.json.encode({ view = 2, percent = 99, threshold = 10, page = 1, pages = 1, missing = vim.NIL, error = vim.NIL }))
    assert(vim.wo[win][0].winbar == "baska", "winbar ezildi: " .. vim.wo[win][0].winbar)
  end)
  assert(vim.wait(1000, function() return #gui.list() == 0 end), "canvas kapanmadı")
  assert(vim.wait(1000, function() return not uv.fs_stat(vim.fs.dirname(o)) end), "geçici dizin kaldı")
  if api.nvim_win_is_valid(win) and #api.nvim_list_tabpages() > 1 then
    api.nvim_win_close(win, true)
  end
  if api.nvim_buf_is_valid(other) then
    api.nvim_buf_delete(other, { force = true })
  end
  assert(ok, err)
end

-- Üretici başarısız olursa ve çıkışta artık kalmaz.
old, new, buf = opened({ "a.png" })
gui._on_state(buf, "Failed", {})
assert(vim.wait(1000, function() return #gui.list() == 0 end))
assert(vim.wait(1000, function() return not uv.fs_stat(vim.fs.dirname(old)) end))
old = opened({ "a.png" })
api.nvim_exec_autocmds("VimLeavePre", {})
assert(#gui.list() == 0 and not uv.fs_stat(vim.fs.dirname(old)))
vim.fn.delete(root, "rf")
print("OK git sürümleri, tuhaf adlar, yeniden adlandırma, LFS, alt modül, temizlik")
