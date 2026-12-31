-- nvgui uygulama kiti: tek nvim terminal buffer'ında iç pencereler ve gömülü yüzeyler.
local input = require("nvgui.app.input")
local screen = require("nvgui.app.screen")
local window = require("nvgui.app.window")

local M = {}

local VALID_PLACEMENTS = {
  current = true,
  split = true,
  vsplit = true,
  tab = true,
}

local VALID_EVENTS = {
  key = true,
  paste = true,
  mouse = true,
  resize = true,
  mode = true,
  close = true,
}

local WIN_OPTS = {
  number = false,
  relativenumber = false,
  signcolumn = "no",
  foldcolumn = "0",
  cursorline = false,
  list = false,
  wrap = false,
  spell = false,
}

local function load_sync()
  local ok, mod = pcall(require, "nvgui.sync")
  return ok and mod or nil
end

local function sanitize_title(raw)
  local s = tostring(raw or "app"):gsub("[%c/\\]", "_")
  return s ~= "" and s or "app"
end

local function open_placement(buf, placement)
  if placement == "vsplit" then
    vim.cmd("vsplit")
  elseif placement == "split" then
    vim.cmd("split")
  elseif placement == "tab" then
    vim.cmd("tab split")
  end
  local win = vim.api.nvim_get_current_win()
  vim.api.nvim_win_set_buf(win, buf)
  return win
end

local function create_app_buf(title)
  local buf = vim.api.nvim_create_buf(true, true)
  vim.bo[buf].bufhidden = "hide"
  vim.bo[buf].swapfile = false
  vim.bo[buf].modeline = false
  vim.bo[buf].undofile = false
  vim.bo[buf].buflisted = true
  pcall(vim.api.nvim_buf_set_name, buf, string.format("nvgui-app://%d/%s", buf, sanitize_title(title)))
  return buf
end

local function apply_win_opts(saved_wo, win)
  if not vim.api.nvim_win_is_valid(win) then
    return
  end
  if not saved_wo[win] then
    local saved = {}
    for opt in pairs(WIN_OPTS) do
      local ok, val = pcall(function()
        return vim.wo[win][opt]
      end)
      if ok then
        saved[opt] = val
      end
    end
    saved_wo[win] = saved
  end
  for opt, val in pairs(WIN_OPTS) do
    pcall(function()
      vim.wo[win][0][opt] = val
    end)
  end
end

local function restore_win_opts(saved_wo, win)
  local saved = saved_wo[win]
  if not saved then
    return
  end
  saved_wo[win] = nil
  if not vim.api.nvim_win_is_valid(win) then
    return
  end
  for opt, val in pairs(saved) do
    pcall(function()
      vim.wo[win][0][opt] = val
    end)
  end
end

