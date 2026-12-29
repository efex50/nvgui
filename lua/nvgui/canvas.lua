-- nvgui canvas nesnesi, pencere başına viewport ve varsayılan proxy tuşları.
local lifecycle = require("nvgui.lifecycle")
local sync = require("nvgui.sync")

local M = {}

local PAN_STEP = 40
local SCROLL_HALF_STEP = 200
local PAGE_STEP = 600
--- Belge sınırını aşan değer; GUI içerik sınırına kırpar.
local FAR = 1e9
local ZOOM_FACTOR = 1.25
local MIN_ZOOM = 0.05
local MAX_ZOOM = 64.0

local VALID_EVENTS = {
  message = true,
  state = true,
  exit = true,
}

local viewports = {}
local keymaps_enabled_fn = function()
  return true
end

local function is_finite(x)
  return type(x) == "number" and x == x and x ~= math.huge and x ~= -math.huge
end

local function clamp_zoom(z)
  if z < MIN_ZOOM then
    return MIN_ZOOM
  end
  if z > MAX_ZOOM then
    return MAX_ZOOM
  end
  return z
end

local function copy_list(list)
  local out = {}
  for i = 1, #list do
    out[i] = list[i]
  end
  return out
end

local function default_viewport()
  return { scroll_x = 0.0, scroll_y = 0.0, zoom = 1.0 }
end

local function ensure_buf_viewports(buf)
  local map = viewports[buf]
  if not map then
    map = {}
    viewports[buf] = map
  end
  return map
end

local function resolve_win(buf, explicit_win)
  if not vim.api.nvim_buf_is_valid(buf) then
    return nil
  end
  if explicit_win ~= nil then
    local w = sync.to_int(explicit_win)
    if not w or w <= 0 then
      error("nvgui: geçersiz pencere kimliği: " .. tostring(explicit_win), 2)
    end
    if not vim.api.nvim_win_is_valid(w) or sync.shown_buf(w) ~= buf then
      return nil
    end
    return w
  end

  local cur = vim.api.nvim_get_current_win()
  if vim.api.nvim_win_is_valid(cur) and sync.shown_buf(cur) == buf then
    return cur
  end

  local wins = vim.api.nvim_list_wins()
  for i = 1, #wins do
    local w = wins[i]
    if vim.api.nvim_win_is_valid(w) and sync.shown_buf(w) == buf then
      return w
    end
  end
  return nil
end

local function get_or_init_vp(buf, win)
  local map = ensure_buf_viewports(buf)
  local vp = map[win]
  if not vp then
    vp = default_viewport()
    map[win] = vp
  end
  return vp
end

local function set_viewport(buf, win, scroll_x, scroll_y, zoom, keep_center)
  local map = ensure_buf_viewports(buf)
  local prev = map[win]
  local next_vp = {
    scroll_x = scroll_x,
    scroll_y = scroll_y,
    zoom = zoom,
  }
  if prev and prev.scroll_x == next_vp.scroll_x and prev.scroll_y == next_vp.scroll_y and prev.zoom == next_vp.zoom then
    return false
  end
  map[win] = next_vp
  sync.notify("viewport", {
    win = win,
    scroll_x = next_vp.scroll_x,
    scroll_y = next_vp.scroll_y,
    zoom = next_vp.zoom,
    keep_center = keep_center or nil,
  })
  return true
end

local function scroll_at_mouse(obj, dx, dy)
  local ok, pos = pcall(vim.fn.getmousepos)
  if ok and type(pos) == "table" then
    local w = sync.to_int(pos.winid)
    if w and w > 0 and vim.api.nvim_win_is_valid(w) then
      local b = vim.api.nvim_win_get_buf(w)
      local entry = lifecycle.get(b)
      if entry and entry.kind == "canvas" then
        local vp = get_or_init_vp(b, w)
        set_viewport(b, w, vp.scroll_x + dx, vp.scroll_y + dy, vp.zoom)
        return
      end
    end
  end
  obj:pan(dx, dy)
end

