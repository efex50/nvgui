local api = vim.api
local M = {}

function M.bind(cv, cleanup, source)
  local group = api.nvim_create_augroup("nvgui_panel_" .. cv.buf, {})
  local closed = false
  local function close(wiping)
    if closed then return end
    closed = true
    api.nvim_del_augroup_by_id(group)
    cleanup()
    if not wiping and api.nvim_buf_is_valid(cv.buf) then cv:close() end
  end
  local function later()
    vim.schedule(function() close(false) end)
  end
  api.nvim_create_autocmd("BufWipeout", {
    group = group, buffer = cv.buf, callback = function() close(true) end,
  })
  api.nvim_create_autocmd("BufHidden", { group = group, buffer = cv.buf, callback = later })
  if source then
    api.nvim_create_autocmd({ "BufWipeout", "BufUnload" }, { group = group, buffer = source, callback = later })
  end
  api.nvim_create_autocmd("VimLeavePre", { group = group, callback = function() close(false) end })
  cv:on("exit", function(state)
    if closed then return end
    if state:lower() == "failed" then vim.notify("nvgui paneli açılamadı", vim.log.levels.ERROR) end
    later()
  end)
  local function map(key, action)
    vim.keymap.set("n", key, action, { buffer = cv.buf, silent = true, nowait = true })
  end
  local function cancel() close(false) end
  map("q", cancel)
  map("<Esc>", cancel)
  return map, cancel
end

function M.drag(cv, enabled)
  require("nvgui.sync").notify("canvas_drag", { buf = cv.buf, enabled = enabled })
end

return M
