-- Çalma listesi Neovim'de kalır. Üretici her seferinde yalnızca etkin öğeyi bilir.
local canvas = require("nvgui.canvas")
local uv = vim.uv
local M = {}
local Player = {}
Player.__index = Player
local limit = 256 * 1024

local function warn(msg)
  vim.notify("nvgui video: " .. msg, vim.log.levels.WARN)
end

local function number(n, min, max)
  return type(n) == "number" and n >= min and n <= max
end

local function integer(n)
  return number(n, 0, 2^53 - 1) and n == math.floor(n)
end

local function label(s)
  return type(s) == "string" and #s <= 256 and not s:find("%c")
end

local function fields(t, keys)
  if type(t) ~= "table" then return false end
  for k in pairs(t) do
    if not keys[k] then return false end
  end
  return true
end

local function valid(m)
  if not fields(m, { v=true, id=true, seq=true, kind=true, value=true })
    or m.v ~= 1 or not integer(m.id) or not integer(m.seq) then return false end
  local v = m.value
  if m.kind == "ready" then return m.id == 0 and m.seq == 0 and integer(v) and v > 0 end
  if m.id == 0 or m.seq == 0 then return false end
  if m.kind == "clock" then
    return fields(v, { pos=true, pause=true, drops=true }) and number(v.pos, 0, 1e9)
      and type(v.pause) == "boolean" and integer(v.drops)
  end
  if m.kind == "ended" then return v == true end
  if m.kind == "error" or m.kind == "warning" then return label(v) end
  if m.kind ~= "info" or not fields(v, { duration=true, tracks=true, chapters=true })
    or not number(v.duration, 0, 1e9) or not vim.islist(v.tracks) or #v.tracks > 128
    or not vim.islist(v.chapters) or #v.chapters > 512 then return false end
  local counts = { audio = 0, sub = 0 }
  for _, t in ipairs(v.tracks) do
    if not fields(t, { type=true, id=true, title=true, lang=true }) or not counts[t.type]
      or t.id ~= counts[t.type] + 1 or not label(t.title) or not label(t.lang) then return false end
    counts[t.type] = t.id
  end
  for _, ch in ipairs(v.chapters) do
    if not fields(ch, { time=true, title=true }) or not number(ch.time, 0, 1e9)
      or not label(ch.title) then return false end
  end
  return true
end

