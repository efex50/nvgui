local M = {}
local api = vim.api
local function warn(text)
  vim.notify("nvgui pdf: " .. text, vim.log.levels.WARN)
end

function M.target(buf)
  local path = api.nvim_buf_get_name(buf)
  if not path:lower():match("%.tex$") then return nil, ".tex dosyası gerekli" end
  local dir = vim.fs.dirname(path)
  local pdf = vim.fn.fnamemodify(path, ":r") .. ".pdf"
  for _, line in ipairs(api.nvim_buf_get_lines(buf, 0, 30, false)) do
    local root = line:match("^%s*%%%s*!%s*[Tt][Ee][Xx]%s+[Rr][Oo][Oo][Tt]%s*=%s*(.-)%s*$")
    if root then
      root = root:gsub('^"(.*)"$', "%1")
      if root:sub(1, 1) ~= "/" then root = dir .. "/" .. root end
      pdf = vim.fs.normalize(root, { expand_env = false }):gsub("%.[Tt][Ee][Xx]$", "") .. ".pdf"
      break
    end
  end
  if vim.fn.filereadable(pdf) == 1 then return pdf end
  local single
  local req = vim.uv.fs_scandir(dir)
  while req do
    local name = vim.uv.fs_scandir_next(req)
    if not name then break end
    local base = name:match("^(.*)%.synctex%.gz$") or name:match("^(.*)%.synctex$")
    if base then
      if single and single ~= base then return nil, "Birden çok SyncTeX belgesi var" end
      single = base
    end
  end
  if single then
    pdf = dir .. "/" .. single .. ".pdf"
    if vim.fn.filereadable(pdf) == 1 then return pdf end
  end
  return nil, "PDF bulunamadı"
end

function M.forward(sessions, attach)
  local buf, src = api.nvim_get_current_buf(), api.nvim_get_current_win()
  local pdf, err = M.target(buf)
  if not pdf then return warn(err) end
  local pos = api.nvim_win_get_cursor(src)
  local session
  for win, s in pairs(sessions) do
    if s.path == pdf and not s.preview and win ~= src and api.nvim_win_is_valid(win) then
      session = s
      api.nvim_win_set_buf(win, s.canvas.buf)
      break
    end
  end
  if not session then
    vim.cmd("rightbelow vsplit")
    local win = api.nvim_get_current_win()
    local handle = attach(win, pdf)
    if not handle then api.nvim_win_close(win, true) end
    api.nvim_set_current_win(src)
    if not handle then return end
    session = sessions[win]
  end
  session.edit_win = src
  session.forward_id = (session.forward_id or 0) + 1
  session.forward_request = {
    type = "forward", request = session.forward_id,
    path = api.nvim_buf_get_name(buf), line = pos[1], col = pos[2] + 1,
  }
  if session.loaded and not session.pending_open then M.send(session) end
  return session.handle
end

function M.send(s)
  if s.forward_request then
    if not require("nvgui.image")._helpers.send_msg(s, s.forward_request) then warn("SyncTeX gönderilemedi") end
    s.forward_request = nil
  end
end

function M.jump(s, msg)
  if type(msg.path) ~= "string" or msg.path:sub(1,1) ~= "/" or msg.path:find("%c")
    or type(msg.line) ~= "number" or msg.line < 1 or msg.line ~= math.floor(msg.line) then
    return warn("Geçersiz SyncTeX konumu")
  end
  local win, buf
  local want = vim.uv.fs_realpath(msg.path) or msg.path
  for _, w in ipairs(api.nvim_list_wins()) do
    local b = api.nvim_win_get_buf(w)
    local name = api.nvim_buf_get_name(b)
    if name ~= "" and (vim.uv.fs_realpath(name) or name) == want and vim.bo[b].buftype == "" then
      win, buf = w, b
      break
    end
  end
  if not win then
    local stat = vim.uv.fs_stat(msg.path)
    if not stat or stat.type ~= "file" then return warn("Kaynak bulunamadı") end
    buf = vim.fn.bufadd(msg.path)
    if buf <= 0 then return warn("Kaynak açılamadı") end
    win = s.edit_win
    if not win or not api.nvim_win_is_valid(win) or vim.bo[api.nvim_win_get_buf(win)].buftype ~= "" then
      vim.cmd("leftabove vsplit")
      win = api.nvim_get_current_win()
    end
    vim.bo[buf].buflisted = true
    api.nvim_win_set_buf(win, buf)
  end
  api.nvim_set_current_win(win)
  api.nvim_win_set_cursor(win, { math.min(msg.line, api.nvim_buf_line_count(buf)), 0 })
end

return M
