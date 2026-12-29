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

-- Gerileme testleri (Mpris 5, 6, 7, 8): sahte oynatıcı ve sahte kanal ile.
do
  local mpris = require("nvgui.mpris")
  local saved = {
    disabled = mpris.disabled,
    attach = mpris.attach,
    mpv_new = mpv.new,
    notify_once = vim.notify_once,
    defer_fn = vim.defer_fn,
    jobstart = vim.fn.jobstart,
    chansend = vim.fn.chansend,
    chanclose = vim.fn.chanclose,
    jobwait = vim.fn.jobwait,
    jobstop = vim.fn.jobstop,
  }
  local function restore()
    mpris.disabled = saved.disabled
    mpris.attach = saved.attach
    mpv.new = saved.mpv_new
    vim.notify_once = saved.notify_once
    vim.defer_fn = saved.defer_fn
    vim.fn.jobstart = saved.jobstart
    vim.fn.chansend = saved.chansend
    vim.fn.chanclose = saved.chanclose
    vim.fn.jobwait = saved.jobwait
    vim.fn.jobstop = saved.jobstop
  end
  local function make_fake_player()
    local handlers, observers, cmds = {}, {}, {}
    local p = { state = "calisiyor", cmds = cmds }
    function p:on(ev, fn)
      handlers[ev] = handlers[ev] or {}
      handlers[ev][#handlers[ev] + 1] = fn
    end
    function p:emit(ev, ...)
      for _, fn in ipairs(handlers[ev] or {}) do fn(...) end
    end
    function p:observe(prop, fn)
      observers[prop] = observers[prop] or {}
      observers[prop][#observers[prop] + 1] = fn
    end
    function p:prop(prop, val)
      for _, fn in ipairs(observers[prop] or {}) do fn(val) end
      self:emit("property-change", { name = prop, data = val })
    end
    function p:command(cmd, cb)
      cmds[#cmds + 1] = { cmd = cmd, cb = cb }
      return true
    end
    function p:set(prop, val)
      return self:command({ "set_property", prop, val })
    end
    function p:close()
      self.state = "kapali"
    end
    return p
  end
  local function flush()
    local done = false
    vim.schedule(function() done = true end)
    wait("schedule tamamlanmadı", function() return done end, 1000)
  end
  local function base_state(p)
    return {
      player = p,
      mpv_items = { { id = 1, path = songs[1] }, { id = 2, path = songs[2] } },
      playing_pos = 0,
      playing_id = 1,
      current_path = songs[1],
      paused = false,
      time_pos = 0,
      duration = 120,
      volume = 100,
      mute = false,
      loop_file = "no",
      loop_playlist = "no",
      shuffle = false,
    }
  end

  local ok, err = pcall(function()
    vim.notify_once = function() end

    -- Mpris 5: uçuşta loadfile geri çağrısı stop/play_index/path sonrası iyimser durumu ezmez; stop() publish çağırır.
    local fp = make_fake_player()
    local captured_state, publish_calls = nil, 0
    mpris.disabled = nil
    mpris.attach = function(st)
      captured_state = st
      return function() publish_calls = publish_calls + 1 end
    end
    mpv.new = function() return fp end
    assert(music.open({ songs[1] }, { open_window = false }))
    assert(captured_state, "music state yakalanmadı")
    local load_cb
    for _, c in ipairs(fp.cmds) do
      if c.cmd[1] == "loadfile" then load_cb = c.cb end
    end
    assert(type(load_cb) == "function", "loadfile callback yok")
    publish_calls = 0
    assert(music.stop())
    assert(publish_calls >= 1, "stop() state.publish çağırmadı")
    load_cb(nil, { playlist_entry_id = 42 })
    assert(captured_state.current_path == nil, "stop sonrası eski loadfile current_path ezdi")
    assert(captured_state.playing_pos == -1, "stop sonrası eski loadfile playing_pos ezdi")
    assert(captured_state.playing_id == nil, "stop sonrası eski loadfile playing_id ezdi")
    music.close()

    fp = make_fake_player()
    captured_state = nil
    assert(music.open({ songs[1] }, { open_window = false }))
    load_cb = nil
    for _, c in ipairs(fp.cmds) do
      if c.cmd[1] == "loadfile" then load_cb = c.cb end
    end
    assert(type(load_cb) == "function", "ikinci loadfile callback yok")
    assert(music.play_index(0))
    load_cb(nil, { playlist_entry_id = 77 })
    assert(captured_state.current_path == nil, "play_index sonrası eski loadfile current_path ezdi")
    assert(captured_state.playing_pos == -1, "play_index sonrası eski loadfile playing_pos ezdi")
    music.close()

    fp = make_fake_player()
    captured_state = nil
    assert(music.open({ songs[1] }, { open_window = false }))
    load_cb = nil
    for _, c in ipairs(fp.cmds) do
      if c.cmd[1] == "loadfile" then load_cb = c.cb end
    end
    assert(type(load_cb) == "function", "üçüncü loadfile callback yok")
    fp:prop("path", songs[2])
    load_cb(nil, { playlist_entry_id = 99 })
    assert(captured_state.current_path == songs[2], "path sonrası eski loadfile current_path ezdi")
    assert(captured_state.playing_pos == -1, "path sonrası eski loadfile playing_pos ezdi")
    music.close()

    mpris.attach = saved.attach

    -- Sahte job/kanal yardımcıları (Mpris 6, 7, 8).
    local next_job = 100
    local job_opts = {}
    local sent_msgs, closed, stopped, deferred = {}, {}, {}, {}
    local chansend_ret, jobwait_ret = 1, { -1 }
    local chansend_calls = 0
    vim.fn.jobstart = function(_, opts)
      next_job = next_job + 1
      job_opts[next_job] = opts
      return next_job
    end
    vim.fn.chansend = function(_, data)
      chansend_calls = chansend_calls + 1
      if chansend_ret == 0 then return 0 end
      for line in data:gmatch("[^\n]+") do
        sent_msgs[#sent_msgs + 1] = vim.json.decode(line)
      end
      return chansend_ret
    end
    vim.fn.chanclose = function(id, stream)
      closed[#closed + 1] = { id, stream }
    end
    vim.fn.jobwait = function()
      return jobwait_ret
    end
    vim.fn.jobstop = function(id)
      stopped[#stopped + 1] = id
    end
    vim.defer_fn = function(fn, ms)
      deferred[#deferred + 1] = { fn = fn, ms = ms }
    end

    -- Mpris 6: seek sonrası end-file ve path değişimi sahte seeked = true üretmez.
    mpris.disabled = nil
    chansend_ret, sent_msgs = 1, {}
    fp = make_fake_player()
    local s6 = base_state(fp)
    local u6 = mpris.attach(s6, "nvgui-mpris")
    flush()
    sent_msgs = {}
    fp:emit("seek")
    fp:emit("end-file")
    fp:emit("playback-restart")
    flush()
    assert(#sent_msgs == 0, "end-file sonrası sahte seeked gönderildi: " .. vim.inspect(sent_msgs))
    s6.paused = true
    u6()
    flush()
    assert(#sent_msgs == 1 and sent_msgs[1].seeked == false, "end-file sonrası seeked true kaldı")
    sent_msgs = {}
    fp:emit("seek")
    s6.current_path = songs[2]
    fp:emit("property-change", { name = "path", data = songs[2] })
    fp:emit("playback-restart")
    flush()
    assert(#sent_msgs >= 1, "path değişimi yayınlanmadı")
    for _, msg in ipairs(sent_msgs) do
      assert(msg.seeked == false, "path sonrası sahte seeked gönderildi")
    end
    sent_msgs = {}
    fp:emit("seek")
    fp:emit("playback-restart")
    flush()
    assert(#sent_msgs == 1 and sent_msgs[1].seeked == true, "gerçek seek sonrası seeked gitmedi")
    fp:emit("state", "kapali")

    -- Mpris 7(a): chansend == 0 olunca stop() + chanclose çağrılır; sonraki update() yazmaz.
    mpris.disabled = nil
    chansend_ret, chansend_calls = 0, 0
    sent_msgs, closed, stopped, deferred = {}, {}, {}, {}
    fp = make_fake_player()
    local s7a = base_state(fp)
    local u7a = mpris.attach(s7a, "nvgui-mpris")
    local id7a = next_job
    flush()
    assert(mpris.disabled == true, "chansend == 0 sonrası devre dışı kalmadı")
    assert(vim.deep_equal(closed, { { id7a, "stdin" } }), vim.inspect(closed))
    assert(chansend_calls == 1, "ilk başarısız yazma sayısı beklenenden farklı: " .. chansend_calls)
    s7a.media_title = "Yeni"
    u7a()
    flush()
    assert(chansend_calls == 1, "bozuk kanala yeniden yazıldı")
    job_opts[id7a].on_exit(id7a)
    assert(#deferred == 1 and deferred[1].ms == 200, vim.inspect(deferred))
    deferred[1].fn()
    assert(#stopped == 0, "çıkmış işe jobstop çağrıldı")

    -- Mpris 7(b): 200 ms içinde on_exit gelirse jobstop çağrılmaz.
    mpris.disabled = nil
    chansend_ret, jobwait_ret = 1, { -1 }
    sent_msgs, closed, stopped, deferred = {}, {}, {}, {}
    fp = make_fake_player()
    mpris.attach(base_state(fp), "nvgui-mpris")
    local id7b = next_job
    flush()
    fp:emit("state", "kapali")
    assert(vim.deep_equal(closed, { { id7b, "stdin" } }), vim.inspect(closed))
    assert(#deferred == 1 and deferred[1].ms == 200, vim.inspect(deferred))
    job_opts[id7b].on_exit(id7b)
    deferred[1].fn()
    assert(#stopped == 0, "on_exit sonrası jobstop çağrıldı")
    assert(not mpris.disabled, "stop sonrası on_exit devre dışı bıraktı")

    -- Mpris 7(c): 200 ms sonra hâlâ yaşıyorsa jobstop çağrılır.
    mpris.disabled = nil
    chansend_ret, jobwait_ret = 1, { -1 }
    sent_msgs, closed, stopped, deferred = {}, {}, {}, {}
    fp = make_fake_player()
    mpris.attach(base_state(fp), "nvgui-mpris")
    local id7c = next_job
    flush()
    fp:emit("state", "kapali")
    assert(#deferred == 1 and deferred[1].ms == 200, vim.inspect(deferred))
    deferred[1].fn()
    assert(vim.deep_equal(stopped, { id7c }), "yaşayan işe jobstop çağrılmadı: " .. vim.inspect(stopped))

    -- Mpris 8(a): LoopStatus Track -> Playlist geçişinde ara "None" yayınlanmaz.
    mpris.disabled = nil
    chansend_ret, sent_msgs = 1, {}
    fp = make_fake_player()
    local s8 = base_state(fp)
    s8.loop_file = "inf"
    s8.loop_playlist = "no"
    mpris.attach(s8, "nvgui-mpris")
    local id8 = next_job
    flush()
    assert(sent_msgs[1]["repeat"] == "Track", vim.inspect(sent_msgs))
    sent_msgs = {}
    job_opts[id8].on_stdout(id8, { vim.json.encode({ "LoopStatus", "Playlist" }), "" })
    assert(s8.loop_file == "no" and s8.loop_playlist == "inf", "LoopStatus alanları önden güncellenmedi")
    -- mpv önce loop-file=no bildirse bile ara "None" oluşmamalı.
    fp:emit("property-change", { name = "loop-file", data = "no" })
    flush()
    fp:emit("property-change", { name = "loop-playlist", data = "inf" })
    flush()
    assert(#sent_msgs >= 1, "LoopStatus geçişi yayınlanmadı")
    for _, msg in ipairs(sent_msgs) do
      assert(msg["repeat"] == "Playlist", "LoopStatus geçişinde ara değer yayınlandı: " .. tostring(msg["repeat"]))
    end

    -- Mpris 8(b): Stopped iken listede parça olsa da CanGoNext (next) false olur.
    sent_msgs = {}
    s8.loop_file = "no"
    s8.loop_playlist = "no"
    s8.current_path = nil
    s8.playing_pos = -1
    s8.playing_id = nil
    fp:emit("property-change", { name = "path", data = nil })
    flush()
    assert(#sent_msgs == 1, vim.inspect(sent_msgs))
    assert(sent_msgs[1].status == "Stopped", vim.inspect(sent_msgs[1]))
    assert(sent_msgs[1].next == false, "Stopped iken next true oldu")
    fp:emit("state", "kapali")
  end)
  restore()
  assert(ok, err)
end

vim.fn.delete(dir, "rf")
print("OK MPRIS: özellikler, yöntemler, sinyaller, kapanış, kill -9, veri yolu yok, gerileme 5-8")
