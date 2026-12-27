-- Gerçek alt süreçler ve pencere olayları, sahte medya araçları.
local api, uv = vim.api, vim.uv
local root = vim.fn.tempname()
vim.fn.mkdir(root, "p")
vim.env.XDG_CACHE_HOME = root .. "/cache"
vim.env.NVGUI_TEST_DIR = root
vim.env.PATH = root
local function write(name, data)
  local path = root .. "/" .. name
  local f = assert(io.open(path, "wb"))
  f:write(data or "")
  f:close()
  return path
end

local function wait(msg, pred)
  assert(vim.wait(2500, pred, 5), msg)
end

local function eq(a, b)
  assert(vim.deep_equal(a, b), "Beklenen " .. vim.inspect(b) .. ", gelen " .. vim.inspect(a))
end

local function contains(text, part)
  assert(text:find(part, 1, true), vim.inspect(text) .. " içinde " .. part .. " yok")
end

local log = write("log")
local common = [[#!/bin/sh
set -eu
dir="$NVGUI_TEST_DIR"
file= map= seek= protocol=
while [ "$#" -gt 0 ]; do
  case "$1" in
    -i) shift; file=$1 ;;
    -map) shift; map=$1 ;;
    -ss) shift; seek=$1 ;;
    -protocol_whitelist) shift; protocol=$1 ;;
  esac
  shift
done
[ "$protocol" = file ] && [ -f "$file" ] || exit 2
printf '%s|%s|%s\n' "$file" "$map" "$seek" >> "$dir/log"
]]
local probe = write("ffprobe", common .. [=[
case "$file" in
  *bozuk*) exit 1 ;;
  *hata*) echo '{"streams":[false]}' ;;
  *kapak.flac)
    printf '{"format":{"tags":{"title":"%%{1+1}\\n\\u0001\\u0000\377Türkü","ARTIST":"Özne"}},"streams":[{"codec_type":"audio","codec_name":"flac"},{"index":3,"codec_type":"video","disposition":{"attached_pic":1}}]}' ;;
  *.flac) echo '{"streams":[{"codec_type":"audio","codec_name":"flac","sample_rate":"44100","tags":{"title":"Şarkı"}}]}' ;;
  *) echo '{"format":{"duration":"30"},"streams":[{"index":0,"codec_type":"video","codec_name":"vp9","width":301,"height":801}]}' ;;
esac
]=])
local ffmpeg = write("ffmpeg", common .. [=[
case "$file" in
  *sar.mkv) [ -z "$seek" ] || exit 1 ;;
  *bekle*) echo $$ > "$dir/pid"; exec /bin/sleep 6 ;;
  *gec*)
    echo $$ > "$dir/pid"
    i=0
    while [ ! -e "$dir/devam" ]; do
      i=$((i+1))
      [ "$i" -lt 300 ] || exit 1
      /bin/sleep 0.01
    done ;;
esac
printf '\211PNG\r\n\032\n\000resim'
]=])
assert(uv.fs_chmod(probe, 448))
assert(uv.fs_chmod(ffmpeg, 448))

