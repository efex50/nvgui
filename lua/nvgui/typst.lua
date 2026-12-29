-- Canlı Typst önizleme Lua eklentisi (`:Nvgui typst`).
local canvas = require("nvgui.canvas")
local sync = require("nvgui.sync")

local M = {}

local NS = vim.api.nvim_create_namespace("nvgui_typst")
local uv = vim.uv or vim.loop

local config = {
  follow_cursor = true,
  debounce_ms = 30,
  cmd = "nvgui-typst",
}

local sessions = {}

local function notify_err(msg)
  vim.notify("nvgui typst: " .. msg, vim.log.levels.ERROR)
end

local function is_typst_buf(buf)
  local name = vim.api.nvim_buf_get_name(buf)
  if name == "" then
    return false, ""
  end
  local abs = vim.fn.fnamemodify(name, ":p")
  local ext = vim.fn.fnamemodify(abs, ":e"):lower()
  if ext == "typ" or vim.bo[buf].filetype == "typst" then
    return true, abs
  end
  return false, abs
end

local function stop_timer(timer)
  if not timer then
    return
  end
  pcall(function()
    timer:stop()
    if not timer:is_closing() then
      timer:close()
    end
  end)
end

local function read_buf_text(buf)
  local lines = vim.api.nvim_buf_get_lines(buf, 0, -1, false)
  return table.concat(lines, "\n")
end

local function cursor_byte_offset(buf, win)
  if not vim.api.nvim_buf_is_valid(buf) or not vim.api.nvim_win_is_valid(win) then
    return nil
  end
  local pos = vim.api.nvim_win_get_cursor(win)
  local row = pos[1]
  local col = pos[2]
  local lines = vim.api.nvim_buf_get_lines(buf, 0, row, false)
  local total = 0
  for i = 1, row - 1 do
    total = total + #(lines[i] or "") + 1
  end
  local cur_line = lines[row] or ""
  if col > #cur_line then
    col = #cur_line
  end
  return total + col
end

local function send_msg(session, tbl)
  if session.closed or not session.canvas or not vim.api.nvim_buf_is_valid(session.canvas.buf) then
    return false
  end
  local ok, encoded = pcall(vim.mpack.encode, tbl)
  if not ok then
    return false
  end
  return session.canvas:send(encoded)
end

local function send_source(session)
  if session.closed or not vim.api.nvim_buf_is_valid(session.src_buf) then
    return false
  end
  return send_msg(session, {
    type = "source",
    path = session.path,
    text = read_buf_text(session.src_buf),
  })
end

local function send_cursor(session)
  if session.closed or not session.follow_cursor then
    return false
  end
  local win = session.src_win
  if not win or not vim.api.nvim_win_is_valid(win) or vim.api.nvim_win_get_buf(win) ~= session.src_buf then
    local cur = vim.api.nvim_get_current_win()
    if vim.api.nvim_win_is_valid(cur) and vim.api.nvim_win_get_buf(cur) == session.src_buf then
      win = cur
      session.src_win = cur
    else
      return false
    end
  end
  local byte = cursor_byte_offset(session.src_buf, win)
  if not byte then
    return false
  end
  return send_msg(session, {
    type = "cursor",
    path = session.path,
    byte = byte,
  })
end

local function schedule_source(session)
  if session.closed then
    return
  end
  if not session.source_timer then
    session.source_timer = uv.new_timer()
  end
  session.source_timer:stop()
  session.source_timer:start(
    session.debounce_ms,
    0,
    vim.schedule_wrap(function()
      if not session.closed then
        send_source(session)
      end
    end)
  )
end

local function schedule_cursor(session)
  if session.closed or not session.follow_cursor then
    return
  end
  if not session.cursor_timer then
    session.cursor_timer = uv.new_timer()
  end
  session.cursor_timer:stop()
  session.cursor_timer:start(
    session.debounce_ms,
    0,
    vim.schedule_wrap(function()
      if not session.closed then
        send_cursor(session)
      end
    end)
  )
end

local function find_buf_for_path(session, path)
  if type(path) ~= "string" or path == "" then
    return session.src_buf
  end
  if path == session.path then
    return session.src_buf
  end
  local norm = vim.fn.fnamemodify(path, ":p")
  if norm == session.path then
    return session.src_buf
  end
  local bnr = vim.fn.bufnr(norm)
  if bnr > 0 and vim.api.nvim_buf_is_valid(bnr) then
    return bnr
  end
  return nil
