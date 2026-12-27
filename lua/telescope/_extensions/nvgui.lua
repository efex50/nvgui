-- Telescope uzantısı: resim, PDF, video ve müzikte nvgui önizlemesi, diğer dosyalarda özgün önizleyici.
local ok_tel, telescope = pcall(require, "telescope")
if not ok_tel then
  return {}
end

local nvgui = require("nvgui")
local preview = require("nvgui.preview")

local wrapped_set = setmetatable({}, { __mode = "k" })
local CONFIG_KEY = { image = "image", pdf = "pdf", media = "preview" }

local function wrap_maker(orig_maker, ext_config)
  if type(orig_maker) == "function" and wrapped_set[orig_maker] then
    return orig_maker
  end

  local function enabled(kind)
    if type(ext_config) == "table" and ext_config.enabled == false then
      return false
    end
    local cfg = nvgui.get_config()[CONFIG_KEY[kind]]
    return not (type(cfg) == "table" and cfg.telescope == false)
  end

  local function wrapper(filepath, bufnr, opts)
    opts = opts or {}
    local winid = opts.winid
    if (type(winid) ~= "number" or winid <= 0) and type(bufnr) == "number" and vim.api.nvim_buf_is_valid(bufnr) then
      winid = vim.fn.bufwinid(bufnr)
    end

    if type(winid) == "number" and winid > 0 and preview.attach(winid, filepath, { enabled = enabled, bufnr = bufnr }) then
      return
    end

    if type(orig_maker) == "function" then
      return orig_maker(filepath, bufnr, opts)
    end
  end

  wrapped_set[wrapper] = true
  return wrapper
end

local function setup(ext_config, config)
  local target_cfg = config
  if type(target_cfg) ~= "table" then
    local ok_cfg, cfg_mod = pcall(require, "telescope.config")
    if ok_cfg and type(cfg_mod) == "table" and type(cfg_mod.values) == "table" then
      target_cfg = cfg_mod.values
    end
  end
  if type(target_cfg) ~= "table" then
    return
  end

  target_cfg.buffer_previewer_maker = wrap_maker(target_cfg.buffer_previewer_maker, ext_config)
end

return telescope.register_extension({
  setup = setup,
  exports = {
    buffer_previewer_maker = wrap_maker,
  },
})
