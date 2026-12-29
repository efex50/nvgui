-- Markdown önizlemesi (`:Nvgui markdown`): aynı pencerede önizleme ve düz metin.
--
-- Pencerede her zaman dosyanın kendi buffer'ı durur; "önizleme" yalnızca GUI'ye o
-- pencere için canvas surface'inin bildirilmesidir (`sync` takma adı). Böylece
-- `:w`, `:q`, `:bd`, `gf`, `:ls` ve jumplist dosyanın kendisiyle çalışır.
local canvas = require("nvgui.canvas")
local sync = require("nvgui.sync")

local M = {}

local NS = vim.api.nvim_create_namespace("nvgui_markdown")
local uv = vim.uv or vim.loop
local STEP = 40
local FAR = 1e9
local DOUBLE_CLICK_MS = 400
local MAX_SESSIONS = 4

local config = {
  auto = true,
  cmd = "nvgui-typst",
  debounce_ms = 100,
  max_bytes = 1024 * 1024,
  follow_cursor = true,
}

local sessions = {} -- kaynak buf -> oturum
local views = {} -- win -> { buf, mode, line, clicked, ... }
local failed = {} -- önizlemesi çöken buffer'lar; kendiliğinden yeniden denenmez
local keys_on = {} -- buf -> { kind, saved = { lhs -> eşleme | false }, fns = { lhs -> fn } }
local wheel = nil
local sequence = 0

local function notify(msg, level)
  vim.notify("nvgui markdown: " .. msg, level or vim.log.levels.ERROR)
end

local function valid_win(win)
  return type(win) == "number" and vim.api.nvim_win_is_valid(win)
end

local function valid_buf(buf)
  return type(buf) == "number" and vim.api.nvim_buf_is_valid(buf)
end

local function is_markdown(buf)
  if not valid_buf(buf) or vim.bo[buf].buftype ~= "" then
    return false
  end
  local ft = vim.bo[buf].filetype
  if ft == "gitcommit" then
    return false
  end
  local name = vim.api.nvim_buf_get_name(buf):lower()
  return ft == "markdown" or name:match("%.md$") ~= nil or name:match("%.markdown$") ~= nil
end

--- Kendiliğinden önizleme açılabilecek pencere/buffer mı?
local function eligible(win, buf)
  if not is_markdown(buf) or vim.api.nvim_buf_get_name(buf) == "" then
    return false
  end
  if vim.api.nvim_win_get_config(win).relative ~= "" or vim.wo[win].diff then
    return false
  end
  local size = vim.api.nvim_buf_get_offset(buf, vim.api.nvim_buf_line_count(buf))
  return size <= config.max_bytes
end

local function executable()
  local cmd = config.cmd
  if vim.fn.executable(cmd) == 1 then
    return cmd
  end
  -- Kurulu düzen: <önek>/share/nvgui/lua/nvgui -> <önek>/bin
  local source = debug.getinfo(1, "S").source:sub(2)
  local prefix = vim.fn.fnamemodify(source, ":p:h"):match("^(.*)/share/nvgui/lua/nvgui$")
  if prefix and not cmd:find("/", 1, true) and vim.fn.executable(prefix .. "/bin/" .. cmd) == 1 then
    return prefix .. "/bin/" .. cmd
  end
  return nil
end

--- Eşlemeyi GUI'ye yayımlar. GUI eşlemeyi bir sonraki `flush` ile uygular; ekranda
--- hiçbir hücre değişmediyse Neovim `flush` yollamaz, bu yüzden yeniden çizim istenir.
local function publish()
  sync.sync_wins()
  if sync.is_attached() then
    pcall(vim.cmd, "redraw!")
  end
end

local function cursor_line(win)
  return vim.api.nvim_win_get_cursor(win)[1]
end

local function view_of(win)
  local v = views[win]
  if v and valid_win(win) and vim.api.nvim_win_get_buf(win) == v.buf then
    return v
  end
  return nil
end

local function is_preview(win)
  local v = view_of(win)
  return sync.is_attached() and v ~= nil and v.mode == "preview" and sessions[v.buf] ~= nil
end

