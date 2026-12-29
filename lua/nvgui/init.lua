-- nvgui Lua köprüsü: yalnızca kontrol düzlemi. Piksel, FD veya soket yolu taşımaz.
local canvas = require("nvgui.canvas")
local commands = require("nvgui.commands")
local gui = require("nvgui.gui")
local image = require("nvgui.image")
local lifecycle = require("nvgui.lifecycle")
local media = require("nvgui.media")
local mpv = require("nvgui.mpv")
local open = require("nvgui.open")
local pdf = require("nvgui.pdf")
local sync = require("nvgui.sync")
local wayland = require("nvgui.wayland")

local M = {}

M.protocol_version = 1

--- Uzantı -> harici Wayland uygulaması. Burada olmayanları `nvgui.open` türüne göre açar; `false` düz metin açar.
local function normalize_handlers(raw)
  local out = {}
  if type(raw) ~= "table" then
    return out
  end
  for k, v in pairs(raw) do
    if type(k) == "string" then
      local ext = k:lower():gsub("^%.", "")
      if v ~= false and type(v) ~= "string" and type(v) ~= "table" and type(v) ~= "function" then
        error("nvgui: handlers." .. ext .. " komut, liste, fonksiyon ya da false olmalı", 3)
      end
      out[ext] = type(v) == "table" and vim.deepcopy(v) or v
    end
  end
  return out
end

