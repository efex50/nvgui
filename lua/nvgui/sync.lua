-- nvgui RPC kanal ve pencere/buffer/UI eşitleme katmanı.
-- Yalnızca tek bir GUI kanalına `vim.rpcnotify(chan, "nvgui", kind, payload)` yollar;
-- kanal 0'a asla yayın yapmaz.
local M = {}

local AUGROUP_NAME = "nvgui_sync"

local state = {
  protocol_version = 1,
  chan = nil,
  caps = nil,
  win_buf = {},
  pending_close = {},
  autocmds_ready = false,
  listeners = {},
  hooks = {
    on_win_closed = nil,
    on_buf_wiped = nil,
    on_sync = nil,
    get_surfaces = nil,
  },
}

--- Sonlu bir sayıyı tamsayıya çevirir; geçersizse nil döner.
function M.to_int(v)
  if type(v) ~= "number" or v ~= v or v == math.huge or v == -math.huge then
    return nil
  end
  local n = math.floor(v)
  if n ~= v then
    return nil
  end
  return n
end

local function validate_chan(chan)
  local n = M.to_int(chan)
  if not n or n <= 0 then
    return nil
  end
  return n
end

local function safe_hook(fn, ...)
  if type(fn) ~= "function" then
    return
  end
  local ok, err = pcall(fn, ...)
  if not ok then
    vim.schedule(function()
      vim.notify("nvgui: sync hook error: " .. tostring(err), vim.log.levels.ERROR)
    end)
  end
end

local function emit_event(event, chan)
  local snapshot = {}
  for i = 1, #state.listeners do
    snapshot[i] = state.listeners[i]
  end
  for i = 1, #snapshot do
    local ok, err = pcall(snapshot[i], event, chan)
    if not ok then
      vim.schedule(function()
        vim.notify("nvgui: sync listener error: " .. tostring(err), vim.log.levels.ERROR)
      end)
    end
  end
end