end

local function apply_diagnostics(session, items)
  local grouped = {}
  grouped[session.src_buf] = {}

  if type(items) == "table" then
    for i = 1, #items do
      local item = items[i]
      if type(item) == "table" then
        local target_buf = find_buf_for_path(session, item.path)
        if target_buf and vim.api.nvim_buf_is_valid(target_buf) then
          local list = grouped[target_buf]
          if not list then
            list = {}
            grouped[target_buf] = list
          end
          local lnum = math.max(0, math.floor(tonumber(item.line) or 0))
          local col = math.max(0, math.floor(tonumber(item.col) or 0))
          local end_lnum = math.max(lnum, math.floor(tonumber(item.end_line) or lnum))
          local end_col = math.max(0, math.floor(tonumber(item.end_col) or col))
          local sev = item.severity == "warning" and vim.diagnostic.severity.WARN or vim.diagnostic.severity.ERROR
          list[#list + 1] = {
            lnum = lnum,
            col = col,
            end_lnum = end_lnum,
            end_col = end_col,
            severity = sev,
            source = "typst",
            message = tostring(item.message or ""),
          }
        end
      end
    end
  end

  -- Önceki turda tanı almış ancak bu turda temizlenen buffer'ları da sıfırla.
  for buf in pairs(session.diag_bufs) do
    if not grouped[buf] and vim.api.nvim_buf_is_valid(buf) then
      vim.diagnostic.reset(NS, buf)
    end
  end

  local next_diag_bufs = {}
  for buf, list in pairs(grouped) do
    if vim.api.nvim_buf_is_valid(buf) then
      vim.diagnostic.set(NS, buf, list)
      if #list > 0 then
        next_diag_bufs[buf] = true
      end
    end
  end
  session.diag_bufs = next_diag_bufs
end

local function find_win_for_buf(buf, preferred_win)
  if preferred_win and vim.api.nvim_win_is_valid(preferred_win) and vim.api.nvim_win_get_buf(preferred_win) == buf then
    return preferred_win
  end
  local wins = vim.api.nvim_list_wins()
  for i = 1, #wins do
    local w = wins[i]
    if vim.api.nvim_win_is_valid(w) and vim.api.nvim_win_get_buf(w) == buf then
      return w
    end
  end
  return nil
end