local function preview_windows(buf)
  local out = {}
  for _, win in ipairs(vim.api.nvim_list_wins()) do
    if is_preview(win) and views[win].buf == buf then
      out[#out + 1] = win
    end
  end
  return out
end

local function send(session, message)
  if session.closed or not valid_buf(session.canvas.buf) then
    return false
  end
  return session.canvas:send(vim.mpack.encode(message))
end

local function send_source(session)
  if session.closed or not vim.api.nvim_buf_is_loaded(session.buf) then
    return false
  end
  session.dirty = false
  local lines = vim.api.nvim_buf_get_lines(session.buf, 0, -1, false)
  return send(session, { type = "source", path = session.path, text = table.concat(lines, "\n") })
end

local function send_cursor(session, win)
  if session.closed or not config.follow_cursor or not valid_win(win) then
    return false
  end
  if vim.api.nvim_win_get_buf(win) ~= session.buf then
    return false
  end
  local pos = vim.api.nvim_win_get_cursor(win)
  local byte = vim.api.nvim_buf_get_offset(session.buf, pos[1] - 1) + pos[2]
  return send(session, { type = "cursor", path = session.path, byte = math.max(0, byte) })
end

local function debounce(session, key, fn)
  if session.closed then
    return
  end
  local timer = session[key]
  if not timer then
    timer = uv.new_timer()
    session[key] = timer
  end
  timer:stop()
  timer:start(
    config.debounce_ms,
    0,
    vim.schedule_wrap(function()
      if not session.closed then
        fn()
      end
    end)
  )
end

local function set_winbar(win, text)
  pcall(function()
    vim.wo[win][0].winbar = text
  end)
end

local function update_winbar(win)
  local v = views[win]
  if not v or not valid_win(win) then
    return
  end
  local session = sessions[v.buf]
  local warnings = session and session.warnings or {}
  if is_preview(win) and #warnings > 0 then
    if v.winbar == nil then
      v.winbar = vim.wo[win].winbar
    end
    local first = vim.fn.strcharpart((warnings[1].message:gsub("%c+", " ")), 0, 120)
    local text = string.format("%d uyarı · %d. satır: %s", #warnings, warnings[1].lnum + 1, first)
    set_winbar(win, (text:gsub("%%", "%%%%")))
  elseif v.winbar ~= nil then
    set_winbar(win, v.winbar)
    v.winbar = nil
  end
end

-- Tuşlar ---------------------------------------------------------------------

local function buffer_map(buf, lhs)
  local found
  vim.api.nvim_buf_call(buf, function()
    local m = vim.fn.maparg(lhs, "n", false, true)
    if m.buffer == 1 then
      found = m
    end
  end)
  return found
end

local function global_map(lhs)
  for _, m in ipairs(vim.api.nvim_get_keymap("n")) do
    if m.lhs == lhs then
      return m
    end
  end
  return nil
end

local function restore_keys(buf)
  local state = keys_on[buf]
  if not state then
    return
  end
  keys_on[buf] = nil
  if not valid_buf(buf) then
    return
  end
  for lhs, saved in pairs(state.saved) do
    local cur = buffer_map(buf, lhs)
    if cur and cur.callback == state.fns[lhs] then
      pcall(vim.keymap.del, "n", lhs, { buffer = buf })
      if saved then
        vim.api.nvim_buf_call(buf, function()
          pcall(vim.fn.mapset, "n", false, saved)
        end)
      end
    end
  end
end

--- Kullanıcının `<Esc>` ya da tekerlek eşlemesini olduğu gibi çalıştırır.
local function run_mapping(m, buf, lhs)
  if not m then
    return
  end
  local keys
  if m.callback then
    local result = m.callback()
    if m.expr == 1 and type(result) == "string" then
      keys = m.replace_keycodes == 1 and vim.api.nvim_replace_termcodes(result, true, true, true) or result
    end
  elseif m.rhs and m.rhs ~= "" then
    if m.expr == 1 then
      keys = vim.api.nvim_eval(m.rhs)
    else
      keys = vim.api.nvim_replace_termcodes(m.rhs, true, true, true)
    end
  end
  if not (keys and keys ~= "") then
    return
  end
  if m.noremap ~= 1 and lhs then
    local state = buf and keys_on[buf] or nil
    local cur_local = state and valid_buf(buf) and buffer_map(buf, lhs) or nil
    local own_fn = (cur_local and state.fns and cur_local.callback == state.fns[lhs]) and state.fns[lhs] or nil
    local cur_global = m.buffer ~= 1 and global_map(lhs) or nil
    local drop_global = (cur_global and cur_global.rhs == m.rhs and cur_global.callback == m.callback) and cur_global or nil
    if own_fn then
      pcall(vim.keymap.del, "n", lhs, { buffer = buf })
    end
    if drop_global then
      pcall(vim.keymap.del, "n", lhs)
    end
    if own_fn or drop_global then
      vim.schedule(function()
        if drop_global and not global_map(lhs) then
          pcall(vim.fn.mapset, "n", false, drop_global)
        end
        if own_fn and valid_buf(buf) and not buffer_map(buf, lhs) then
          if keys_on[buf] == state then
            vim.keymap.set("n", lhs, own_fn, { buffer = buf, nowait = true, silent = true, desc = "nvgui markdown" })
          elseif state.saved[lhs] then
            vim.api.nvim_buf_call(buf, function()
              pcall(vim.fn.mapset, "n", false, state.saved[lhs])
            end)
          end
        end
      end)
    end
  end
  vim.api.nvim_feedkeys(keys, m.noremap == 1 and "ni" or "mi", false)
end

local function pan(win, dx, dy)
  local v = views[win]
  local session = v and sessions[v.buf]
  if session then
    session.canvas:pan(dx, dy, win)
  end
end

local function zoom(win, factor)
  local v = views[win]
  local session = v and sessions[v.buf]
  if not session then
    return
  end
  if factor then
    session.canvas:zoom(session.canvas:view(win).zoom * factor, win)
  else
    session.canvas:reset(win)
  end
end

local WHEEL = {
  ["<ScrollWheelUp>"] = { 0, -STEP },
  ["<ScrollWheelDown>"] = { 0, STEP },
  ["<ScrollWheelLeft>"] = { -STEP, 0 },
  ["<ScrollWheelRight>"] = { STEP, 0 },
}

local function preview_maps()
  local maps = {}
  local function add(keys, fn)
    for _, lhs in ipairs(keys) do
      maps[lhs] = fn
    end
  end
  local function panner(dx, dy)
    return function()
      pan(vim.api.nvim_get_current_win(), dx * vim.v.count1, dy * vim.v.count1)
    end
  end
  -- Kullanıcının küresel tekerlek eşlemesi olsa da önizleme kayar.
  for lhs, delta in pairs(WHEEL) do
    maps[lhs] = function()
      local win = vim.fn.getmousepos().winid
      if win == 0 then
        win = vim.api.nvim_get_current_win()
      end
      if is_preview(win) then
        pan(win, delta[1], delta[2])
        return
      end
      -- Fare başka pencerede: kullanıcının eşlemesi ya da yerleşik kaydırma.
      local m = global_map(lhs)
      if m then
        run_mapping(m, vim.api.nvim_get_current_buf(), lhs)
      else
        vim.api.nvim_feedkeys(vim.api.nvim_replace_termcodes(lhs, true, true, true), "ni", false)
      end
    end
  end
  add({ "h", "<Left>" }, panner(-STEP, 0))
  add({ "l", "<Right>" }, panner(STEP, 0))
  add({ "j", "<Down>" }, panner(0, STEP))
  add({ "k", "<Up>" }, panner(0, -STEP))
  add({ "<C-D>" }, panner(0, 200))
  add({ "<C-U>" }, panner(0, -200))
  add({ "<C-F>", "<PageDown>" }, panner(0, 600))
  add({ "<C-B>", "<PageUp>" }, panner(0, -600))
  add({ "gg", "<Home>" }, panner(0, -FAR))
  add({ "G", "<End>" }, panner(0, FAR))
  add({ "+" }, function()
    zoom(vim.api.nvim_get_current_win(), 1.25)
  end)
  add({ "-" }, function()
    zoom(vim.api.nvim_get_current_win(), 1 / 1.25)
  end)
  add({ "=", "0" }, function()
    zoom(vim.api.nvim_get_current_win(), nil)
  end)
  for _, key in ipairs({ "i", "a", "I", "A", "o", "O" }) do
    maps[key] = function()
      M.edit(vim.api.nvim_get_current_win(), key)
    end
  end
  maps["<CR>"] = function()
    M.edit(vim.api.nvim_get_current_win())
  end
  return maps
end

-- Önizleme kilidi ------------------------------------------------------------
--
-- Gizli metin tuşla değişmesin. `modifiable` yalnızca yazılan yerleşik bir komut
-- işlenirken kapatılır: `:%s`, LSP biçimlendirme, `:e!`, kullanıcının eşlemeleri ve
-- aynı buffer'ın metin bölmesi etkilenmez.

local lock_ns = vim.api.nvim_create_namespace("nvgui_markdown_lock")
local lock_group = vim.api.nvim_create_augroup("nvgui_markdown_lock", { clear = true })
local locked -- kilitli buffer
local guarding = false

local function locked_notice()
  notify("önizlemede metin değişmez; düzenlemek için i, a ya da <CR>", vim.log.levels.INFO)
end

local function unlock()
  if locked then
    if valid_buf(locked) then
      vim.bo[locked].modifiable = true
    end
    locked = nil
  end
end

--- Kilide takılan komutun ham E21 iletisinin yerine açıklama yazar.
local function settle_lock()
  M._noop()
  if not locked then
    return
  end
  unlock()
  if vim.v.errmsg:find("E21", 1, true) then
    vim.v.errmsg = ""
    vim.schedule(locked_notice)
  end
end

local function on_key(key, typed)
  -- `typed` boşsa tuş bir makrodan ya da eşlemenin devamından geliyor.
  if not typed or typed == "" then
    return
  end
  if key ~= typed then
    return unlock()
  end
  local win = vim.api.nvim_get_current_win()
  if not is_preview(win) or not vim.api.nvim_get_mode().mode:match("^[nvV\22sS\19]") then
    return
  end
  local buf = vim.api.nvim_win_get_buf(win)
  if not locked and vim.bo[buf].modifiable then
    vim.v.errmsg = ""
    vim.bo[buf].modifiable = false
    locked = buf
  end
end

local function guard(on)
  if on and not sync.is_attached() then
    on = false
  end
  if on == guarding then
    return
  end
  guarding = on
  vim.api.nvim_clear_autocmds({ group = lock_group })
  if not on then
    unlock()
    M._noop()
    vim.on_key(nil, lock_ns)
    return
  end
  vim.on_key(function(key, typed)
    -- Hata veren on_key geri çağrısı kalıcı olarak silinir.
    pcall(on_key, key, typed)
  end, lock_ns)
  vim.api.nvim_create_autocmd("SafeState", { group = lock_group, callback = settle_lock })
  vim.api.nvim_create_autocmd({ "InsertEnter", "BufLeave", "WinLeave" }, { group = lock_group, callback = settle_lock })
  vim.api.nvim_create_autocmd("CmdlineEnter", {
    group = lock_group,
    pattern = ":",
    callback = function()
      if vim.fn.reg_executing() == "" then
        unlock()
      end
    end,
  })
end

-- Metni değiştiren, görsel moda giren ya da makro oynatan komutlar. Kilit zaten
-- korur; bunlar E21'e hiç düşmeden açıklama versin diye. Argüman alanlar argümanını
-- da yutar; yoksa `ciw` içindeki `i` metne geçip `w` yazardı.
local OPERATORS = { "d", "c", ">", "<lt>", "gu", "gU", "g~", "g?", "gq", "gw", "gc", "!", "v", "V", "<C-V>" }
local WITH_CHAR = { "r", "@" }
local BLOCKED = {
  "D", "x", "X", "C", "s", "S", "R", "p", "P", "J", "~", "gJ", "gp", "gP", "&", "g&", ".", "u", "U",
  "<C-R>", "<C-A>", "<C-X>", "<Del>", "<Insert>", "gi", "gI", "gR", "]<Space>", "[<Space>", "gv", "gh",
  "gH", "Q", "z=", "dd", "cc", ">>", "<lt><lt>", "guu", "gUU", "g~~", "g??", "gugu", "gUgU", "g~g~",
  "g?g?", "gqq", "gqgq", "gww", "gwgw", "gcc", "!!",
}

local saved_operatorfunc

function M._noop()
  if saved_operatorfunc ~= nil then
    vim.go.operatorfunc = saved_operatorfunc
    saved_operatorfunc = nil
  end
end

local function swallow_operator()
  vim.schedule(locked_notice)
  local noop = "v:lua.require'nvgui.markdown'._noop"
  if vim.go.operatorfunc ~= noop then
    saved_operatorfunc = vim.go.operatorfunc
    vim.go.operatorfunc = noop
  end
  return "g@"
end

local function swallow_char()
  pcall(vim.fn.getcharstr)
  locked_notice()
end

--- Geçerli pencerenin durumuna göre o buffer'ın tuşlarını kurar.
local function refresh_keys()
  if not sync.is_attached() then
    for other in pairs(keys_on) do
      restore_keys(other)
    end
    return
  end
  local win = vim.api.nvim_get_current_win()
  local buf = vim.api.nvim_win_get_buf(win)
  local v = view_of(win)
  local kind = nil
  if v and v.mode == "preview" and sessions[buf] then
    kind = "preview"
  elseif
    v
    and v.mode == "text"
    and not vim.wo[win].diff
    and not failed[buf]
    and (v.from_preview or (config.auto and eligible(win, buf)))
  then
    kind = "text"
  end
  for other, state in pairs(keys_on) do
    if other ~= buf or state.kind ~= kind then
      restore_keys(other)
    end
  end
  if not kind or keys_on[buf] then
    return
  end
  local state = { kind = kind, saved = {}, fns = {} }
  keys_on[buf] = state
  local function map(lhs, fn, opts)
    state.saved[lhs] = buffer_map(buf, lhs) or false
    state.fns[lhs] = fn
    opts = vim.tbl_extend("keep", opts or {}, { buffer = buf, nowait = true, silent = true, desc = "nvgui markdown" })
    vim.keymap.set("n", lhs, fn, opts)
  end
  if kind == "preview" then
    -- `nowait` yok: aynı harfle başlayan kullanıcı eşlemeleri (leader) çalışsın.
    for _, lhs in ipairs(OPERATORS) do
      map(lhs, swallow_operator, { nowait = false, expr = true })
    end
    for _, lhs in ipairs(WITH_CHAR) do
      map(lhs, swallow_char, { nowait = false })
    end
    for _, lhs in ipairs(BLOCKED) do
      map(lhs, locked_notice, { nowait = false })
    end
    for lhs, fn in pairs(preview_maps()) do
      map(lhs, fn)
    end
  else
    map("<Esc>", function()
      local current = vim.api.nvim_get_current_win()
      run_mapping(state.saved["<Esc>"] or global_map("<Esc>"), buf, "<Esc>")
      vim.schedule(function()
        if valid_win(current) and vim.api.nvim_get_current_win() == current and vim.api.nvim_win_get_buf(current) == buf then
          M.preview(current)
        end
      end)
    end)
  end
end

--- Tekerlek geçerli buffer'a göre eşlendiği için küresel olmalı; önizleme dışında aynen geçer.
local function install_wheel()
  if wheel then
    return
  end
  wheel = {}
  for lhs, delta in pairs(WHEEL) do
    if not global_map(lhs) then
      wheel[#wheel + 1] = lhs
      vim.keymap.set("n", lhs, function()
        local win = vim.fn.getmousepos().winid
        if is_preview(win) then
          vim.schedule(function()
            pan(win, delta[1], delta[2])
          end)
          return ""
        end
        return lhs
      end, { expr = true, silent = true, desc = "nvgui markdown: önizlemeyi kaydır" })
    end
  end
end

local function remove_wheel()
  for _, lhs in ipairs(wheel or {}) do
    pcall(vim.keymap.del, "n", lhs)
  end
  wheel = nil
end

-- Oturum ---------------------------------------------------------------------

local function close_session(session, keep_canvas)
  if session.closed then
    return
  end
  session.closed = true
  sessions[session.buf] = nil
  for _, key in ipairs({ "source_timer", "cursor_timer" }) do
    local timer = session[key]
    if timer and not timer:is_closing() then
      timer:stop()
      timer:close()
    end
    session[key] = nil
  end
  pcall(vim.api.nvim_del_augroup_by_id, session.augroup)
  if valid_buf(session.buf) then
    vim.diagnostic.reset(NS, session.buf)
  end
  restore_keys(session.buf)
  for win, v in pairs(views) do
    if v.buf == session.buf then
      v.mode = "text"
      update_winbar(win)
    end
  end
  publish()
  if not keep_canvas then
    local cv = session.canvas
    vim.schedule(function()
      if valid_buf(cv.buf) then
        cv:close()
      end
    end)
  end
  if next(sessions) == nil then
    remove_wheel()
    guard(false)
  end
end

local function on_jump(session, msg)
  local line = math.max(1, math.min(vim.api.nvim_buf_line_count(session.buf), (tonumber(msg.line) or 0) + 1))
  local text = vim.api.nvim_buf_get_lines(session.buf, line - 1, line, false)[1] or ""
  local col = math.max(0, math.min(#text, tonumber(msg.col) or 0))
  local current = vim.api.nvim_get_current_win()
  local previews = preview_windows(session.buf)
  local preview = vim.tbl_contains(previews, current) and current or previews[1]

  -- Yan yana düzende tıklama metin penceresine gider.
  for _, win in ipairs(vim.api.nvim_tabpage_list_wins(0)) do
    local v = view_of(win)
    if v and v.buf == session.buf and v.mode == "text" then
      vim.api.nvim_set_current_win(win)
      vim.api.nvim_win_set_cursor(win, { line, col })
      return
    end
  end
  if not preview then
    return
  end
  local v = views[preview]
  local now = uv.now()
  local double = v.clicked == line and v.clicked_at and now - v.clicked_at < DOUBLE_CLICK_MS
  v.clicked, v.clicked_col, v.clicked_at, v.line = line, col, now, line
  vim.api.nvim_win_set_cursor(preview, { line, col })
  if double then
    M.edit(preview)
  end
end

local function on_diagnostics(session, items)
  local list = {}
  local last = vim.api.nvim_buf_line_count(session.buf) - 1
  for _, item in ipairs(type(items) == "table" and items or {}) do
    list[#list + 1] = {
      lnum = math.max(0, math.min(last, tonumber(item.line) or 0)),
      col = 0,
      severity = item.severity == "error" and vim.diagnostic.severity.ERROR or vim.diagnostic.severity.WARN,
      source = "markdown",
      message = tostring(item.message or ""),
    }
  end
  session.warnings = list
  vim.diagnostic.set(NS, session.buf, list)
  for _, win in ipairs(preview_windows(session.buf)) do
    update_winbar(win)
  end
end

local function on_message(session, data)
  if session.closed or not valid_buf(session.buf) then
    return
  end
  local ok, msg = pcall(vim.mpack.decode, data)
  if not ok or type(msg) ~= "table" then
    return
  end
  if msg.type == "jump" then
    on_jump(session, msg)
  elseif msg.type == "diagnostics" then
    on_diagnostics(session, msg.items)
  elseif msg.type == "status" then
    session.status = { pages = msg.pages, ms = msg.ms }
  elseif msg.type == "view" then
    session.visible = { first = (tonumber(msg.first) or 0) + 1, last = (tonumber(msg.last) or 0) + 1 }
  else
    local win = preview_windows(session.buf)[1]
    if not win then
      return
    end
    if msg.type == "scroll" then
      local y = tonumber(msg.y)
      if y and y == y and math.abs(y) < FAR then
        session.canvas:pan(0, y - session.canvas:view(win).scroll_y, win)
      end
    elseif msg.type == "pan" then
      pan(win, tonumber(msg.dx) or 0, tonumber(msg.dy) or 0)
    elseif msg.type == "zoom" then
      local factor = tonumber(msg.factor) or 0
      zoom(win, factor > 0 and factor or nil)
    end
  end
end

local function prune_sessions()
  local hidden = {}
  local count = 0
  for buf, session in pairs(sessions) do
    count = count + 1
    if #vim.fn.win_findbuf(buf) == 0 then
      hidden[#hidden + 1] = session
    end
  end
  table.sort(hidden, function(a, b)
    return a.used < b.used
  end)
  for _, session in ipairs(hidden) do
    if count <= MAX_SESSIONS then
      break
    end
    close_session(session)
    count = count - 1
  end
end

local function open_session(buf)
  local session = sessions[buf]
  if session then
    return session
  end
  local cmd = executable()
  if not cmd then
    return nil, config.cmd .. " bulunamadı"
  end
  local path = vim.fn.fnamemodify(vim.api.nvim_buf_get_name(buf), ":p")
  local dir = vim.fn.fnamemodify(path, ":h")
  if vim.fn.isdirectory(dir) == 0 then
    return nil, "dizin yok: " .. dir
  end
  local ok, cv = pcall(canvas.new, {
    argv = { cmd, "--markdown", "--", path },
    name = vim.fn.fnamemodify(path, ":t"),
    placement = "hidden",
    cwd = dir,
  })
  if not ok then
    return nil, tostring(cv)
  end
  -- Buffer listesinde yalnızca dosyanın kendisi görünür.
  vim.bo[cv.buf].buflisted = false
  sequence = sequence + 1
  session = { buf = buf, canvas = cv, path = path, warnings = {}, used = sequence, closed = false }
  sessions[buf] = session
  session.augroup = vim.api.nvim_create_augroup("nvgui_markdown_" .. buf, { clear = true })
  cv:on("message", function(data)
    on_message(session, data)
  end)
  cv:on("exit", function()
    if not session.closed then
      failed[buf] = true
      for _, v in pairs(views) do
        if v.buf == buf then
          v.from_preview = nil
        end
      end
      notify("önizleme süreci sonlandı; metin gösteriliyor", vim.log.levels.WARN)
      close_session(session)
    end
  end)
  vim.api.nvim_buf_attach(buf, false, {
    on_lines = function()
      if session.closed then
        return true
      end
      session.dirty = true
      debounce(session, "source_timer", function()
        send_source(session)
      end)
    end,
    on_reload = function()
      if not session.closed then
        send_source(session)
      end
    end,
  })
  vim.api.nvim_create_autocmd({ "CursorMoved", "CursorMovedI" }, {
    group = session.augroup,
    buffer = buf,
    callback = function()
      local win = vim.api.nvim_get_current_win()
      if not is_preview(win) then
        debounce(session, "cursor_timer", function()
          send_cursor(session, win)
        end)
      end
    end,
  })
  vim.api.nvim_create_autocmd({ "BufDelete", "BufWipeout", "BufFilePost" }, {
    group = session.augroup,
    buffer = buf,
    callback = function()
      close_session(session)
    end,
  })
  vim.api.nvim_create_autocmd("BufWipeout", {
    group = session.augroup,
    buffer = cv.buf,
    callback = function()
      close_session(session, true)
    end,
  })
  install_wheel()
  guard(true)
  send_source(session)
  prune_sessions()
  return session
end

--- Pencereyi önizlemeye geçirir.
function M.preview(win, quiet)
  win = win or vim.api.nvim_get_current_win()
  if not valid_win(win) or not sync.is_attached() then
    return false
  end
  local buf = vim.api.nvim_win_get_buf(win)
  if not is_markdown(buf) or vim.api.nvim_buf_get_name(buf) == "" then
    if not quiet then
      notify("adı olan bir Markdown buffer'ı gerekli")
    end
    return false
  end
  local session, err = open_session(buf)
  if not session then
    if not quiet then
      notify(err)
    end
    return false
  end
  local v = view_of(win) or { buf = buf }
  views[win] = v
  v.mode, v.from_preview, v.clicked = "preview", true, nil
  v.line, v.tick = cursor_line(win), vim.api.nvim_buf_get_changedtick(buf)
  if session.dirty then
    send_source(session)
  end
  publish()
  update_winbar(win)
  send_cursor(session, win)
  refresh_keys()
  return true
end

--- Aynı pencerede metne geçer; `key` verilirse (`i`, `a`, `o`…) o komutla başlar.
function M.edit(win, key)
  win = win or vim.api.nvim_get_current_win()
  local v = view_of(win)
  if not v or v.mode ~= "preview" then
    return false
  end
  local session = sessions[v.buf]
  local line = v.clicked
  if line then
    local last = vim.api.nvim_buf_line_count(v.buf)
    vim.api.nvim_win_set_cursor(win, { math.min(line, last), v.clicked_col or 0 })
  elseif session and session.visible then
    local at = cursor_line(win)
    local seen = session.visible
    if at < seen.first or at > seen.last then
      vim.api.nvim_win_set_cursor(win, { math.min(seen.first, vim.api.nvim_buf_line_count(v.buf)), 0 })
    end
  end
  v.mode, v.clicked = "text", nil
  publish()
  update_winbar(win)
  vim.api.nvim_win_call(win, function()
    vim.cmd("normal! zv")
  end)
  refresh_keys()
  if key and vim.api.nvim_get_current_win() == win then
    if vim.bo[v.buf].modifiable then
      -- "i": hızlı yazılanlar bu tuştan önce işlenmesin.
      vim.api.nvim_feedkeys(key, "ni", false)
    end
  end
  return true
end

function M.toggle()
  if not sync.is_attached() then
    notify("GUI bağlı değil")
    return false
  end
  local win = vim.api.nvim_get_current_win()
  if is_preview(win) then
    return M.edit(win)
  end
  failed[vim.api.nvim_win_get_buf(win)] = nil
  return M.preview(win)
end

--- Pencerenin ilk kez gördüğü buffer için önizleme mi metin mi gösterileceğine karar verir.
local function decide(win)
  if not sync.is_attached() or not valid_win(win) then
    return
  end
  local buf = vim.api.nvim_win_get_buf(win)
  if view_of(win) then
    return
  end
  if views[win] then
    update_winbar(win)
    views[win] = nil
  end
  -- Bölme ve sekme kopyaları aynı buffer'ın durumunu devralır.
  local previous = vim.fn.win_getid(vim.fn.winnr("#"))
  local source_win = previous
  local source = view_of(previous)
  if not (source and source.buf == buf) then
    source, source_win = nil, nil
    for other in pairs(views) do
      local v = view_of(other)
      if v and v.buf == buf then
        source, source_win = v, other
        break
      end
    end
  end
  local copied_winbar = source
    and source.winbar ~= nil
    and source_win
    and valid_win(source_win)
    and vim.wo[win].winbar == vim.wo[source_win].winbar
  local floating = vim.api.nvim_win_get_config(win).relative ~= ""
  if source and not floating and not vim.wo[win].diff then
    local tick = vim.api.nvim_buf_get_changedtick(buf)
    views[win] = {
      buf = buf,
      mode = source.mode,
      from_preview = source.from_preview,
      winbar = copied_winbar and source.winbar or nil,
      line = cursor_line(win),
      tick = tick,
    }
    publish()
    update_winbar(win)
    return
  end
  if copied_winbar and vim.wo[win].winbar ~= source.winbar then
    set_winbar(win, source.winbar)
  end
  if not config.auto or failed[buf] or not eligible(win, buf) then
    return
  end
  local pos = vim.api.nvim_win_get_cursor(win)
  local mark = vim.api.nvim_buf_get_mark(buf, '"')
  -- Belirli bir satır istenmişse (`+120`, quickfix, seçici) metin açılır.
  if (pos[1] > 1 or pos[2] > 0) and pos[1] ~= mark[1] then
    views[win] = { buf = buf, mode = "text", line = pos[1] }
    return
  end
  if not M.preview(win, true) then
    views[win] = { buf = buf, mode = "text", line = pos[1] }
  end
end

local scheduled = false
local function check_windows()
  if scheduled then
    return
  end
  scheduled = true
  vim.schedule(function()
    scheduled = false
    local current = vim.api.nvim_get_current_win()
    decide(current)
    for _, win in ipairs(vim.api.nvim_tabpage_list_wins(0)) do
      if win ~= current then
        decide(win)
      end
    end
    refresh_keys()
  end)
end

local autocmds = false
local function setup_autocmds()
  if autocmds then
    return
  end
  autocmds = true
  local group = vim.api.nvim_create_augroup("nvgui_markdown", { clear = true })
  vim.api.nvim_create_autocmd({ "BufWinEnter", "BufReadPost", "FileType" }, {
    group = group,
    callback = check_windows,
  })
  vim.api.nvim_create_autocmd({ "BufEnter", "WinEnter" }, {
    group = group,
    callback = function()
      local win = vim.api.nvim_get_current_win()
      local v = view_of(win)
      if v then
        -- Başka penceredeki düzenleme satırı kaydırmış olabilir; atlama sayılmaz.
        v.line, v.tick = cursor_line(win), vim.api.nvim_buf_get_changedtick(v.buf)
      end
      refresh_keys()
      check_windows()
    end,
  })
  vim.api.nvim_create_autocmd("CursorMoved", {
    group = group,
    callback = function()
      if not sync.is_attached() then
        return
      end
      local win = vim.api.nvim_get_current_win()
      local v = view_of(win)
      -- Önizlemedeyken imleci yalnızca arama, `:120`, quickfix gibi atlamalar taşır.
      if v and v.mode == "preview" and cursor_line(win) ~= v.line then
        -- `:%s`, biçimlendirme, `:e!`: imleci taşıyan düzenleme atlama değildir.
        if v.tick ~= vim.api.nvim_buf_get_changedtick(v.buf) then
          v.line, v.tick = cursor_line(win), vim.api.nvim_buf_get_changedtick(v.buf)
          return
        end
        v.clicked = nil
        v.mode = "text"
        publish()
        update_winbar(win)
        refresh_keys()
      end
    end,
  })
  vim.api.nvim_create_autocmd("TextChanged", {
    group = group,
    callback = function()
      local win = vim.api.nvim_get_current_win()
      local v = view_of(win)
      if v and v.mode == "preview" then
        v.line, v.tick = cursor_line(win), vim.api.nvim_buf_get_changedtick(v.buf)
      end
    end,
  })
  vim.api.nvim_create_autocmd("OptionSet", {
    group = group,
    pattern = "diff",
    callback = function()
      local win = vim.api.nvim_get_current_win()
      local v = view_of(win)
      if vim.wo[win].diff and v then
        v.from_preview = nil
        if v.mode == "preview" then
          v.mode = "text"
          publish()
          update_winbar(win)
        end
        refresh_keys()
      end
    end,
  })
  vim.api.nvim_create_autocmd("WinClosed", {
    group = group,
    callback = function(ev)
      views[tonumber(ev.match) or -1] = nil
    end,
  })
  vim.api.nvim_create_autocmd("VimLeavePre", {
    group = group,
    callback = function()
      for _, session in pairs(vim.tbl_extend("force", {}, sessions)) do
        close_session(session, true)
      end
    end,
  })
end

--- `sync` için: önizlemedeki pencerede GUI'ye canvas buffer'ı bildirilir.
function M.shown_buf(win, buf)
  local v = views[win]
  if v and v.mode == "preview" and v.buf == buf then
    local session = sessions[buf]
    if session then
      return session.canvas.buf
    end
  end
  return buf
end

--- GUI ayrıldığında önizleme tuşlarını ve değiştirme kilidini kaldırır.
function M._on_detach()
  for buf in pairs(keys_on) do
    restore_keys(buf)
  end
  guard(false)
end

--- GUI bağlandığında, ondan önce açılmış belgeler için.
function M._on_attach()
  setup_autocmds()
  for _, session in pairs(sessions) do
    send_source(session)
  end
  for win, v in pairs(views) do
    if valid_win(win) and vim.api.nvim_win_get_buf(win) == v.buf then
      v.line, v.tick = cursor_line(win), vim.api.nvim_buf_get_changedtick(v.buf)
    end
  end
  if next(sessions) ~= nil then
    guard(true)
  end
  publish()
  refresh_keys()
  check_windows()
end

function M.export(target)
  local buf = vim.api.nvim_get_current_buf()
  if not is_markdown(buf) or vim.api.nvim_buf_get_name(buf) == "" then
    notify("adı olan bir Markdown buffer'ı gerekli")
    return false
  end
  local cmd = executable()
  if not cmd then
    notify(config.cmd .. " bulunamadı")
    return false
  end
  local path = vim.fn.fnamemodify(vim.api.nvim_buf_get_name(buf), ":p")
  local out = (target and target ~= "") and vim.fn.fnamemodify(target, ":p")
    or vim.fn.fnamemodify(path, ":r") .. ".pdf"
  if not out:lower():match("%.pdf$") then
    notify("çıktı dosyası .pdf ile bitmeli")
    return false
  end
  local text = table.concat(vim.api.nvim_buf_get_lines(buf, 0, -1, false), "\n")
  local ok, err = pcall(vim.system, { cmd, "--markdown", "--stdin", "--pdf", out, "--", path }, {
    stdin = text,
    text = true,
    timeout = 60000,
  }, function(result)
    vim.schedule(function()
      if result.code == 0 then
        notify("PDF yazıldı: " .. out, vim.log.levels.INFO)
      else
        local reason = vim.trim((result.stderr or ""):gsub("%c+", " "))
        notify("PDF yazılamadı: " .. vim.fn.strcharpart(reason, 0, 200))
      end
    end)
  end)
  if not ok then
    notify(tostring(err))
    return false
  end
  return out
end

--- `:Nvgui markdown [export [dosya.pdf]]`
function M.command(args)
  if args[1] == "export" then
    local target = table.concat(args, " ", 2)
    return M.export(target ~= "%" and target or nil)
  end
  if args[1] then
    notify("kullanım: :Nvgui markdown [export [dosya.pdf]]")
    return false
  end
  return M.toggle()
end

function M.setup(opts)
  if opts ~= nil and type(opts) ~= "table" then
    error("nvgui markdown: ayarlar tablo olmalı", 2)
  end
  for key, value in pairs(opts or {}) do
    if config[key] == nil then
      error("nvgui markdown: bilinmeyen ayar: " .. tostring(key), 2)
    end
    if type(value) ~= type(config[key]) then
      error("nvgui markdown: " .. key .. " türü " .. type(config[key]) .. " olmalı", 2)
    end
    config[key] = value
  end
  setup_autocmds()
  return M
end

function M.get(buf)
  return sessions[buf or vim.api.nvim_get_current_buf()]
end

function M.mode(win)
  local v = view_of(win or vim.api.nvim_get_current_win())
  return v and v.mode or nil
end

M._on_message = on_message
setup_autocmds()

return M
