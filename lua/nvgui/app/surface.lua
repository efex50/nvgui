-- Uygulama içi gömülü resim/video/yüzey nesnesi.
local floor = math.floor
local max = math.max

local M = {}

local Surface = {}
Surface.__index = Surface

local function normalize_path(path)
  if type(path) ~= "string" or path == "" then
    return nil
  end
  return vim.fn.fnamemodify(path, ":p")
end

local function bin_exists(cmd)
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

local function stop_owned(self)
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

local function start_image(self, abs_path)
  local ok_mod, image = pcall(require, "nvgui.image")
  if not ok_mod then
    self._error = "nvgui.image yüklenemedi"
    return false
  end
  local handle, err = image.source(abs_path, {
    cmd = self._cmd,
    background = require("nvgui.app.screen").background(self._parent.bg),
    on_loaded = function()
      if self._removed then
        return
      end
      self._error = nil
      self._app:invalidate()
    end,
    on_error = function(msg)
      if self._removed then
        return
      end
      self._error = tostring(msg or "resim hatası")
      self._dead = true
      self._app:invalidate()
    end,
  })
  if not handle then
    self._error = tostring(err or "resim başlatılamadı")
    return false
  end
  self._img_handle = handle
  self._error = nil
  self._dead = false
  return true
end

local function start_video(self, abs_path)
  local cmd = self._cmd or "nvgui-video"
  if not bin_exists(cmd) then
    self._error = cmd .. " bulunamadı"
    return false
  end
  local ok_mod, ffvideo = pcall(require, "nvgui.ffvideo")
  if not ok_mod then
    self._error = "nvgui.ffvideo yüklenemedi"
    return false
  end
  local ok, player = pcall(ffvideo.new, {
    name = vim.fn.fnamemodify(abs_path, ":t"),
    placement = "hidden",
    hidden = true,
    no_history = true,
    cmd = cmd,
    hwaccel = self._hwaccel or "none",
    volume = self._volume or 100,
    paused = self._paused,
    files = { abs_path },
  })
  if not ok or not player then
    self._error = tostring(player or "video başlatılamadı")
    return false
  end
  self._vid_player = player
  self._error = nil
  self._dead = false
  player:on("end-file", function(ev)
    if self._removed then
      return
    end
    if ev and ev.reason == "error" then
      self._error = tostring(ev.file_error or "video hatası")
      self._dead = true
      self._app:invalidate()
    end
  end)
  player:on("exit", function()
    if self._removed then
      return
    end
    self._dead = true
    if not self._error then
      self._error = "video üreticisi sonlandı"
    end
    self._app:invalidate()
  end)
  return true
end

function Surface:_ensure_producer()
  if self._removed or not self._app:_gui_active() then
    return false
  end
  if self._kind == "source" then
    return self._ext_source ~= nil and vim.api.nvim_buf_is_valid(self._ext_source)
  elseif self._kind == "image" then
    if self._img_handle and not self._dead and vim.api.nvim_buf_is_valid(self._img_handle.buf) then
      return true
    end
    if self._path then
      stop_owned(self)
      return start_image(self, self._path)
    end
  elseif self._kind == "video" then
    if self._vid_player and not self._dead and self._vid_player.surface
      and vim.api.nvim_buf_is_valid(self._vid_player.surface.buf) then
      return true
    end
    if self._path then
      stop_owned(self)
      return start_video(self, self._path)
    end
  end
  return false
end

function Surface:_source_buf()
  if self._removed or self._dead or self._error then
    return nil
  end
  if self._kind == "source" then
    if type(self._ext_source) == "number" and vim.api.nvim_buf_is_valid(self._ext_source) then
      return self._ext_source
    end
    return nil
  elseif self._kind == "image" then
    if self._img_handle and vim.api.nvim_buf_is_valid(self._img_handle.buf) then
      return self._img_handle.buf
    end
    return nil
  elseif self._kind == "video" then
    if self._vid_player and self._vid_player.surface
      and vim.api.nvim_buf_is_valid(self._vid_player.surface.buf) then
      return self._vid_player.surface.buf
    end
    return nil
  end
  return nil
end

function Surface:_on_parent_resize(inner_rows, inner_cols)
  if self._auto_rows then
    self.rows = max(0, inner_rows - self.row)
  end
  if self._auto_cols then
    self.cols = max(0, inner_cols - self.col)
  end
end

function Surface:_on_gui_state(event, chan_changed)
  if self._removed then
    return
  end
  if event == "detach" then
    if self._kind ~= "source" then
      stop_owned(self)
    end
  elseif event == "attach" then
    if chan_changed and self._kind ~= "source" then
      stop_owned(self)
    end
    self._error = nil
    self._dead = false
    self:_ensure_producer()
  elseif event == "ui_leave" then
    if not self._error then
      self:_ensure_producer()
    end
  end
