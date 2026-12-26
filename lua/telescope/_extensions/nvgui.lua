-- Telescope uzantısı: resimlerde nvgui canvas, diğer dosyalarda kullanıcının özgün önizleyicisi.
local ok_tel, telescope = pcall(require, "telescope")
if not ok_tel then
  return {}
end

local nvgui = require("nvgui")
local image = require("nvgui.image")
local sync = require("nvgui.sync")

local wrapped_set = setmetatable({}, { __mode = "k" })

local function preview_enabled(ext_config)
  if type(ext_config) == "table" and ext_config.enabled == false then
    return false
  end
  local cfg = nvgui.get_config()
  if type(cfg.image) == "table" and cfg.image.telescope == false then
    return false
  end
  return image.available()
end

local function is_previewable_image(filepath)
  if type(filepath) ~= "string" or filepath == "" then
    return false
  end
  if not image.supported(filepath) then
    return false
  end
  local abs_path = vim.fn.fnamemodify(filepath, ":p")
  if vim.fn.isdirectory(abs_path) == 1 then
    return false
  end
  return true, abs_path
end

local function wrap_maker(orig_maker, ext_config)
  if type(orig_maker) == "function" and wrapped_set[orig_maker] then
    return orig_maker
  end

  local active_handles = {}

  local function ensure_close_hook(winid)
    local ok, group = pcall(vim.api.nvim_create_augroup, "nvgui_telescope_win_" .. winid, { clear = true })
    if not ok then
      return
    end
    vim.api.nvim_create_autocmd("WinClosed", {
      group = group,
      callback = function(ev)
        if tonumber(ev.match) == winid then
          local handle = active_handles[winid]
          active_handles[winid] = nil
          if handle then
            pcall(function()
              handle:close()
            end)
          end
          pcall(vim.api.nvim_del_augroup_by_id, group)
        end
      end,
    })
  end

  local function wrapper(filepath, bufnr, opts)
    opts = opts or {}
    local winid = opts.winid
    if (type(winid) ~= "number" or winid <= 0) and type(bufnr) == "number" and vim.api.nvim_buf_is_valid(bufnr) then
      winid = vim.fn.bufwinid(bufnr)
    end
    local valid_win = type(winid) == "number" and winid > 0 and vim.api.nvim_win_is_valid(winid)

    if preview_enabled(ext_config) and valid_win then
      local ok_img, abs_path = is_previewable_image(filepath)
      if ok_img then
        local handle = image.attach(winid, abs_path)
        if handle then
          if not active_handles[winid] then
            ensure_close_hook(winid)
          end
          active_handles[winid] = handle
          return
        end
      end
    end

    -- Resim dışındaki dosyaya geçince açık canvas'ı gizle (picker kapanana kadar süreç yeniden kullanılır).
    if valid_win and active_handles[winid] then
      if not vim.api.nvim_buf_is_valid(active_handles[winid].buf) then
        active_handles[winid] = nil
      elseif type(bufnr) == "number" and vim.api.nvim_buf_is_valid(bufnr) then
        if vim.api.nvim_win_get_buf(winid) ~= bufnr then
          pcall(vim.api.nvim_win_set_buf, winid, bufnr)
          sync.sync_wins()
        end
      end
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