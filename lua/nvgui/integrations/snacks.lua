local M = {}
local installed
function M.setup(enabled)
  M.enabled = enabled ~= false
  if not M.enabled then return end
  local ok, preview = pcall(require, "snacks.picker.preview")
  if not ok or installed == preview then return end
  installed = preview
  local file = preview.file
  local function release(p)
    local st = p.nvgui_state
    if not st then return end
    if st.handle then
      local handle = st.handle
      st.handle = nil
      handle:close()
    end
    if type(st.win) == "number" and vim.api.nvim_win_is_valid(st.win) and p.win.win == st.win then
      p.win.buf = vim.api.nvim_win_get_buf(st.win)
    end
    st.opts.fixbuf = st.fixbuf
    p.nvgui_state = nil
  end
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
    if picker.nvgui_state and (picker.nvgui_state.win ~= win or picker.nvgui_state.opts ~= opts) then
      release(picker)
    end
    if not picker.nvgui_state then
      picker.nvgui_state = { win = win, opts = opts, fixbuf = opts.fixbuf }
    end
    opts.fixbuf = false
    local result = require("nvgui.preview").attach(win, path, { on_buf = track })
    if type(win) == "number" and vim.api.nvim_win_is_valid(win) then
      track(vim.api.nvim_win_get_buf(win))
    end
    if not result then
      release(picker)
      return file(ctx)
    end
    picker.nvgui_state.handle = result
    picker:set_title(ctx.item.title or vim.fn.fnamemodify(path, ":t"))
    if not picker.nvgui_reset then
      picker.nvgui_reset = picker.reset
      picker.reset = function(self)
        release(self)
        return self:nvgui_reset()
      end
    end
  end
end
return M