local function apply_jump(session, msg)
  local target_buf = find_buf_for_path(session, msg.path)
  if not target_buf or not vim.api.nvim_buf_is_valid(target_buf) then
    return false
  end

  local win = find_win_for_buf(target_buf, target_buf == session.src_buf and session.src_win or nil)
  if not win then
    local preview_win = find_win_for_buf(session.canvas.buf, session.canvas.win)
    if preview_win then
      vim.api.nvim_set_current_win(preview_win)
      vim.cmd("leftabove vsplit")
    else
      vim.cmd("vsplit")
    end
    win = vim.api.nvim_get_current_win()
    vim.api.nvim_win_set_buf(win, target_buf)
    if target_buf == session.src_buf then
      session.src_win = win
    end
  end

  local line_count = vim.api.nvim_buf_line_count(target_buf)
  if line_count <= 0 then
    return false
  end
  local row = math.max(1, math.min(line_count, math.floor(tonumber(msg.line) or 0) + 1))
  local line_text = vim.api.nvim_buf_get_lines(target_buf, row - 1, row, false)[1] or ""
  local col = math.max(0, math.min(#line_text, math.floor(tonumber(msg.col) or 0)))

  vim.api.nvim_set_current_win(win)
  vim.api.nvim_win_set_cursor(win, { row, col })
  return true
end

local function apply_scroll(session, msg)
  local y = tonumber(msg.y)
  if not y or y ~= y or y == math.huge or y == -math.huge then
    return false
  end
  local win = find_win_for_buf(session.canvas.buf, session.canvas.win)
  if not win then
    return false
  end
  session.canvas.win = win
  local cur = session.canvas:view(win)
  session.canvas:pan(0, y - cur.scroll_y, win)
  return true
end

local function apply_view(session, fn)
  local win = find_win_for_buf(session.canvas.buf, session.canvas.win)
  if win then
    fn(session.canvas, win)
  end
end

local function on_message(session, data)
  if session.closed or type(data) ~= "string" then
    return
  end
  local ok, msg = pcall(vim.mpack.decode, data)
  if not ok or type(msg) ~= "table" then
    return
  end
  local kind = msg.type
  if kind == "diagnostics" then
    apply_diagnostics(session, msg.items)
  elseif kind == "jump" then
    apply_jump(session, msg)
  elseif kind == "scroll" then
    apply_scroll(session, msg)
  elseif kind == "pan" then
    apply_view(session, function(cv, win)
      cv:pan(tonumber(msg.dx) or 0, tonumber(msg.dy) or 0, win)
    end)
  elseif kind == "zoom" then
    apply_view(session, function(cv, win)
      local factor = tonumber(msg.factor) or 0
      if factor > 0 then
        cv:zoom(cv:view(win).zoom * factor, win)
      else
        cv:reset(win)
      end
    end)
  elseif kind == "status" then
    session.status = {
      pages = tonumber(msg.pages) or 0,
      ms = tonumber(msg.ms) or 0,
    }
  end
end

local function cleanup_session(session, close_canvas, defer_close)
  if session.closed then
    return
  end
  session.closed = true
  sessions[session.src_buf] = nil

  stop_timer(session.source_timer)
  session.source_timer = nil
  stop_timer(session.cursor_timer)
  session.cursor_timer = nil

  if session.augroup then
    pcall(vim.api.nvim_del_augroup_by_id, session.augroup)
    session.augroup = nil
  end

  if vim.api.nvim_buf_is_valid(session.src_buf) then
    pcall(vim.diagnostic.reset, NS, session.src_buf)
  end
  for buf in pairs(session.diag_bufs) do
    if vim.api.nvim_buf_is_valid(buf) then
      pcall(vim.diagnostic.reset, NS, buf)
    end
  end
  session.diag_bufs = {}

  if close_canvas and session.canvas and vim.api.nvim_buf_is_valid(session.canvas.buf) then
    local cv = session.canvas
    local function do_close()
      if vim.api.nvim_buf_is_valid(cv.buf) then
        cv:close()
      end
    end
    if defer_close then
      vim.schedule(do_close)
    elseif not do_close() then
      vim.schedule(do_close)
    end
  end
end

local function reveal_existing(session, src_win)
  if not session.canvas or not vim.api.nvim_buf_is_valid(session.canvas.buf) then
    cleanup_session(session, false)
    return false
  end

  local existing_win = find_win_for_buf(session.canvas.buf, session.canvas.win)
  if existing_win then
    session.canvas.win = existing_win
    return true
  end

  local prev_splitright = vim.o.splitright
  local ok = pcall(function()
    vim.o.splitright = true
    vim.cmd("vsplit")
    local preview_win = vim.api.nvim_get_current_win()
    vim.api.nvim_win_set_buf(preview_win, session.canvas.buf)
    session.canvas.win = preview_win
    sync.sync_wins()
  end)
  vim.o.splitright = prev_splitright

  if src_win and vim.api.nvim_win_is_valid(src_win) then
    pcall(vim.api.nvim_set_current_win, src_win)
  end
  return ok
end

function M.setup(opts)
  if opts ~= nil and type(opts) ~= "table" then
    error("nvgui typst: setup() tablo argümanı bekler", 2)
  end
  opts = opts or {}
  if opts.follow_cursor ~= nil then
    config.follow_cursor = opts.follow_cursor == true
  end
  if opts.debounce_ms ~= nil then
    local d = tonumber(opts.debounce_ms)
    if d and d >= 0 then
      config.debounce_ms = math.floor(d)
    end
  end
  if opts.cmd ~= nil and type(opts.cmd) == "string" and opts.cmd ~= "" then
    config.cmd = opts.cmd
  end
  return M
end

function M.get_config()
  return vim.deepcopy(config)
end

function M.set_follow_cursor(enabled, src_buf)
  local flag = enabled == true
  if src_buf ~= nil then
    local s = sessions[src_buf]
    if s then
      s.follow_cursor = flag
    end
    return
  end
  config.follow_cursor = flag
  for _, s in pairs(sessions) do
    s.follow_cursor = flag
  end
end

function M.get(src_buf)
  local buf = src_buf or vim.api.nvim_get_current_buf()
  return sessions[buf]
end

function M.close(src_buf)
  local buf = src_buf or vim.api.nvim_get_current_buf()
  local session = sessions[buf]
  if not session then
    return false
  end
  cleanup_session(session, true)
  return true
end

function M.open(src_buf, opts)
  opts = opts or {}
  local buf = src_buf or vim.api.nvim_get_current_buf()
  if not vim.api.nvim_buf_is_valid(buf) then
    notify_err("geçersiz buffer")
    return nil
  end
  if not sync.is_attached() then
    notify_err("GUI bağlı değil")
    return nil
  end

  local ok_typ, abs_path = is_typst_buf(buf)
  if not ok_typ then
    notify_err("yalnızca .typ buffer'ı için kullanılabilir")
    return nil
  end

  local src_win = vim.api.nvim_get_current_win()
  if vim.api.nvim_win_is_valid(src_win) and vim.api.nvim_win_get_buf(src_win) ~= buf then
    src_win = find_win_for_buf(buf, nil) or src_win
  end

  local existing = sessions[buf]
  if existing and not existing.closed then
    if reveal_existing(existing, src_win) then
      if opts.follow_cursor ~= nil then
        existing.follow_cursor = opts.follow_cursor == true
      end
      existing.src_win = src_win
      send_source(existing)
      return existing
    end
  end

  local cmd = opts.cmd or config.cmd
  local argv = { cmd, abs_path }
  if opts.root then
    argv[#argv + 1] = "--root"
    argv[#argv + 1] = opts.root
  end

  local cwd = opts.cwd or vim.fn.fnamemodify(abs_path, ":h")
  local name = vim.fn.fnamemodify(abs_path, ":t")

  local prev_splitright = vim.o.splitright
  vim.o.splitright = true
  local create_ok, cv_or_err = pcall(canvas.new, {
    argv = argv,
    name = name,
    placement = opts.placement or "vsplit",
    cwd = cwd,
  })
  vim.o.splitright = prev_splitright

  if src_win and vim.api.nvim_win_is_valid(src_win) then
    pcall(vim.api.nvim_set_current_win, src_win)
  end

  if not create_ok then
    notify_err(tostring(cv_or_err))
    return nil
  end

  local cv = cv_or_err
  local follow = config.follow_cursor
  if opts.follow_cursor ~= nil then
    follow = opts.follow_cursor == true
  end

  local session = {
    src_buf = buf,
    src_win = src_win,
    path = abs_path,
    canvas = cv,
    follow_cursor = follow,
    debounce_ms = opts.debounce_ms or config.debounce_ms,
    closed = false,
    source_timer = nil,
    cursor_timer = nil,
    augroup = nil,
    diag_bufs = {},
    status = nil,
  }
  sessions[buf] = session
  vim.b[cv.buf].nvgui_typst_path = abs_path

  cv:on("message", function(data)
    on_message(session, data)
  end)
  cv:on("exit", function()
    cleanup_session(session, false)
  end)

  local function watch()
    local augroup = vim.api.nvim_create_augroup("nvgui_typst_" .. buf, { clear = true })
    session.augroup = augroup

    vim.api.nvim_buf_attach(buf, false, {
      on_lines = function()
        if session.closed then
          return true
        end
        schedule_source(session)
      end,
      on_detach = function()
        if not session.closed then
          cleanup_session(session, true, true)
        end
      end,
    })

    vim.api.nvim_create_autocmd({ "TextChanged", "TextChangedI" }, {
      group = augroup,
      buffer = buf,
      callback = function()
        schedule_source(session)
      end,
    })

    vim.api.nvim_create_autocmd({ "CursorMoved", "CursorMovedI" }, {
      group = augroup,
      buffer = buf,
      callback = function()
        schedule_cursor(session)
      end,
    })

    vim.api.nvim_create_autocmd({ "BufDelete", "BufWipeout" }, {
      group = augroup,
      buffer = buf,
      callback = function()
        cleanup_session(session, true, true)
      end,
    })

    vim.api.nvim_create_autocmd("BufWipeout", {
      group = augroup,
      buffer = cv.buf,
      callback = function()
        cleanup_session(session, false)
      end,
    })
  end
  watch()

  require("nvgui.lifecycle").on(cv.buf, "restart", function()
    if not vim.api.nvim_buf_is_valid(buf) then
      return
    end
    if session.closed then
      if sessions[buf] and sessions[buf] ~= session then
        return
      end
      session.closed = false
      sessions[buf] = session
      watch()
    end
    send_source(session)
  end)

  -- Açılışta kaydedilmemiş içeriği hemen gönder.
  send_source(session)
  return session
end

return M
