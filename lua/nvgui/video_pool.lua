-- mpv havuzu: süreç sayısı açık değil, aynı anda oynayan video kadardır.
-- Duraklatılmış video son karesiyle donuk kalır; mpv'si başka videoya geçer, dönünce konumundan sürer.
local lifecycle = require("nvgui.lifecycle")
local mpv = require("nvgui.mpv")
local sync = require("nvgui.sync")

local M = {}

local SETTLE_MS = 500
local RETIRE_MS = 30000
-- Videoya özgü ayarlar; yeni videoda mpv'nin açılıştaki değerlerine döner.
local PER_VIDEO = { "volume", "mute", "speed", "loop-file", "loop-playlist", "sub-visibility", "aid", "sid" }

local engines = {}
local host
local settle_timer
local clock = 0

--- `start(session, hidden)`, `new_hidden()`, `refresh(session)`, `close(session)`, `is_hidden(session)`.
function M.setup(callbacks)
  host = callbacks
end

local function key()
  local cfg = mpv.get_config()
  return vim.inspect({ cfg.cmd, cfg.args, cfg.volume })
end

local function is_url(path)
  return type(path) == "string" and path:match("^%a[%w+.-]*://") ~= nil
end

local function touch(eng)
  clock = clock + 1
  eng.used = clock
end

