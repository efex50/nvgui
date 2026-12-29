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
  local function detach_au(request)
    if request.au then
      local au = request.au
      request.au = nil
      pcall(api.nvim_del_autocmd, au)
    end
  end
  local function drop(source, request, reason)
    detach_au(request)
    request.cancelled = true
    if pending[source] == request then pending[source] = nil end
    local prev = request.next
    request.next = nil
    if prev and prev[2] then prev[2](reason) end
  end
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
    local req = pending[source]
    -- Kaynak buffer değiştiyse eski uçuşta kalan istek kilit bırakmasın.
    if req and req.buf ~= buf then
      drop(source, req, "superseded")
      req = nil
    end
    local win = util.get_preview_win()
    if win and attach(win) then
      if req then
        req.cancelled = true
        local prev = req.next
        req.next = nil
        if prev and prev[2] then prev[2]("superseded") end
      end
      if callback then callback() end
      return
    end
    -- İlk bölmenin yönü ve kayan pencerenin yerleşimi Oil'e ait.
    if req then
      local prev = req.next
      req.next = { opts, callback }
      if prev and prev[2] then prev[2]("superseded") end
      return
    end
    local request = { buf = buf }
    pending[source] = request
    request.au = api.nvim_create_autocmd("WinClosed", {
      pattern = tostring(source),
      once = true,
      callback = function()
        request.au = nil
        drop(source, request, "cancelled")
      end,
    })
    local ok, ret = pcall(original, opts, function(err)
      detach_au(request)
      if pending[source] == request then pending[source] = nil end
      local current = api.nvim_win_is_valid(source) and api.nvim_win_get_buf(source) == buf
      local target = util.get_preview_win()
      local next_req = request.next
      request.next = nil
      if current and next_req then
        api.nvim_win_call(source, function() oil.open_preview(next_req[1], next_req[2]) end)
      elseif current and not request.cancelled and not err and target and vim.w[target].oil_source_win == source then
        attach(target)
      elseif next_req and next_req[2] then
        next_req[2]("cancelled")
      end
      if callback then callback(err) end
    end)
    if not ok then
      detach_au(request)
      request.cancelled = true
      if pending[source] == request then pending[source] = nil end
      error(ret, 0)
    end
    return ret
  end
end
return M