local nvgui = require("nvgui")
local media = require("nvgui.media")
local preview = require("nvgui.preview")
local image = require("nvgui.image")
local notices, opened = {}, {}
vim.notify = function(msg)
  notices[#notices + 1] = msg
end
vim.rpcnotify = function(_, _, kind, payload)
  if kind == "canvas_message" then
    opened[#opened + 1] = vim.mpack.decode(payload.data).path
  end
  return 1
end
nvgui.setup({})
image.setup({ cmd = "/bin/true" })
nvgui._attach(42, { canvas = true })
local video, song = write("film.mkv"), write("ses.flac")
eq(media.kind(video), "video")
eq(media.kind(song), "music")
for _, path in ipairs({ "a.M3U", "a.m3u8", "a.mid", "a.MIDI", "https://a/b.mp4", write("a.ts", "G = 2") }) do
  eq(media.kind(path), nil)
end
eq(media.kind(write("b.ts", "G\0")), "video")

-- Eksik oynatıcı pencere, buffer veya ikinci bildirim bırakmaz.
local before = api.nvim_list_bufs()
for _, cmd in ipairs({ "Show " .. video, "Show " .. song, "Nvgui video " .. video, "Nvgui music " .. song }) do
  vim.cmd(cmd)
  eq(#notices, 1)
  assert(notices[1]:match("^nvgui %w+: requires mpv %(Fedora: sudo dnf install mpv%)$"), notices[1])
  notices = {}
  eq(#api.nvim_list_wins(), 1)
  eq(api.nvim_list_bufs(), before)
end
nvgui.setup({ mpv = { cmd = root .. "/oynat" } })
vim.cmd("Show " .. video)
eq(#notices, 1)
contains(notices[1], root .. "/oynat")
notices = {}

local picker = api.nvim_create_buf(false, true)
local win = api.nvim_open_win(picker, false, { relative = "editor", row = 0, col = 0, width = 60, height = 8 })
local function current()
  return api.nvim_win_get_buf(win)
end
local function lines()
  return table.concat(api.nvim_buf_get_lines(current(), 0, -1, false), "\n")
end
local function show(path)
  return assert(preview.attach(win, path))
end
local function picture(path)
  local n = #opened
  local h = show(path)
  wait("Görüntü gelmedi: " .. path, function() return #opened > n end)
  eq(current(), h.buf)
  return opened[#opened]
end
local function calls()
  return vim.fn.readfile(log)
end

nvgui.setup({ mpv = { cmd = "/bin/true" }, preview = { ffprobe = "yok" } })
show(video)
eq(lines(), "film.mkv\n\nrequires ffmpeg (Fedora: sudo dnf install ffmpeg-free)")
nvgui.setup({ preview = { ffprobe = "ffprobe", ffmpeg = "yok" } })
show(video)
eq(lines(), "film.mkv\n\nrequires ffmpeg (Fedora: sudo dnf install ffmpeg-free)")
nvgui.setup({ mpv = { cmd = "mpv" } })
show(video)
eq(lines(), "film.mkv\n\nrequires ffmpeg, mpv (Fedora: sudo dnf install ffmpeg-free mpv)")
nvgui.setup({ preview = { ffmpeg = "ffmpeg" } })
eq(#calls(), 0)

-- Son seçim tek yükleme yapar. mpv yokken de kare gelir.
for i = 1, 10 do
  show(write(i .. ".mkv"))
end
local png = picture(video)
eq(calls(), { video .. "||", video .. "|0:0|3.000" })
contains(vim.wo[win].winbar, "301x801")
contains(vim.wo[win].winbar, "0:30")
eq(uv.fs_stat(png).size, 14)
eq(picture(video), png)
eq(#calls(), 2)
local canvas = current()
nvgui._on_state(canvas, "Failed", { error = "üretici durdu" })
eq(picture(video), png)
assert(current() ~= canvas)
wait("Ölü tuval kaldı", function() return not api.nvim_buf_is_valid(canvas) end)
eq(#calls(), 2)

local seek = write("sar.mkv")
picture(seek)
eq(calls()[4], seek .. "|0:0|3.000")
eq(calls()[5], seek .. "|0:0|")
local cover = write("kapak.flac")
picture(cover)
eq(calls()[7], cover .. "|0:3|")
local bar = vim.wo[win].winbar
contains(bar, "Özne")
contains(bar, "%%{1+1}")
contains(bar, "Türkü")
assert(not bar:find("%c") and not bar:find("\255"))
contains(api.nvim_eval_statusline(bar, { winid = win, use_winbar = true }).str, "%{1+1}")

show(song)
wait("Kapaksız ses bilgisi gelmedi", function() return lines():find("Şarkı") end)
contains(lines(), "44.1 kHz")
vim.fn.mkdir(root .. "/albüm")
local folder = write("albüm/FroNt.JpEg")
eq(picture(write("albüm/ses.flac")), folder)
for _, name in ipairs({ "bozuk.mkv", "hata.mkv" }) do
  show(write(name))
  wait("Bozuk dosya hatası yok", function() return lines():find("Okunamadı") end)
end
local cwd = vim.fn.getcwd()
vim.cmd.cd(root)
local odd = "-`touch kabuk` %.mkv"
write(odd)
picture(odd)
contains(calls()[#calls()], root .. "/" .. odd)
assert(not uv.fs_stat(root .. "/kabuk"))
vim.cmd.cd(cwd)

-- Telescope önce boş buffer'ını, daha sonra seçilen metni koyabilir.
package.loaded.telescope = { register_extension = function(ext) return ext end }
local fallback = 0
local maker = require("telescope._extensions.nvgui").exports.buffer_previewer_maker(function()
  fallback = fallback + 1
end)
local function select_file(path)
  maker(path, picker, { winid = win })
  assert(api.nvim_win_is_valid(win))
end
select_file(write("resim.png"))
local old = current()
select_file(write("yeni.mkv"))
local loading = current()
assert(not api.nvim_buf_is_valid(old))
vim.schedule(function() api.nvim_win_set_buf(win, picker) end)
wait("Gecikmiş buffer önizlemeyi örttü", function()
  return current() ~= loading and current() ~= picker and vim.wo[win].winbar:find("yeni.mkv", 1, true)
end)
local function pid()
  local path = root .. "/pid"
  wait("ffmpeg başlamadı", function() return vim.fn.getfsize(path) > 0 end)
  local id = tonumber(vim.fn.readfile(path)[1])
  uv.fs_unlink(path)
  return id
end
local function stopped(id)
  return not uv.kill(id, 0)
end
-- Sonuç işlendiğinde pencere artık başka bir buffer'a ait.
local system = vim.system
local done = false
vim.system = function(argv, opts, cb)
  if argv[1] ~= "ffmpeg" then
    return system(argv, opts, cb)
  end
  return system(argv, opts, function(out)
    cb(out)
    vim.schedule(function() done = true end)
  end)
end
select_file(write("gec.mkv"))
local late = pid()
local other = api.nvim_create_buf(false, true)
api.nvim_win_set_buf(win, other)
write("devam")
wait("Geç işlem bitmedi", function() return done and stopped(late) end)
vim.system = system
eq(current(), other)
select_file(write("bekle1.mkv"))
local first = pid()
select_file(write("metin.txt"))
eq(fallback, 1)
eq(current(), picker)
wait("Metinde ffmpeg kaldı", function() return stopped(first) end)
eq(current(), picker)
nvgui.setup({ preview = { telescope = false } })
select_file(video)
eq(fallback, 2)
eq(current(), picker)
nvgui.setup({ preview = { telescope = true } })
select_file(video)
local last_canvas = current()
select_file(write("bekle2.mkv"))
local last_buf, second = current(), pid()
api.nvim_win_close(win, true)
wait("Pencere kapanınca kaynak kaldı", function()
  return stopped(second) and not api.nvim_buf_is_valid(last_buf) and not api.nvim_buf_is_valid(last_canvas)
    and #nvgui.list() == 0
end)
local function check_closed()
  for _, ac in ipairs(api.nvim_get_autocmds({})) do
    assert(not (ac.group_name or ""):match("^nvgui_%w+_win_" .. win .. "$"), ac.group_name)
  end
end
check_closed()
win = api.nvim_get_current_win()
local original = current()
local h = show(video)
local visible = h.buf
h:close()
eq(current(), original)
wait("Görünür tuval kaldı", function() return not api.nvim_buf_is_valid(visible) end)
check_closed()
h = show(write("bekle3.mkv"))
local third = pid()
api.nvim_exec_autocmds("VimLeavePre", {})
wait("Çıkışta ffmpeg kaldı", function() return stopped(third) end)
h:close()
wait("Metin buffer'ı kaldı", function() return not api.nvim_buf_is_valid(h.buf) end)
check_closed()
eq(vim.fn.glob(vim.fn.stdpath("cache") .. "/nvgui/preview/*.tmp*"), "")
eq(notices, {})
vim.fn.delete(root, "rf")
print("OK: medya seçimi, önbellek, güvenlik, yarışlar ve kapanış")
