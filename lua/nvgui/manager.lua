local api = vim.api
local lifecycle = require("nvgui.lifecycle")
local sync = require("nvgui.sync")
local M = {}
local panel, rows, help, request = nil, {}, false, 0

local function write(buf, lines)
  for i, line in ipairs(lines) do lines[i] = line:gsub("[\r\n%z]", " ") end
  vim.bo[buf].modifiable = true
  api.nvim_buf_set_lines(buf, 0, -1, false, lines)
  vim.bo[buf].modified = false
  vim.bo[buf].modifiable = false
end

local function scratch(kind, lines, enter)
  local buf = api.nvim_create_buf(false, true)
  vim.bo[buf].bufhidden = "wipe"
  vim.bo[buf].modeline = false
  vim.bo[buf].filetype = "nvgui_" .. kind
  write(buf, lines)
  -- Tablo dar bölmede kırpılmasın: tüm genişlikte, altta.
  local win = api.nvim_open_win(buf, enter, {split = "below", win = -1, height = math.min(15, math.max(5, math.floor(vim.o.lines / 3)))})
  vim.wo[win].wrap = false
  vim.keymap.set("n", "q", function()
    api.nvim_buf_delete(buf, {force = true})
  end, {buffer = buf})
  return buf
end

function M.log(buf)
  request = request + 1
  if not sync.notify("log", {buf = buf, request = request}) then
    vim.notify("nvgui: GUI bağlı değil", vim.log.levels.ERROR)
    return false
  end
  return true
end

function M.on_log(id, buf, text)
  if id ~= request then return end
  request = request + 1
  local lines = vim.split(text, "\n", {plain = true})
  table.insert(lines, 1, "Uygulama günlüğü · " .. buf .. "    q kapat")
  scratch("log", lines, true)
  api.nvim_win_set_cursor(0, {#lines, 0})
end

function M.refresh()
  if not panel or not api.nvim_buf_is_valid(panel) then return end
  local win = vim.fn.win_findbuf(panel)[1]
  if not win then return end
  local pos = api.nvim_win_get_cursor(win)[1]
  local selected = rows[pos] and rows[pos].buf
  local lines = {"  Ad                  Durum           Tür        Boyut         PID    g? yardım"}
  if help then
    table.insert(lines, "Enter odaklan   d kapat   r yeniden başlat   l günlük")
    table.insert(lines, "R yenile   q çık   g? yardımı gizle")
  end
  rows = {}
  local target, first
  local function add(item, line)
    table.insert(lines, line)
    rows[#lines] = item
    first = first or #lines
    if item.buf == selected then target = #lines end
  end
  for _, item in ipairs(lifecycle.list()) do
    add(item, ("  %-20s %-15s %-10s %-13s %s"):format(item.name, item.state, item.kind, item.resolution or "—", item.pid or "—"))
  end
  local closed = lifecycle.closed()
  if #closed > 0 then
    table.insert(lines, "Kapananlar (l günlük)")
    for _, item in ipairs(closed) do add(item, "  " .. item.name .. "  #" .. item.buf) end
  end
  write(panel, lines)
  api.nvim_win_set_cursor(win, {target or first or 1, 0})
end

function M.open()
  local old
  if panel and api.nvim_buf_is_valid(panel) then
    local win = vim.fn.win_findbuf(panel)[1]
    if win then api.nvim_set_current_win(win) return M.refresh() end
    old = panel
  end
  help = false
  local buf = scratch("manager", {}, true)
  panel = buf
  api.nvim_create_autocmd("BufWipeout", {buffer = buf, once = true, callback = function()
    if panel ~= buf then return end
    panel, rows = nil, {}
    request = request + 1
  end})
  -- Eski paneli eşzamanlı silmek nofile/BufWipeout bağlamında E937 üretebilir;
  -- hâlâ gizli ve kullanılmıyorsa sonraki döngüde temizle.
  if old then
    vim.schedule(function()
      if api.nvim_buf_is_valid(old) and old ~= api.nvim_get_current_buf() and not vim.fn.win_findbuf(old)[1] then
        pcall(api.nvim_buf_delete, old, {force = true})
      end
    end)
  end
  local function map(key, fn)
    vim.keymap.set("n", key, function()
      local item = rows[api.nvim_win_get_cursor(0)[1]]
      if item and (key == "l" or lifecycle.is_proxy(item.buf)) then fn(item.buf) end
    end, {buffer = panel})
  end
  map("d", lifecycle.close)
  map("r", lifecycle.restart)
  map("l", M.log)
  map("<CR>", function(buf)
    if not api.nvim_buf_is_valid(buf) then
      lifecycle.sweep()
      vim.notify("nvgui: uygulama bulunamadı", vim.log.levels.ERROR)
      return
    end
    local win = vim.fn.win_findbuf(buf)[1]
    if win then api.nvim_set_current_win(win) else lifecycle.place(buf, "split") end
    sync.sync_wins()
  end)
  vim.keymap.set("n", "R", M.refresh, {buffer = panel})
  vim.keymap.set("n", "g?", function() help = not help M.refresh() end, {buffer = panel})
  api.nvim_create_autocmd("BufWinEnter", {buffer = panel, callback = M.refresh})
  M.refresh()
  return panel
end

return M
