-- Uygulama içi gömülü resim/video/yüzey nesnesi.
local source = require("nvgui.app.source")

local floor = math.floor
local max = math.max

local M = {}

local Surface = {}
Surface.__index = Surface

local function image_bg(self)
  return require("nvgui.app.screen").background(self._parent.bg)
end

local function make_source(self, kind, abs_path)
  return source.new({
    kind = kind,
    path = abs_path,
    cmd = self._cmd,
    hwaccel = self._hwaccel,
    volume = self._volume,
    paused = self._paused,
    on_ready = function()
      if self._removed then
        return
      end
      self._error = nil
      self._app:invalidate()
    end,
    on_error = function()
      if self._removed then
        return
      end
      self._app:invalidate()
    end,
  })
end

function Surface:_ensure_producer()
  if self._removed or not self._app:_gui_active() then
    return false
  end
  if self._kind == "source" then
    return self._ext_source ~= nil and vim.api.nvim_buf_is_valid(self._ext_source)
  elseif self._source then
    local bg = self._kind == "image" and image_bg(self) or nil
    return self._source:ensure(bg)
  end
  return false
end

function Surface:_source_buf()
  if self._removed or self._error then
    return nil
  end
  if self._kind == "source" then
    if type(self._ext_source) == "number" and vim.api.nvim_buf_is_valid(self._ext_source) then
      return self._ext_source
    end
    return nil
  elseif self._source then
    return self._source:buf()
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
    if self._source then
      self._source:stop()
    end
  elseif event == "attach" then
    if chan_changed and self._source then
      self._source:stop()
    end
    self._error = nil
    if self._source then
      self._source:clear_error()
    end
    self:_ensure_producer()
  elseif event == "ui_leave" then
    if not self._error and not (self._source and self._source.error) then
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
  local abs_path = source.normalize_path(path)
  if not abs_path then
    self._error = "geçersiz resim yolu"
    self._app:invalidate()
    return self
  end
  self._kind = "image"
  self._ext_source = nil
  self._path = abs_path
  self._error = nil

  -- Yeni kaynak: hazır olana kadar alan boş kalır, eski resim yeni içeriğin yanında görünmez.
  if self._source then
    self._source:stop()
  end
  self._source = make_source(self, "image", abs_path)
  if self._app:_gui_active() then
    self._source:start(image_bg(self))
  end
  self._app:invalidate()
  return self
end

function Surface:play()
  self._paused = false
  if self._source then
    self._source:set_paused(false)
  end
  return self
end

function Surface:pause()
  self._paused = true
  if self._source then
    self._source:set_paused(true)
  end
  return self
end

function Surface:remove()
  if self._removed then
    return
  end
  self._removed = true
  if self._source then
    self._source:stop()
    self._source = nil
  end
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
    path = source.normalize_path(opts.image)
  elseif opts.video ~= nil then
    kind = "video"
    path = source.normalize_path(opts.video)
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
    _error = nil,
    _source = nil,
    id = app:_alloc_embed_id(),
    row = row,
    col = col,
    rows = rows,
    cols = cols,
    z = tonumber(opts.z) or 0,
    hidden = opts.hidden == true,
    alt = opts.alt,
  }, Surface)

  if kind == "image" or kind == "video" then
    self._source = make_source(self, kind, path)
  end

  parent._children[#parent._children + 1] = self
  app:_register_surface(self)

  if self.id and app:_gui_active() then
    self:_ensure_producer()
  end
  app:invalidate()
  return self
end

return M