end

function Surface:move(row, col)
  self.row = floor(tonumber(row) or 0)
  self.col = floor(tonumber(col) or 0)
  self._app:invalidate()
  return self
end

function Surface:resize(rows, cols)
  self.rows = max(0, floor(tonumber(rows) or 0))
  self.cols = max(0, floor(tonumber(cols) or 0))
  self._auto_rows = false
  self._auto_cols = false
  self._app:invalidate()
  return self
end

function Surface:set_rect(rect)
  if type(rect) ~= "table" then
    return self
  end
  if rect.row ~= nil then
    self.row = floor(tonumber(rect.row) or 0)
  end
  if rect.col ~= nil then
    self.col = floor(tonumber(rect.col) or 0)
  end
  if rect.rows ~= nil then
    self.rows = max(0, floor(tonumber(rect.rows) or 0))
    self._auto_rows = false
  end
  if rect.cols ~= nil then
    self.cols = max(0, floor(tonumber(rect.cols) or 0))
    self._auto_cols = false
  end
  self._app:invalidate()
  return self
end

function Surface:set_z(z)
  self.z = tonumber(z) or 0
  self._app:invalidate()
  return self
end

function Surface:show()
  self.hidden = false
  self._app:invalidate()
  return self
end

function Surface:hide()
  self.hidden = true
  self._app:invalidate()
  return self
end

function Surface:set_image(path)
  if self._removed then
    return self
  end
  local abs_path = normalize_path(path)
  if not abs_path then
    self._error = "geçersiz resim yolu"
    self._app:invalidate()
    return self
  end
  self._kind = "image"
  self._ext_source = nil
  self._path = abs_path
  self._error = nil
  self._dead = false

  -- Yeni kaynak: hazır olana kadar alan boş kalır, eski resim yeni içeriğin yanında görünmez.
  stop_owned(self)
  if self._app:_gui_active() then
    start_image(self, abs_path)
  end
  self._app:invalidate()
  return self
end

function Surface:play()
  self._paused = false
  if self._vid_player and not self._dead then
    pcall(function()
      self._vid_player:set("pause", false)
    end)
  end
  return self
end

function Surface:pause()
  self._paused = true
  if self._vid_player and not self._dead then
    pcall(function()
      self._vid_player:set("pause", true)
    end)
  end
  return self
end

function Surface:remove()
  if self._removed then
    return
  end
  self._removed = true
  stop_owned(self)
  if self._parent and self._parent._children then
    local ch = self._parent._children
    for i = 1, #ch do
      if ch[i] == self then
        table.remove(ch, i)
        break
      end
    end
  end
  self._app:_unregister_surface(self)
  self._app:invalidate()
end

function M.new(app, parent, opts)
  opts = opts or {}
  local inner_rows, inner_cols = parent:size()
  local row = floor(tonumber(opts.row) or 0)
  local col = floor(tonumber(opts.col) or 0)
  local auto_rows = opts.rows == nil
  local auto_cols = opts.cols == nil
  local rows = auto_rows and max(0, inner_rows - row) or max(0, floor(tonumber(opts.rows) or 0))
  local cols = auto_cols and max(0, inner_cols - col) or max(0, floor(tonumber(opts.cols) or 0))

  local kind = nil
  local path = nil
  local ext_source = nil
  if opts.source ~= nil then
    kind = "source"
    ext_source = opts.source
  elseif opts.image ~= nil then
    kind = "image"
    path = normalize_path(opts.image)
  elseif opts.video ~= nil then
    kind = "video"
    path = normalize_path(opts.video)
  end

  local self = setmetatable({
    _is_surface = true,
    _app = app,
    _parent = parent,
    _order = app:_next_order(),
    _kind = kind,
    _path = path,
    _ext_source = ext_source,
    _cmd = opts.cmd,
    _hwaccel = opts.hwaccel,
    _volume = opts.volume,
    _paused = opts.paused == true,
    _auto_rows = auto_rows,
    _auto_cols = auto_cols,
    _removed = false,
    _dead = false,
    _error = nil,
    _img_handle = nil,
    _vid_player = nil,
    id = app:_alloc_embed_id(),
    row = row,
    col = col,
    rows = rows,
    cols = cols,
    z = tonumber(opts.z) or 0,
    hidden = opts.hidden == true,
    alt = opts.alt,
  }, Surface)

  parent._children[#parent._children + 1] = self
  app:_register_surface(self)

  if self.id and app:_gui_active() then
    self:_ensure_producer()
  end
  app:invalidate()
  return self
end

return M
