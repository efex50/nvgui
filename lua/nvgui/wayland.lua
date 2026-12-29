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
  local entry = lifecycle.get(self.buf)
  return sync.notify("spawn_wayland", {
    buf = self.buf,
    argv = copy_list(argv),
    cwd = self.cwd,
    env = (entry or {}).env,
    isolated = require("nvgui.transfer").is_isolated(entry),
  })
end

function WaylandSurface:on(event, fn)
  if not VALID_EVENTS[event] then
    error("nvgui: geçersiz wayland olayı: " .. tostring(event), 2)
  end
  lifecycle.on(self.buf, event, fn)
  return self
end

local EDIT_KEYS = vim.split(
  "x X d D c C s S o O r R u U <C-r> J gJ gi gI gr gR gp gP . ~ g~ gu gU gq gw < > = ! & <C-a> <C-x> <Del> <Insert>",
  " "
)
local VISUAL_EDIT_KEYS = vim.split("x X d D c C s S r R u U J p P ~ < > = ! I A <Del>", " ")

local function install_keymaps(obj)
  if not keymaps_enabled_fn() then
    return
  end
  local buf = obj.buf
  local function map(mode, lhs, rhs, desc)
    vim.keymap.set(mode, lhs, rhs, { buffer = buf, silent = true, nowait = true, desc = desc })
  end
  -- Buffer salt okunurdur; düzenleme tuşları E21 yerine sessiz kalır.
  for _, lhs in ipairs(EDIT_KEYS) do
    map("n", lhs, "<Nop>", "nvgui: düzenleme yok")
  end
  for _, lhs in ipairs(VISUAL_EDIT_KEYS) do
    map("x", lhs, "<Nop>", "nvgui: düzenleme yok")
  end
  for _, lhs in ipairs({ "i", "a", "I", "A", "<CR>" }) do
    map("n", lhs, function()
      obj:focus()
    end, "nvgui: uygulamaya odaklan")
  end
  for _, lhs in ipairs({ "p", "P", "<C-v>" }) do
    map("n", lhs, function()
      require("nvgui.transfer").paste(buf, vim.v.register)
    end, "nvgui: uygulamaya yapıştır")
  end
  lifecycle.map_restart(buf)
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

  entry.remote = opts.remote == true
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
