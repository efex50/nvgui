-- nvgui Lua köprüsü: yalnızca kontrol düzlemi. Piksel, FD veya soket yolu taşımaz.
local canvas = require("nvgui.canvas")
local commands = require("nvgui.commands")
local lifecycle = require("nvgui.lifecycle")
local sync = require("nvgui.sync")
local wayland = require("nvgui.wayland")

local M = {}

M.protocol_version = 1

local DEFAULT_HANDLERS = {
  pdf = { "zathura" },
  mp4 = { "mpv", "--vo=wlshm" },
  mkv = { "mpv", "--vo=wlshm" },
  webm = { "mpv", "--vo=wlshm" },
  avi = { "mpv", "--vo=wlshm" },
  mov = { "mpv", "--vo=wlshm" },
  m4v = { "mpv", "--vo=wlshm" },
  ogv = { "mpv", "--vo=wlshm" },
  flv = { "mpv", "--vo=wlshm" },
  wmv = { "mpv", "--vo=wlshm" },
}

local function normalize_handlers(raw)
  local out = vim.deepcopy(DEFAULT_HANDLERS)
  if type(raw) ~= "table" then
    return out
  end
  for k, v in pairs(raw) do
    if type(k) == "string" then
      local ext = k:lower():gsub("^%.", "")
      if v == false then
        out[ext] = nil
      else
        out[ext] = type(v) == "table" and vim.deepcopy(v) or v
      end
    end
  end
  return out
end

local config = {
  escape = "<C-\\>",
  click_to_focus = true,
  keymaps = true,
  handlers = normalize_handlers(nil),
}

local function keymaps_enabled(kind)
  if config.keymaps == false then
    return false
  end
  if type(config.keymaps) == "table" then
    return config.keymaps[kind] ~= false
  end
  return true
end

local function wire()
  sync.set_protocol_version(M.protocol_version)
  sync.set_hooks({
    on_win_closed = function(win)
      canvas._on_win_closed(win)
    end,
    on_buf_wiped = function(buf)
      canvas._on_buf_wiped(buf)
      lifecycle._on_buf_wiped(buf)
    end,
    get_surfaces = function()
      return lifecycle.get_surfaces()
    end,
  })
  canvas.set_keymaps_enabled(function()
    return keymaps_enabled("canvas")
  end)
  wayland.set_keymaps_enabled(function()
    return keymaps_enabled("wayland")
  end)
  sync.setup_autocmds()
  commands.setup(function()
    return config
  end)
end

function M.setup(opts)
  if opts ~= nil and type(opts) ~= "table" then
    error("nvgui: setup() tablo argümanı bekler", 2)
  end
  opts = opts or {}
  if opts.escape ~= nil then
    config.escape = opts.escape
  end
  if opts.click_to_focus ~= nil then
    config.click_to_focus = opts.click_to_focus
  end
  if opts.keymaps ~= nil then
    config.keymaps = type(opts.keymaps) == "table" and vim.deepcopy(opts.keymaps) or opts.keymaps
  end
  if opts.handlers ~= nil then
    config.handlers = normalize_handlers(opts.handlers)
  end
  wire()
  return M
end

function M.get_config()
  return vim.deepcopy(config)
end

function M.is_attached()
  return sync.is_attached()
end

function M._attach(chan, caps)
  wire()
  return sync._attach(chan, caps)
end

function M._detach(chan)
  return sync._detach(chan)
end

function M._on_state(buf, state, info)
  return lifecycle._on_state(buf, state, info)
end

function M._on_message(buf, data)
  return canvas._on_message(buf, data)
end

function M._on_viewport(win, scroll_x, scroll_y, zoom)
  return canvas._on_viewport(win, scroll_x, scroll_y, zoom)
end

function M.canvas(opts)
  return canvas.new(opts)
end

function M.spawn(opts)
  return wayland.spawn(opts)
end

function M.open(path, opts)
  return commands.open(path, opts)
end

function M.list()
  return lifecycle.list()
end

function M.close(buf)
  return lifecycle.close(buf)
end

function M.sync()
  return sync.sync_wins()
end

-- setup() çağrılmadan da çalışsın.
wire()

return M