local function install_keymaps(obj)
  if not keymaps_enabled_fn() then
    return
  end
  local buf = obj.buf
  lifecycle.map_restart(buf)
  local function map(lhs, fn, desc)
    vim.keymap.set("n", lhs, fn, {
      buffer = buf,
      silent = true,
      nowait = true,
      desc = desc,
    })
  end

  local function pan_map(keys, dx, dy, desc)
    for _, lhs in ipairs(keys) do
      map(lhs, function()
        obj:pan(dx * vim.v.count1, dy * vim.v.count1)
      end, "nvgui canvas: " .. desc)
    end
  end
  pan_map({ "h", "<Left>" }, -PAN_STEP, 0, "sola kaydır")
  pan_map({ "l", "<Right>" }, PAN_STEP, 0, "sağa kaydır")
  pan_map({ "j", "<Down>" }, 0, PAN_STEP, "aşağı kaydır")
  pan_map({ "k", "<Up>" }, 0, -PAN_STEP, "yukarı kaydır")
  pan_map({ "<C-d>" }, 0, SCROLL_HALF_STEP, "yarım ekran aşağı")
  pan_map({ "<C-u>" }, 0, -SCROLL_HALF_STEP, "yarım ekran yukarı")
  pan_map({ "<C-f>", "<PageDown>" }, 0, PAGE_STEP, "sayfa aşağı")
  pan_map({ "<C-b>", "<PageUp>" }, 0, -PAGE_STEP, "sayfa yukarı")
  pan_map({ "gg", "<Home>" }, 0, -FAR, "başa git")
  pan_map({ "G", "<End>" }, 0, FAR, "sona git")
  for _, lhs in ipairs({ "i", "<CR>" }) do
    map(lhs, function()
      obj:focus()
    end, "nvgui canvas: tuşları üreticiye gönder")
  end
  map("+", function()
    local vp = obj:view()
    obj:zoom(vp.zoom * (ZOOM_FACTOR ^ vim.v.count1))
  end, "nvgui canvas: yakınlaştır")
  map("-", function()
    local vp = obj:view()
    obj:zoom(vp.zoom / (ZOOM_FACTOR ^ vim.v.count1))
  end, "nvgui canvas: uzaklaştır")
  map("=", function()
    obj:fit()
  end, "nvgui canvas: sığdır")
  map("0", function()
    obj:reset()
  end, "nvgui canvas: sıfırla")
  map("<ScrollWheelUp>", function()
    scroll_at_mouse(obj, 0, -PAN_STEP * vim.v.count1)
  end, "nvgui canvas: teker yukarı")
  map("<ScrollWheelDown>", function()
    scroll_at_mouse(obj, 0, PAN_STEP * vim.v.count1)
  end, "nvgui canvas: teker aşağı")
  map("<ScrollWheelLeft>", function()
    scroll_at_mouse(obj, -PAN_STEP * vim.v.count1, 0)
  end, "nvgui canvas: teker sola")
  map("<ScrollWheelRight>", function()
    scroll_at_mouse(obj, PAN_STEP * vim.v.count1, 0)
  end, "nvgui canvas: teker sağa")
end

local Canvas = {}
Canvas.__index = Canvas

function Canvas:send(data)
  if type(data) ~= "string" then
    error("nvgui: canvas mesajı dize (bayt dizisi) olmalı", 2)
  end
  if not vim.api.nvim_buf_is_valid(self.buf) then
    return false
  end
  return sync.notify("canvas_message", { buf = self.buf, data = data })
end

function Canvas:on(event, fn)
  if not VALID_EVENTS[event] then
    error("nvgui: geçersiz canvas olayı: " .. tostring(event), 2)
  end
  lifecycle.on(self.buf, event, fn)
  return self
end

function Canvas:zoom(factor, win)
  if not is_finite(factor) then
    error("nvgui: zoom sonlu bir sayı olmalı", 2)
  end
  local target_win = resolve_win(self.buf, win)
  if not target_win then
    return self
  end
  local vp = get_or_init_vp(self.buf, target_win)
  -- Kaydırmayı GUI hesaplar ve _on_viewport ile geri bildirir.
  set_viewport(self.buf, target_win, vp.scroll_x, vp.scroll_y, clamp_zoom(factor), true)
  return self
end

function Canvas:pan(dx, dy, win)
  local ddx = dx == nil and 0 or dx
  local ddy = dy == nil and 0 or dy
  if not is_finite(ddx) or not is_finite(ddy) then
    error("nvgui: pan değerleri sonlu sayı olmalı", 2)
  end
  local target_win = resolve_win(self.buf, win)
  if not target_win then
    return self
  end
  local vp = get_or_init_vp(self.buf, target_win)
  set_viewport(self.buf, target_win, vp.scroll_x + ddx, vp.scroll_y + ddy, vp.zoom)
  return self
end

--- Tuş olaylarını üreticiye yönlendirir; kaçış dizisiyle çıkılır.
function Canvas:focus()
  if vim.api.nvim_buf_is_valid(self.buf) then
    sync.notify("focus", { buf = self.buf })
  end
  return self
end

function Canvas:fit(win)
  local target_win = resolve_win(self.buf, win)
  if not target_win then
    return self
  end
  set_viewport(self.buf, target_win, 0.0, 0.0, 1.0)
  return self
