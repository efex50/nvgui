-- Seçiciler için ortak dosya önizlemesi.
local sync = require("nvgui.sync")
local api = vim.api
local M = {}

local providers = {
  { kind = "image", mod = require("nvgui.image") },
  { kind = "pdf", mod = require("nvgui.pdf"), opts = { preview = true } },
  { kind = "media", mod = require("nvgui.media") },
}
local active = {}

local function provider(path, enabled)
  if type(path) ~= "string" or path == "" or path:find("%z") or vim.fn.isdirectory(path) == 1 then
    return nil
  end
  for _, p in ipairs(providers) do
    if (not enabled or enabled(p.kind)) and p.mod.available() and p.mod.supported(path) then
      return p
    end
  end
end

local function release(win, entry, buf)
  active[win] = nil
  api.nvim_del_augroup_by_id(entry.group)
  -- Görünen tuvali doğrudan silmek kayan pencereyi de kapatır.
  if api.nvim_win_get_buf(win) == entry.handle.buf then
    buf = buf or entry.original
    if not api.nvim_buf_is_valid(buf) or buf == entry.handle.buf then
      buf = api.nvim_create_buf(false, true)
      vim.bo[buf].bufhidden = "wipe"
    end
    api.nvim_win_set_buf(win, buf)
    sync.sync_wins()
  end
  entry.handle:close()
end

-- Telescope kendi boş buffer'ını gecikmeli koyabilir. Yalnız o buffer'ı değiştir.
local function watch_picker(win, entry, buf)
  local function restore()
    if active[win] ~= entry or not api.nvim_win_is_valid(win) or api.nvim_win_get_buf(win) ~= buf then
      return
    end
    if api.nvim_buf_is_valid(entry.handle.buf) and entry.handle.buf ~= buf then
      api.nvim_win_set_buf(win, entry.handle.buf)
      sync.sync_wins()
    end
  end
  api.nvim_create_autocmd("BufWinEnter", {
    group = entry.group,
    buffer = buf,
    callback = vim.schedule_wrap(restore),
  })
  vim.schedule(restore)
end

--- Desteklenmeyen dosyada nil döner. opts.enabled(tür) türleri süzer.
function M.attach(win, path, opts)
  if type(win) ~= "number" or not api.nvim_win_is_valid(win) then
    return nil
  end
  win = win == 0 and api.nvim_get_current_win() or win
  opts = opts or {}
  local buf = opts.bufnr
  if type(buf) ~= "number" or buf <= 0 or not api.nvim_buf_is_valid(buf) then
    buf = nil
  end
  local p = provider(path, opts.enabled)
  local prev = active[win]
  if prev and (not p or prev.kind ~= p.kind) then
    release(win, prev, buf)
    prev = nil
  end
  if not p then
    return nil
  end

  local original = prev and prev.original or api.nvim_win_get_buf(win)
  local handle = p.mod.attach(win, vim.fn.fnamemodify(path, ":p"), p.opts or { on_buf = opts.on_buf })
  if not handle then
    if prev then release(win, prev, buf) end
    return nil
  end
  local entry = {
    kind = p.kind,
    handle = handle,
    original = original,
    group = api.nvim_create_augroup("nvgui_preview_win_" .. win, { clear = true }),
  }
  active[win] = entry
  api.nvim_create_autocmd("WinClosed", {
    group = entry.group,
    pattern = tostring(win),
    callback = function()
      -- Her önizleyici kendi kaynaklarını WinClosed ile bırakır.
      active[win] = nil
      api.nvim_del_augroup_by_id(entry.group)
    end,
  })
  if buf then
    watch_picker(win, entry, buf)
  end
  -- Medya yüklenince handle.buf değişebilir.
  return setmetatable({
    close = function()
      if active[win] == entry then
        release(win, entry)
      end
    end,
  }, { __index = handle })
end

return M
