-- Telescope uzantısı: resim ve PDF'lerde nvgui canvas, diğer dosyalarda özgün önizleyici.
local ok_tel, telescope = pcall(require, "telescope")
if not ok_tel then
  return {}
end

local nvgui = require("nvgui")
local image = require("nvgui.image")
local pdf = require("nvgui.pdf")
local sync = require("nvgui.sync")

local wrapped_set = setmetatable({}, { __mode = "k" })

local function ext_enabled(ext_config)
  return not (type(ext_config) == "table" and ext_config.enabled == false)
end

local function image_enabled(ext_config)
  if not ext_enabled(ext_config) then
    return false
  end
  local cfg = nvgui.get_config()
  if type(cfg.image) == "table" and cfg.image.telescope == false then
    return false
  end
  return image.available()
end

local function pdf_enabled(ext_config)
  if not ext_enabled(ext_config) then
    return false
  end
  local cfg = nvgui.get_config()
  if type(cfg.pdf) == "table" and cfg.pdf.telescope == false then
    return false
  end
  return pdf.available()
end

local function is_previewable(mod, filepath)
  if type(filepath) ~= "string" or filepath == "" then
    return false
  end
  if not mod.supported(filepath) then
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

  local function close_entry(entry)
    if entry and entry.handle then
      pcall(function()
        entry.handle:close()
      end)
    end
  end

  local function ensure_close_hook(winid)
    local ok, group = pcall(vim.api.nvim_create_augroup, "nvgui_telescope_win_" .. winid, { clear = true })
    if not ok then
      return
    end
    vim.api.nvim_create_autocmd("WinClosed", {
      group = group,
      callback = function(ev)
        if tonumber(ev.match) == winid then
          local entry = active_handles[winid]
          active_handles[winid] = nil
          close_entry(entry)
          pcall(vim.api.nvim_del_augroup_by_id, group)
        end
      end,
    })
  end

  local function attach_kind(winid, kind, mod, abs_path, attach_opts)
    local prev = active_handles[winid]
    if prev and prev.kind ~= kind then
      active_handles[winid] = nil
      close_entry(prev)
    end
    local handle = mod.attach(winid, abs_path, attach_opts)
    if handle then
      if not prev then
        ensure_close_hook(winid)
      end
      local entry = { kind = kind, handle = handle }
      active_handles[winid] = entry
      -- Telescope yeni girdide kendi boş buffer'ını gecikmeli koyar ve tuvali ezer; ardından geri al.
      vim.schedule(function()
        if
          active_handles[winid] == entry
          and vim.api.nvim_win_is_valid(winid)
          and vim.api.nvim_buf_is_valid(handle.buf)
          and vim.api.nvim_win_get_buf(winid) ~= handle.buf
        then
          vim.api.nvim_win_set_buf(winid, handle.buf)
          sync.sync_wins()
        end
      end)
      return true
    end
    return false
  end

  local function wrapper(filepath, bufnr, opts)
    opts = opts or {}
    local winid = opts.winid
    if (type(winid) ~= "number" or winid <= 0) and type(bufnr) == "number" and vim.api.nvim_buf_is_valid(bufnr) then
      winid = vim.fn.bufwinid(bufnr)
    end
    local valid_win = type(winid) == "number" and winid > 0 and vim.api.nvim_win_is_valid(winid)

    if valid_win then
      if image_enabled(ext_config) then
        local ok_img, abs_path = is_previewable(image, filepath)
        if ok_img and attach_kind(winid, "image", image, abs_path) then
          return
        end
      end
      if pdf_enabled(ext_config) then
        local ok_pdf, abs_path = is_previewable(pdf, filepath)
        if ok_pdf and attach_kind(winid, "pdf", pdf, abs_path, { preview = true }) then
          return
        end
      end
    end

    -- Resim ve PDF dışındaki dosyaya geçince açık canvas'ı gizle (picker kapanana kadar süreç yeniden kullanılır).
    if valid_win and active_handles[winid] then
      -- Yeni tablo, bekleyen geri almayı geçersiz kılar.
      active_handles[winid] = { kind = active_handles[winid].kind, handle = active_handles[winid].handle }
      if not vim.api.nvim_buf_is_valid(active_handles[winid].handle.buf) then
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
