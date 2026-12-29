-- Video oynatıcı Lua eklentisi (`:Nvgui video <dosya|url>...`).
-- Wayland ve Canvas oynatıcılarının ortak oturumu.
local mpv = require("nvgui.mpv")
local sync = require("nvgui.sync")
local wayland = require("nvgui.wayland")
local zoom = require("nvgui.zoom")

local M = {}

local uv = vim.uv or vim.loop
local DIR_MODE = tonumber("700", 8)
local BAR_WIDTH = 16

local active_session = nil
-- Arkada bekleyen boş mpv oturumu; sıradaki video buna yüklenir.
local spare = nil
local prewarm_soon

local function notify_err(msg)
  vim.notify("nvgui video: " .. msg, vim.log.levels.ERROR)
end

local function is_finite(x)
  return type(x) == "number" and x == x and x ~= math.huge and x ~= -math.huge
end

local function is_url(s)
  return type(s) == "string" and s:match("^[%a][%w+.-]*://") ~= nil
end

local function escape_winbar(text)
  return tostring(text or ""):gsub("%%", "%%%%")
end

local function format_time(sec)
  if not is_finite(sec) or sec < 0 then
    return "00:00"
  end
  local total = math.floor(sec)
  local h = math.floor(total / 3600)
  local m = math.floor((total % 3600) / 60)
  local s = total % 60
  if h > 0 then
    return string.format("%d:%02d:%02d", h, m, s)
  end
  return string.format("%02d:%02d", m, s)
end

local function format_bar(pos, dur, width)
  local w = width or BAR_WIDTH
  if not is_finite(pos) or not is_finite(dur) or dur <= 0 then
    return "[" .. string.rep("░", w) .. "]"
  end
  local ratio = pos / dur
  if ratio < 0 then
    ratio = 0
  elseif ratio > 1 then
    ratio = 1
  end
  local filled = math.floor(ratio * w + 0.5)
  return "[" .. string.rep("█", filled) .. string.rep("░", w - filled) .. "]"
end

local function watch_later_dir()
  local base = vim.fn.stdpath("state")
  if type(base) ~= "string" or base == "" then
    return nil
  end
  local dir = base .. "/nvgui/mpv-watch-later"
  pcall(vim.fn.mkdir, dir, "p", DIR_MODE)
  pcall(uv.fs_chmod, dir, DIR_MODE)
  return dir
end

local function selected_track_label(track_list, kind, current_id, visibility)
  if kind == "sub" and visibility == false then
    return "kapalı"
  end
  if current_id == false or current_id == "no" then
    return "yok"
  end
  if type(track_list) == "table" then
    for i = 1, #track_list do
      local t = track_list[i]
      if type(t) == "table" and t.type == kind and t.selected then
        local lbl = t.lang or t.title or tostring(t.id or "?")
        return tostring(lbl)
      end
    end
  end
  if type(current_id) == "number" then
    return "#" .. tostring(math.floor(current_id))
  end
  if current_id == "auto" then
    return "oto"
  end
  return "yok"
end

local function current_chapter_label(session)
  local list = session.chapter_list
  local idx = session.chapter
  if type(list) == "table" and is_finite(idx) and idx >= 0 then
    local item = list[math.floor(idx) + 1]
    if type(item) == "table" then
      local title = item.title
      if type(title) == "string" and title ~= "" then
        return title
      end
      return "#" .. tostring(math.floor(idx) + 1)
    end
  end
  return nil
end

