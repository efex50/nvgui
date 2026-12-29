local M = {}
local installed
function M.setup(enabled)
  M.enabled = enabled ~= false
  if not M.enabled then return end
  local ok, preview = pcall(require, "fzf-lua.previewer.builtin")
  if not ok or installed == preview then return end
  installed = preview
  local class = preview.buffer_or_file
  local populate, clear = class.populate_preview_buf, class.clear_preview_buf
  class.populate_preview_buf = function(self, entry)
    if M.enabled and require("nvgui").is_attached() and self.win and self.win:validate_preview() then
      local item = self:entry_to_file(entry)
      local handle = require("nvgui.preview").attach(self.win.preview_winid, item and item.path)
      self.nvgui_handle = handle
      if handle then
        self._last_entry = entry
        self:_stop_preview_job()
        self:update_title(item)
        return false
      end
    end
    return populate(self, entry)
  end
  class.clear_preview_buf = function(self, ...)
    if self.nvgui_handle then
      self.nvgui_handle:close()
      self.nvgui_handle = nil
    end
    return clear(self, ...)
  end
end
return M
