-- Gömülü resim ve video yüzeyleri için ortak üretici yönetimi.
local M = {}

local Source = {}
Source.__index = Source

--- Geçerli bir yolu mutlak yola çevirir; boş veya metin değilse nil döner.
function M.normalize_path(path)
  if type(path) ~= "string" or path == "" then
    return nil
  end
  return vim.fn.fnamemodify(path, ":p")
end

--- Komutun PATH içinde veya kurulu nvgui bin dizininde olup olmadığını denetler.
function M.bin_exists(cmd)
  if type(cmd) ~= "string" or cmd == "" then
    return false
  end
  if vim.fn.executable(cmd) == 1 then
    return true
  end
  if not cmd:find("/", 1, true) then
    local src = debug.getinfo(1, "S").source
    if type(src) == "string" and vim.startswith(src, "@") then
      local this_dir = vim.fn.fnamemodify(src:sub(2), ":p:h")
      if this_dir:match("/share/nvgui/lua/nvgui/app$") then
        local prefix = vim.fn.fnamemodify(this_dir, ":h:h:h:h:h")
        if vim.fn.executable(prefix .. "/bin/" .. cmd) == 1 then
          return true
        end
      end
    end
  end
  return false
end

local function emit_cb(fn, ...)
  if type(fn) == "function" then
    pcall(fn, ...)
  end
end

local function emit_video_state(self, player)
  if type(self._on_video) ~= "function" then
    return
  end
  local props = player.props or {}
  emit_cb(self._on_video, {
    time = props["time-pos"] or 0,
    duration = props.duration or 0,
    paused = props.pause == true,
    ended = props["eof-reached"] == true,
  })
end

local function start_image(self, background)
  local ok_mod, image = pcall(require, "nvgui.image")
  if not ok_mod then
    self.error = "nvgui.image yüklenemedi"
    return false
  end
  local gen = self._gen
  local handle, err = image.source(self._path, {
    cmd = self._cmd,
    background = background or self._background,
    on_loaded = function()
      if self._gen ~= gen then
        return
      end
      self.error = nil
      emit_cb(self._on_ready)
    end,
    on_error = function(msg)
      if self._gen ~= gen then
        return
      end
      self.error = tostring(msg or "resim hatası")
      self._dead = true
      emit_cb(self._on_error, self.error)
    end,
  })
  if not handle then
    self.error = tostring(err or "resim başlatılamadı")
    return false
  end
  self._img_handle = handle
  self.error = nil
  self._dead = false
  return true
end

local function start_video(self)
  local cmd = self._cmd or "nvgui-video"
  if not M.bin_exists(cmd) then
    self.error = cmd .. " bulunamadı"
    return false
  end
  local ok_mod, ffvideo = pcall(require, "nvgui.ffvideo")
  if not ok_mod then
    self.error = "nvgui.ffvideo yüklenemedi"
    return false
  end
  local ok, player = pcall(ffvideo.new, {
    name = vim.fn.fnamemodify(self._path, ":t"),
    placement = "hidden",
    hidden = true,
    no_history = true,
    cmd = cmd,
    hwaccel = self._hwaccel or "none",
    volume = self._volume or 100,
    paused = self._paused,
    files = { self._path },
  })
  if not ok or not player then
    self.error = tostring(player or "video başlatılamadı")
    return false
  end
  local gen = self._gen
  self._vid_player = player
  self.error = nil
  self._dead = false

  player:on("file-loaded", function()
    if self._gen ~= gen then
      return
    end
    self.error = nil
    emit_cb(self._on_ready)
    emit_video_state(self, player)
  end)
  if type(self._on_video) == "function" then
    local function on_prop()
      if self._gen ~= gen then
        return
      end
      emit_video_state(self, player)
    end
    player:on("prop:time-pos", on_prop)
    player:on("prop:duration", on_prop)
    player:on("prop:pause", on_prop)
    player:on("prop:eof-reached", on_prop)
  end
  player:on("end-file", function(ev)
    if self._gen ~= gen then
      return
    end
    if ev and ev.reason == "error" then
      self.error = tostring(ev.file_error or "video hatası")
      self._dead = true
      emit_cb(self._on_error, self.error)
    end
  end)
  player:on("exit", function()
    if self._gen ~= gen then
      return
    end
    local had_error = self.error ~= nil
    self._dead = true
    if not had_error then
      self.error = "video üreticisi sonlandı"
      emit_cb(self._on_error, self.error)
    end
  end)
  return true
end

function M.new(opts)
  opts = opts or {}
  return setmetatable({
    _kind = opts.kind,
    _path = opts.path,
    _cmd = opts.cmd,
    _hwaccel = opts.hwaccel,
    _volume = opts.volume,
    _paused = opts.paused == true,
    _background = opts.background,
    _on_ready = opts.on_ready,
    _on_error = opts.on_error,
    _on_video = opts.on_video,
    _gen = 0,
    _dead = false,
    _img_handle = nil,
    _vid_player = nil,
    error = nil,
  }, Source)
end

function Source:stop()
  -- Eski üreticiden geç gelen olaylar yeni oturumu etkilemesin.
  self._gen = self._gen + 1
  if self._img_handle then
    local h = self._img_handle
    self._img_handle = nil
    pcall(function()
      h:close()
    end)
  end
  if self._vid_player then
    local p = self._vid_player
    self._vid_player = nil
    pcall(function()
      p:close()
    end)
  end
  self._dead = false
end

function Source:clear_error()
  self.error = nil
  self._dead = false
end

function Source:alive()
  if self._dead then
    return false
  end
  if self._kind == "image" then
    return self._img_handle ~= nil and vim.api.nvim_buf_is_valid(self._img_handle.buf)
  elseif self._kind == "video" then
    return self._vid_player ~= nil and self._vid_player.surface ~= nil
      and vim.api.nvim_buf_is_valid(self._vid_player.surface.buf)
  end
  return false
end

function Source:buf()
  if self._dead or self.error then
    return nil
  end
  if self._kind == "image" then
    if self._img_handle and vim.api.nvim_buf_is_valid(self._img_handle.buf) then
      return self._img_handle.buf
    end
  elseif self._kind == "video" then
    if self._vid_player and self._vid_player.surface
      and vim.api.nvim_buf_is_valid(self._vid_player.surface.buf) then
      return self._vid_player.surface.buf
    end
  end
  return nil
end

function Source:start(background)
  self:stop()
  if not self._path then
    return false
  end
  if self._kind == "image" then
    return start_image(self, background)
  elseif self._kind == "video" then
    return start_video(self)
  end
  return false
end

function Source:ensure(background)
  if self:alive() then
    return true
  end
  if not self._path then
    return false
  end
  return self:start(background)
end

function Source:set_paused(paused)
  self._paused = paused == true
  if self._vid_player and not self._dead then
    pcall(function()
      self._vid_player:set("pause", self._paused)
    end)
  end
end

function Source:set_volume(volume)
  self._volume = volume
  if self._vid_player and not self._dead then
    pcall(function()
      self._vid_player:set("volume", volume)
    end)
  end
end

function Source:seek(seconds, relative)
  if self._vid_player and not self._dead then
    pcall(function()
      self._vid_player:command({ "seek", seconds, relative and "relative" or "absolute" })
    end)
  end
end

return M
