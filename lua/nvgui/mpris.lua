local M = {}
local function disabled()
  if not M.disabled then
    M.disabled = true
    vim.notify_once("nvgui MPRIS devre dışı, oturum veri yolu veya yardımcı yok", vim.log.levels.DEBUG)
  end
end

function M.binary()
  if M.disabled then return end
  local bin = "nvgui-mpris"
  if vim.fn.executable(bin) == 1 then return bin end
  local dir = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h")
  if dir:match("/share/nvgui/lua/nvgui$") then
    bin = vim.fn.fnamemodify(dir, ":h:h:h:h") .. "/bin/" .. bin
    if vim.fn.executable(bin) == 1 then return bin end
  end
  disabled()
end

local function uri(path)
  if not path or path == "" then return "" end
  if path:match("^%a[%w+.-]*://") then return path end
  return vim.uri_from_fname(vim.fn.fnamemodify(path, ":p"))
end

local function dispatch(s, cmd)
  local music = require("nvgui.music")
  local p, op, x = s.player, cmd[1], cmd[2]
  if op == "Play" or op == "PlayPause" then
    if not s.current_path then
      music.play_index(0)
    elseif op == "PlayPause" then
      music.pause()
    else
      p:set("pause", false)
    end
  elseif op == "Pause" then
    if s.current_path then p:set("pause", true) end
  elseif op == "Stop" then
    music.stop()
  elseif op == "Next" then
    music.next()
  elseif op == "Previous" then
    music.prev()
  elseif op == "Seek" then
    music.seek(x / 1e6)
  elseif op == "SetPosition" and cmd[3] == (s.playing_id or 0) then
    p:command({ "seek", x / 1e6, "absolute+exact" })
  elseif op == "Volume" then
    if s.mute then p:set("mute", false) end
    music.volume(x * 100)
  elseif op == "Rate" then
    p:set("speed", x)
  elseif op == "Shuffle" and s.shuffle ~= x then
    music.toggle_shuffle()
  elseif op == "LoopStatus" then
    -- Ara "None" yayınlanmasın diye iki alanı mpv yanıtından önce güncelle.
    s.loop_file = x == "Track" and "inf" or "no"
    s.loop_playlist = x == "Playlist" and "inf" or "no"
    p:set("loop-file", s.loop_file)
    p:set("loop-playlist", s.loop_playlist)
  end
end

function M.attach(s, bin)
  local p = s.player
  local job, scheduled, seeked, seeking, last, stop
  local alive = {}
  local tags, rate = {}, 1
  local function publish()
    scheduled = false
    if not job or s.player ~= p then return end
    local path = s.current_path
    local loop = s.loop_playlist == "inf"
    local track = {
      id = s.playing_id or 0, url = uri(path), art = uri(s.art),
      title = tags.title or s.media_title or (path and vim.fn.fnamemodify(path, ":t")) or "",
      artist = tags.artist or "", album = tags.album or "", length = math.floor(s.duration * 1e6),
    }
    local n = #s.mpv_items
    local snapshot = {
      status = (not path or path == "") and "Stopped" or (s.paused and "Paused" or "Playing"),
      ["repeat"] = s.loop_file == "inf" and "Track" or (loop and "Playlist" or "None"),
      shuffle = s.shuffle, volume = s.mute and 0 or s.volume / 100, rate = rate,
      track = track, play = n > 0, next = n > 0 and (loop or (s.playing_pos >= 0 and s.playing_pos < n - 1)),
      previous = n > 0 and (loop or s.playing_pos > 0),
    }
    if not seeked and vim.deep_equal(last, snapshot) then return end
    last = vim.deepcopy(snapshot)
    snapshot.position = math.floor(s.time_pos * 1e6)
    snapshot.seeked = seeked == true
    seeked = false
    if vim.fn.chansend(job, vim.json.encode(snapshot) .. "\n") == 0 then
      stop()
      disabled()
    end
  end
  local function update()
    if job and not scheduled then
      scheduled = true
      vim.schedule(publish)
    end
  end
  stop = function()
    if not job then return end
    local id = job
    job, last, seeking, seeked = nil, nil, nil, nil
    pcall(vim.fn.chanclose, id, "stdin")
    -- Yardımcı stdin kapanınca çıkar; 200 ms sonra hâlâ yaşıyorsa durdur.
    vim.defer_fn(function()
      if not alive[id] then return end
      local ok_w, wait_res = pcall(vim.fn.jobwait, { id }, 0)
      if ok_w and type(wait_res) == "table" and wait_res[1] ~= -1 then
        alive[id] = nil
        return
      end
      alive[id] = nil
      pcall(vim.fn.jobstop, id)
    end, 200)
  end
  local function start()
    if job or M.disabled then return end
    local pending = ""
    local id = vim.fn.jobstart({ bin }, {
      on_stdout = function(j, lines)
        if j ~= job or s.player ~= p then return end
        lines[1] = pending .. lines[1]
        pending = table.remove(lines)
        for _, line in ipairs(lines) do
          local ok, cmd = pcall(vim.json.decode, line)
          if ok and type(cmd) == "table" then
            dispatch(s, cmd)
          else
            vim.notify_once("nvgui MPRIS iletisi geçersiz", vim.log.levels.WARN)
          end
        end
      end,
      on_exit = function(j)
        alive[j] = nil
        if j == job then
          job = nil
          disabled()
        end
      end,
    })
    if id <= 0 then return disabled() end
    job = id
    alive[id] = true
    update()
  end
  p:on("state", function(state)
    if state == "calisiyor" then start() else stop() end
  end)
  p:observe("metadata", function(data)
    tags = {}
    if type(data) == "table" then
      for k, v in pairs(data) do
        if type(k) == "string" and type(v) == "string" then tags[k:lower()] = v end
      end
    end
    update()
  end)
  p:observe("speed", function(speed)
    rate = tonumber(speed) or 1
    update()
  end)
  p:on("seek", function() seeking = true end)
  p:on("end-file", function() seeking, seeked = false, false end)
  p:on("playback-restart", function()
    if seeking then
      seeking, seeked = false, true
      update()
    end
  end)
  p:on("property-change", function(msg)
    if msg.name == "path" then seeking, seeked = false, false end
    if msg.name ~= "time-pos" then update() end
  end)
  if p.state == "calisiyor" then start() end
  return update
end

return M
