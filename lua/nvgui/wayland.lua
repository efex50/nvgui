-- nvgui Wayland surface nesnesi ve proxy odak tuşları.
local lifecycle = require("nvgui.lifecycle")
local sync = require("nvgui.sync")

local M = {}

local VALID_EVENTS = {
  state = true,
  exit = true,
}

local keymaps_enabled_fn = function()
  return true
end

local function copy_list(list)
  local out = {}
  for i = 1, #list do
    out[i] = list[i]
  end
  return out
end

local WaylandSurface = {}
WaylandSurface.__index = WaylandSurface

function WaylandSurface:focus()
  if not vim.api.nvim_buf_is_valid(self.buf) then
    return self
  end
  sync.notify("focus", { buf = self.buf })
  return self
end

function WaylandSurface:close()
  return lifecycle.close(self.buf)
end

--- GUI'ye süreci başlattırır. Ertelenmiş (`deferred`) surface'te bir kez çağrılır.
function WaylandSurface:start(argv)
  return sync.notify("spawn_wayland", {
    buf = self.buf,
    argv = copy_list(argv),
    cwd = self.cwd,
    env = (lifecycle.get(self.buf) or {}).env,
  })
end

function WaylandSurface:on(event, fn)
  if not VALID_EVENTS[event] then
    error("nvgui: geçersiz wayland olayı: " .. tostring(event), 2)
  end
  lifecycle.on(self.buf, event, fn)
  return self
end

local function install_keymaps(obj)
  if not keymaps_enabled_fn() then
    return
  end
  local buf = obj.buf
  lifecycle.map_restart(buf)
  vim.keymap.set("n", "i", function()
    obj:focus()
  end, {
    buffer = buf,
    silent = true,
    nowait = true,
    desc = "nvgui: uygulamaya odaklan",
  })
  vim.keymap.set("n", "<CR>", function()
    obj:focus()
  end, {
    buffer = buf,
    silent = true,
    nowait = true,
    desc = "nvgui: uygulamaya odaklan",
  })
end

function M.set_keymaps_enabled(fn)
  if type(fn) == "function" then
    keymaps_enabled_fn = fn
  end
end

function M.spawn(opts)
  if not sync.is_attached() then
    error("nvgui: GUI bağlı değil", 2)
  end
  if type(opts) ~= "table" then
    error("nvgui: spawn() tablo argümanı bekler", 2)
  end

  local argv = lifecycle.validate_argv(opts.argv)
  local placement = lifecycle.validate_placement(opts.placement)

  local entry = lifecycle.create_proxy({
    kind = "wayland",
    argv = argv,
    name = opts.name,
    cwd = opts.cwd,
    env = opts.env, profile = opts.profile, extra = opts.extra,
    hidden = opts.hidden,
  })

  local obj = setmetatable({
    buf = entry.buf,
    win = nil,
    kind = "wayland",
    name = entry.name,
    argv = copy_list(entry.argv),
    cwd = entry.cwd,
  }, WaylandSurface)

  install_keymaps(obj)

  if not opts.deferred then
    local ok, err = obj:start(entry.argv)
    if not ok then
      lifecycle.close(entry.buf)
      error("nvgui: GUI bağlı değil" .. (err and (": " .. tostring(err)) or ""), 2)
    end
  end

  if opts.hidden then
    return obj
  end

  local placed, win = pcall(lifecycle.place, entry.buf, placement)
  if not placed then
    lifecycle.close(entry.buf)
    error(win, 0)
  end
  obj.win = win
  sync.sync_wins()

  if opts.focus == true then
    obj:focus()
  end

  return obj
end

return M