local function format_winbar(session)
  local status = session.paused and "⏸" or "▶"
  if session.mpv_state == "durdu" then
    status = "⏹ durdu"
  elseif session.failed then
    status = "✖ açılamadı: " .. escape_winbar(session.failed)
  elseif session.ended then
    status = "⏹ bitti"
  end
  local parts = {
    status,
    format_time(session.time_pos) .. "/" .. format_time(session.duration),
    format_bar(session.time_pos, session.duration, BAR_WIDTH),
    string.format("ses:%d%%%%%s", math.floor(session.volume + 0.5), session.mute and "(M)" or ""),
  }
  if is_finite(session.speed) and math.abs(session.speed - 1.0) > 0.01 then
    parts[#parts + 1] = string.format("%.2fx", session.speed)
  end
  parts[#parts + 1] = "sub:" .. escape_winbar(selected_track_label(session.track_list, "sub", session.sid, session.sub_visibility))
  parts[#parts + 1] = "ses_izi:" .. escape_winbar(selected_track_label(session.track_list, "audio", session.aid, true))
  local ch = current_chapter_label(session)
  if ch then
    parts[#parts + 1] = "böl:" .. escape_winbar(ch)
  end
  return table.concat(parts, "  ")
end

local function get_buf_wins_in_current_tab(buf, exclude_win)
  local out = {}
  if not buf or not vim.api.nvim_buf_is_valid(buf) then
    return out
  end
  local wins = vim.api.nvim_tabpage_list_wins(0)
  for i = 1, #wins do
    local w = wins[i]
    if w ~= exclude_win and vim.api.nvim_win_is_valid(w) and vim.api.nvim_win_get_buf(w) == buf then
      out[#out + 1] = w
    end
  end
  return out
end

local function apply_winbar(session)
  local buf = session.surface and session.surface.buf
  if not buf or not vim.api.nvim_buf_is_valid(buf) then
    return
  end
  -- Tam ekranda yalnızca video kalır.
  local in_fullscreen = session.fullscreen and session.fullscreen.tab == vim.api.nvim_get_current_tabpage()
  local text = in_fullscreen and "" or format_winbar(session)
  local wins = get_buf_wins_in_current_tab(buf)
  for i = 1, #wins do
    local w = wins[i]
    if session.orig_winbars[w] == nil then
      local ok, prev = pcall(function()
        return vim.wo[w].winbar
      end)
      session.orig_winbars[w] = ok and prev or ""
    end
    -- mpv her karede konum bildirir; görünen metin değişmedikçe ekranı yeniden çizdirme.
    if vim.wo[w].winbar ~= text then
      vim.wo[w][0].winbar = text
    end
  end
end

local function restore_winbars(session)
  for w, prev in pairs(session.orig_winbars) do
    if vim.api.nvim_win_is_valid(w) then
      pcall(function()
        vim.wo[w].winbar = prev
      end)
    end
  end
  session.orig_winbars = {}
end

local function restore_fullscreen_state(session)
  if session.fullscreen then
    zoom.close()
  end
end

local function toggle_fullscreen(session)
  if session.closed then
    return
  end
  if session.fullscreen then
    return restore_fullscreen_state(session)
  end
  session.in_fs_transition = true
  local ok = zoom.open({
    on_close = function()
      session.fullscreen = nil
      if not session.closed then
        apply_winbar(session)
      end
    end,
  })
  session.fullscreen = ok and { tab = zoom.tab() } or nil
  session.in_fs_transition = false
  apply_winbar(session)
end

local function should_pause_hidden(session)
  if session.pause_hidden_override ~= nil then
    return session.pause_hidden_override
  end
  return mpv.get_config().pause_hidden ~= false
end

local function is_hidden(session)
  local buf = session.surface and session.surface.buf
  return should_pause_hidden(session)
    and buf ~= nil
    and vim.api.nvim_buf_is_valid(buf)
    and #get_buf_wins_in_current_tab(buf) == 0
end

local function update_visibility(session, exclude_win)
  if session.closed or session.in_fs_transition or session.restarting then
    return
  end
  local buf = session.surface and session.surface.buf
  if not buf or not vim.api.nvim_buf_is_valid(buf) then
    return
  end

  local visible = #get_buf_wins_in_current_tab(buf, exclude_win) > 0
  if visible then
    apply_winbar(session)
    if should_pause_hidden(session) and session.auto_paused and not session.user_paused then
      session.auto_paused = false
      session.paused = false
      session.player:set("pause", false)
      apply_winbar(session)
    end
  else
    if should_pause_hidden(session) and not session.paused and not session.user_paused then
      session.auto_paused = true
      session.paused = true
      session.player:set("pause", true)
    end
  end
end

local function select_chapter(session)
  local list = session.chapter_list
  if type(list) ~= "table" or #list == 0 then
    vim.notify("nvgui video: bölüm bulunamadı", vim.log.levels.INFO)
    return
  end
  local items = {}
  for i = 1, #list do
    local ch = list[i]
    if type(ch) == "table" then
      local t = format_time(ch.time)
      local title = (type(ch.title) == "string" and ch.title ~= "") and ch.title or ("Bölüm " .. tostring(i))
      items[#items + 1] = { idx = i - 1, label = t .. "  " .. title }
    end
  end
  vim.ui.select(items, {
    prompt = "Bölüm seç:",
    format_item = function(item)
      return item.label
    end,
  }, function(choice)
    if choice and not session.closed and session.player then
      session.player:set("chapter", choice.idx)
    end
  end)
end

local function cycle_repeat(session)
  if session.loop_file ~= "inf" and session.loop_playlist ~= "inf" then
    session.loop_file = "inf"
    session.loop_playlist = "no"
  elseif session.loop_file == "inf" then
    session.loop_file = "no"
    session.loop_playlist = "inf"
  else
    session.loop_file = "no"
    session.loop_playlist = "no"
  end
  session.player:set("loop-file", session.loop_file)
  session.player:set("loop-playlist", session.loop_playlist)
  apply_winbar(session)
end

local function set_volume(session, delta)
  local next_vol = math.max(0, math.min(130, session.volume + delta))
  session.volume = next_vol
  session.player:set("volume", next_vol)
  apply_winbar(session)
end

local function change_speed(session, delta)
  local next_speed = math.max(0.25, math.min(4.0, math.floor((session.speed + delta) * 100 + 0.5) / 100))
  session.speed = next_speed
  session.player:set("speed", next_speed)
  apply_winbar(session)
end

local function toggle_pause(session)
  if session.ended then
    session.ended = false
    session.paused = false
    session.user_paused = false
    session.player:command({ "seek", 0, "absolute" })
    session.player:set("pause", false)
    apply_winbar(session)
    return
  end
  local next_paused = not session.paused
  session.paused = next_paused
  session.user_paused = next_paused
  session.auto_paused = false
  session.player:set("pause", next_paused)
  apply_winbar(session)
end

local function cleanup_session(session)
  if session.closed then
    return
  end
  session.closed = true
  if active_session == session then
    active_session = nil
    prewarm_soon(500)
  end
  if spare == session then
    spare = nil
  end
  if session.augroup then
    pcall(vim.api.nvim_del_augroup_by_id, session.augroup)
    session.augroup = nil
  end
  restore_fullscreen_state(session)
  restore_winbars(session)
  if session.player then
    pcall(session.player.close, session.player, { wiping = session.wiping })
    session.player = nil
  end
  if session.surface and vim.api.nvim_buf_is_valid(session.surface.buf) then
    pcall(session.surface.close, session.surface)
  end
  session.surface = nil
end

local function install_keymaps(session, buf)
  local function map(lhs, fn, desc)
    vim.keymap.set("n", lhs, fn, {
      buffer = buf,
      silent = true,
      nowait = true,
      desc = "nvgui video: " .. desc,
    })
  end

  map("<Space>", function()
    toggle_pause(session)
  end, "duraklat/sürdür")

  map("h", function()
    session.player:command({ "seek", -5, "relative" })
  end, "5 sn geri")
  map("<Left>", function()
    session.player:command({ "seek", -5, "relative" })
  end, "5 sn geri")
  map("l", function()
    session.player:command({ "seek", 5, "relative" })
  end, "5 sn ileri")
  map("<Right>", function()
    session.player:command({ "seek", 5, "relative" })
  end, "5 sn ileri")
  map("H", function()
    session.player:command({ "seek", -60, "relative" })
  end, "60 sn geri")
  map("L", function()
    session.player:command({ "seek", 60, "relative" })
  end, "60 sn ileri")

  map("<", function()
    session.player:command({ "playlist-prev" })
  end, "önceki")
  map(">", function()
    session.player:command({ "playlist-next" })
  end, "sonraki")
  map("p", function()
    session.player:command({ "playlist-prev" })
  end, "önceki")
  map("n", function()
    session.player:command({ "playlist-next" })
  end, "sonraki")

  map("+", function()
    set_volume(session, 5)
  end, "ses artır")
  map("-", function()
    set_volume(session, -5)
  end, "ses azalt")
  map("k", function()
    set_volume(session, 5)
  end, "ses artır")
  map("j", function()
    set_volume(session, -5)
  end, "ses azalt")

  map("m", function()
    session.player:command({ "cycle", "mute" })
  end, "sessiz")
  map("r", function()
    cycle_repeat(session)
  end, "tekrar modu")
  map("s", function()
    if session.shuffle then
      session.shuffle = false
      session.player:command({ "playlist-unshuffle" })
    else
      session.shuffle = true
      session.player:command({ "playlist-shuffle" })
    end
    apply_winbar(session)
  end, "karıştır")

  map("[", function()
    change_speed(session, -0.1)
  end, "hız azalt")
  map("]", function()
    change_speed(session, 0.1)
  end, "hız artır")

  map("a", function()
    session.player:command({ "cycle", "aid" })
  end, "ses izi")
  map("v", function()
    session.player:command({ "cycle", "sub-visibility" })
  end, "altyazı görünürlüğü")
  map("J", function()
    session.player:command({ "cycle", "sid" })
  end, "altyazı izi")
  map("c", function()
    select_chapter(session)
  end, "bölüm seç")

  map(".", function()
    session.player:command({ "frame-step" })
  end, "kare ilerlet")
  map(",", function()
    session.player:command({ "frame-back-step" })
  end, "kare geri")

  map("f", function()
    toggle_fullscreen(session)
  end, "tam ekran")
  map("q", function()
    cleanup_session(session)
  end, "kapat")
end

local function install_autocmds(session)
  if session.augroup then
    pcall(vim.api.nvim_del_augroup_by_id, session.augroup)
  end
  local buf = session.surface and session.surface.buf
  if not buf or not vim.api.nvim_buf_is_valid(buf) then
    return
  end
  local augroup = vim.api.nvim_create_augroup("nvgui_video_buf_" .. buf, { clear = true })
  session.augroup = augroup

  vim.api.nvim_create_autocmd({ "BufWinEnter", "BufWinLeave", "BufHidden", "TabEnter", "WinNew" }, {
    group = augroup,
    callback = function()
      update_visibility(session)
    end,
  })

  vim.api.nvim_create_autocmd("WinClosed", {
    group = augroup,
    callback = function(ev)
      local closed_win = tonumber(ev.match)
      if closed_win then
        session.orig_winbars[closed_win] = nil
      end
      update_visibility(session, closed_win)
    end,
  })

  if session.backend == "ffmpeg" then
    vim.api.nvim_buf_attach(buf, false, {
      on_detach = function()
        vim.schedule(function()
          if not session.closed and not vim.api.nvim_buf_is_valid(buf) then cleanup_session(session) end
        end)
      end,
    })
    vim.api.nvim_create_autocmd("VimLeavePre", {
      group = augroup,
      callback = function() cleanup_session(session) end,
    })
  end
  vim.api.nvim_create_autocmd("BufWipeout", {
    group = augroup,
    buffer = buf,
    callback = function()
      if not session.restarting then
        -- Buffer zaten siliniyor; ikinci silme E937 verir ve Neovim ENTER bekler.
        session.wiping = true
        session.surface = nil
        cleanup_session(session)
      end
    end,
  })
end

--- Aynı klasördeki, ada göre sıradaki video; yoksa nil.
local function next_in_directory(path)
  if type(path) ~= "string" or is_url(path) then
    return nil
  end
  local kind = require("nvgui.open").kind
  local dir, name = vim.fs.dirname(path), vim.fs.basename(path)
  local best
  for entry, type_ in vim.fs.dir(dir) do
    if type_ ~= "directory" and entry > name and (not best or entry < best) and kind(dir .. "/" .. entry) == "video" then
      best = entry
    end
  end
  return best and (dir .. "/" .. best) or nil
end

local function normalize_targets(items)
  local targets = {}
  for i = 1, #items do
    local raw = items[i]
    if type(raw) == "string" and raw ~= "" then
      if is_url(raw) then
        targets[#targets + 1] = raw
      else
        targets[#targets + 1] = mpv.local_path(raw)
      end
    end
  end
  return targets
end

local function spawn_surface_for_session(session, argv, on_exit)
  local old_surface = session.surface
  local target_win = nil
  if old_surface and vim.api.nvim_buf_is_valid(old_surface.buf) then
    local wins = get_buf_wins_in_current_tab(old_surface.buf)
    target_win = wins[1]
  end

  local placement = target_win and "current" or (session.placement or "split")
  local surface
  local spawned_ok, spawned_res = pcall(function()
    if target_win and vim.api.nvim_win_is_valid(target_win) then
      local out
      vim.api.nvim_win_call(target_win, function()
        out = wayland.spawn({
          argv = argv,
          name = session.name,
          placement = "current",
        })
      end)
      return out
    end
    return wayland.spawn({
      argv = argv,
      name = session.name,
      placement = placement,
      hidden = session.hidden,
    })
  end)

  if not spawned_ok or not spawned_res then
    error("nvgui video: wayland yüzeyi açılamadı: " .. tostring(spawned_res), 2)
  end
  surface = spawned_res

  if old_surface and vim.api.nvim_buf_is_valid(old_surface.buf) then
    session.restarting = true
    pcall(old_surface.close, old_surface)
    session.restarting = false
  end

  session.surface = surface
  require("nvgui.lifecycle").get(surface.buf).managed = "video oynatıcı"
  install_keymaps(session, surface.buf)
  if not session.hidden then
    install_autocmds(session)
    apply_winbar(session)
  end

  surface:on("exit", function(_, info)
    if session.surface == surface and not session.closed and not session.restarting then
      local code = info and info.code or 1
      on_exit(code, nil)
    end
  end)

  return {
    close = function()
      if session.closed and not session.wiping and vim.api.nvim_buf_is_valid(surface.buf) then
        pcall(surface.close, surface)
      end
    end,
    kill = function()
      if session.closed and not session.wiping and vim.api.nvim_buf_is_valid(surface.buf) then
        pcall(surface.close, surface)
      end
    end,
  }
end

function M.configure(current, opts)
  if type(opts) ~= "table" then error("nvgui: video ayarları tablo olmalı", 2) end
  local cfg = vim.tbl_extend("force", current, opts)
  if cfg.backend ~= "mpv" and cfg.backend ~= "ffmpeg" then
    error("nvgui: video.backend mpv veya ffmpeg olmalı", 2)
  end
  if cfg.hwaccel ~= "auto" and cfg.hwaccel ~= "none" then
    error("nvgui: video.hwaccel auto veya none olmalı", 2)
  end
  return cfg
end

function M.open(items, opts)
  opts = opts or {}
  if not sync.is_attached() then
    notify_err("GUI bağlı değil")
    return nil
  end
  if type(items) ~= "table" or #items == 0 then
    notify_err("kullanım: :Nvgui video <dosya|url>...")
    return nil
  end

  local config = require("nvgui").get_config().video
  local backend = opts.backend or config.backend
  if backend ~= "mpv" and backend ~= "ffmpeg" then
    notify_err("geçersiz arka uç, mpv veya ffmpeg seçin")
    return nil
  end
  if backend == "ffmpeg" then
    local missing = require("nvgui.deps").ffvideo()
    if missing then notify_err(missing) return nil end
  end
  local targets = normalize_targets(items)
  if #targets == 0 then
    notify_err("kullanım: :Nvgui video <dosya|url>...")
    return nil
  end

  if active_session and active_session.backend ~= backend then active_session:close() end
  if active_session and not active_session.closed then
    active_session.path = targets[1]
    for i = 1, #targets do
      local flag = (i == 1) and "replace" or "append"
      active_session.player:command({ "loadfile", targets[i], flag })
    end
    if active_session.backend == "ffmpeg" and is_hidden(active_session) then
      if not active_session.user_paused then
        active_session.auto_paused = true
      end
      if not active_session.paused then
        active_session.paused = true
        active_session.player:set("pause", true)
      end
    end
    return active_session
  end

  local reused = backend == "mpv" and M._take_spare(opts, targets)
  if reused then
    return reused
  end
  return M._start(targets, opts, backend, config)
end

local function display_name(target)
  return is_url(target) and (target:match("([^/]+)$") or "video") or vim.fn.fnamemodify(target, ":t")
end

--- Yeni oynatıcı başlatır. `opts.hidden`: dosyasız, arkada bekleyen oturum.
function M._start(targets, opts, backend, config)
  local name = opts.hidden and "mpv" or display_name(targets[1])

  local session = {
    backend = backend,
    name = name,
    path = targets[1],
    placement = opts.placement or "split",
    hidden = opts.hidden,
    pause_hidden_override = opts.pause_hidden,
    surface = nil,
    player = nil,
    augroup = nil,
    orig_winbars = {},
    fullscreen = nil,
    in_fs_transition = false,
    restarting = false,
    ended = false,
    failed = nil,
    closed = false,
    mpv_state = "baslatiliyor",
    paused = false,
    user_paused = false,
    auto_paused = false,
    time_pos = 0,
    duration = 0,
    volume = mpv.get_config().volume or 100,
    mute = false,
    speed = 1.0,
    loop_file = "no",
    loop_playlist = "no",
    shuffle = false,
    aid = nil,
    sid = nil,
    sub_visibility = true,
    track_list = {},
    chapter = nil,
    chapter_list = {},
  }

  function session:close()
    cleanup_session(self)
  end

  local wl_dir = backend == "mpv" and (opts.watch_later_dir or watch_later_dir())
  local base_launcher = opts.launcher or function(argv, on_exit)
    return spawn_surface_for_session(session, argv, on_exit)
  end

  local initial_files = opts.launcher == nil and not opts.hidden and targets or nil

  local factory = backend == "ffmpeg" and require("nvgui.ffvideo") or mpv
  local ok, p_or_err = pcall(factory.new, {
    name = name,
    placement = session.placement,
    hwaccel = config.hwaccel,
    kind = "video",
    cmd = opts.cmd,
    args = opts.args,
    volume = opts.volume,
    save_position = true,
    watch_later_dir = wl_dir,
    launcher = base_launcher,
    files = initial_files,
    check_cmd = opts.launcher == nil,
    connect_timeout_ms = opts.connect_timeout_ms,
    retry_interval_ms = opts.retry_interval_ms,
  })
  if not ok then
    cleanup_session(session)
    notify_err(tostring(p_or_err))
    return nil
  end

  local p = p_or_err
  session.player = p
  session.mpv_state = p.state
  if session.hidden then
    p:on("state", function(state)
      if session.hidden and state == "durdu" then
        cleanup_session(session)
      end
    end)
  else
    active_session = session
  end

  if backend == "ffmpeg" then
    p:on("exit", function()
      if not session.closed then
        cleanup_session(session)
        notify_err("oynatıcı durdu")
      end
    end)
  end
  p:on("state", function(new_state)
    session.mpv_state = new_state
    apply_winbar(session)
  end)

  p:observe("pause", function(val)
    if type(val) == "boolean" then
      session.paused = val
      apply_winbar(session)
    end
  end)
  p:observe("time-pos", function(val)
    session.time_pos = is_finite(val) and math.max(0, val) or 0
    apply_winbar(session)
  end)
  p:observe("duration", function(val)
    session.duration = is_finite(val) and math.max(0, val) or 0
    apply_winbar(session)
  end)
  p:observe("volume", function(val)
    if is_finite(val) then
      session.volume = val
      apply_winbar(session)
    end
  end)
  p:observe("mute", function(val)
    if type(val) == "boolean" then
      session.mute = val
      apply_winbar(session)
    end
  end)
  p:observe("speed", function(val)
    if is_finite(val) and val > 0 then
      session.speed = val
      apply_winbar(session)
    end
  end)
  p:observe("loop-file", function(val)
    session.loop_file = val == "inf" and "inf" or "no"
    apply_winbar(session)
  end)
  p:observe("loop-playlist", function(val)
    session.loop_playlist = val == "inf" and "inf" or "no"
    apply_winbar(session)
  end)
  p:observe("aid", function(val)
    session.aid = val
    apply_winbar(session)
  end)
  p:observe("sid", function(val)
    session.sid = val
    apply_winbar(session)
  end)
  p:observe("sub-visibility", function(val)
    if type(val) == "boolean" then
      session.sub_visibility = val
      apply_winbar(session)
    end
  end)
  p:observe("track-list", function(val)
    session.track_list = type(val) == "table" and val or {}
    apply_winbar(session)
  end)
  p:observe("chapter", function(val)
    session.chapter = is_finite(val) and math.floor(val) or nil
    apply_winbar(session)
  end)
  p:observe("chapter-list", function(val)
    session.chapter_list = type(val) == "table" and val or {}
    apply_winbar(session)
  end)

  p:observe("eof-reached", function(val)
    local ended = val == true
    if ended == session.ended then
      return
    end
    session.ended = ended
    apply_winbar(session)
    if ended and mpv.get_config().autoplay_next then
      local following = next_in_directory(p._resume.path)
      if following then
        p:command({ "loadfile", following, "replace" })
        if backend == "ffmpeg" and is_hidden(session) then
          if not session.user_paused then
            session.auto_paused = true
          end
          session.paused = true
          p:set("pause", true)
        else
          p:set("pause", false)
        end
      end
    end
  end)
  p:observe("playlist", function(val)
    session.playlist = type(val) == "table" and val or {}
  end)
  p:on("file-loaded", function()
    if backend == "ffmpeg" then session.path = p._resume.path end
    session.failed = nil
    session.ended = false
    apply_winbar(session)
  end)
  p:on("end-file", function(msg)
    if type(msg) ~= "table" or msg.reason ~= "error" then
      return
    end
    local path = session.name
    for _, item in ipairs(session.playlist or {}) do
      if item.id == msg.playlist_entry_id and type(item.filename) == "string" then
        path = vim.fn.fnamemodify(item.filename, ":t")
      end
    end
    path = path:gsub("%c", " ")
    session.failed = path
    notify_err("video açılamadı: " .. path .. " (" .. tostring(msg.file_error or "bilinmeyen hata") .. ")")
    apply_winbar(session)
  end)

  if not initial_files and not session.hidden then
    for i = 1, #targets do
      local flag = (i == 1) and "replace" or "append"
      p:command({ "loadfile", targets[i], flag })
    end
  end

  if p.surface or opts.surface then
    session.surface = p.surface or opts.surface
    if backend == "ffmpeg" then
      local entry = require("nvgui.lifecycle").get(session.surface.buf)
      if entry then entry.managed = "video oynatıcı" end
    end
    install_keymaps(session, session.surface.buf)
    install_autocmds(session)
  end
  apply_winbar(session)
  return session
end

local function spare_key()
  local cfg = mpv.get_config()
  return vim.inspect({ cfg.cmd, cfg.args, cfg.volume, watch_later_dir() })
end

--- Bekleyen mpv'yi istenen dosyalarla gösterir; uygun değilse nil.
function M._take_spare(opts, targets)
  local session = spare
  if not session then
    return nil
  end
  local plain = not (opts.launcher or opts.surface or opts.cmd or opts.args or opts.volume or opts.watch_later_dir)
  if not plain then
    return nil
  end
  local buf = session.surface.buf
  if session.key ~= spare_key() or session.mpv_state == "durdu" or not vim.api.nvim_buf_is_valid(buf) then
    cleanup_session(session)
    return nil
  end
  spare = nil
  session.hidden = nil
  session.name = display_name(targets[1])
  session.path = targets[1]
  session.placement = opts.placement or "split"
  session.pause_hidden_override = opts.pause_hidden
  active_session = session
  for i = 1, #targets do
    session.player:command({ "loadfile", targets[i], i == 1 and "replace" or "append" })
  end
  local lifecycle = require("nvgui.lifecycle")
  lifecycle.reveal(buf, session.name)
  local placed, win = pcall(lifecycle.place, buf, session.placement)
  if not placed then
    cleanup_session(session)
    error(win, 0)
  end
  session.surface.name, session.surface.win = session.name, win
  sync.sync_wins()
  install_autocmds(session)
  apply_winbar(session)
  return session
end

local function prewarm()
  local cfg = mpv.get_config()
  if not cfg.prewarm or spare or active_session or not sync.is_attached() then
    return
  end
  local config = require("nvgui").get_config().video
  if config.backend ~= "mpv" or vim.fn.executable(cfg.cmd) ~= 1 then
    return
  end
  local session = M._start({}, { hidden = true }, "mpv", config)
  if session and not session.closed then
    session.key = spare_key()
    spare = session
  end
end

prewarm_soon = function(delay)
  vim.defer_fn(function()
    if vim.v.exiting == vim.NIL then
      pcall(prewarm)
    end
  end, delay)
end

--- Eski GUI'nin beklettiği süreç onunla kapanmıştır.
function M._on_attach()
  if spare then
    cleanup_session(spare)
  end
  if mpv.get_config().prewarm then
    prewarm_soon(1500)
  end
end

function M.current()
  return active_session
end

return M