local config = {
  escape = { "<C-\\>", "<Esc><Esc>" },
  escape_timeout = 300,
  click_to_focus = true,
  ime = false,
  keymaps = true,
  handlers = normalize_handlers(nil),
  image = {
    wrap = true,
    auto_open = true,
    telescope = true,
  },
  pdf = {
    cmd = "nvgui-pdf",
    auto_open = true,
    telescope = true,
    remember = true,
    reload = true,
  },
  preview = media.setup({}),
  video = { backend = "mpv", hwaccel = "none" },
  music = { mpris = false },
  clipboard = { remote = false },
  wayland = { paste_keys = {} },
  float = { width = 0.35, height = 0.35, corner = "bottom_right" },
  mpv = {
    cmd = "mpv",
    args = {},
    pause_hidden = true,
    prewarm = true,
    volume = nil,
    autoplay_next = false,
  },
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

--- `escape` tek bir gösterim ya da gösterim listesi olabilir.
local function normalize_escape(raw)
  local list = type(raw) == "string" and { raw } or raw
  if type(list) ~= "table" or #list == 0 then
    error("nvgui: escape bir tuş gösterimi ya da boş olmayan bir liste olmalı", 3)
  end
  for _, notation in ipairs(list) do
    if type(notation) ~= "string" or notation == "" then
      error("nvgui: escape içindeki her öğe tuş gösterimi olmalı", 3)
    end
  end
  return vim.deepcopy(list)
end

--- GUI tarafında uygulanan ayarlar.
local function gui_config()
  return {
    escape = vim.deepcopy(config.escape),
    escape_timeout = config.escape_timeout,
    click_to_focus = config.click_to_focus and true or false,
    ime = config.ime,
    global_keys = gui.global_keys(),
  }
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
    on_sync = lifecycle.sweep,
    shown_buf = function(win, buf)
      -- Modül yüklenmemişse önizleme de yoktur.
      local markdown = package.loaded["nvgui.markdown"]
      return markdown and markdown.shown_buf(win, buf) or buf
    end,
    get_config = gui_config,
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
  if opts.ime ~= nil and type(opts.ime) ~= "boolean" then
    error("nvgui: ime true veya false olmalı", 2)
  end
  if opts.escape ~= nil then
    config.escape = normalize_escape(opts.escape)
  end
  if opts.escape_timeout ~= nil then
    local ms = sync.to_int(opts.escape_timeout)
    if not ms or ms < 0 then
      error("nvgui: escape_timeout milisaniye cinsinden, 0 veya büyük olmalı", 2)
    end
    config.escape_timeout = ms
  end
  if opts.click_to_focus ~= nil then
    config.click_to_focus = opts.click_to_focus
  end
  if opts.ime ~= nil then
    config.ime = opts.ime
  end
  if opts.keymaps ~= nil then
    config.keymaps = type(opts.keymaps) == "table" and vim.deepcopy(opts.keymaps) or opts.keymaps
  end
  if opts.keys ~= nil then
    gui.setup_keys(opts.keys)
    if sync.is_attached() then
      gui.install_keys()
    end
  end
  if opts.profiles ~= nil then require("nvgui.profiles").setup(opts.profiles) end
  if opts.handlers ~= nil then
    config.handlers = normalize_handlers(opts.handlers)
  end
  if opts.image ~= nil then
    if type(opts.image) ~= "table" then
      error("nvgui: image ayarları tablo olmalı", 2)
    end
    if opts.image.auto_open ~= nil then
      config.image.auto_open = opts.image.auto_open == true
    end
    if opts.image.telescope ~= nil then
      config.image.telescope = opts.image.telescope == true
    end
    if opts.image.wrap ~= nil then config.image.wrap = opts.image.wrap == true end
    image.setup(config.image)
  end
  if opts.pdf ~= nil then
    if type(opts.pdf) ~= "table" then
      error("nvgui: pdf ayarları tablo olmalı", 2)
    end
    if opts.pdf.cmd ~= nil then
      if type(opts.pdf.cmd) ~= "string" or opts.pdf.cmd == "" then
        error("nvgui: pdf.cmd boş olmayan bir dize olmalı", 2)
      end
      config.pdf.cmd = opts.pdf.cmd
    end
    if opts.pdf.auto_open ~= nil then
      config.pdf.auto_open = opts.pdf.auto_open == true
    end
    if opts.pdf.telescope ~= nil then
      config.pdf.telescope = opts.pdf.telescope == true
    end
    if opts.pdf.remember ~= nil then
      config.pdf.remember = opts.pdf.remember == true
    end
    if opts.pdf.reload ~= nil then
      config.pdf.reload = opts.pdf.reload == true
    end
    pdf.setup(config.pdf)
  end
  if opts.preview ~= nil then
    if type(opts.preview) ~= "table" then
      error("nvgui: preview ayarları tablo olmalı", 2)
    end
    config.preview = media.setup(opts.preview)
    for _, name in ipairs({ "snacks", "fzf_lua", "oil" }) do
      if opts.preview[name] ~= nil then
        config.preview[name] = opts.preview[name] == true
        require("nvgui.integrations." .. name).setup(config.preview[name])
      end
    end
  end
  if opts.music ~= nil then
    if type(opts.music) ~= "table" then
      error("nvgui: music ayarları tablo olmalı", 2)
    end
    config.music.mpris = opts.music.mpris == true
  end
  if opts.video ~= nil then
    config.video = require("nvgui.video").configure(config.video, opts.video)
  end
  if opts.mpv ~= nil then
    if type(opts.mpv) ~= "table" then
      error("nvgui: mpv ayarları tablo olmalı", 2)
    end
    if opts.mpv.cmd ~= nil then
      if type(opts.mpv.cmd) ~= "string" or opts.mpv.cmd == "" then
        error("nvgui: mpv.cmd boş olmayan bir dize olmalı", 2)
      end
      config.mpv.cmd = opts.mpv.cmd
    end
    if opts.mpv.args ~= nil then
      if type(opts.mpv.args) ~= "table" then
        error("nvgui: mpv.args dize listesi olmalı", 2)
      end
      local copied = {}
      for i = 1, #opts.mpv.args do
        if type(opts.mpv.args[i]) ~= "string" then
          error("nvgui: mpv.args[" .. tostring(i) .. "] dize olmalı", 2)
        end
        copied[i] = opts.mpv.args[i]
      end
      config.mpv.args = copied
    end
    if opts.mpv.pause_hidden ~= nil then
      config.mpv.pause_hidden = opts.mpv.pause_hidden == true
    end
    if opts.mpv.prewarm ~= nil then
      config.mpv.prewarm = opts.mpv.prewarm == true
    end
    if opts.mpv.autoplay_next ~= nil then
      config.mpv.autoplay_next = opts.mpv.autoplay_next == true
    end
    if opts.mpv.volume ~= nil then
      local vol = opts.mpv.volume
      if vol == vim.NIL then
        config.mpv.volume = nil
      elseif type(vol) == "number" and vol == vol and vol ~= math.huge and vol ~= -math.huge and vol >= 0 and vol <= 1000 then
        config.mpv.volume = vol
      else
        error("nvgui: mpv.volume 0 ile 1000 arasında bir sayı olmalı", 2)
      end
    end
    mpv.setup(config.mpv)
  end
  if opts.clipboard ~= nil then
    if type(opts.clipboard) ~= "table" or (opts.clipboard.remote ~= nil and type(opts.clipboard.remote) ~= "boolean") then
      error("nvgui: clipboard.remote true veya false olmalı", 2)
    end
    if opts.clipboard.remote ~= nil then
      config.clipboard.remote = opts.clipboard.remote
    end
  end
  if opts.wayland ~= nil then
    local keys = type(opts.wayland) == "table" and (opts.wayland.paste_keys or {})
    if type(keys) ~= "table" then
      error("nvgui: wayland.paste_keys tablo olmalı", 2)
    end
    for app, key in pairs(keys) do
      if type(app) ~= "string" or (key ~= "<C-v>" and key ~= "<C-S-v>") then
        error('nvgui: wayland.paste_keys değerleri "<C-v>" ya da "<C-S-v>" olmalı', 2)
      end
    end
    config.wayland.paste_keys = vim.deepcopy(keys)
  end
  if opts.float ~= nil then
    if type(opts.float) ~= "table" then
      error("nvgui: float ayarları tablo olmalı", 2)
    end
    local next_float = vim.tbl_extend("force", config.float, opts.float)
    for _, name in ipairs({ "width", "height" }) do
      local v = next_float[name]
      if type(v) ~= "number" or not (v > 0 and v <= 1) then
        error("nvgui: float." .. name .. " 0 ile 1 arasında olmalı", 2)
      end
    end
    if not ({ top_left = 1, top_right = 1, bottom_left = 1, bottom_right = 1 })[next_float.corner] then
      error("nvgui: float.corner top_left, top_right, bottom_left ya da bottom_right olmalı", 2)
    end
    config.float = next_float
  end
  if opts.html ~= nil then
    require("nvgui.html").setup(opts.html)
  end
  if opts.markdown ~= nil then
    require("nvgui.markdown").setup(opts.markdown)
  end
  if opts.jupyter ~= nil then
    require("nvgui.jupyter").setup(opts.jupyter)
  end
  wire()
  sync.notify("config", gui_config())
  return M
end

function M.get_config()
  local out = vim.deepcopy(config)
  out.keys = gui.get_keys()
  return out
end

function M.is_attached()
  return sync.is_attached()
end

function M._attach(chan, caps)
  wire()
  local response = sync._attach(chan, caps)
  gui.on_attach()
  require("nvgui.transfer").on_attach()
  vim.schedule(image._on_attach)
  vim.schedule(pdf._on_attach)
  vim.schedule(function()
    require("nvgui.video")._on_attach()
  end)
  vim.schedule(function()
    require("nvgui.markdown")._on_attach()
  end)
  return response
end

function M._detach(chan)
  local detached = sync._detach(chan)
  if detached then
    local markdown = package.loaded["nvgui.markdown"]
    if markdown then
      markdown._on_detach()
    end
  end
  return detached
end

function M._on_font_rejected(family)
  gui.on_font_rejected(family)
end

--- `on`: true, false ya da nil (tersine çevir).
function M.fullscreen(on)
  return gui.fullscreen(on)
end

--- Geçerli bölmeyi tüm pencereye yayar ya da eski yerleşime döner.
function M.zoom()
  return require("nvgui.zoom").toggle()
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

--- `{ host=, argv=, cwd=, placement=, name= }`: uzak uygulamayı yerel split'te açar.
function M.remote(opts)
  return require("nvgui.remote").open(opts)
end

function M.open(path, opts)
  return open.open(path, opts)
end

function M.list()
  return lifecycle.list()
end

function M.restart(buf)
  return lifecycle.restart(buf)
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
