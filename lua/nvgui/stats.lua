local api = vim.api
local sync = require("nvgui.sync")
local M = {}
local panel, request = nil, 0

local function stop()
  local p = panel
  if not p then return end
  panel = nil
  p.timer:stop()
  p.timer:close()
  api.nvim_del_augroup_by_id(p.group)
  request = request + 1
  sync.notify("stats", {request = request, active = false})
end

function M.close()
  local p = panel
  stop()
  if p and api.nvim_win_is_valid(p.win) then api.nvim_win_close(p.win, true) end
end

local function rss(kb)
  return type(kb) == "number" and ("%.1f MiB"):format(kb / 1024) or "—"
end

function M.update(data)
  if not panel or data.request ~= request then return end
  if not api.nvim_win_is_valid(panel.win) or not api.nvim_buf_is_valid(panel.buf) or api.nvim_win_get_buf(panel.win) ~= panel.buf then
    stop()
    return
  end
  -- Arkada bekleyen mpv kullanıcının açtığı bir şey değil; sayılmaz.
  local lifecycle, rows = require("nvgui.lifecycle"), {}
  for _, row in ipairs(data.surfaces) do
    local e = lifecycle.get(row.buf)
    if e and e.hidden then
      data.hidden = data.hidden - 1
    elseif e then
      rows[#rows + 1] = { row = row, e = e }
    end
  end
  local lines = {
    ("%d FPS   ort %.2f   p95 %.2f   en kötü %.2f ms"):format(data.fps, data.avg, data.p95, data.worst),
    ("RSS %s   Etkin %d   Gizli %d"):format(rss(data.rss), data.active, data.hidden),
    "Son 1 sn · panel çizimi dahil · CPU süresi",
  }
  table.sort(rows, function(a, b) return a.row.buf < b.row.buf end)
  for _, r in ipairs(rows) do
    local e, row = r.e, r.row
    table.insert(lines, ("%s  %s  %s%s  %d FPS  %s"):format(e.name, e.kind, e.state, row.visible and "" or " (gizli)", row.fps, rss(row.rss)))
  end
  vim.bo[panel.buf].modifiable = true
  api.nvim_buf_set_lines(panel.buf, 0, -1, false, lines)
  vim.bo[panel.buf].modifiable = false
  local height = math.min(#lines, math.max(1, vim.o.lines - 5))
  if api.nvim_win_get_height(panel.win) ~= height then api.nvim_win_set_height(panel.win, height) end
end

function M.open()
  if panel then return M.close() end
  local buf = api.nvim_create_buf(false, true)
  vim.bo[buf].bufhidden = "wipe"
  vim.bo[buf].filetype = "nvgui_stats"
  vim.bo[buf].modeline = false
  local width = math.min(70, math.max(1, vim.o.columns - 4))
  local win = api.nvim_open_win(buf, false, {
    relative = "editor", row = 1, col = vim.o.columns - width - 3, width = width,
    height = 3, style = "minimal", border = "rounded", title = " nvgui ",
  })
  local p = {buf = buf, win = win, timer = assert(vim.uv.new_timer()), group = api.nvim_create_augroup("nvgui_stats", {})}
  panel = p
  api.nvim_create_autocmd({"BufWipeout","BufHidden"}, {group = p.group, buffer = buf, callback = stop})
  api.nvim_create_autocmd("VimLeavePre", {group = p.group, callback = M.close})
  vim.keymap.set("n", "q", M.close, {buffer = buf})
  local function poll()
    if panel ~= p then return end
    request = request + 1
    if not sync.notify("stats", {request = request, active = true}) then M.close() end
  end
  p.timer:start(1000, 1000, vim.schedule_wrap(poll))
  poll()
end

return M
