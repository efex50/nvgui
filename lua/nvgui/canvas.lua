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
  error = true,
}

local DEAD_STATES = {
  failed = true,
  disconnected = true,
  exited = true,
  closed = true,
  closing = true,
}

--- Python tarafındaki zarfla aynı (python/nvgui_canvas/canvas.py).
local REQUEST = "\0nvgui-req:"
local RESPONSE = "\0nvgui-res:"
local DEFAULT_TIMEOUT = 5000

local viewports = {}
--- buf -> { [id] = { cb, timer } }
local requests = {}
local last_request = 0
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

local function finish_request(buf, id, err, data)
  local map = requests[buf]
  local pending = map and map[id]
  if not pending then
    return
  end
  map[id] = nil
  if next(map) == nil then
    requests[buf] = nil
  end
  pending.timer:stop()
  pending.timer:close()
  vim.schedule(function()
    local ok, cb_err = pcall(pending.cb, err, data)
    if not ok then
      vim.notify("nvgui: request geri çağrısı hatası: " .. tostring(cb_err), vim.log.levels.ERROR)
    end
  end)
end

local function fail_requests(buf, reason)
  for _, id in ipairs(vim.tbl_keys(requests[buf] or {})) do
    finish_request(buf, id, reason)
  end
end

--- Üreticiye istek yollar; `cb(err, data)` tam bir kez, ana döngüde çağrılır.
--- Üretici `canvas.reply(ileti, veri)` ile yanıtlar. `opts.timeout` milisaniyedir.
function Canvas:request(data, cb, opts)
  if type(data) ~= "string" then
    error("nvgui: canvas mesajı dize (bayt dizisi) olmalı", 2)
  end
  if type(cb) ~= "function" then
    error("nvgui: request() için geri çağrı fonksiyonu gerekir", 2)
  end
  local timeout = (opts or {}).timeout or DEFAULT_TIMEOUT
  if not is_finite(timeout) or timeout <= 0 then
    error("nvgui: timeout artı bir milisaniye değeri olmalı", 2)
  end
  local buf = self.buf
  local entry = lifecycle.get(buf)
  local state = entry and entry.state
  local dead = not entry
    or not vim.api.nvim_buf_is_valid(buf)
    or (type(state) == "string" and DEAD_STATES[state:lower()])
    or (entry.info and entry.info.exited == true)
  last_request = last_request + 1
  local id = last_request
  if dead then
    vim.schedule(function()
      local ok, cb_err = pcall(cb, "üretici çalışmıyor")
      if not ok then
        vim.notify("nvgui: request geri çağrısı hatası: " .. tostring(cb_err), vim.log.levels.ERROR)
      end
    end)
    return id
  end
  local timer = vim.uv.new_timer()
  requests[buf] = requests[buf] or {}
  requests[buf][id] = { cb = cb, timer = timer }
  timer:start(math.floor(timeout), 0, function()
    vim.schedule(function()
      finish_request(buf, id, "zaman aşımı")
    end)
  end)
  if not self:send(REQUEST .. id .. "\n" .. data) then
    finish_request(buf, id, "GUI bağlı değil")
  end
  return id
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

--- SDK bu dosyaya göre bulunur: <kök>/lua/nvgui/canvas.lua -> <kök>/python.
local function sdk_dir()
  local source = debug.getinfo(1, "S").source:sub(2)
  local root = vim.fn.fnamemodify(source, ":p:h:h:h")
  return root .. "/python"
end

--- `script = "x.py"` için argv: SDK `PYTHONPATH` ile verilir, kabuk kullanılmaz.
local function script_argv(opts)
  if opts.argv ~= nil then
    error("nvgui: argv ve script birlikte verilemez", 3)
  end
  if type(opts.script) ~= "string" or opts.script == "" then
    error("nvgui: script boş olmayan bir dosya yolu olmalı", 3)
  end
  local path = vim.fn.fnamemodify(opts.script, ":p")
  if vim.fn.filereadable(path) ~= 1 then
    error("nvgui: betik okunamıyor: " .. path, 3)
  end
  local python = opts.python or "python3"
  if type(python) ~= "string" or vim.fn.executable(python) ~= 1 then
    error("nvgui: Python bulunamadı: " .. tostring(python) .. " (Fedora: sudo dnf install python3)", 3)
  end
  local pythonpath = sdk_dir()
  if vim.env.PYTHONPATH and vim.env.PYTHONPATH ~= "" then
    pythonpath = pythonpath .. ":" .. vim.env.PYTHONPATH
  end
  local argv = { "env", "PYTHONPATH=" .. pythonpath, python, path }
  for _, arg in ipairs(opts.args or {}) do
    argv[#argv + 1] = arg
  end
  return argv
end

function M.new(opts)
  if not sync.is_attached() then
    error("nvgui: GUI bağlı değil", 2)
  end
  if type(opts) ~= "table" then
    error("nvgui: canvas() tablo argümanı bekler", 2)
  end

  if opts.on_error ~= nil and type(opts.on_error) ~= "function" then
    error("nvgui: on_error fonksiyon olmalı", 2)
  end
  local name = opts.name
  local argv = opts.argv
  if opts.script ~= nil then
    argv = script_argv(opts)
    name = name or vim.fn.fnamemodify(opts.script, ":t")
  end
  argv = lifecycle.validate_argv(argv)
  -- "hidden": pencereye yerleştirmeden (Markdown önizlemesi pencereyi kendisi eşler).
  local hidden = opts.placement == "hidden"
  local placement = not hidden and lifecycle.validate_placement(opts.placement)

  local entry = lifecycle.create_proxy({
    kind = "canvas",
    argv = argv,
    name = name,
    cwd = opts.cwd,
    env = opts.env, profile = opts.profile, extra = opts.extra,
    hidden = opts.hidden == true or nil,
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

  lifecycle.on(entry.buf, "exit", function(state, info)
    fail_requests(entry.buf, "üretici sonlandı")
    if state == "Failed" or (info.code ~= nil and info.code ~= 0) then
      lifecycle.emit(entry.buf, "error", state, info)
    end
  end)
  lifecycle.on(entry.buf, "restart", function()
    fail_requests(entry.buf, "üretici yeniden başlatıldı")
  end)
  if opts.on_error then
    lifecycle.on(entry.buf, "error", opts.on_error)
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
  sync.sync_wins()

  return obj
end

--- GUI tarafından canvas üreticisinin mesajı geldiğinde çağrılır.
function M._on_message(buf, data)
  local entry = lifecycle.get(buf)
  if not entry or entry.kind ~= "canvas" then
    return false
  end
  if type(data) == "string" and data:sub(1, #RESPONSE) == RESPONSE then
    local id, body = data:sub(#RESPONSE + 1):match("^(%d+)\n(.*)$")
    if id then
      -- Zaman aşımından sonra gelen yanıt sessizce düşer.
      finish_request(entry.buf, tonumber(id), nil, body)
      return true
    end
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
  if active == nil then
    if not vim.api.nvim_win_is_valid(id) then
      return false
    end
    active = sync.shown_buf(id)
  end
  local entry = lifecycle.get(active)
  if entry and entry.kind == "canvas" then
    ensure_buf_viewports(active)[id] = { scroll_x = scroll_x, scroll_y = scroll_y, zoom = zoom }
    return true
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
    fail_requests(id, "canvas kapandı")
    requests[id] = nil
  end
end

return M
