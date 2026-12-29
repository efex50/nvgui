local M = {}
local sources = {}
-- IPC sınırı 16 MiB. Yol ve msgpack başlıklarına yer bırak.
local CHUNK = 4 * 1024 * 1024

function M.stop(s)
  if s.source then
    sources[s.source] = nil
    s.source = nil
    if s.source_timer then
      s.source_timer:stop()
      s.source_timer:close()
      s.source_timer = nil
    end
    s.on_restart = nil
    vim.api.nvim_del_augroup_by_id(s.source_group)
  end
end

function M.watch(s, buf, send, fail)
  local function update()
    if s.source ~= buf or s.dead or s.closed or not vim.api.nvim_buf_is_loaded(buf) then return end
    s.last_id = s.last_id + 1
    local text = table.concat(vim.api.nvim_buf_get_lines(buf, 0, -1, false), "\n")
    if #text > 512 * 1024 * 1024 then return fail(s, "SVG 512 MiB sınırını aşıyor") end
    local start = 1
    repeat
      local last = math.min(start + CHUNK - 1, #text)
      while last > start and last < #text and text:byte(last + 1) >= 128 and text:byte(last + 1) < 192 do
        last = last - 1
      end
      if not send(s, {
        type = "source", id = s.last_id, path = s.path, offset = start - 1,
        text = text:sub(start, last), final = last == #text,
      }) then return fail(s, "SVG gönderilemedi") end
      start = last + 1
    until start > #text
  end
  s.source, sources[buf] = buf, s
  s.source_group = vim.api.nvim_create_augroup("nvgui_svg_" .. buf, { clear = true })
  vim.api.nvim_create_autocmd({ "TextChanged", "TextChangedI" }, {
    group = s.source_group, buffer = buf,
    callback = function()
      s.source_timer = s.source_timer or vim.uv.new_timer()
      s.source_timer:stop()
      s.source_timer:start(100, 0, vim.schedule_wrap(update))
    end,
  })
  vim.api.nvim_create_autocmd({ "BufDelete", "BufWipeout" }, {
    group = s.source_group, buffer = buf,
    callback = function()
      M.stop(s)
      vim.schedule(function()
        if not s.closed then s.handle:close() end
      end)
    end,
  })
  -- Süreç yeniden başlayınca kaydedilmemiş metin yeniden gönderilir.
  s.on_restart = update
  update()
end

function M.open()
  local buf = vim.api.nvim_get_current_buf()
  local path = vim.api.nvim_buf_get_name(buf)
  if not require("nvgui.sync").is_attached() then
    return vim.notify("nvgui svg: GUI bağlı değil", vim.log.levels.ERROR)
  end
  if not path:lower():match("%.svg$") or vim.bo[buf].buftype ~= "" then
    return vim.notify("nvgui svg: .svg dosyası gerekli", vim.log.levels.ERROR)
  end
  local existing = sources[buf]
  if existing then
    vim.api.nvim_win_set_buf(existing.win, existing.canvas.buf)
    return existing.handle
  end
  local src = vim.api.nvim_get_current_win()
  vim.cmd("rightbelow vsplit")
  local win = vim.api.nvim_get_current_win()
  local handle = require("nvgui.image").attach(win, path, { source = buf })
  if not handle then vim.api.nvim_win_close(win, true) end
  vim.api.nvim_set_current_win(src)
  return handle
end

return M
