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
