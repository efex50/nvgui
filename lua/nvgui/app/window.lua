-- Uygulama içi sanal pencere (nvim penceresi değildir).
local screen = require("nvgui.app.screen")
local surface = require("nvgui.app.surface")

local floor = math.floor
local max = math.max
local min = math.min

local M = {}

local VALID_BORDERS = {
  single = true,
  rounded = true,
}

local Window = {}

function Window:__index(key)
  if key == "lines" then
    local rows = self:size()
    return rows
  elseif key == "columns" then
    local _, cols = self:size()
    return cols
  end
  return Window[key]
end

local function inner_dims(rows, cols, border)
  local b = border and 2 or 0
  return max(0, rows - b), max(0, cols - b)
end

local function clear_wide_at(row_cells, cols, c)
  local existing = row_cells[c + 1]
  if not existing then
    return
  end
  if existing.width == 2 and c + 1 < cols then
    row_cells[c + 2] = { ch = " ", width = 1, style = existing.style }
  elseif existing.width == 0 and c > 0 then
    local left = row_cells[c]
    if left and left.width == 2 then
      row_cells[c] = { ch = " ", width = 1, style = left.style }
    end
  end
end

local function resize_cells(old_cells, old_r, old_c, new_r, new_c)
  local cells = {}
  local copy_r = old_r < new_r and old_r or new_r
  local copy_c = old_c < new_c and old_c or new_c
  for r = 1, copy_r do
    local src = old_cells[r]
    if src then
      local dst = {}
      for c = 1, copy_c do
        local cell = src[c]
        if cell then
          if cell.width == 2 and c == new_c then
            dst[c] = { ch = " ", width = 1, style = cell.style }
          else
            dst[c] = cell
          end
        end
      end
      cells[r] = dst
    end
  end
  return cells
end

function Window:size()
  return inner_dims(self.rows, self.cols, self.border)
end

function Window:rect()
  return { row = self.row, col = self.col, rows = self.rows, cols = self.cols }
end

function Window:move(row, col)
  self.row = floor(tonumber(row) or 0)
  self.col = floor(tonumber(col) or 0)
  self._app:invalidate()
  return self
end

function Window:_apply_resize(rows, cols)
  local old_ir, old_ic = self:size()
  self.rows = max(0, floor(tonumber(rows) or 0))
  self.cols = max(0, floor(tonumber(cols) or 0))
  local new_ir, new_ic = self:size()
  if old_ir ~= new_ir or old_ic ~= new_ic then
    self._cells = resize_cells(self._cells, old_ir, old_ic, new_ir, new_ic)
    for i = 1, #self._children do
      local ch = self._children[i]
      if ch._is_surface then
        ch:_on_parent_resize(new_ir, new_ic)
      end
    end
  end
end

function Window:resize(rows, cols)
  self:_apply_resize(rows, cols)
  self._app:invalidate()
  return self
end

function Window:set_rect(rect)
  if type(rect) ~= "table" then
    return self
  end
  if rect.row ~= nil then
    self.row = floor(tonumber(rect.row) or 0)
  end
  if rect.col ~= nil then
    self.col = floor(tonumber(rect.col) or 0)
  end
  if rect.rows ~= nil or rect.cols ~= nil then
    self:_apply_resize(rect.rows ~= nil and rect.rows or self.rows, rect.cols ~= nil and rect.cols or self.cols)
  end
  self._app:invalidate()
  return self
end

function Window:set_z(z)
  self.z = tonumber(z) or 0
  self._app:invalidate()
  return self
end

function Window:show()
  self.hidden = false
  self._app:invalidate()
  return self
end

function Window:hide()
  self.hidden = true
  self._app:invalidate()
  return self
end

function Window:clear(style)
  local ir, ic = self:size()
  local cells = {}
  if style ~= nil then
    for r = 1, ir do
      local row_cells = {}
      for c = 1, ic do
        row_cells[c] = { ch = " ", width = 1, style = style }
      end
      cells[r] = row_cells
    end
  end
  self._cells = cells
  self._cursor_row = 0
  self._cursor_col = 0
  self._app:invalidate()
  return self
end

function Window:put(row, col, text, style)
  local ir, ic = self:size()
  local r = floor(tonumber(row) or 0)
  local c = floor(tonumber(col) or 0)
  if r < 0 or r >= ir or ic <= 0 then
    return self
  end
  local clusters = screen.split_clusters(text)
  if #clusters == 0 then
    return self
  end
  local row_cells = self._cells[r + 1]
  if not row_cells then
    row_cells = {}
    self._cells[r + 1] = row_cells
  end
  for i = 1, #clusters do
    local cl = clusters[i]
    if cl.width == 2 then
      if c >= 0 and c + 1 < ic then
        clear_wide_at(row_cells, ic, c)
        clear_wide_at(row_cells, ic, c + 1)
        row_cells[c + 1] = { ch = cl.ch, width = 2, style = style }
        row_cells[c + 2] = { ch = "", width = 0, style = style }
      elseif c == -1 then
        clear_wide_at(row_cells, ic, 0)
        row_cells[1] = { ch = " ", width = 1, style = style }
      elseif c == ic - 1 then
        clear_wide_at(row_cells, ic, c)
        row_cells[c + 1] = { ch = " ", width = 1, style = style }
      end
      c = c + 2
    else
      if c >= 0 and c < ic then
        clear_wide_at(row_cells, ic, c)
        row_cells[c + 1] = { ch = cl.ch, width = 1, style = style }
      end
      c = c + 1
    end
    if c >= ic then
      break
    end
  end
  self._app:invalidate()
  return self
