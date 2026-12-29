local M = {}
local installed
local api = vim.api
function M.setup(enabled)
  M.enabled = enabled ~= false
  if not M.enabled then return end
  local ok, oil = pcall(require, "oil")
  if not ok or installed == oil then return end
  installed = oil
  local original = oil.open_preview
  local pending = {}
  oil.open_preview = function(opts, callback)
    if not M.enabled or not require("nvgui").is_attached() then return original(opts, callback) end
    local util = require("oil.util")
    local source = api.nvim_get_current_win()
    local buf = api.nvim_get_current_buf()
    local entry = oil.get_cursor_entry()
    local dir = oil.get_current_dir()
    local path = dir and entry and entry.type ~= "directory" and vim.fs.joinpath(dir, entry.name) or nil
    local function attach(win)
      if require("nvgui.preview").attach(win, path) then
        vim.w[win].oil_source_win = source
        vim.w[win].oil_entry_id = entry.id
        vim.wo[win].previewwindow = true
        if api.nvim_win_get_config(win).relative ~= "" then api.nvim_win_set_config(win, { title = entry.name }) end
        return true
      end
    end
    local win = util.get_preview_win()
    if win and attach(win) then
      if callback then callback() end
      return
    end
    -- İlk bölmenin yönü ve kayan pencerenin yerleşimi Oil'e ait.
    if pending[source] then
      pending[source].next = { opts, callback }
      return
    end
    local request = {}
    pending[source] = request
    return original(opts, function(err)
      pending[source] = nil
      local current = api.nvim_win_is_valid(source) and api.nvim_win_get_buf(source) == buf
      local target = util.get_preview_win()
      if current and request.next then
        api.nvim_win_call(source, function() oil.open_preview(request.next[1], request.next[2]) end)
      elseif current and not err and target and vim.w[target].oil_source_win == source then
        attach(target)
      end
      if callback then callback(err) end
    end)
  end
end
return M