end

function Canvas:reset(win)
  local target_win = resolve_win(self.buf, win)
  if not target_win then
    return self
  end
  set_viewport(self.buf, target_win, 0.0, 0.0, 1.0)
  return self
end

function Canvas:view(win)
  local target_win = resolve_win(self.buf, win)
  -- Pencere şu an başka içerik gösteriyorsa kalınan yer okunur, kayıt açılmaz.
  local vp = target_win and get_or_init_vp(self.buf, target_win)
    or (viewports[self.buf] or {})[sync.to_int(win) or 0]
    or default_viewport()
  return {
    scroll_x = vp.scroll_x,
    scroll_y = vp.scroll_y,
    zoom = vp.zoom,
  }
end

function Canvas:close()
  return lifecycle.close(self.buf)
end

function M.set_keymaps_enabled(fn)
  if type(fn) == "function" then
    keymaps_enabled_fn = fn
  end
end

function M.new(opts)
  if not sync.is_attached() then
    error("nvgui: GUI bağlı değil", 2)
  end
  if type(opts) ~= "table" then
    error("nvgui: canvas() tablo argümanı bekler", 2)
  end

  local argv = lifecycle.validate_argv(opts.argv)
  -- "hidden": pencereye yerleştirmeden (Markdown önizlemesi pencereyi kendisi eşler).
  local hidden = opts.placement == "hidden"
  local placement = not hidden and lifecycle.validate_placement(opts.placement)

  local entry = lifecycle.create_proxy({
    kind = "canvas",
    argv = argv,
    name = opts.name,
    cwd = opts.cwd,
    env = opts.env, profile = opts.profile, extra = opts.extra,
  })
  viewports[entry.buf] = {}

  local obj = setmetatable({
    buf = entry.buf,
    win = nil,
    kind = "canvas",
    name = entry.name,
    argv = copy_list(entry.argv),
    cwd = entry.cwd,
  }, Canvas)

  install_keymaps(obj)

  local ok, err = sync.notify("create_canvas", {
    buf = entry.buf,
    argv = copy_list(entry.argv),
    cwd = entry.cwd,
    env = entry.env,
  })
  if not ok then
    lifecycle.close(entry.buf)
    error("nvgui: GUI bağlı değil" .. (err and (": " .. tostring(err)) or ""), 2)
  end

  if not hidden then
    local placed, win = pcall(lifecycle.place, entry.buf, placement)
    if not placed then
      lifecycle.close(entry.buf)
      error(win, 0)
    end
    obj.win = win
    ensure_buf_viewports(entry.buf)[win] = default_viewport()
  end
  sync.sync_wins()

  return obj
end

--- GUI tarafından canvas üreticisinin mesajı geldiğinde çağrılır.
function M._on_message(buf, data)
  local entry = lifecycle.get(buf)
  if not entry or entry.kind ~= "canvas" then
    return false
  end
  lifecycle.emit(entry.buf, "message", data)
  return true
end

--- GUI tarafından kırpılmış viewport değeri geri bildirildiğinde çağrılır.
function M._view(buf, win)
  return vim.deepcopy(get_or_init_vp(buf, win))
end

function M._on_viewport(win, scroll_x, scroll_y, zoom)
  local id = sync.to_int(win)
  if not id or not is_finite(scroll_x) or not is_finite(scroll_y) or not is_finite(zoom) or zoom <= 0 then
    return false
  end
  local active = sync.win_buf(id)
  if active ~= nil then
    if viewports[active] or lifecycle.get(active) then
      ensure_buf_viewports(active)[id] = { scroll_x = scroll_x, scroll_y = scroll_y, zoom = zoom }
      return true
    end
    return false
  end
  for _, map in pairs(viewports) do
    if map[id] ~= nil then
      map[id] = { scroll_x = scroll_x, scroll_y = scroll_y, zoom = zoom }
      return true
    end
  end
  if vim.api.nvim_win_is_valid(id) then
    local buf = vim.api.nvim_win_get_buf(id)
    if lifecycle.get(buf) then
      ensure_buf_viewports(buf)[id] = { scroll_x = scroll_x, scroll_y = scroll_y, zoom = zoom }
      return true
    end
  end
  return false
end

function M._on_win_closed(win)
  local id = sync.to_int(win)
  if not id then
    return
  end
  for _, map in pairs(viewports) do
    map[id] = nil
  end
end

function M._on_buf_wiped(buf)
  local id = sync.to_int(buf)
  if id then
    viewports[id] = nil
  end
end

return M