--- Bağlanma/ayrılma ve yabancı UI (TTY takeover) olaylarına abone olur.
function M.subscribe(fn)
  if type(fn) ~= "function" then
    error("nvgui: sync.subscribe fonksiyon bekler", 2)
  end
  state.listeners[#state.listeners + 1] = fn
  local active = true
  return function()
    if not active then
      return
    end
    active = false
    for i = 1, #state.listeners do
      if state.listeners[i] == fn then
        table.remove(state.listeners, i)
        break
      end
    end
  end
end

local function clear_channel()
  local had_chan = state.chan ~= nil
  state.chan = nil
  if package.loaded["nvgui.stats"] then require("nvgui.stats").close() end
  state.caps = nil
  state.win_buf = {}
  state.pending_close = {}
  if had_chan then
    emit_event("detach")
  end
end

local function list_ui_chans()
  local ok, uis = pcall(vim.api.nvim_list_uis)
  if not ok or type(uis) ~= "table" then
    return {}
  end
  local chans = {}
  for i = 1, #uis do
    local c = validate_chan(uis[i] and uis[i].chan)
    if c then
      chans[#chans + 1] = c
    end
  end
  table.sort(chans)
  return chans
end

local function collect_surfaces()
  local getter = state.hooks.get_surfaces
  if type(getter) ~= "function" then
    return {}
  end
  local ok, surfaces = pcall(getter)
  if not ok or type(surfaces) ~= "table" then
    return {}
  end
  return surfaces
end

local function attach_response()
  return {
    protocol_version = state.protocol_version,
    uis = list_ui_chans(),
    surfaces = collect_surfaces(),
    config = state.hooks.get_config and state.hooks.get_config() or nil,
  }
end

function M.set_protocol_version(version)
  local n = validate_chan(version)
  if n then
    state.protocol_version = n
  end
end

function M.set_hooks(hooks)
  if type(hooks) ~= "table" then
    return
  end
  if hooks.on_win_closed ~= nil then
    state.hooks.on_win_closed = hooks.on_win_closed
  end
  if hooks.on_buf_wiped ~= nil then
    state.hooks.on_buf_wiped = hooks.on_buf_wiped
  end
  if hooks.on_sync ~= nil then
    state.hooks.on_sync = hooks.on_sync
  end
  if hooks.get_config ~= nil then
    state.hooks.get_config = hooks.get_config
  end
  if hooks.get_surfaces ~= nil then
    state.hooks.get_surfaces = hooks.get_surfaces
  end
  if hooks.shown_buf ~= nil then
    state.hooks.shown_buf = hooks.shown_buf
  end
end

function M.get_chan()
  return state.chan
end

function M.get_caps()
  return state.caps
end

function M.is_attached()
  return state.chan ~= nil
end

--- Pencerede çizilen buffer; Markdown önizlemesinde kaynak buffer değil canvas'ınki.
function M.shown_buf(win)
  local buf = vim.api.nvim_win_get_buf(win)
  return state.hooks.shown_buf and state.hooks.shown_buf(win, buf) or buf
end

function M.win_buf(win)
  return state.win_buf[win]
end

--- Bağlı tek GUI kanalına bildirim yollar. Kanal bağlı değilse veya geçersizse false döner.
function M.notify(kind, payload)
  local chan = validate_chan(state.chan)
  if not chan then
    return false
  end
  local body = (type(payload) == "table" and next(payload) ~= nil) and payload or vim.empty_dict()
  local ok, err = pcall(vim.rpcnotify, chan, "nvgui", kind, body)
  if not ok then
    if tostring(err):find("Invalid channel", 1, true) then
      clear_channel()
    end
    return false, err
  end
  return true
end

--- Tüm pencereleri `nvim_list_wins` ile tarar ve yalnızca değişen win->buf / kapanışları bildirir.
function M.sync_wins()
  if not state.chan then
    return
  end

  local ok, wins = pcall(vim.api.nvim_list_wins)
  if not ok or type(wins) ~= "table" then
    return
  end

  local valid_wins = {}
  for i = 1, #wins do
    local win = validate_chan(wins[i])
    if win and not state.pending_close[win] then
      valid_wins[#valid_wins + 1] = win
    end
  end
  table.sort(valid_wins)

  local seen = {}
  for i = 1, #valid_wins do
    local win = valid_wins[i]
    if vim.api.nvim_win_is_valid(win) then
      local buf_ok, raw_buf = pcall(vim.api.nvim_win_get_buf, win)
      local buf = buf_ok and validate_chan(raw_buf) or nil
      if buf then
        seen[win] = true
        -- Pencere başka bir buffer'ın surface'ini gösterebilir (Markdown önizlemesi).
        if state.hooks.shown_buf then
          buf = state.hooks.shown_buf(win, buf)
        end
        if state.win_buf[win] ~= buf then
          state.win_buf[win] = buf
          M.notify("win_buf", { win = win, buf = buf })
        end
      end
    end
  end

  local closed = {}
  for win in pairs(state.win_buf) do
    if not seen[win] then
      closed[#closed + 1] = win
    end
  end
  table.sort(closed)

  for i = 1, #closed do
    local win = closed[i]
    state.win_buf[win] = nil
    M.notify("win_closed", { win = win })
    safe_hook(state.hooks.on_win_closed, win)
  end
  safe_hook(state.hooks.on_sync)
end

function M.buf_wiped(buf)
  M.notify("buf_wiped", { buf = buf })
  safe_hook(state.hooks.on_buf_wiped, buf)
end

function M.setup_autocmds()
  if state.autocmds_ready then
    return
  end
  state.autocmds_ready = true

  local group = vim.api.nvim_create_augroup(AUGROUP_NAME, { clear = true })

  vim.api.nvim_create_autocmd({
    "BufWinEnter",
    "BufWinLeave",
    "WinNew",
    "WinEnter",
    "TabEnter",
    "TabNewEntered",
    "BufEnter",
    "BufHidden",
    "BufUnload",
  }, {
    group = group,
    callback = function()
      M.sync_wins()
    end,
  })

  vim.api.nvim_create_autocmd("WinClosed", {
    group = group,
    callback = function(ev)
      local closed_win = validate_chan(tonumber(ev.match))
      if not closed_win then
        return
      end
      -- WinClosed sırasında pencere hâlâ nvim_list_wins() içinde olabilir;
      -- bu nedenle hemen geri eklenmemesi için pending_close işaretlenir.
      state.pending_close[closed_win] = true
      if state.win_buf[closed_win] ~= nil then
        state.win_buf[closed_win] = nil
        M.notify("win_closed", { win = closed_win })
      end
      safe_hook(state.hooks.on_win_closed, closed_win)

      vim.schedule(function()
        state.pending_close[closed_win] = nil
        M.sync_wins()
      end)
    end,
  })

  vim.api.nvim_create_autocmd("BufWipeout", {
    group = group,
    callback = function(ev)
      local buf = validate_chan(ev.buf)
      if not buf then
        return
      end
      vim.schedule(function()
        if not vim.api.nvim_buf_is_valid(buf) then
          M.buf_wiped(buf)
          M.sync_wins()
        end
      end)
    end,
  })

  vim.api.nvim_create_autocmd("UIEnter", {
    group = group,
    callback = function()
      local chan = validate_chan(vim.v.event and vim.v.event.chan)
      if not chan or chan == state.chan then
        return
      end
      M.notify("ui_enter", { chan = chan })
      emit_event("ui_enter", chan)
    end,
  })

  vim.api.nvim_create_autocmd("UILeave", {
    group = group,
    callback = function()
      local chan = validate_chan(vim.v.event and vim.v.event.chan)
      if not chan or chan == state.chan then
        return
      end
      M.notify("ui_leave", { chan = chan })
      emit_event("ui_leave", chan)
    end,
  })
end

--- GUI bağlandığında çağrılır. Aynı kanalla ikinci çağrı idempotent'tir.
--- Farklı bir kanal bağlanırsa tek GUI kuralı gereği eskisinin yerini alır.
function M._attach(chan, caps)
  local valid = validate_chan(chan)
  if not valid then
    error("nvgui: geçersiz kanal kimliği: " .. tostring(chan), 2)
  end

  -- Kalıcı oturumun sahibi kendi nvim'ini bırakmaz; ikinci GUI düz UI olarak bağlanır.
  if state.chan and state.chan ~= valid then
    local ok, info = pcall(vim.api.nvim_get_chan_info, state.chan)
    if ok and next(info) ~= nil then
      if state.caps and state.caps.owner then
        error("nvgui: bu Neovim kalıcı bir oturuma ait; `nvgui --session` ile bağlanın", 2)
      end
      M.notify("replaced")
    end
  end

  M.setup_autocmds()

  if state.chan == valid then
    if caps ~= nil then
      state.caps = caps
    end
    M.sync_wins()
    emit_event("attach", valid)
    return attach_response()
  end

  state.chan = valid
  state.caps = caps
  state.win_buf = {}
  state.pending_close = {}

  M.sync_wins()
  emit_event("attach", valid)
  return attach_response()
end

--- GUI ayrıldığında çağrılır. Kanal verilirse yalnızca eşleşen kanalı ayırır.
function M._detach(chan)
  if chan == nil then
    if state.chan == nil then
      return false
    end
    clear_channel()
    return true
  end

  local valid = validate_chan(chan)
  if not valid or state.chan ~= valid then
    return false
  end
  clear_channel()
  return true
end

return M
