-- HTML önizlemesi: sahte tarayıcıyla çizim sırası, yenileme, hata ve temizlik.
local sync, pdf = require("nvgui.sync"), require("nvgui.pdf")
local html = require("nvgui.html")
local dir = vim.uv.fs_realpath(vim.fn.tempname():match("^(.*)/")) .. "/html test"
vim.fn.mkdir(dir, "p")
local page, log, bad = dir .. "/sayfa ğ.html", dir .. "/log", dir .. "/bad"
local function write(p, t) vim.fn.writefile(vim.split(t, "\n"), p) end
local function calls() return vim.fn.filereadable(log) == 1 and vim.fn.readfile(log) or {} end
local function until_ok(what, fn) assert(vim.wait(5000, fn, 10), what .. " " .. vim.inspect(calls())) end
write(page, "<p>a")
write(dir .. "/bb", ([[#!/bin/sh
echo "$*" >> '%s'
[ -e '%s' ] && { echo "blood-browser: bozuk" >&2; exit 4; }
if [ "$1" = eval ]; then echo 1234; else sleep 0.1; echo "$2" > "$4"; fi]]):format(log, bad))
vim.uv.fs_chmod(dir .. "/bb", 448)

local notes, attached = {}, {}
vim.cmd("runtime plugin/nvgui.lua")
vim.notify = function(m) notes[#notes + 1] = m end
html.open(page)
assert(#notes == 1 and notes[1]:find("GUI", 1, true))
sync.is_attached = function() return true end
require("nvgui").setup({ html = { cmd = "boyle-bir-program-yok" } })
html.open(page)
assert(#notes == 2 and notes[2]:find("bulunamadı", 1, true), vim.inspect(notes))
assert(not pcall(require("nvgui").setup, { html = { width = 10 } }))
require("nvgui").setup({ html = { cmd = dir .. "/bb", width = 900 } })
pdf.attach = function(win, path, opts)
  local buf = vim.api.nvim_create_buf(false, true)
  vim.api.nvim_win_set_buf(win, buf)
  attached[#attached + 1] = { win = win, path = path, buf = buf, opts = opts }
  return { buf = buf }
end

vim.cmd.edit(vim.fn.fnameescape(page))
local win = vim.api.nvim_get_current_win()
vim.cmd("Nvgui html")
until_ok("önizleme açılmadı", function() return #attached == 1 end)
local a = attached[1]
assert(vim.api.nvim_get_current_win() == win and a.win ~= win, "odak metinde kalmalı")
assert(a.path:sub(-13) == "sayfa ğ.html.pdf" or a.path:find("sayfa ğ.html.pdf", 1, true))
assert(vim.uv.fs_stat(a.path) and a.opts.reload)
assert(calls()[2]:find("--paper 900px 1235px", 1, true), calls()[2])

-- Yandaki dosya kaydedilince yeniden çizilir; çizim sürerken gelen kayıtlar birleşir.
vim.cmd.split(vim.fn.fnameescape(dir .. "/a.css"))
for _ = 1, 4 do vim.cmd("silent write!") end
until_ok("yenilenmedi", function() return #calls() == 6 end)
vim.wait(300)
assert(#calls() == 6 and #attached == 1, "gereksiz çizim " .. #calls())
vim.cmd.edit(vim.fn.tempname())
vim.cmd("silent write")
vim.wait(100)
assert(#calls() == 6, "ilgisiz dosya çizdirdi")

-- Hata bildirilir, eski görüntü durur, sonraki kayıt yeniden dener.
write(bad, "")
vim.cmd("silent edit! " .. vim.fn.fnameescape(dir .. "/a.css") .. " | silent write!")
until_ok("hata bildirilmedi", function() return notes[#notes]:find("bozuk", 1, true) end)
assert(vim.uv.fs_stat(a.path))
vim.uv.fs_unlink(bad)
local n = #calls()
vim.cmd("silent write!")
until_ok("hatadan sonra çizilmedi", function() return #calls() == n + 2 end)
vim.wait(200)

vim.api.nvim_buf_delete(a.buf, { force = true })
until_ok("geçici dizin kaldı", function() return not vim.uv.fs_stat(vim.fs.dirname(a.path)) end)
n = #calls()
vim.cmd("silent write!")
vim.wait(100)
assert(#calls() == n, "kapanan önizleme çizdirdi")

-- Canlı önizleme: WebKitGTK yoksa paket adıyla hata, varsa yanda uygulama.
local spawned = {}
require("nvgui.wayland").spawn = function(opts)
  spawned[#spawned + 1] = opts
  opts.buf = vim.api.nvim_create_buf(false, true)
  vim.api.nvim_win_set_buf(0, opts.buf)
  return opts
end
local yok = dir .. "/yok"
write(dir .. "/py", ([[#!/bin/sh
[ -e '%s' ] && { echo "desteklenmiyor: sudo dnf install webkitgtk6.0" >&2; exit 3; }
exit 0]]):format(yok))
vim.uv.fs_chmod(dir .. "/py", 448)
write(yok, "")
assert(not pcall(require("nvgui").setup, { html = { python = "" } }))
require("nvgui").setup({ html = { python = dir .. "/py" } })
vim.cmd("silent only | edit " .. vim.fn.fnameescape(page))
win = vim.api.nvim_get_current_win()
notes = {}
vim.cmd("Nvgui html --live")
until_ok("eksik paket söylenmedi", function() return notes[1] and notes[1]:find("webkitgtk6.0", 1, true) end)
assert(#spawned == 0 and #vim.api.nvim_list_wins() == 1)
vim.uv.fs_unlink(yok)
vim.cmd("Nvgui html --live " .. vim.fn.fnameescape(page))
until_ok("canlı önizleme açılmadı", function() return #spawned == 1 end)
assert(spawned[1].argv[1] == dir .. "/py" and spawned[1].argv[3] == page, vim.inspect(spawned[1].argv))
assert(vim.uv.fs_stat(spawned[1].argv[2]), "betik yok")
assert(vim.api.nvim_get_current_win() == win and #vim.api.nvim_list_wins() == 2, "odak metinde kalmalı")
vim.cmd("Nvgui html --live")
assert(#spawned == 1, "ikinci kez açıldı")
vim.api.nvim_buf_delete(spawned[1].buf, { force = true })
vim.cmd("Nvgui html --live")
assert(#spawned == 2, "kapanan önizleme yeniden açılmalı")
assert(vim.deep_equal(vim.fn.getcompletion("Nvgui html --", "cmdline"), { "--live" }))
print("test_html: tamam")
