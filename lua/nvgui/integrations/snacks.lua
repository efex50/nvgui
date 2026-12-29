local M = {}
local installed
function M.setup(enabled)
  M.enabled = enabled ~= false
  if not M.enabled then return end
  local ok, preview = pcall(require, "snacks.picker.preview")
  if not ok or installed == preview then return end
  installed = preview
  local file = preview.file
  preview.file = function(ctx)
    if not M.enabled or not require("nvgui").is_attached() then return file(ctx) end
    local win = ctx.win
    local picker = ctx.preview
    local path = require("snacks.picker.util").path(ctx.item)
    -- Snacks, pencereyle tuttuğu buffer ayrılırsa yeni seçimi işlemiyor.
    local function track(buf)
      if picker.win.win == win then picker.win.buf = buf end
    end
    -- `fixbuf` penceresine konan yabancı buffer ana pencereye taşınıp seçici kapanır;
    -- tuval gösterildiği sürece koruma kapalı kalır.
    local opts = picker.win.opts or {}
    if not picker.nvgui_handle then
      picker.nvgui_fixbuf = opts.fixbuf
    end
    opts.fixbuf = false
    local function release()
      if picker.nvgui_handle then
        picker.nvgui_handle:close()
        picker.nvgui_handle = nil
        if vim.api.nvim_win_is_valid(win) then track(vim.api.nvim_win_get_buf(win)) end
      end
      opts.fixbuf = picker.nvgui_fixbuf
    end
    local result = require("nvgui.preview").attach(win, path, { on_buf = track })
    track(vim.api.nvim_win_get_buf(win))
    if not result then
      release()
      return file(ctx)
    end
    picker.nvgui_handle = result
    picker:set_title(ctx.item.title or vim.fn.fnamemodify(path, ":t"))
    if not picker.nvgui_reset then
      picker.nvgui_reset = picker.reset
      picker.reset = function(self)
        release()
        return self:nvgui_reset()
      end
    end
  end
end
return M
