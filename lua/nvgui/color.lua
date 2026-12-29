local api = vim.api
local panel = require("nvgui.panel")
local ns = api.nvim_create_namespace("nvgui_color")
local M = {}

local function warn(msg)
  vim.notify("nvgui renk: " .. msg, vim.log.levels.WARN)
end

function M.pick()
  local gui = require("nvgui")
  if not gui.is_attached() then return warn("GUI bağlı değil") end
  local source = api.nvim_get_current_buf()
  local row, col = unpack(api.nvim_win_get_cursor(0))
  local token = require("nvgui.color_format").find(api.nvim_get_current_line(), col)
  if not token then return warn("İmleç altında renk yok") end
  row = row - 1
  local c = token.value
  local scratch = api.nvim_create_buf(false, true)
  vim.bo[scratch].bufhidden = "wipe"
  local win = api.nvim_open_win(scratch, true, {
    relative = "cursor", row = 1, col = 0, style = "minimal", border = "rounded",
    width = math.min(42, math.max(1, vim.o.columns - 4)), height = math.min(15, math.max(2, vim.o.lines - 5)),
    title = " Renk ",
  })
  local ok, cv = pcall(gui.canvas, {
    argv = { "nvgui-color", vim.json.encode(c) }, placement = "current", name = "renk",
  })
  if not ok then
    api.nvim_win_close(win, true)
    return warn("Panel açılamadı")
  end
  local mark = api.nvim_buf_set_extmark(source, ns, row, token.start, {
    end_col = token.finish, right_gravity = true, end_right_gravity = false, invalidate = true,
  })
  local map, cancel = panel.bind(cv, function()
    if api.nvim_buf_is_valid(source) then api.nvim_buf_del_extmark(source, ns, mark) end
  end, source)
  panel.drag(cv, true)
  local alpha_notified = false
  local function notify_alpha_locked()
    if alpha_notified then return end
    alpha_notified = true
    vim.notify("nvgui renk: 0xRRGGBB biçiminde alfa desteklenmez", vim.log.levels.INFO)
  end
  local function update()
    if not api.nvim_win_is_valid(win) then return end
    vim.wo[win][0].winbar = " " .. token.format(c):gsub("%%", "%%%%")
    cv:send(vim.json.encode(c))
  end
  cv:on("message", function(data)
    local valid, m = pcall(vim.json.decode, data)
    if not valid or type(m) ~= "table" then return end
    local z, u, v = unpack(m)
    if type(u) ~= "number" or type(v) ~= "number" or not (u >= 0 and u <= 1 and v >= 0 and v <= 1) then return end
    if z == 1 then c[2], c[3] = u, v
    elseif z == 2 then c[1] = u
    elseif z == 3 then
      if token.alpha_locked then
        c[4] = 1
        if math.abs(u - 1) > 1e-4 then notify_alpha_locked() end
      else
        c[4] = u
      end
    else return end
    update()
  end)
  -- Canvas passthrough ve pan/zoom/kaydırma tuşlarını devre dışı bırak.
  for _, key in ipairs({
    "i", "gg", "G", "<Home>", "<End>", "<Left>", "<Right>", "<Up>", "<Down>",
    "<C-d>", "<C-u>", "<C-f>", "<C-b>", "<PageUp>", "<PageDown>",
    "+", "-", "=", "0",
    "<ScrollWheelUp>", "<ScrollWheelDown>", "<ScrollWheelLeft>", "<ScrollWheelRight>",
  }) do
    map(key, function() end)
  end
  for key, step in pairs({
    h = {2,-1}, l = {2,1}, j = {3,-1}, k = {3,1},
    H = {2,-16}, L = {2,16}, J = {3,-16}, K = {3,16},
    t = {1,1}, T = {1,-1}, a = {4,1}, A = {4,-1},
  }) do
    map(key, function()
      local i = step[1]
      if i == 4 and token.alpha_locked then
        c[4] = 1
        notify_alpha_locked()
        return
      end
      local n = c[i] + step[2] * vim.v.count1 / (i == 1 and 360 or 255)
      c[i] = i == 1 and n % 1 or math.max(0, math.min(1, n))
      update()
    end)
  end
  map("<CR>", function()
    local pos = api.nvim_buf_is_loaded(source) and api.nvim_buf_get_extmark_by_id(source, ns, mark, { details = true })
    local r, b, details = unpack(pos or {})
    local value = token.format(c)
    if not details or details.invalid or details.end_row ~= r or not vim.bo[source].modifiable
      or api.nvim_buf_get_text(source, r, b, r, details.end_col, {})[1] ~= token.raw then
      cancel()
      return warn("Kaynak değişti, renk yazılmadı")
    end
    if value ~= token.raw then
      api.nvim_buf_call(source, function()
        vim.bo[source].undolevels = vim.bo[source].undolevels
        api.nvim_buf_set_text(source, r, b, r, details.end_col, { value })
      end)
    end
    cancel()
  end)
  update()
  return cv
end

return M