local function history()
  local path = vim.fn.stdpath("state") .. "/nvgui/video-pos.json"
  local rows = {}
  local stat = uv.fs_stat(path)
  if stat and stat.size <= 16 * 1024 * 1024 then
    local ok, data = pcall(function() return vim.json.decode(table.concat(vim.fn.readfile(path), "\n")) end)
    if ok and vim.islist(data) then
      for _, row in ipairs(data) do
        if type(row) == "table" and type(row.path) == "string" and number(row.pos, 0, 1e9) then
          rows[#rows+1] = { path = row.path, pos = row.pos }
          if #rows == 500 then break end
        end
      end
    else
      warn("konum geçmişi okunamadı")
    end
  end
  return rows, path
end

local function save(self, finished)
  local path = self._resume.path
  if self._no_history or not path or not self.loaded then return end
  local rows, dest = history()
  local pos = self.props["time-pos"]
  local out = {}
  if not finished and not self.props["eof-reached"] and pos > 0 then
    out[1] = { path = path, pos = pos }
  end
  for _, item in ipairs(rows) do
    if item.path ~= path and #out < 500 then out[#out+1] = item end
  end
  local data = vim.json.encode(out)
  local ok = pcall(vim.fn.mkdir, vim.fs.dirname(dest), "p", 448)
  local fd, tmp
  if ok then fd, tmp = uv.fs_mkstemp(dest .. ".XXXXXX") end
  if not fd then warn("konum dosyası açılamadı") return end
  local n = uv.fs_write(fd, data, 0)
  local closed = uv.fs_close(fd)
  if n ~= #data or not closed or not uv.fs_rename(tmp, dest) then
    if not uv.fs_unlink(tmp) then warn("geçici konum dosyası silinemedi") end
    warn("konum kaydedilemedi")
  end
end

function Player:on(event, fn)
  self.listeners[event] = self.listeners[event] or {}
  table.insert(self.listeners[event], fn)
  return self
end

function Player:observe(prop, fn)
  if self.props[prop] ~= nil then fn(self.props[prop], prop) end
  return self:on("prop:" .. prop, fn)
end

function Player:emit(event, ...)
  for _, fn in ipairs(self.listeners[event] or {}) do fn(...) end
end

function Player:update(prop, value)
  if self.props[prop] == value and type(value) ~= "table" then return end
  self.props[prop] = value
  self:emit("prop:" .. prop, value, prop)
end

function Player:send(cmd)
  self.seq = self.seq + 1
  local raw = vim.json.encode({ v = 1, id = self.id, seq = self.seq, cmd = cmd })
  if #raw > limit then warn("ileti fazla uzun") return false end
  if self.state == "baslatiliyor" then
    if #self.queue >= 128 then warn("komut kuyruğu dolu") return false end
    table.insert(self.queue, raw)
    return true
  end
  if not self.surface:send(raw) then warn("üreticiye ulaşılamadı") return false end
  return true
end

function Player:load(index, restart)
  local p = self.props
  local item = p.playlist[index]
  if not item then return false end
  save(self)
  self.loaded = false
  self._restore = nil
  self.id = self.id + 1
  self.index = index
  self._resume.path = item.filename
  local pos = 0
  if not restart and not self._no_history then
    for _, row in ipairs(history()) do
      if row.path == item.filename then pos = row.pos break end
    end
  end
  local paused = not restart and not p["eof-reached"] and p.pause == true
  self:update("playlist", p.playlist)
  self:update("playlist-pos", index - 1)
  self:update("path", item.filename)
  self:update("time-pos", pos)
  self:update("duration", 0)
  self:update("pause", paused)
  self:update("eof-reached", false)
  self:update("track-list", {})
  self:update("chapter-list", {})
  self:update("chapter", -1)
  self:update("aid", false)
  self:update("sid", false)
  self:update("frame-drop-count", 0)
  if self.state == "baslatiliyor" then self.queue = {} end
  local path = item.filename
  if #path > 16384 or path:find("[%z\r\n]") or not (path:match("^/") or path:match("^https?://")) then
    local id = self.id
    vim.schedule(function()
      if self.state ~= "kapali" and id == self.id then self:failed("geçersiz yol veya protokol") end
    end)
    return false
  end
  return self:send({ open = { path = path, pos = pos, speed = p.speed, gain = p.mute and 0 or p.volume, pause = paused } })
end

function Player:move(delta, automatic)
  local p = self.props
  if not self.index then return false end
  local index = self.index + delta
  if automatic and p["loop-file"] == "inf" then index = self.index end
  if p["loop-playlist"] == "inf" then index = (index - 1) % #p.playlist + 1 end
  if p.playlist[index] then return self:load(index, automatic) end
  return false
end

function Player:failed(message)
  self:emit("end-file", { reason = "error", file_error = message, playlist_entry_id = self.props.playlist[self.index].id })
  -- Bozuk öğeler tekrar kipinde sonsuz döngü oluşturmamalı.
  if self.index < #self.props.playlist then self:load(self.index + 1) end
end

function Player:select(prop, id)
  local kind = prop == "aid" and "audio" or "sub"
  local tracks = self.props["track-list"]
  for _, t in ipairs(tracks) do
    if t.type == kind then t.selected = t.id == id end
  end
  self:update(prop, id)
  self:update("track-list", tracks)
end

function Player:chapter()
  local index = -1
  for i, ch in ipairs(self.props["chapter-list"]) do
    if ch.time <= self.props["time-pos"] then index = i - 1 end
  end
  self:update("chapter", index)
end

function Player:receive(raw)
  if type(raw) ~= "string" or #raw > limit or self.state == "kapali" then return end
  local ok, m = pcall(vim.json.decode, raw)
  if not ok or not valid(m) then warn("geçersiz üretici iletisi") return end
  local v = m.value
  if m.kind == "ready" then
    if self.state ~= "baslatiliyor" then return end
    self.pid = v
    self.state = "calisiyor"
    self:emit("state", self.state)
    for _, msg in ipairs(self.queue) do
      if not self.surface:send(msg) then warn("üreticiye ulaşılamadı") break end
    end
    self.queue = {}
    self:emit("connected", {})
    return
  end
  if m.id ~= self.id or m.seq > self.seq or m.seq < self.received then return end
  self.received = m.seq
  if m.kind == "info" then
    self.loaded = true
    self:update("duration", v.duration)
    self:update("chapter-list", v.chapters)
    self:chapter()
    local audio = false
    for _, t in ipairs(v.tracks) do
      if t.lang == "" then t.lang = nil end
      if t.title == "" then t.title = nil end
      if t.type == "audio" then audio = 1 end
    end
    self:update("track-list", v.tracks)
    -- Yeniden başlatma öncesi seçili izler info dolduktan sonra geri yüklenir.
    local restore = self._restore
    self._restore = nil
    if restore then
      if type(restore.sub_vis) == "boolean" then
        self:update("sub-visibility", restore.sub_vis)
      end
      local has_aid = restore.aid == false or (type(restore.aid) == "number"
        and vim.iter(v.tracks):any(function(t) return t.type == "audio" and t.id == restore.aid end))
      if has_aid then
        self:select("aid", restore.aid)
        if restore.aid ~= audio then
          self:send({ audio = restore.aid or 0 })
        end
      else
        self:select("aid", audio)
      end
      local has_sid = type(restore.sid) == "number"
        and vim.iter(v.tracks):any(function(t) return t.type == "sub" and t.id == restore.sid end)
      if has_sid then
        self:select("sid", restore.sid)
        if self.props["sub-visibility"] then
          self:send({ subtitle = restore.sid })
        end
      end
    else
      self:select("aid", audio)
    end
    self:emit("file-loaded", {})
  elseif m.kind == "warning" then
    warn(v)
  elseif m.kind == "error" then
    self:failed(v)
  elseif m.seq == self.seq and m.kind == "clock" then
    self:update("pause", v.pause)
    self:update("time-pos", v.pos)
    self:update("frame-drop-count", v.drops)
    self:chapter()
  elseif m.seq == self.seq and m.kind == "ended" then
    save(self, true)
    self.loaded = false
    if not self:move(1, true) then self:update("eof-reached", true) end
  end
end

function Player:apply(prop, value)
  local p = self.props
  if prop == "chapter" then
    local ch = integer(value) and p["chapter-list"][value + 1]
    return ch and self:command({ "seek", ch.time, "absolute" }) or false
  elseif prop == "loop-file" or prop == "loop-playlist" then
    if value ~= "no" and value ~= "inf" then return false end
    self:update(prop, value)
    return true
  elseif prop == "aid" or prop == "sid" then
    local kind = prop == "aid" and "audio" or "sub"
    if value == "no" then value = false end
    if value ~= false and not vim.iter(p["track-list"]):any(function(t) return t.type == kind and t.id == value end) then return false end
    if prop == "sid" and value then self:update("sub-visibility", true) end
    self:select(prop, value)
    if prop == "aid" then return self:send({ audio = value or 0 }) end
    return self:send({ subtitle = p["sub-visibility"] and value or 0 })
  elseif (prop == "pause" or prop == "mute" or prop == "sub-visibility") and type(value) == "boolean"
    or prop == "volume" and number(value, 0, 130) or prop == "speed" and number(value, 0.25, 4) then
    self:update(prop, value)
    if prop == "volume" or prop == "mute" then return self:send({ gain = p.mute and 0 or p.volume }) end
    if prop == "sub-visibility" then
      if value and not p.sid then return self:command({ "cycle", "sid" }) end
      return self:send({ subtitle = value and p.sid or 0 })
    end
    return self:send({ [prop] = value })
  end
  return false
end

function Player:dispatch(args)
  local name, a, b = unpack(args)
  local p = self.props
  if name == "loadfile" and type(a) == "string" and a ~= "" then
    if b ~= "append" then p.playlist = {} end
    local list = p.playlist
    self.entry = self.entry + 1
    list[#list+1] = { filename = a, id = self.entry }
    if #list == 1 then return self:load(1) end
    self:update("playlist", list)
    return true
  elseif name == "playlist-prev" or name == "playlist-next" then
    return self:move(name == "playlist-next" and 1 or -1)
  elseif name == "playlist-shuffle" or name == "playlist-unshuffle" then
    local list = p.playlist
    local current = list[self.index]
    if name == "playlist-shuffle" then
      for i = #list, 2, -1 do
        local j = math.random(i)
        list[i], list[j] = list[j], list[i]
      end
    else
      table.sort(list, function(x,y) return x.id < y.id end)
    end
    for i, item in ipairs(list) do if item == current then self.index = i end end
    self:update("playlist-pos", self.index - 1)
    self:update("playlist", list)
    return true
  elseif name == "seek" and number(a, -1e9, 1e9) then
    local relative = b == "relative" or b == nil
    if not relative and b ~= "absolute" and b ~= "absolute+exact" then return false end
    self:update("eof-reached", false)
    self.loaded = true
    return self:send({ seek = { pos = relative and a or math.max(0,a), relative = relative } })
  elseif name == "frame-step" or name == "frame-back-step" then
    self:update("pause", true)
    return self:send({ step = name == "frame-step" and 1 or -1 })
  elseif name == "cycle" then
    if a == "mute" or a == "sub-visibility" then return self:apply(a, not p[a]) end
    if a == "aid" or a == "sid" then
      local kind = a == "aid" and "audio" or "sub"
      for _, t in ipairs(p["track-list"]) do
        if t.type == kind and t.id > (p[a] or 0) then return self:apply(a, t.id) end
      end
      return self:apply(a, false)
    end
  elseif name == "get_property" and p[a] ~= nil then
    return true, p[a]
  elseif name == "set_property" then
    return self:apply(a, b)
  end
  return false
end

function Player:command(args, cb)
  local ok, data = false, nil
  if self.state ~= "kapali" and type(args) == "table" then ok, data = self:dispatch(args) end
  local err
  if not ok then err = "video komutu uygulanamadı" end
  if cb then cb(err, data) end
  return ok
end

function Player:set(prop, value, cb)
  return self:command({ "set_property", prop, value }, cb)
end

function Player:close(opts)
  if self.state == "kapali" then return end
  self.state = "kapali"
  save(self)
  self:emit("state", self.state)
  self.queue, self.listeners = {}, {}
  if not (opts and opts.wiping) and vim.api.nvim_buf_is_valid(self.surface.buf) then
    self.surface:close()
  end
end

function M.new(opts)
  local self = setmetatable({
    state = "baslatiliyor", _resume = {}, id = 0, seq = 0, received = 0, entry = 0,
    _no_history = opts.no_history == true,
    queue = {}, listeners = {},
    props = { playlist = {}, volume = math.min(opts.volume or require("nvgui.mpv").get_config().volume or 100, 130),
      mute = false, speed = 1, pause = opts.paused == true, ["sub-visibility"] = true, ["loop-file"] = "no", ["loop-playlist"] = "no" },
  }, Player)
  self.surface = canvas.new({ name = opts.name, placement = opts.placement,
    hidden = opts.hidden,
    argv = { opts.cmd or "nvgui-video", "--hwaccel", opts.hwaccel or "none" } })
  require("nvgui.lifecycle").on(self.surface.buf, "restart", function()
    if self.state == "kapali" then return end
    local restore = {
      aid = self.props.aid,
      sid = self.props.sid,
      sub_vis = self.props["sub-visibility"],
    }
    self.state = "baslatiliyor"
    self.queue = {}
    if self.index and self:load(self.index) then
      self._restore = restore
    end
  end)
  self.surface:on("message", function(raw) self:receive(raw) end)
  self.surface:on("exit", function()
    if self.state ~= "kapali" then
      self.state = "durdu"
      self:emit("state", self.state)
      self:emit("exit")
    end
  end)
  for i, path in ipairs(opts.files or {}) do
    self:command({ "loadfile", path, i == 1 and "replace" or "append" })
  end
  return self
end

return M
