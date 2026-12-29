-- MPRIS: gerçek D-Bus oturum yolu, gerçek mpv (--ao=null) ve gerçek nvgui-mpris.
-- `dbus-run-session` içinde, nvgui-mpris PATH'teyken koşar.
local uv = vim.uv
local here = debug.getinfo(1, "S").source:sub(2)
local repo = vim.fn.fnamemodify(here, ":p:h:h:h")
for _, bin in ipairs({ "mpv", "ffmpeg", "busctl", "gdbus", "nvgui-mpris" }) do
  assert(vim.fn.executable(bin) == 1, bin .. " gerekli")
end

local PATH, ROOT = "/org/mpris/MediaPlayer2", "org.mpris.MediaPlayer2"
local PLAYER = ROOT .. ".Player"

local function run(argv)
  local out = vim.system(argv, { timeout = 5000 }):wait()
  return out.code, out.stdout or "", out.stderr or ""
end
local function names()
  local _, out = run({ "busctl", "--user", "--no-legend", "list" })
  local found = {}
  for name in out:gmatch("org%.mpris%.MediaPlayer2%.nvgui%.instance%d+") do
    found[#found + 1] = name
  end
  return found
end
local function wait(msg, pred, ms)
  assert(vim.wait(ms or 5000, pred, 20), msg)
end

local dir = vim.fn.tempname() .. " müzik"
vim.fn.mkdir(dir, "p")
local function ffmpeg(args)
  local code, _, err = run(vim.list_extend({ "ffmpeg", "-nostdin", "-v", "error" }, args))
  assert(code == 0, err)
end
local songs = {}
for i = 1, 3 do
  songs[i] = dir .. "/" .. i .. " şarkı 'x' `y`.flac"
  ffmpeg({ "-f", "lavfi", "-i", "sine=d=120", "-metadata", "title=Parça " .. i, "-metadata", "artist=Özne",
    "-metadata", "album=Albüm", songs[i] })
end
ffmpeg({ "-f", "lavfi", "-i", "color=red:s=16x16", "-frames:v", "1", "-update", "1", dir .. "/cover.png" })

local nvgui = require("nvgui")
nvgui.setup({ music = { mpris = true }, mpv = { args = { "--ao=null", "--scripts=/yok/mpris.so" } } })

-- Alt kip: kill -9 sınaması için müzik açıp bekler.
if arg[1] == "child" then
  require("nvgui.music").open({ arg[2] })
  vim.wait(20000, function() return false end, 100)
  return
end

assert(#names() == 0, "yol temiz değil")
local monitor_out = {}
local music = require("nvgui.music")
local mpv = require("nvgui.mpv")
local spawned
local real_new = mpv.new
mpv.new = function(opts)
  spawned = real_new(opts)
  return spawned
end
assert(music.open({ songs[1], songs[2] }))
wait("ad veri yoluna çıkmadı", function() return #names() == 1 end)
local name = names()[1]

local function get(iface, prop)
  local code, out, err = run({ "busctl", "--user", "--json=short", "get-property", name, PATH, iface, prop })
  assert(code == 0, prop .. ": " .. err)
  return vim.json.decode(out).data
end
local function status() return get(PLAYER, "PlaybackStatus") end
wait("çalmıyor", function() return status() == "Playing" end)

-- Zorunlu özelliklerin tümü.
for prop, want in pairs({
  CanQuit = false, CanRaise = false, HasTrackList = false, Identity = "nvgui", DesktopEntry = "nvgui",
  SupportedUriSchemes = {}, SupportedMimeTypes = {},
}) do
  assert(vim.deep_equal(get(ROOT, prop), want), prop .. ": " .. vim.inspect(get(ROOT, prop)))
end
for _, prop in ipairs({ "PlaybackStatus", "LoopStatus", "Rate", "Shuffle", "Metadata", "Volume", "Position",
  "MinimumRate", "MaximumRate", "CanGoNext", "CanGoPrevious", "CanPlay", "CanPause", "CanSeek", "CanControl" }) do
  assert(get(PLAYER, prop) ~= nil, prop)
end
local function meta()
  local out = {}
  for k, v in pairs(get(PLAYER, "Metadata")) do
    out[k] = v.data
  end
  return out
end
wait("etiketler gelmedi", function()
  local m = meta()
  return m["xesam:title"] == "Parça 1" and m["mpris:length"] > 0
end)
local m = meta()
assert(m["xesam:album"] == "Albüm" and m["xesam:artist"][1] == "Özne", vim.inspect(m))
assert(math.abs(m["mpris:length"] - 120e6) < 1e6, m["mpris:length"])
assert(m["mpris:trackid"]:match("^/org/mpris/MediaPlayer2/track/%d+$"), m["mpris:trackid"])
assert(vim.uri_to_fname(m["xesam:url"]) == songs[1], m["xesam:url"])
wait("kapak yok", function() return (meta()["mpris:artUrl"] or ""):find("cover.png", 1, true) end)

-- Konum istek anında saatle ilerler; time-pos gönderilmez.
local before = get(PLAYER, "Position")
vim.wait(400)
local advanced = get(PLAYER, "Position") - before
assert(advanced > 250e3 and advanced < 2e6, "Position ilerlemiyor: " .. advanced)

local mon = vim.system({ "gdbus", "monitor", "--session", "--dest", name }, {
  stdout = function(_, data)
    if data then monitor_out[#monitor_out + 1] = data end
  end,
})
vim.wait(300)
local function monitored() return table.concat(monitor_out) end

-- Her yöntem mpv'ye tek komut üretir.
local sent = {}
local player = assert(spawned)
local real_command = player.command
player.command = function(self, cmd, cb)
  if cmd[1] ~= "get_property" and cmd[1] ~= "observe_property" then
    sent[#sent + 1] = cmd
  end
  return real_command(self, cmd, cb)
end
local function call(method, ...)
  sent = {}
  local code, _, err = run({ "busctl", "--user", "call", name, PATH, PLAYER, method, ... })
  assert(code == 0, method .. ": " .. err)
end
local function one(method, want, ...)
  call(method, ...)
  wait(method .. ": komut yok", function() return #sent >= 1 end)
  vim.wait(250)
  assert(#sent == 1 and vim.deep_equal(sent[1], want), method .. ": " .. vim.inspect(sent))
end
one("Pause", { "set_property", "pause", true })
wait("Paused olmadı", function() return status() == "Paused" end)
local frozen = get(PLAYER, "Position")
vim.wait(300)
assert(get(PLAYER, "Position") == frozen, "duraklatılmışken ilerliyor")
one("Play", { "set_property", "pause", false })
wait("Playing olmadı", function() return status() == "Playing" end)
one("PlayPause", { "cycle", "pause" })
wait("Paused olmadı", function() return status() == "Paused" end)
one("PlayPause", { "cycle", "pause" })
wait("Playing olmadı", function() return status() == "Playing" end)
one("Next", { "playlist-next" })
wait("ikinci parça", function() return meta()["xesam:title"] == "Parça 2" end)
assert(get(PLAYER, "CanGoNext") == false and get(PLAYER, "CanGoPrevious") == true)
one("Previous", { "playlist-prev" })
wait("ilk parça", function() return meta()["xesam:title"] == "Parça 1" end)
vim.wait(500)
monitor_out = {}
one("Seek", { "seek", 30, "relative" }, "x", "30000000")
wait("Seeked sinyali yok", function() return monitored():find("Player.Seeked", 1, true) end)
assert(get(PLAYER, "Position") > 29e6)
one("SetPosition", { "seek", 60, "absolute+exact" }, "ox", meta()["mpris:trackid"], "60000000")
wait("konum", function() return get(PLAYER, "Position") >= 60e6 end)
-- Eski parça kimliği ve sınır dışı konum yok sayılır.
for _, bad in ipairs({ { PATH .. "/track/9999", "1000000" }, { meta()["mpris:trackid"], "999000000000" },
  { meta()["mpris:trackid"], "-1" } }) do
  call("SetPosition", "ox", "--", bad[1], bad[2])
  vim.wait(250)
  assert(#sent == 0, vim.inspect(sent))
end
sent = {}
local code, _, err = run({ "busctl", "--user", "call", name, PATH, PLAYER, "OpenUri", "s", "file:///etc/passwd" })
assert(code ~= 0 and err:find("desteklenmiyor"), err)
vim.wait(200)
assert(#sent == 0)
for _, method in ipairs({ "Raise", "Quit" }) do
  assert(run({ "busctl", "--user", "call", name, PATH, ROOT, method }) ~= 0, method)
end

-- Yazılabilir özellikler.
local function set(prop, sig, value)
  sent = {}
  local c, _, e = run({ "busctl", "--user", "set-property", name, PATH, PLAYER, prop, sig, value })
  assert(c == 0, prop .. ": " .. e)
  wait(prop .. ": komut yok", function() return #sent >= 1 end)
  vim.wait(200)
end
monitor_out = {}
set("Volume", "d", "0.5")
assert(vim.deep_equal(sent, { { "set_property", "volume", 50 } }), vim.inspect(sent))
wait("PropertiesChanged yok", function()
  return monitored():find("PropertiesChanged", 1, true) and monitored():find("'Volume'", 1, true)
end)
set("Rate", "d", "2")
assert(vim.deep_equal(sent, { { "set_property", "speed", 2 } }), vim.inspect(sent))
assert(get(PLAYER, "Rate") == 2)
assert(run({ "busctl", "--user", "set-property", name, PATH, PLAYER, "Rate", "d", "99" }) ~= 0)
set("LoopStatus", "s", "Playlist")
wait("LoopStatus", function() return get(PLAYER, "LoopStatus") == "Playlist" end)
assert(get(PLAYER, "CanGoPrevious") == true)
set("Shuffle", "b", "true")
assert(sent[1][1] == "playlist-shuffle" and #sent == 1, vim.inspect(sent))
assert(get(PLAYER, "Shuffle") == true)

one("Stop", { "stop", "keep-playlist" })
wait("Stopped olmadı", function() return status() == "Stopped" end)
assert(meta()["mpris:trackid"]:find("NoTrack", 1, true))
-- Durmuşken Play ve PlayPause listeyi baştan, yine tek komutla başlatır.
for _, method in ipairs({ "Play", "PlayPause" }) do
  call(method)
  wait(method .. ": Stopped'dan çalmadı", function() return status() == "Playing" end)
  -- Tek eylem: listede sıraya geç ve duraklatmayı kaldır.
  assert(vim.deep_equal(sent, { { "playlist-play-index", 0 }, { "set_property", "pause", false } }), vim.inspect(sent))
  one("Stop", { "stop", "keep-playlist" })
  wait("Stopped olmadı", function() return status() == "Stopped" end)
end
mon:kill("sigterm")

-- Çift komut yok: müzik mpv'si tuşları ve betikleri almaz.
local f = assert(io.open("/proc/" .. player._proc.pid .. "/cmdline", "rb"))
local cmdline = f:read("*a"):gsub("%z", "\n")
f:close()
assert(cmdline:find("\n--input-media-keys=no\n", 1, true) and cmdline:find("\n--load-scripts=no\n", 1, true), cmdline)
assert(not cmdline:find("mpris.so", 1, true), cmdline)

-- Müzik kapanınca ad kalkar; ikinci kapanış zararsız.
music.close()
music.close()
wait("ad kaldı", function() return #names() == 0 end)

-- Yeniden açılır; Neovim kill -9 ile ölünce de ad kalkar.
local child = vim.system({ "nvim", "--clean", "-n", "--headless", "-u", "NONE", "--cmd", "set rtp+=" .. repo,
  "-l", here, "child", songs[1] }, {})
wait("çocuk nvim adı almadı", function() return #names() == 1 end, 8000)
local _, kids = run({ "pgrep", "-P", tostring(child.pid) })
child:kill("sigkill")
wait("kill -9 sonrası ad kaldı", function() return #names() == 0 end)
-- Sahipsiz kalan mpv bu sınamanın başlattığı süreçtir.
for pid in kids:gmatch("%d+") do
  uv.kill(tonumber(pid), "sigkill")
end

-- Veri yolu yoksa müzik sessizce MPRIS'siz sürer.
vim.env.DBUS_SESSION_BUS_ADDRESS = "unix:path=/yok/bus"
local notes = {}
vim.notify_once = function(msg, level) notes[#notes + 1] = { msg, level } end
assert(music.open({ songs[1] }))
wait("devre dışı kalmadı", function() return require("nvgui.mpris").disabled end)
assert(#notes == 1 and notes[1][2] == vim.log.levels.DEBUG, vim.inspect(notes))
wait("müzik çalmıyor", function() return music.status():find("Parça 1", 1, true) end)
music.close()
vim.fn.delete(dir, "rf")
print("OK MPRIS: özellikler, yöntemler, sinyaller, kapanış, kill -9, veri yolu yok")