--- Sürecini bırakmış videonun oynatıcısı: ayarları saklar, oynatma isteyen komutta mpv alır.
local function parked_player(session)
  local stored = { volume = true, speed = true, ["loop-file"] = true, ["loop-playlist"] = true }
  local player = { state = "calisiyor", _resume = { path = session.path } }
  function player:command(args, cb)
    if args[1] == "set_property" then
      return self:set(args[2], args[3], cb)
    end
    session.pending[#session.pending + 1] = { args = args, cb = cb }
    M.wake(session)
    return true
  end
  function player:set(name, value, cb)
    if name == "pause" then
      session.paused = value
      -- Yükleme bitmeden gelen istek son değeriyle dosya açılınca uygulanır.
      if not value then
        M.wake(session)
      end
    elseif not stored[name] then
      session.pending[#session.pending + 1] = { args = { "set_property", name, value }, cb = cb }
      M.wake(session)
    end
    return true
  end
  function player.close() end
  return player
end

local function park(eng)
  local session, resume = eng.session, eng.player._resume
  eng.session = nil
  session.engine = nil
  session.path = resume.path or session.path
  local files = {}
  for _, item in ipairs(resume.playlist or {}) do
    files[#files + 1] = item.filename
  end
  if #files == 0 then
    files[1] = session.path
  end
  session.saved = { files = files, index = math.min(resume.playlist_pos or 0, #files - 1) }
  session.pending = {}
  session.player = parked_player(session)
  return session
end

local function move_surface(from, to)
  sync.notify("move_surface", { from = from, to = to })
  lifecycle.move(from, to)
end

local function as_option(value)
  if type(value) == "boolean" then
    return value and "yes" or "no"
  end
  return value
end

--- Videoyu sürecine yükler: kaydı varsa kaldığı yerden, yoksa baştan.
local function load(eng, session)
  local player, saved = eng.player, session.saved
  eng.session, eng.loading, eng.covered = session, true, true
  session.engine = eng
  session.mpv_state = eng.player.state
  touch(eng)
  player:command({ "stop" })
  local own = saved
      and {
        volume = session.volume,
        mute = session.mute,
        speed = session.speed,
        ["loop-file"] = session.loop_file,
        ["loop-playlist"] = session.loop_playlist,
        ["sub-visibility"] = session.sub_visibility,
        aid = session.aid,
        sid = session.sid,
      }
    or {}
  for _, name in ipairs(PER_VIDEO) do
    local value = own[name]
    if value == nil then
      value = eng.defaults[name]
    end
    if value ~= nil then
      player:set(name, as_option(value))
    end
  end
  player:set("pause", session.paused)
  local files, index = session.files, 0
  if saved then
    files, index = saved.files, saved.index
    player:set("start", string.format("%.6f", session.time_pos))
  end
  for _, file in ipairs(files) do
    player:command({ "loadfile", file, "append" })
  end
  player:command({ "playlist-play-index", index })
end

--- Dosya açıldı ya da açılamadı: bekleyen komutlar gider, video sürecini doğrudan kullanır.
local function loaded(eng)
  local session = eng.session
  if not eng.loading or not session then
    return
  end
  eng.loading = false
  local player = eng.player
  player:set("start", "none")
  session.player, session.saved = player, nil
  player:set("pause", session.paused)
  local pending = session.pending or {}
  session.pending = nil
  for _, item in ipairs(pending) do
    player:command(item.args, item.cb)
  end
  M.settle()
end

local function uncover(eng)
  if eng.covered and not eng.loading and eng.session and eng.session.surface then
    eng.covered = false
    sync.notify("uncover_surface", { buf = eng.session.surface.buf })
  end
end

--- Süreci `to` videosuna geçirir. Eski video duraklatılır ve son karesinde kalır.
local function switch(eng, to)
  local player, hidden = eng.player, eng.session.hidden
  local from = park(eng)
  eng.switching = true
  to.engine = eng
  to.pending = to.pending or {}
  if not to.saved then
    to.player = parked_player(to)
  end
  move_surface(from.surface.buf, to.surface.buf)
  if hidden then
    host.close(from)
  end
  player:set("pause", true)
  -- Yanıt geldiğinde eski videonun bütün özellik bildirimleri de işlenmiştir.
  player:command({ "get_property", "time-pos" }, function(_, pos)
    if type(pos) == "number" and pos >= 0 then
      from.time_pos = pos
    end
    vim.schedule(function()
      eng.switching = false
      if player.state == "kapali" or to.closed then
        return
      end
      load(eng, to)
    end)
  end)
end

local function usable(eng)
  return eng.session
    and eng.defaults
    and not eng.loading
    and not eng.switching
    and eng.key == key()
    and eng.player.state == "calisiyor"
end

--- 0: boşta, 1: görünmeyen duraklatılmış, 2: görünen duraklatılmış; nil: meşgul.
local function idle_rank(eng)
  if not usable(eng) then
    return nil
  end
  local session = eng.session
  if session.hidden then
    return 0
  end
  -- Ağ yayınına dönmek yeniden bağlanma ister; süreci onda kalır.
  if session.paused and not is_url(session.path) then
    return host.is_hidden(session) and 1 or 2
  end
end

local function idle_engines()
  local out = {}
  for _, eng in ipairs(engines) do
    local rank = idle_rank(eng)
    if rank then
      out[#out + 1] = { eng = eng, rank = rank }
    end
  end
  table.sort(out, function(a, b)
    if a.rank ~= b.rank then
      return a.rank < b.rank
    end
    return a.eng.used < b.eng.used
  end)
  return out
end

--- Videoya süreç verir: önce boştaki, sonra duraklatılmış videonunki, yoksa yenisi.
function M.wake(session)
  if session.closed or session.engine or not sync.is_attached() then
    return
  end
  local idle = idle_engines()[1]
  if idle then
    switch(idle.eng, session)
  else
    host.start(session)
  end
end

--- Yeni süreci havuza alır. `session.saved` varsa video kaldığı yerden yüklenir.
function M.add(eng)
  eng.key, eng.used = key(), 0
  touch(eng)
  engines[#engines + 1] = eng
  local defaults, left = {}, #PER_VIDEO
  for _, name in ipairs(PER_VIDEO) do
    eng.player:command({ "get_property", "options/" .. name }, function(_, value)
      defaults[name] = value
      left = left - 1
      if left == 0 then
        eng.defaults = defaults
      end
    end)
  end
  eng.player:on("file-loaded", function()
    loaded(eng)
  end)
  eng.player:on("end-file", function(msg)
    if type(msg) == "table" and msg.reason == "error" then
      loaded(eng)
      uncover(eng)
    end
  end)
  eng.player:on("playback-restart", function()
    uncover(eng)
  end)
  if eng.session.saved then
    load(eng, eng.session)
  end
end

function M.remove(eng)
  for i, item in ipairs(engines) do
    if item == eng then
      table.remove(engines, i)
      return
    end
  end
end

--- Duraklatılmış videonun sürecini kapatır; karesi ekranda kalır.
local function retire(eng)
  M.remove(eng)
  if eng.session.hidden then
    host.close(eng.session)
    return
  end
  local from = park(eng)
  local holder = require("nvgui.wayland").spawn({ argv = { "mpv" }, hidden = true, deferred = true })
  move_surface(from.surface.buf, holder.buf)
  eng.player:close()
  lifecycle.close(holder.buf)
end

local function settle(may_retire)
  if vim.v.exiting ~= vim.NIL or not sync.is_attached() then
    return
  end
  local idle = idle_engines()
  local live = 0
  for _, eng in ipairs(engines) do
    if eng.player.state ~= "durdu" then
      live = live + 1
    end
  end
  if live == 0 then
    host.prewarm()
  elseif #idle > 1 then
    if may_retire then
      for i = 1, #idle - 1 do
        retire(idle[i].eng)
      end
    else
      M.settle(RETIRE_MS, true)
    end
  end
end

--- Havuzu durulunca düzenler: boşta tam bir süreç kalır.
function M.settle(delay, may_retire)
  if settle_timer then
    settle_timer:stop()
    settle_timer:close()
  end
  settle_timer = vim.defer_fn(function()
    settle_timer = nil
    settle(may_retire)
  end, delay or SETTLE_MS)
end

--- Sınama ve tanı için: her sürecin gösterdiği yol (boştaysa false).
function M.status()
  return vim.tbl_map(function(eng)
    local session = eng.session
    return { path = session and not session.hidden and session.path or false, busy = idle_rank(eng) == nil }
  end, engines)
end

return M