end

function Window:_scroll_up(ir)
  if ir <= 0 then
    return
  end
  for r = 1, ir - 1 do
    self._cells[r] = self._cells[r + 1]
  end
  self._cells[ir] = {}
end

function Window:write(text, style)
  local ir, ic = self:size()
  if ir <= 0 or ic <= 0 then
    return self
  end
  local raw = tostring(text or ""):gsub("\r\n", "\n")
  local lines = vim.split(raw, "\n", { plain = true })
  local cr = max(0, min(self._cursor_row, ir - 1))
  local cc = max(0, self._cursor_col)

  for li = 1, #lines do
    if li > 1 then
      cc = 0
      cr = cr + 1
      if cr >= ir then
        self:_scroll_up(ir)
        cr = ir - 1
      end
    end
    local clusters = screen.split_clusters(lines[li])
    for i = 1, #clusters do
      local cl = clusters[i]
      if cc + cl.width > ic then
        if cl.width == 2 and ic == 1 then
          -- 1 sütunlu pencerede geniş karakter sonsuz döngüye girmesin.
          cl = { ch = " ", width = 1 }
        else
          cc = 0
          cr = cr + 1
          if cr >= ir then
            self:_scroll_up(ir)
            cr = ir - 1
          end
        end
      end
      local row_cells = self._cells[cr + 1]
      if not row_cells then
        row_cells = {}
        self._cells[cr + 1] = row_cells
      end
      if cl.width == 2 then
        clear_wide_at(row_cells, ic, cc)
        clear_wide_at(row_cells, ic, cc + 1)
        row_cells[cc + 1] = { ch = cl.ch, width = 2, style = style }
        row_cells[cc + 2] = { ch = "", width = 0, style = style }
        cc = cc + 2
      else
        clear_wide_at(row_cells, ic, cc)
        row_cells[cc + 1] = { ch = cl.ch, width = 1, style = style }
        cc = cc + 1
      end
    end
  end

  self._cursor_row = cr
  self._cursor_col = cc
  self._app:invalidate()
  return self
end

function Window:cursor(row, col)
  if row == nil or col == nil then
    self._show_cursor = false
  else
    local ir, ic = self:size()
    local r = floor(tonumber(row) or 0)
    local c = floor(tonumber(col) or 0)
    if ir > 0 then
      r = max(0, min(r, ir - 1))
    else
      r = 0
    end
    if ic > 0 then
      c = max(0, min(c, ic - 1))
    else
      c = 0
    end
    self._cursor_row = r
    self._cursor_col = c
    self._show_cursor = true
  end
  self._app:invalidate()
  return self
end

function Window:window(opts)
  opts = opts or {}
  local ir, ic = self:size()
  local row = floor(tonumber(opts.row) or 0)
  local col = floor(tonumber(opts.col) or 0)
  local rows = opts.rows ~= nil and max(0, floor(tonumber(opts.rows) or 0)) or max(0, ir - row)
  local cols = opts.cols ~= nil and max(0, floor(tonumber(opts.cols) or 0)) or max(0, ic - col)
  local child = M.new(self._app, self, {
    row = row,
    col = col,
    rows = rows,
    cols = cols,
    z = opts.z,
    border = opts.border,
    title = opts.title,
    bg = opts.bg,
    hidden = opts.hidden,
  })
  self._children[#self._children + 1] = child
  self._app:invalidate()
  return child
end

function Window:surface(opts)
  return surface.new(self._app, self, opts)
end

function Window:_contains(target)
  if self == target then
    return true
  end
  for i = 1, #self._children do
    local ch = self._children[i]
    if not ch._is_surface and ch:_contains(target) then
      return true
    end
  end
  return false
end

function Window:_close_subtree()
  self._closed = true
  for i = #self._children, 1, -1 do
    local ch = self._children[i]
    if ch._is_surface then
      ch:remove()
    else
      ch:_close_subtree()
    end
  end
  self._children = {}
  self._cells = {}
end

function Window:close()
  if self._closed then
    return
  end
  if not self._parent then
    -- Kök pencereyi kapatmak çocukları temizler ama kökü ayakta tutar.
    for i = #self._children, 1, -1 do
      local ch = self._children[i]
      if ch._is_surface then
        ch:remove()
      else
        ch:close()
      end
    end
    self._app:invalidate()
    return
  end
  if self._app._focused and self:_contains(self._app._focused) then
    self._app._focused = nil
  end
  local siblings = self._parent._children
  for i = 1, #siblings do
    if siblings[i] == self then
      table.remove(siblings, i)
      break
    end
  end
  self:_close_subtree()
  self._app:invalidate()
end

function M.new(app, parent, opts)
  opts = opts or {}
  local border = opts.border
  if border ~= nil and not VALID_BORDERS[border] then
    error("nvgui.app: geçersiz border: " .. tostring(border), 2)
  end
  return setmetatable({
    _app = app,
    _parent = parent,
    _order = app:_next_order(),
    _children = {},
    _cells = {},
    _cursor_row = 0,
    _cursor_col = 0,
    _show_cursor = false,
    _abs_inner_row = 0,
    _abs_inner_col = 0,
    _closed = false,
    row = floor(tonumber(opts.row) or 0),
    col = floor(tonumber(opts.col) or 0),
    rows = max(0, floor(tonumber(opts.rows) or 0)),
    cols = max(0, floor(tonumber(opts.cols) or 0)),
    z = tonumber(opts.z) or 0,
    border = border,
    title = opts.title,
    bg = opts.bg,
    hidden = opts.hidden == true,
  }, Window)
end

return M