local function restore_all_win_opts(saved_wo)
  local wins = {}
  for win in pairs(saved_wo) do
    wins[#wins + 1] = win
  end
  for i = 1, #wins do
    restore_win_opts(saved_wo, wins[i])
  end
end

local function bind_win_opts_autocmds(augroup, buf, saved_wo, is_closed, on_change)
  vim.api.nvim_create_autocmd({ "BufWinEnter", "BufEnter" }, {
    group = augroup,
    callback = function()
      if is_closed() then
        return
      end
      local wins = vim.api.nvim_list_wins()
      for i = 1, #wins do
        local w = wins[i]
        if vim.api.nvim_win_is_valid(w) then
          if vim.api.nvim_win_get_buf(w) == buf then
            apply_win_opts(saved_wo, w)
          elseif saved_wo[w] then
            restore_win_opts(saved_wo, w)
          end
        end
      end
      if on_change then
        on_change()
      end
    end,
  })

  vim.api.nvim_create_autocmd("WinClosed", {
    group = augroup,
    callback = function(ev)
      local closed_win = tonumber(ev.match)
      if closed_win then
        saved_wo[closed_win] = nil
      end
    end,
  })
end

local function copy_list(list)
  local out = {}
  for i = 1, #list do
    out[i] = list[i]
  end
  return out
end

local App = {}
App.__index = App

function App:_report_error(err)
  local msg = tostring(err)
  if type(self._on_error) == "function" then
    pcall(self._on_error, msg)
  else
    vim.notify("nvgui app: " .. msg, vim.log.levels.ERROR)
  end
end

function App:_next_order()
  self._order_seq = self._order_seq + 1
  return self._order_seq
end

function App:_alloc_embed_id()
  for id = 1, 111 do
    if not self._used_ids[id] then
      self._used_ids[id] = true
      return id
    end
  end
  return nil
end

function App:_free_embed_id(id)
  if id then
    self._used_ids[id] = nil
  end
end

function App:_register_surface(surf)
  self._surfaces[surf] = true
end

function App:_unregister_surface(surf)
  self._surfaces[surf] = nil
  if surf.id then
    self:_free_embed_id(surf.id)
  end
end

function App:_gui_active()
  local sync = self._sync
  return sync ~= nil and sync.is_attached() and not self._tty_yielded
end

function App:_apply_win_opts(win)
  apply_win_opts(self._saved_wo, win)
end

function App:_restore_win_opts(win)
  restore_win_opts(self._saved_wo, win)
end

function App:_restore_all_win_opts()
  restore_all_win_opts(self._saved_wo)
end

function App:_find_host_win()
  local cur = vim.api.nvim_get_current_win()
  if vim.api.nvim_win_is_valid(cur) and vim.api.nvim_win_get_buf(cur) == self.buf then
    return cur
  end
  if self.win and vim.api.nvim_win_is_valid(self.win) and vim.api.nvim_win_get_buf(self.win) == self.buf then
    return self.win
  end
  local wins = vim.api.nvim_list_wins()
  for i = 1, #wins do
    local w = wins[i]
    if vim.api.nvim_win_is_valid(w) and vim.api.nvim_win_get_buf(w) == self.buf then
      return w
    end
  end
  return nil
end

function App:_check_resize()
  if self._closed then
    return
  end
  local win = self:_find_host_win()
  if not win then
    return
  end
  self.win = win
  local rows = math.max(1, vim.api.nvim_win_get_height(win))
  local cols = math.max(1, vim.api.nvim_win_get_width(win))
  if rows ~= self._rows or cols ~= self._cols then
    self._rows = rows
    self._cols = cols
    self._root:_apply_resize(rows, cols)
    self._screen:set_size(rows, cols)
    self:_emit("resize", { rows = rows, cols = cols })
    self:commit()
  end
end

function App:_emit(event, payload)
  local list = self._listeners[event]
  if not list or #list == 0 then
    return
  end
  local snapshot = copy_list(list)
  for i = 1, #snapshot do
    local ok, err = pcall(snapshot[i], payload)
    if not ok then
      self:_report_error(err)
    end
  end
end

function App:_handle_input_event(event, payload)
  if self._closed then
    return
  end
  if event == "key" then
    local norm = input.normalize_key(payload.key) or payload.key
    local entry = self._binds[norm]
    if entry then
      local ok, err = pcall(entry.fn, { key = norm, text = payload.text })
      if not ok then
        self:_report_error(err)
      end
      return
    end
    self:_emit("key", { key = norm, text = payload.text })
  elseif event == "paste" then
    self:_emit("paste", { text = payload.text })
  elseif event == "mouse" then
    local hit_win = self._screen:hit_test(payload.row, payload.col) or self._root
    local local_row = payload.row - (hit_win._abs_inner_row or 0)
    local local_col = payload.col - (hit_win._abs_inner_col or 0)
    self:_emit("mouse", {
      kind = payload.kind,
      button = payload.button,
      row = payload.row,
      col = payload.col,
      win = hit_win,
      local_row = local_row,
      local_col = local_col,
      dy = payload.dy,
    })
  end
end

function App:_enqueue_input(data)
  if self._closed or type(data) ~= "string" or data == "" then
    return
  end
  -- on_input textlock altında koşar: yalnız tampona ekle, işi vim.schedule ile yap.
  local q = self._input_queue
  q[#q + 1] = data
  if self._input_scheduled then
    return
  end
  self._input_scheduled = true
  vim.schedule(function()
    self._input_scheduled = false
    if self._closed then
      self._input_queue = {}
      return
    end
    local chunks = self._input_queue
    self._input_queue = {}
    for i = 1, #chunks do
      self._decoder:feed(chunks[i])
    end
  end)
end

function App:_sync_embeds()
  local sync = self._sync
  if not sync then
    return
  end
  local active = self:_gui_active()
  local desired = {}

  if active then
    for surf in pairs(self._surfaces) do
      if not surf._removed and not surf.hidden and surf.id and surf.rows >= 1 and surf.cols >= 1 then
        local src = surf:_source_buf()
        if src then
          desired[surf.id] = {
            app = self.buf,
            id = surf.id,
            source = src,
            rows = surf.rows,
            cols = surf.cols,
          }
        end
      end
    end
  end

  local removed = {}
  for id in pairs(self._sent_embeds) do
    if not desired[id] then
      removed[#removed + 1] = id
    end
  end
  table.sort(removed)
  for i = 1, #removed do
    local id = removed[i]
    self._sent_embeds[id] = nil
    if sync.is_attached() then
      sync.notify("embed_remove", { app = self.buf, id = id })
    end
  end

  if not active then
    return
  end

  local added = {}
  for id in pairs(desired) do
    added[#added + 1] = id
  end
  table.sort(added)
  for i = 1, #added do
    local id = added[i]
    local d = desired[id]
    local prev = self._sent_embeds[id]
    if not prev or prev.source ~= d.source or prev.rows ~= d.rows or prev.cols ~= d.cols then
      if sync.notify("embed", d) then
        self._sent_embeds[id] = d
      end
    end
  end
end

function App:_has_foreign_ui()
  local sync = self._sync
  local gui_chan = sync and sync.get_chan() or nil
  local ok, uis = pcall(vim.api.nvim_list_uis)
  if not ok or type(uis) ~= "table" then
    return false
  end
  for i = 1, #uis do
    local chan = uis[i] and uis[i].chan
    if type(chan) == "number" and chan ~= gui_chan then
      return true
    end
  end
  return false
end

function App:_on_sync_event(event, chan)
  if self._closed then
    return
  end
  if event == "attach" then
    local chan_changed = self._last_chan ~= chan
    self._last_chan = chan
    self._tty_yielded = self:_has_foreign_ui()
    self._sent_embeds = {}
    for surf in pairs(self._surfaces) do
      surf:_on_gui_state("attach", chan_changed)
    end
    self._screen:invalidate_frame()
    self:invalidate()
  elseif event == "detach" then
    self._last_chan = nil
    self._tty_yielded = false
    self._sent_embeds = {}
    for surf in pairs(self._surfaces) do
      surf:_on_gui_state("detach", true)
    end
    self._screen:invalidate_frame()
    self:invalidate()
  elseif event == "ui_enter" then
    self._tty_yielded = true
    self._screen:invalidate_frame()
    self:invalidate()
  elseif event == "ui_leave" then
    if not self:_has_foreign_ui() then
      self._tty_yielded = false
      self._sent_embeds = {}
      for surf in pairs(self._surfaces) do
        surf:_on_gui_state("ui_leave", false)
      end
      self._screen:invalidate_frame()
      self:invalidate()
    end
  end
end

function App:size()
  return self._rows, self._cols
end

function App:root()
  return self._root
end

function App:window(opts)
  return self._root:window(opts)
end

function App:surface(opts)
  return self._root:surface(opts)
end

function App:bind(lhs, fn)
  if type(lhs) ~= "string" or lhs == "" then
    error("nvgui.app: bind() için boş olmayan tuş dizisi gerekir", 2)
  end
  if type(fn) ~= "function" then
    error("nvgui.app: bind() için fonksiyon gerekir", 2)
  end
  local norm = input.normalize_key(lhs) or lhs
  local entry = { fn = fn }
  self._binds[norm] = entry
  local active = true
  return function()
    if not active then
      return
    end
    active = false
    if self._binds[norm] == entry then
      self._binds[norm] = nil
    end
  end
end

function App:on(event, fn)
  if not VALID_EVENTS[event] then
    error("nvgui.app: geçersiz olay: " .. tostring(event), 2)
  end
  if type(fn) ~= "function" then
    error("nvgui.app: on() için fonksiyon gerekir", 2)
  end
  local list = self._listeners[event]
  if not list then
    list = {}
    self._listeners[event] = list
  end
  list[#list + 1] = fn
  local active = true
  return function()
    if not active then
      return
    end
    active = false
    for i = 1, #list do
      if list[i] == fn then
        table.remove(list, i)
        break
      end
    end
  end
end

function App:focus(win)
  if win ~= nil and (type(win) ~= "table" or win._closed or win._app ~= self) then
    return self
  end
  if self._focused ~= win then
    self._focused = win
    self:invalidate()
  end
  return self
end

function App:focused()
  return self._focused
end

function App:render(fn)
  if fn ~= nil and type(fn) ~= "function" then
    error("nvgui.app: render() fonksiyon bekler", 2)
  end
  self._render_fn = fn
  self:invalidate()
  return self
end

function App:invalidate()
  if self._closed or self._in_commit or self._render_scheduled then
    return
  end
  self._render_scheduled = true
  vim.schedule(function()
    self._render_scheduled = false
    if not self._closed then
      self:commit()
    end
  end)
end

function App:commit()
  if self._closed or self._in_commit or not vim.api.nvim_buf_is_valid(self.buf) then
    return
  end
  self._in_commit = true

  if type(self._render_fn) == "function" then
    local ok, err = pcall(self._render_fn, self)
    if not ok then
      self:_report_error(err)
    end
  end

  -- embed bildirimleri yer tutucu işaretler terminale yazılmadan ÖNCE gönderilir.
  local ok, payload = pcall(function()
    self:_sync_embeds()
    return self._screen:render(self._root, self._focused, self:_gui_active())
  end)
  self._in_commit = false
  if not ok then
    self._screen:invalidate_frame()
    self:_report_error(payload)
  elseif payload and self._chan then
    pcall(vim.api.nvim_chan_send, self._chan, payload)
  end
end

function App:enter()
  if self._closed or not vim.api.nvim_buf_is_valid(self.buf) then
    return self
  end
  local win = self:_find_host_win()
  if win and vim.api.nvim_get_current_win() ~= win then
    pcall(vim.api.nvim_set_current_win, win)
  end
  pcall(vim.cmd, "startinsert")
  return self
end

function App:leave()
  if self._closed then
    return self
  end
  local ok, mode = pcall(vim.api.nvim_get_mode)
  if ok and mode and mode.mode == "t" then
    pcall(vim.cmd, "stopinsert")
  end
  return self
end

function App:_cleanup(wiping)
  if self._closed then
    return
  end
  self._closed = true

  self:_emit("close", {})

  if self._decoder then
    self._decoder:close()
  end
  if self._unsub_sync then
    self._unsub_sync()
    self._unsub_sync = nil
  end
  if self._augroup then
    pcall(vim.api.nvim_del_augroup_by_id, self._augroup)
    self._augroup = nil
  end

  local surfaces = {}
  for surf in pairs(self._surfaces) do
    surfaces[#surfaces + 1] = surf
  end
  for i = 1, #surfaces do
    surfaces[i]:remove()
  end
  self._surfaces = {}

  local sync = self._sync
  if sync and sync.is_attached() then
    local ids = {}
    for id in pairs(self._sent_embeds) do
      ids[#ids + 1] = id
    end
    table.sort(ids)
    for i = 1, #ids do
      sync.notify("embed_remove", { app = self.buf, id = ids[i] })
    end
  end
  self._sent_embeds = {}

  if not wiping and self._chan then
    local teardown = self._screen:teardown_seq()
    if teardown then
      pcall(vim.api.nvim_chan_send, self._chan, teardown)
    end
  end

  self:_restore_all_win_opts()

  -- Uygulamanın açtığı bölme ya da sekme de kapanır; son pencere kalır.
  local win = self._own_win
  if win and vim.api.nvim_win_is_valid(win) and vim.api.nvim_win_get_buf(win) == self.buf then
    pcall(vim.api.nvim_win_close, win, true)
  end

  if not wiping and vim.api.nvim_buf_is_valid(self.buf) then
    pcall(vim.api.nvim_buf_delete, self.buf, { force = true })
  end

  self._binds = {}
  self._listeners = {}
  self._render_fn = nil
  self._input_queue = {}
end

function App:close()
  self:_cleanup(false)
end

function App:closed()
  return self._closed
end

function M.new(opts)
  opts = opts or {}
  if type(opts) ~= "table" then
    error("nvgui.app: new() tablo argümanı bekler", 2)
  end
  local placement = opts.placement or "current"
  if not VALID_PLACEMENTS[placement] then
    error("nvgui.app: geçersiz placement: " .. tostring(placement), 2)
  end
  if opts.on_error ~= nil and type(opts.on_error) ~= "function" then
    error("nvgui.app: on_error fonksiyon olmalı", 2)
  end

  local buf = create_app_buf(opts.title)

  local win = open_placement(buf, placement)
  local rows = math.max(1, vim.api.nvim_win_get_height(win))
  local cols = math.max(1, vim.api.nvim_win_get_width(win))

  local sync = load_sync()
  local app = setmetatable({
    buf = buf,
    win = win,
    _own_win = placement ~= "current" and win or nil,
    _rows = rows,
    _cols = cols,
    _order_seq = 0,
    _used_ids = {},
    _surfaces = {},
    _sent_embeds = {},
    _binds = {},
    _listeners = {},
    _saved_wo = {},
    _focused = nil,
    _render_fn = nil,
    _render_scheduled = false,
    _in_commit = false,
    _input_queue = {},
    _input_scheduled = false,
    _mode = "normal",
    _closed = false,
    _on_error = opts.on_error,
    _sync = sync,
    _last_chan = sync and sync.get_chan() or nil,
    _tty_yielded = false,
    _screen = screen.new(rows, cols, opts.mouse ~= false),
  }, App)

  app._root = window.new(app, nil, { row = 0, col = 0, rows = rows, cols = cols })
  app._decoder = input.new({
    emit = function(event, payload)
      app:_handle_input_event(event, payload)
    end,
  })
  app._tty_yielded = app:_has_foreign_ui()

  app:_apply_win_opts(win)

  app._chan = vim.api.nvim_open_term(buf, {
    on_input = function(_, _, _, data)
      app:_enqueue_input(data)
    end,
  })
  vim.bo[buf].scrollback = 1
  vim.bo[buf].buflisted = true

  local augroup = vim.api.nvim_create_augroup("nvgui_app_" .. buf, { clear = true })
  app._augroup = augroup

  bind_win_opts_autocmds(augroup, buf, app._saved_wo, function()
    return app._closed
  end, function()
    app:_check_resize()
  end)

  vim.api.nvim_create_autocmd({ "WinResized", "VimResized" }, {
    group = augroup,
    callback = function()
      app:_check_resize()
    end,
  })

  vim.api.nvim_create_autocmd("TermEnter", {
    group = augroup,
    buffer = buf,
    callback = function()
      if not app._closed and app._mode ~= "app" then
        app._mode = "app"
        app:_emit("mode", { mode = "app" })
      end
    end,
  })

  vim.api.nvim_create_autocmd("TermLeave", {
    group = augroup,
    buffer = buf,
    callback = function()
      if not app._closed and app._mode ~= "normal" then
        app._mode = "normal"
        app:_emit("mode", { mode = "normal" })
      end
    end,
  })

  vim.api.nvim_create_autocmd("BufWipeout", {
    group = augroup,
    buffer = buf,
    callback = function()
      app:_cleanup(true)
    end,
  })

  vim.api.nvim_buf_attach(buf, false, {
    on_detach = function()
      vim.schedule(function()
        if not app._closed and not vim.api.nvim_buf_is_valid(buf) then
          app:_cleanup(true)
        end
      end)
    end,
  })

  if sync and type(sync.subscribe) == "function" then
    app._unsub_sync = sync.subscribe(function(event, chan)
      app:_on_sync_event(event, chan)
    end)
  end

  app:commit()

  if opts.enter ~= false then
    app:enter()
  end

  return app
end

--- Harici bir programı kabuksuz olarak :terminal buffer'ında çalıştırır.
function M.run(cmd, opts)
  if type(cmd) ~= "table" or not vim.islist(cmd) or #cmd == 0 then
    return nil, "komut boş olmayan bir liste olmalı"
  end
  for i = 1, #cmd do
    if type(cmd[i]) ~= "string" then
      return nil, "komut elemanları metin olmalı"
    end
  end
  local exe = cmd[1]
  if exe == "" then
    return nil, "komut adı boş olamaz"
  end
  if opts ~= nil and type(opts) ~= "table" then
    return nil, "seçenekler tablo olmalı"
  end
  opts = opts or {}
  local placement = opts.placement or "tab"
  if not VALID_PLACEMENTS[placement] then
    return nil, "geçersiz placement: " .. tostring(placement)
  end
  if opts.on_exit ~= nil and type(opts.on_exit) ~= "function" then
    return nil, "on_exit fonksiyon olmalı"
  end
  if opts.cwd ~= nil and type(opts.cwd) ~= "string" then
    return nil, "cwd metin olmalı"
  end

  local exe_ok = vim.fn.executable(exe) == 1
  if not exe_ok and opts.cwd and opts.cwd ~= "" and exe:sub(1, 1) ~= "/" and exe:find("/", 1, true) then
    exe_ok = vim.fn.executable(opts.cwd .. "/" .. exe) == 1
  end
  if not exe_ok then
    return nil, "program çalıştırılabilir değil: " .. exe
  end

  local env = {}
  if type(opts.env) == "table" then
    for k, v in pairs(opts.env) do
      env[k] = v
    end
  end
  env.COLORTERM = "truecolor"

  local title = sanitize_title(opts.title or exe)
  local buf = create_app_buf(title)
  local win = open_placement(buf, placement)
  local own_win = placement ~= "current" and win or nil
  local saved_wo = {}
  apply_win_opts(saved_wo, win)

  local closed = false
  local exited = false
  local job = nil
  local augroup = nil

  local function close_handle(wiping)
    if closed then
      return
    end
    closed = true
    if augroup then
      pcall(vim.api.nvim_del_augroup_by_id, augroup)
      augroup = nil
    end
    if job and job > 0 and not exited then
      pcall(vim.fn.jobstop, job)
    end
    restore_all_win_opts(saved_wo)
    if own_win and vim.api.nvim_win_is_valid(own_win) and vim.api.nvim_win_get_buf(own_win) == buf then
      pcall(vim.api.nvim_win_close, own_win, true)
    end
    if not wiping and vim.api.nvim_buf_is_valid(buf) then
      pcall(vim.api.nvim_buf_delete, buf, { force = true })
    end
  end

  local ok_job, started = pcall(vim.fn.jobstart, copy_list(cmd), {
    term = true,
    cwd = opts.cwd,
    env = env,
    on_exit = function(_, code)
      exited = true
      if code == 0 then
        close_handle(false)
      else
        vim.notify(string.format("nvgui.app: %s çıkış kodu %d", title, code), vim.log.levels.ERROR)
      end
      if opts.on_exit then
        pcall(opts.on_exit, code)
      end
    end,
  })
  if not ok_job or type(started) ~= "number" or started <= 0 then
    close_handle(false)
    return nil, "program başlatılamadı: " .. tostring(started)
  end
  job = started

  if vim.api.nvim_buf_is_valid(buf) then
    vim.bo[buf].buflisted = true
    if opts.title then
      local old_name = vim.api.nvim_buf_get_name(buf)
      local new_name = string.format("nvgui-app://%d/%s", buf, title)
      if old_name ~= new_name and pcall(vim.api.nvim_buf_set_name, buf, new_name) and old_name ~= "" then
        -- Neovim yeniden adlandırmada eski term:// adını boş bir alt-buffer'a taşır; sızıntıyı sil.
        for _, b in ipairs(vim.api.nvim_list_bufs()) do
          if b ~= buf and vim.api.nvim_buf_is_valid(b)
            and vim.api.nvim_buf_get_name(b) == old_name
            and vim.bo[b].buftype == ""
            and not vim.bo[b].buflisted then
            pcall(vim.api.nvim_buf_delete, b, { force = true })
          end
        end
      end
    end
  end

  augroup = vim.api.nvim_create_augroup("nvgui_run_" .. buf, { clear = true })
  bind_win_opts_autocmds(augroup, buf, saved_wo, function()
    return closed
  end)
  vim.api.nvim_create_autocmd("BufWipeout", {
    group = augroup,
    buffer = buf,
    callback = function()
      close_handle(true)
    end,
  })

  if opts.enter ~= false and vim.api.nvim_buf_is_valid(buf) and not closed then
    pcall(vim.cmd, "startinsert")
  end

  return {
    buf = buf,
    job = job,
    close = function()
      close_handle(false)
    end,
    closed = function()
      return closed
    end,
  }
end

return M
