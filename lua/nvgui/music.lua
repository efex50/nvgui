-- Müzik çalar Lua eklentisi (`:Nvgui music [dosya|dizin|m3u]...`).
-- GUI olmadan da çalışır; pencere kapanınca çalmaya devam eder.
local image = require("nvgui.image")
local media = require("nvgui.media")
local mpv = require("nvgui.mpv")

local M = {}

local uv = vim.uv or vim.loop
local UI_NS = vim.api.nvim_create_namespace("nvgui_music_ui")
local PATH_NS = vim.api.nvim_create_namespace("nvgui_music_path")
local SYNC_DEBOUNCE_MS = 50
local PROGRESS_WIDTH = 20
local MAX_SCAN_DEPTH = 16
local MAX_SCAN_FILES = 5000
local MAX_DELETED_POOL = 64
local DIR_MODE = tonumber("700", 8)

local AUDIO_EXTS = {
  mp3 = true,
  flac = true,
  ogg = true,
  oga = true,
  opus = true,
  m4a = true,
  m4b = true,
  aac = true,
  wav = true,
  wma = true,
  aiff = true,
  aif = true,
  ape = true,
  wv = true,
  mka = true,
  spx = true,
  mid = true,
  midi = true,
}

local state = {
  player = nil,
  buf = nil,
  cover_win = nil,
  cover_handle = nil,
  cover_path = nil,
  cover_track = nil,
  cover_gen = 0,
  cover_tmp_dir = nil,
  cover_tmp_file = nil,
  mpv_items = {},
  buf_ids = {},
  deleted_pool = {},
  suppress_buf_sync = false,
  sync_dirty = false,
  sync_timer = nil,
  in_flight_syncs = 0,
  resync_after_inflight = false,
  attached_buf = nil,
  augroup = nil,
  leave_ready = false,
  paused = false,
  time_pos = 0,
  duration = 0,
  volume = 100,
  mute = false,
  loop_file = "no",
  loop_playlist = "no",
  shuffle = false,
  playing_pos = -1,
  playing_id = nil,
  play_gen = 0,
  media_title = nil,
  current_path = nil,
  mpv_state = "kapali",
  last_launcher = nil,
}

local function notify_err(msg)
  vim.notify("nvgui music: " .. msg, vim.log.levels.ERROR)
end

local function notify_info(msg)
  vim.notify("nvgui music: " .. msg, vim.log.levels.INFO)
end

local function is_finite(x)
  return type(x) == "number" and x == x and x ~= math.huge and x ~= -math.huge
end

local function is_url(s)
  return type(s) == "string" and s:match("^[%a][%w+.-]*://") ~= nil
end

local function trim(s)
  return (tostring(s or ""):gsub("\r$", ""):gsub("^%s+", ""):gsub("%s+$", ""))
end

local function ext_of(path)
  return vim.fn.fnamemodify(path, ":e"):lower()
end

local function basename_of(path)
  if type(path) ~= "string" or path == "" then
    return ""
  end
  if is_url(path) then
    return path:match("([^/]+)$") or path
  end
  return vim.fn.fnamemodify(path, ":t")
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
  local w = width or PROGRESS_WIDTH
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

local function cancel_cover()
  if state.cover_job then
    state.cover_gen = state.cover_gen + 1
    pcall(state.cover_job.kill, state.cover_job, "sigkill")
    state.cover_job = nil
    state.cover_track = nil
  end
end

local function cleanup_cover_tmp()
  cancel_cover()
  if state.cover_tmp_file then
    pcall(uv.fs_unlink, state.cover_tmp_file)
    state.cover_tmp_file = nil
  end
  if state.cover_tmp_dir then
    pcall(uv.fs_rmdir, state.cover_tmp_dir)
    state.cover_tmp_dir = nil
  end
end

local function ensure_cover_tmp_dir()
  if state.cover_tmp_dir then
    local st = uv.fs_stat(state.cover_tmp_dir)
    if st and st.type == "directory" then
      return state.cover_tmp_dir
    end
    state.cover_tmp_dir = nil
  end
  local base = vim.env.XDG_RUNTIME_DIR
  if type(base) ~= "string" or base == "" or not uv.fs_stat(base) then
    base = "/tmp"
  end
  local pid = vim.fn.getpid()
  for i = 1, 16 do
    local dir = string.format("%s/nvgui-cover-%d-%d-%06x", base, pid, i, uv.hrtime() % 0xFFFFFF)
    if uv.fs_mkdir(dir, DIR_MODE) then
      uv.fs_chmod(dir, DIR_MODE)
      state.cover_tmp_dir = dir
      return dir
    end
  end
  return nil
end

local function close_cover_window()
  cancel_cover()
  if state.cover_handle then
    pcall(function()
      state.cover_handle:close()
    end)
    state.cover_handle = nil
  end
  if state.cover_win and vim.api.nvim_win_is_valid(state.cover_win) then
    pcall(vim.api.nvim_win_close, state.cover_win, true)
  end
  state.cover_win = nil
  state.cover_path = nil
end

local function find_music_win_in_tab()
  if not state.buf or not vim.api.nvim_buf_is_valid(state.buf) then
    return nil
  end
  local wins = vim.api.nvim_tabpage_list_wins(0)
  for i = 1, #wins do
    local w = wins[i]
    if vim.api.nvim_win_is_valid(w) and vim.api.nvim_win_get_buf(w) == state.buf then
      return w
    end
  end
  return nil
end

local function show_cover_path(path)
  state.art = path
  if state.publish then state.publish() end
  if not path or not image.available() then
    close_cover_window()
    return
  end
  local music_win = find_music_win_in_tab()
  if not music_win then
    close_cover_window()
    return
  end

  if state.cover_win and vim.api.nvim_win_is_valid(state.cover_win) and state.cover_handle then
    if state.cover_path ~= path then
      state.cover_path = path
      state.cover_handle:set(path)
    end
    return
  end

  close_cover_window()
  local cur_win = vim.api.nvim_get_current_win()
  local height = math.min(12, math.max(5, math.floor(vim.api.nvim_win_get_height(music_win) / 3)))
  local new_win = nil
  local ok = pcall(function()
    vim.api.nvim_win_call(music_win, function()
      vim.cmd("aboveleft " .. tostring(height) .. "split")
      new_win = vim.api.nvim_get_current_win()
    end)
  end)
  if not ok or not new_win or not vim.api.nvim_win_is_valid(new_win) then
    return
  end
  local handle = image.attach(new_win, path)
  if not handle then
    pcall(vim.api.nvim_win_close, new_win, true)
    if vim.api.nvim_win_is_valid(cur_win) then
      pcall(vim.api.nvim_set_current_win, cur_win)
    end
    return
  end
  state.cover_win = new_win
  state.cover_handle = handle
  state.cover_path = path
  if vim.api.nvim_win_is_valid(cur_win) then
    pcall(vim.api.nvim_set_current_win, cur_win)
  end
end

local function update_cover_art(force)
  local track = state.current_path
  local folder_cover = track and not is_url(track) and media.folder_cover(track)
  if track ~= state.cover_track then state.art = folder_cover end
  if not state.publish and (not image.available() or not find_music_win_in_tab()) then
    close_cover_window()
    return
  end
  if not track or track == "" or is_url(track) then
    state.cover_track = track
    state.cover_gen = state.cover_gen + 1
    close_cover_window()
    return
  end
  if not force and state.cover_track == track then
    if state.cover_path then
      show_cover_path(state.cover_path)
    end
    return
  end

  cancel_cover()
  state.cover_track = track
  state.cover_gen = state.cover_gen + 1
  local gen = state.cover_gen

  if folder_cover then
    show_cover_path(folder_cover)
    return
  end

  -- Gömülü kapak: yalnızca ffmpeg mevcutsa geçici dosyaya çıkar.
  if vim.fn.executable("ffmpeg") ~= 1 then
    close_cover_window()
    return
  end
  local tmp_dir = ensure_cover_tmp_dir()
  if not tmp_dir then
    close_cover_window()
    return
  end
  local out_file = tmp_dir .. "/cover-" .. tostring(gen) .. ".png"
  local prev_tmp = state.cover_tmp_file
  state.cover_tmp_file = out_file
  if prev_tmp and prev_tmp ~= out_file then
    pcall(uv.fs_unlink, prev_tmp)
  end

  local abs_track = vim.fn.fnamemodify(track, ":p")
  local ok, job = pcall(vim.system, {
    "ffmpeg",
    "-y",
    "-nostdin",
    "-loglevel",
    "error",
    "-protocol_whitelist",
    "file",
    "-i",
    abs_track,
    "-an",
    "-frames:v",
    "1",
    out_file,
  }, { timeout = 10000 }, function(obj)
    vim.schedule(function()
      if gen ~= state.cover_gen then
        pcall(uv.fs_unlink, out_file)
        return
      end
      state.cover_job = nil
      local st = uv.fs_stat(out_file)
      if obj and obj.code == 0 and st and st.size and st.size > 0 then
        show_cover_path(out_file)
      else
        pcall(uv.fs_unlink, out_file)
        if state.cover_tmp_file == out_file then
          state.cover_tmp_file = nil
        end
        close_cover_window()
      end
    end)
  end)
  if ok then
    state.cover_job = job
  else
    close_cover_window()
  end
end

local function repeat_label()
  if state.loop_file == "inf" then
    return "tek"
  elseif state.loop_playlist == "inf" then
    return "liste"
  end
  return ""
end

local function current_track_label()
  if state.media_title and state.media_title ~= "" then
    return state.media_title
  end
  if state.current_path and state.current_path ~= "" then
    return basename_of(state.current_path)
  end
  return ""
end

local function status_icon()
  if state.mpv_state == "durdu" then
    return "⏹"
  elseif state.playing_pos < 0 and (not state.current_path or state.current_path == "") then
    return "⏹"
  elseif state.paused then
    return "⏸"
  end
  return "▶"
end

--- Statusline için kısa, önbelleğe alınmış metin. IPC çağrısı yapmaz.
function M.status()
  if state.mpv_state == "kapali" and (not state.current_path or state.current_path == "") then
    return ""
  end
  local icon = status_icon()
  if state.mpv_state == "durdu" then
    return icon .. " durdu"
  end
  local title = current_track_label()
  if title == "" then
    return icon .. " boş"
  end
  if #title > 32 then
    title = title:sub(1, 29) .. "..."
  end
  if state.duration > 0 then
    return string.format("%s %s %s/%s", icon, title, format_time(state.time_pos), format_time(state.duration))
  end
  return icon .. " " .. title
end

local function resolve_playing_and_next_rows()
  local playing_row = nil
  local non_empty_rows = {}
  local playing_k = nil

  for row = 1, #state.buf_ids do
    local entry = state.buf_ids[row]
    if entry and entry.path ~= "" then
      non_empty_rows[#non_empty_rows + 1] = row
      if state.playing_id ~= nil and entry.id == state.playing_id then
        playing_row = row
        playing_k = #non_empty_rows
      end
    end
  end

  if not playing_row and state.playing_pos >= 0 and non_empty_rows[state.playing_pos + 1] then
    playing_k = state.playing_pos + 1
    playing_row = non_empty_rows[playing_k]
  end

  local next_row = nil
  if playing_k and #non_empty_rows > 0 then
    if state.loop_file == "inf" then
      next_row = non_empty_rows[playing_k]
    elseif playing_k < #non_empty_rows then
      next_row = non_empty_rows[playing_k + 1]
    elseif state.loop_playlist == "inf" then
      next_row = non_empty_rows[1]
    end
  end

  return playing_row, next_row
end

local function header_text()
  local title = current_track_label()
  if state.mpv_state == "durdu" then
    title = (title ~= "" and (title .. " ") or "") .. "(durdu)"
  elseif title == "" then
    title = "boş"
  end
  local flags = { string.format("ses:%d%%", math.floor(state.volume + 0.5)) }
  if state.mute then
    flags[#flags + 1] = "sessiz"
  end
  local rep = repeat_label()
  if rep ~= "" then
    flags[#flags + 1] = "tekrar:" .. rep
  end
  if state.shuffle then
    flags[#flags + 1] = "karışık"
  end
  local text = string.format(
    "%s %s  %s / %s  %s  %s",
    status_icon(),
    title,
    format_time(state.time_pos),
    format_time(state.duration),
    format_bar(state.time_pos, state.duration, PROGRESS_WIDTH),
    table.concat(flags, " ")
  )
  return (text:gsub("%%", "%%%%"))
end

--- Konum değişince yalnızca winbar ve iki satırlık işaret yenilenir; liste uzunluğundan bağımsızdır.
local function render_ui()
  local buf = state.buf
  if not buf or not vim.api.nvim_buf_is_valid(buf) then
    return
  end
  local wins = vim.fn.win_findbuf(buf)
  if #wins == 0 then
    return
  end
  local header = header_text()
  for i = 1, #wins do
    if vim.wo[wins[i]].winbar ~= header then
      vim.wo[wins[i]][0].winbar = header
    end
  end

  vim.api.nvim_buf_clear_namespace(buf, UI_NS, 0, -1)
  local count = vim.api.nvim_buf_line_count(buf)
  local playing_row, next_row = resolve_playing_and_next_rows()
  if playing_row and playing_row <= count then
    vim.api.nvim_buf_set_extmark(buf, UI_NS, playing_row - 1, 0, {
      sign_text = status_icon(),
      sign_hl_group = "Statement",
      line_hl_group = "CursorLine",
    })
  end
  if next_row and next_row <= count and next_row ~= playing_row then
    vim.api.nvim_buf_set_extmark(buf, UI_NS, next_row - 1, 0, {
      virt_text = { { "  [sıradaki]", "Comment" } },
      virt_text_pos = "eol",
    })
  end
end

--- Dizin kısmını gizler; satır gerçek yolu taşımayı sürdürür.
local function conceal_dirs(first, last)
  local buf = state.buf
  vim.api.nvim_buf_clear_namespace(buf, PATH_NS, first, last)
  for i, line in ipairs(vim.api.nvim_buf_get_lines(buf, first, last, false)) do
    local slash = not is_url(line) and line:match(".*()/")
    if slash and slash < #line then
      vim.api.nvim_buf_set_extmark(buf, PATH_NS, first + i - 1, 0, { end_col = slash, conceal = "" })
    end
  end
end

local function write_buffer_lines(lines, ids)
  local buf = state.buf
  if not buf or not vim.api.nvim_buf_is_valid(buf) then
    return
  end
  state.suppress_buf_sync = true
  local ok = pcall(function()
    local view = nil
    local cur_win = find_music_win_in_tab()
    if cur_win then
      pcall(vim.api.nvim_win_call, cur_win, function()
        view = vim.fn.winsaveview()
      end)
    end
    vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
    vim.bo[buf].modified = false
    if cur_win and view then
      pcall(vim.api.nvim_win_call, cur_win, function()
        vim.fn.winrestview(view)
      end)
    end
  end)
  state.suppress_buf_sync = false
  if ok then
    state.buf_ids = ids
    render_ui()
  end
end

local function sync_buffer_from_mpv_items()
  local lines = {}
  local ids = {}
  for i = 1, #state.mpv_items do
    local item = state.mpv_items[i]
    lines[i] = item.path
    ids[i] = { id = item.id, path = item.path }
  end
  state.deleted_pool = {}
  state.sync_dirty = false
  write_buffer_lines(lines, ids)
end

local function compute_lis_set(seq)
  local n = #seq
  if n == 0 then
    return {}
  end
  local tails = {}
  local tail_idx = {}
  local prev = {}

  for i = 1, n do
    local val = seq[i].cur_pos
    local lo, hi = 1, #tails
    while lo <= hi do
      local mid = math.floor((lo + hi) / 2)
      if tails[mid] < val then
        lo = mid + 1
      else
        hi = mid - 1
      end
    end
    if lo > 1 then
      prev[i] = tail_idx[lo - 1]
    end
    tails[lo] = val
    tail_idx[lo] = i
  end

  local in_lis = {}
  local k = tail_idx[#tails]
  while k do
    in_lis[seq[k].id] = true
    k = prev[k]
  end
  return in_lis
end

local function index_of_id(items, id)
  for i = 1, #items do
    if items[i].id == id then
      return i
    end
  end
  return nil
end

--- Mevcut mpv listesi ile istenen satır listesi arasındaki en az işlemli IPC komut dizisini üretir.
--- mpv `playlist-move i j` davranışı: `i`'deki öğeyi eski `j`'deki öğenin önüne taşır.
local function build_playlist_diff(cur_items, desired_items)
  local working = {}
  for i = 1, #cur_items do
    working[i] = { id = cur_items[i].id, path = cur_items[i].path }
  end

  local keep_ids = {}
  for i = 1, #desired_items do
    local id = desired_items[i].id
    if id ~= nil then
      keep_ids[id] = true
    end
  end

  local ops = {}
  local removed_ids = {}

  -- 1) Silinen öğeler (yüksek indisten düşüğe).
  for i = #working, 1, -1 do
    local item = working[i]
    if item.id == nil or not keep_ids[item.id] then
      ops[#ops + 1] = { cmd = { "playlist-remove", i - 1 }, kind = "remove", id = item.id }
      if item.id ~= nil then
        removed_ids[item.id] = true
      end
      table.remove(working, i)
    end
  end

  -- 2) Korunan öğeleri LIS ile en az `playlist-move` kullanarak sırala.
  local seq = {}
  for i = 1, #desired_items do
    local d = desired_items[i]
    if d.id ~= nil then
      local pos = index_of_id(working, d.id)
      if pos then
        seq[#seq + 1] = { id = d.id, cur_pos = pos, desired_idx = i }
      end
    end
  end

  local in_lis = compute_lis_set(seq)
  local placed = {}
  for id in pairs(in_lis) do
    placed[id] = true
  end

  for r = 1, #seq do
    local entry = seq[r]
    if not placed[entry.id] then
      local from = index_of_id(working, entry.id)
      if from then
        local target_before = #working + 1
        for k = r + 1, #seq do
          if placed[seq[k].id] then
            local p = index_of_id(working, seq[k].id)
            if p then
              target_before = p
              break
            end
          end
        end
        if target_before ~= from and target_before ~= from + 1 then
          ops[#ops + 1] = { cmd = { "playlist-move", from - 1, target_before - 1 }, kind = "move", id = entry.id }
          local moved = table.remove(working, from)
          local ins = from < target_before and (target_before - 1) or target_before
          table.insert(working, ins, moved)
        end
        placed[entry.id] = true
      end
    end
  end

  -- 3) Yeni öğeleri doğru konuma ekle.
  for i = 1, #desired_items do
    local d = desired_items[i]
    local exists = d.id ~= nil and index_of_id(working, d.id) ~= nil
    if not exists then
      local target_idx = i - 1
      local cmd
      if target_idx >= #working then
        cmd = { "loadfile", d.path, "append" }
      else
        cmd = { "loadfile", d.path, "insert-at", target_idx }
      end
      ops[#ops + 1] = { cmd = cmd, kind = "insert", desired_ref = d }
      table.insert(working, math.min(i, #working + 1), { id = nil, path = d.path, desired_ref = d })
    end
  end

  return ops, working, removed_ids
end

local function flush_sync_to_mpv()
  stop_timer(state.sync_timer)
  state.sync_timer = nil

  if not state.sync_dirty then
    return
  end
  if not state.player or state.player.state == "kapali" then
    return
  end
  if state.in_flight_syncs > 0 then
    state.resync_after_inflight = true
    return
  end

  local buf = state.buf
  if not buf or not vim.api.nvim_buf_is_valid(buf) then
    return
  end

  -- `desired` listesini buffer satırları ve `buf_ids`'den kur.
  local lines = vim.api.nvim_buf_get_lines(buf, 0, -1, false)
  local desired = {}
  for row = 1, #lines do
    local path = trim(lines[row])
    if path ~= "" then
      local hint = state.buf_ids[row]
      local id = (hint and hint.path == path) and hint.id or nil
      local entry = { id = id, path = path, row = row }
      state.buf_ids[row] = entry
      desired[#desired + 1] = entry
    else
      state.buf_ids[row] = nil
    end
  end
  for row = #lines + 1, #state.buf_ids do
    state.buf_ids[row] = nil
  end

  state.sync_dirty = false

  local ops, new_working, removed_ids = build_playlist_diff(state.mpv_items, desired)
  if #ops == 0 then
    render_ui()
    return
  end

  -- Gerçekten silinen id'leri havuzdan çıkar.
  if next(removed_ids) then
    local next_pool = {}
    for i = 1, #state.deleted_pool do
      local p = state.deleted_pool[i]
      if not removed_ids[p.id] then
        next_pool[#next_pool + 1] = p
      end
    end
    state.deleted_pool = next_pool
  end

  state.mpv_items = new_working
  state.in_flight_syncs = state.in_flight_syncs + #ops

  for i = 1, #ops do
    local op = ops[i]
    state.player:command(op.cmd, function(err, data)
      state.in_flight_syncs = math.max(0, state.in_flight_syncs - 1)
      if not err and op.kind == "insert" and type(data) == "table" and type(data.playlist_entry_id) == "number" then
        local new_id = math.floor(data.playlist_entry_id)
        op.desired_ref.id = new_id
        for j = 1, #state.mpv_items do
          if state.mpv_items[j].desired_ref == op.desired_ref then
            state.mpv_items[j].id = new_id
            state.mpv_items[j].desired_ref = nil
            break
          end
        end
      end
      if state.in_flight_syncs == 0 then
        if state.resync_after_inflight or state.sync_dirty then
          state.resync_after_inflight = false
          flush_sync_to_mpv()
        else
          render_ui()
        end
      end
    end)
  end

  render_ui()
end

local function schedule_sync()
  state.sync_dirty = true
  if not state.sync_timer then
    state.sync_timer = uv.new_timer()
  end
  state.sync_timer:stop()
  state.sync_timer:start(SYNC_DEBOUNCE_MS, 0, function()
    vim.schedule(function()
      flush_sync_to_mpv()
    end)
  end)
end

local function push_deleted(entry)
  if not entry or entry.id == nil then
    return
  end
  state.deleted_pool[#state.deleted_pool + 1] = { id = entry.id, path = entry.path }
  if #state.deleted_pool > MAX_DELETED_POOL then
    table.remove(state.deleted_pool, 1)
  end
end

local function pop_deleted(path)
  for i = #state.deleted_pool, 1, -1 do
    if state.deleted_pool[i].path == path then
      return table.remove(state.deleted_pool, i)
    end
  end
  return nil
end

local function on_buf_lines(_, buf, _, firstline, lastline, new_lastline)
  if buf ~= state.buf then
    return
  end
  conceal_dirs(firstline, new_lastline)
  if state.suppress_buf_sync then
    return
  end

  local ok, new_lines = pcall(vim.api.nvim_buf_get_lines, buf, firstline, new_lastline, false)
  if not ok or type(new_lines) ~= "table" then
    return
  end

  local old_slice = {}
  local old_n = lastline - firstline
  for i = 1, old_n do
    old_slice[i] = state.buf_ids[firstline + i]
  end

  local new_n = #new_lines
  local new_paths = {}
  for i = 1, new_n do
    new_paths[i] = trim(new_lines[i])
  end

  local new_slice = {}

  -- Ortak önek.
  local p = 0
  while p < old_n and p < new_n do
    local oe = old_slice[p + 1]
    local np = new_paths[p + 1]
    if (oe == nil and np == "") or (oe ~= nil and oe.path == np) then
      new_slice[p + 1] = oe
      p = p + 1
    else
      break
    end
  end

  -- Ortak sonek.
  local s = 0
  while s < (old_n - p) and s < (new_n - p) do
    local oe = old_slice[old_n - s]
    local np = new_paths[new_n - s]
    if (oe == nil and np == "") or (oe ~= nil and oe.path == np) then
      new_slice[new_n - s] = oe
      s = s + 1
    else
      break
    end
  end

  -- Orta dilimdeki mevcut id'leri koru; çalan parçaya öncelik ver.
  local unmatched_old = {}
  for i = p + 1, old_n - s do
    local oe = old_slice[i]
    if oe and oe.id ~= nil then
      unmatched_old[#unmatched_old + 1] = oe
    end
  end

  local function take_matching_old(path)
    local fallback_idx = nil
    for k = 1, #unmatched_old do
      if unmatched_old[k].path == path then
        if state.playing_id ~= nil and unmatched_old[k].id == state.playing_id then
          return table.remove(unmatched_old, k)
        end
        if not fallback_idx then
          fallback_idx = k
        end
      end
    end
    if fallback_idx then
      return table.remove(unmatched_old, fallback_idx)
    end
    return nil
  end

  for i = p + 1, new_n - s do
    local np = new_paths[i]
    if np ~= "" then
      local matched = take_matching_old(np)
      if matched then
        new_slice[i] = { id = matched.id, path = np }
      else
        local revived = pop_deleted(np)
        if revived then
          new_slice[i] = { id = revived.id, path = np }
        else
          new_slice[i] = { id = nil, path = np }
        end
      end
    else
      new_slice[i] = nil
    end
  end

  -- Eşleşmeyen eski girdileri `dd` -> `p` eşlemesi için havuza al.
  for k = 1, #unmatched_old do
    push_deleted(unmatched_old[k])
  end

  local updated = {}
  for i = 1, firstline do
    updated[#updated + 1] = state.buf_ids[i]
  end
  for i = 1, new_n do
    updated[#updated + 1] = new_slice[i]
  end
  for i = lastline + 1, #state.buf_ids do
    updated[#updated + 1] = state.buf_ids[i]
  end
  state.buf_ids = updated

  schedule_sync()
end

local function on_write_cmd(ev)
  flush_sync_to_mpv()
  local buf = state.buf
  if not buf or not vim.api.nvim_buf_is_valid(buf) then
    return
  end

  local target = ev.file
  if type(target) == "string" and target ~= "" and not vim.startswith(target, "nvgui://") then
    local lines = vim.api.nvim_buf_get_lines(buf, 0, -1, false)
    local out = { "#EXTM3U" }
    for i = 1, #lines do
      local path = trim(lines[i])
      if path ~= "" then
        out[#out + 1] = path
      end
    end
    if vim.v.cmdbang ~= 1 and uv.fs_stat(target) then
      notify_err("dosya zaten var (üzerine yazmak için :w!): " .. target)
      return
    end
    local f, err = io.open(target, "wb")
    if not f then
      notify_err("çalma listesi kaydedilemedi: " .. tostring(err))
      return
    end
    f:write(table.concat(out, "\n") .. "\n")
    f:close()
    vim.bo[buf].modified = false
    notify_info("kaydedildi: " .. target)
    return
  end

  vim.bo[buf].modified = false
  notify_info("çalma listesi güncellendi")
end

local function install_keymaps(buf)
  local function map(lhs, fn, desc)
    vim.keymap.set("n", lhs, fn, {
      buffer = buf,
      silent = true,
      nowait = true,
      desc = "nvgui music: " .. desc,
    })
  end

  map("<CR>", function()
    flush_sync_to_mpv()
    local row = vim.api.nvim_win_get_cursor(0)[1]
    local target = 0
    for r = 1, row - 1 do
      if state.buf_ids[r] and state.buf_ids[r].path ~= "" then
        target = target + 1
      end
    end
    if state.buf_ids[row] and state.buf_ids[row].path ~= "" then
      M.play_index(target)
    end
  end, "parçayı çal")

  map("<Space>", function()
    M.pause()
  end, "duraklat/sürdür")

  map("h", function()
    M.seek(-5)
  end, "5 sn geri")
  map("<Left>", function()
    M.seek(-5)
  end, "5 sn geri")
  map("l", function()
    M.seek(5)
  end, "5 sn ileri")
  map("<Right>", function()
    M.seek(5)
  end, "5 sn ileri")
  map("H", function()
    M.seek(-60)
  end, "60 sn geri")
  map("L", function()
    M.seek(60)
  end, "60 sn ileri")

  map("<", function()
    M.prev()
  end, "önceki parça")
  map(">", function()
    M.next()
  end, "sonraki parça")

  map("+", function()
    M.volume(math.min(130, state.volume + 5))
  end, "ses artır")
  map("-", function()
    M.volume(math.max(0, state.volume - 5))
  end, "ses azalt")
  map("m", function()
    M.toggle_mute()
  end, "sessiz")
  map("r", function()
    M.cycle_repeat()
  end, "tekrar modu")
  map("s", function()
    M.toggle_shuffle()
  end, "karıştır")
  map("q", function()
    M.close_window()
  end, "pencereyi kapat")
end

local function ensure_leave_autocmd()
  if state.leave_ready then
    return
  end
  state.leave_ready = true
  vim.api.nvim_create_autocmd("VimLeavePre", {
    group = vim.api.nvim_create_augroup("nvgui_music_leave", { clear = true }),
    callback = function()
      cleanup_cover_tmp()
    end,
  })
end

local function ensure_buffer()
  if state.buf and vim.api.nvim_buf_is_valid(state.buf) then
    return state.buf
  end

  local buf = vim.api.nvim_create_buf(true, false)
  vim.bo[buf].buftype = "acwrite"
  vim.bo[buf].bufhidden = "hide"
  vim.bo[buf].swapfile = false
  vim.bo[buf].buflisted = true
  vim.bo[buf].filetype = "nvgui-music"
  vim.bo[buf].modifiable = true
  vim.bo[buf].modeline = false
  pcall(vim.api.nvim_buf_set_name, buf, "nvgui://music")

  state.buf = buf
  state.augroup = vim.api.nvim_create_augroup("nvgui_music_buf_" .. buf, { clear = true })

  vim.api.nvim_create_autocmd("BufWriteCmd", {
    group = state.augroup,
    buffer = buf,
    callback = on_write_cmd,
  })

  vim.api.nvim_create_autocmd("WinClosed", {
    group = state.augroup,
    callback = function()
      vim.schedule(function()
        if not find_music_win_in_tab() then
          close_cover_window()
        end
      end)
    end,
  })

  vim.api.nvim_create_autocmd("BufWinLeave", {
    group = state.augroup,
    buffer = buf,
    callback = function()
      vim.schedule(function()
        if not find_music_win_in_tab() then
          close_cover_window()
        end
      end)
    end,
  })

  vim.api.nvim_create_autocmd("BufWipeout", {
    group = state.augroup, buffer = buf,
    callback = function()
      if state.buf == buf then
        state.buf = nil
        M.close()
      end
    end,
  })
  install_keymaps(buf)

  if state.attached_buf ~= buf then
    state.attached_buf = buf
    vim.api.nvim_buf_attach(buf, false, {
      on_lines = on_buf_lines,
      on_detach = function()
        if state.attached_buf == buf then
          state.attached_buf = nil
        end
      end,
    })
  end

  if #state.mpv_items > 0 then
    sync_buffer_from_mpv_items()
  else
    render_ui()
  end

  return buf
end

local function configure_music_window(win)
  if not win or not vim.api.nvim_win_is_valid(win) then
    return
  end
  pcall(function()
    vim.wo[win].conceallevel = 2
    vim.wo[win].concealcursor = "nc"
    vim.wo[win].signcolumn = "yes:1"
    vim.wo[win].wrap = false
  end)
end

local function ensure_player(opts)
  opts = opts or {}
  if state.player and state.player.state ~= "kapali" then
    return state.player
  end

  ensure_leave_autocmd()

  local launcher = opts.launcher or state.last_launcher
  if opts.launcher then
    state.last_launcher = opts.launcher
  end

  local bin = require("nvgui").get_config().music.mpris and require("nvgui.mpris").binary()
  local ok, p_or_err = pcall(mpv.new, {
    mpris = bin ~= nil and bin ~= false,
    kind = "audio",
    cmd = opts.cmd,
    args = opts.args,
    volume = opts.volume,
    launcher = launcher,
    connect_timeout_ms = opts.connect_timeout_ms,
    retry_interval_ms = opts.retry_interval_ms,
  })
  if not ok then
    notify_err(tostring(p_or_err))
    return nil
  end

  local p = p_or_err
  state.player = p
  state.mpv_state = p.state

  p:on("state", function(new_state)
    state.mpv_state = new_state
    render_ui()
  end)

  p:observe("pause", function(val)
    if type(val) == "boolean" then
      state.paused = val
      render_ui()
    end
  end)
  p:observe("time-pos", function(val)
    local prev = math.floor(state.time_pos)
    state.time_pos = is_finite(val) and math.max(0, val) or 0
    if math.floor(state.time_pos) ~= prev then
      render_ui()
    end
  end)
  p:observe("duration", function(val)
    state.duration = is_finite(val) and math.max(0, val) or 0
    render_ui()
  end)
  p:observe("volume", function(val)
    if is_finite(val) then
      state.volume = val
      render_ui()
    end
  end)
  p:observe("mute", function(val)
    if type(val) == "boolean" then
      state.mute = val
      render_ui()
    end
  end)
  p:observe("loop-file", function(val)
    state.loop_file = val == "inf" and "inf" or "no"
    render_ui()
  end)
  p:observe("loop-playlist", function(val)
    state.loop_playlist = val == "inf" and "inf" or "no"
    render_ui()
  end)
  p:observe("media-title", function(val)
    state.media_title = type(val) == "string" and val or nil
    render_ui()
  end)
  p:observe("path", function(val)
    local next_path = type(val) == "string" and val or nil
    if next_path ~= state.current_path then
      state.play_gen = state.play_gen + 1
      state.current_path = next_path
      update_cover_art(false)
    end
    render_ui()
  end)
  p:observe("playlist-pos", function(val)
    state.playing_pos = is_finite(val) and math.floor(val) or -1
    if state.playing_pos >= 0 and state.mpv_items[state.playing_pos + 1] then
      state.playing_id = state.mpv_items[state.playing_pos + 1].id
    elseif state.playing_pos < 0 then
      state.playing_id = nil
    end
    render_ui()
  end)
  p:observe("playlist", function(val)
    if type(val) ~= "table" then
      return
    end
    local items = {}
    local playing_pos = -1
    local playing_id = nil
    for i = 1, #val do
      local entry = val[i]
      if type(entry) == "table" and type(entry.filename) == "string" and entry.filename ~= "" then
        local id = type(entry.id) == "number" and math.floor(entry.id) or nil
        items[#items + 1] = { id = id, path = entry.filename }
        if entry.current or entry.playing then
          playing_pos = #items - 1
          playing_id = id
        end
      end
    end
    if playing_pos >= 0 then
      state.playing_pos = playing_pos
      state.playing_id = playing_id
    end
    if not state.sync_dirty and state.in_flight_syncs == 0 then
      state.mpv_items = items
      if state.buf and vim.api.nvim_buf_is_valid(state.buf) then
        sync_buffer_from_mpv_items()
      end
    end
    render_ui()
  end)

  state.publish = bin and require("nvgui.mpris").attach(state, bin) or nil
  return p
end

local function parse_m3u(path)
  local f = io.open(path, "rb")
  if not f then
    notify_err("m3u dosyası okunamadı: " .. path)
    return {}
  end
  local content = f:read("*a") or ""
  f:close()

  local base_dir = vim.fn.fnamemodify(path, ":p:h")
  local out = {}
  for raw_line in (content .. "\n"):gmatch("([^\n]*)\n") do
    local line = trim(raw_line)
    if line ~= "" and not vim.startswith(line, "#") then
      if is_url(line) or vim.startswith(line, "/") then
        out[#out + 1] = line
      else
        out[#out + 1] = vim.fn.fnamemodify(base_dir .. "/" .. line, ":p")
      end
    end
  end
  return out
end

local function scan_dir(dir, out, depth)
  if depth > MAX_SCAN_DEPTH or #out >= MAX_SCAN_FILES then
    return
  end
  local fd = uv.fs_scandir(dir)
  if not fd then
    return
  end
  local files = {}
  local subdirs = {}
  while true do
    local name, typ = uv.fs_scandir_next(fd)
    if not name then
      break
    end
    if not vim.startswith(name, ".") then
      local full = dir .. "/" .. name
      if typ == nil then
        local st = uv.fs_stat(full)
        typ = st and st.type or nil
      end
      if typ == "directory" then
        subdirs[#subdirs + 1] = full
      elseif typ == "file" and AUDIO_EXTS[ext_of(name)] then
        files[#files + 1] = full
      end
    end
  end
  table.sort(files)
  table.sort(subdirs)
  for i = 1, #files do
    if #out >= MAX_SCAN_FILES then
      return
    end
    out[#out + 1] = files[i]
  end
  for i = 1, #subdirs do
    if #out >= MAX_SCAN_FILES then
      return
    end
    scan_dir(subdirs[i], out, depth + 1)
  end
end

local function expand_inputs(raw_items)
  local tracks = {}
  if type(raw_items) ~= "table" then
    return tracks
  end
  for i = 1, #raw_items do
    local raw = raw_items[i]
    if type(raw) == "string" and raw ~= "" then
      if is_url(raw) then
        tracks[#tracks + 1] = raw
      else
        local abs = mpv.local_path(raw)
        local st = uv.fs_stat(abs)
        if st and st.type == "directory" then
          scan_dir(abs, tracks, 0)
        elseif ext_of(abs) == "m3u" or ext_of(abs) == "m3u8" then
          local parsed = parse_m3u(abs)
          for j = 1, #parsed do
            tracks[#tracks + 1] = parsed[j]
          end
        else
          tracks[#tracks + 1] = abs
        end
      end
    end
  end
  return tracks
end

local function append_tracks(tracks)
  if #tracks == 0 then
    return
  end
  local p = state.player
  if not p then
    return
  end
  local buf = ensure_buffer()
  local was_empty = #state.mpv_items == 0
  local start_flag = was_empty and "append-play" or "append"
  local gen = state.play_gen

  local added = {}
  state.in_flight_syncs = state.in_flight_syncs + #tracks
  for i = 1, #tracks do
    local item = { id = nil, path = tracks[i] }
    state.mpv_items[#state.mpv_items + 1] = item
    state.buf_ids[#state.buf_ids + 1] = item
    added[#added + 1] = item
    local flag = (i == 1) and start_flag or "append"
    p:command({ "loadfile", tracks[i], flag }, function(err, data)
      state.in_flight_syncs = math.max(0, state.in_flight_syncs - 1)
      if not err and type(data) == "table" and type(data.playlist_entry_id) == "number" then
        item.id = math.floor(data.playlist_entry_id)
        -- Uçuşta stop/play_index/close/path geldiyse eski yanıt durumu ezmesin.
        if was_empty and i == 1 and state.play_gen == gen then
          state.playing_pos = 0
          state.playing_id = item.id
          state.current_path = item.path
          update_cover_art(false)
        end
      end
      if state.in_flight_syncs == 0 then
        if state.resync_after_inflight or state.sync_dirty then
          state.resync_after_inflight = false
          flush_sync_to_mpv()
        else
          render_ui()
        end
      else
        render_ui()
      end
    end)
  end

  if buf and vim.api.nvim_buf_is_valid(buf) then
    local lines = {}
    local ids = {}
    for i = 1, #state.mpv_items do
      lines[i] = state.mpv_items[i].path
      ids[i] = state.mpv_items[i]
    end
    write_buffer_lines(lines, ids)
  end
end

function M.workspace(buf)
  if buf == state.buf then return state.current_path or (state.mpv_items[1] or {}).path end
end

function M.open(items, opts)
  opts = opts or {}
  local p = ensure_player(opts)
  if not p then
    return nil
  end
  local buf = ensure_buffer()

  local existing_win = find_music_win_in_tab()
  if existing_win then
    vim.api.nvim_set_current_win(existing_win)
    configure_music_window(existing_win)
  elseif opts.open_window ~= false then
    vim.cmd("split")
    local win = vim.api.nvim_get_current_win()
    vim.api.nvim_win_set_buf(win, buf)
    configure_music_window(win)
  end

  if type(items) == "table" and #items > 0 then
    local tracks = expand_inputs(items)
    if #tracks == 0 then
      notify_err("çalınacak ses dosyası bulunamadı")
    else
      append_tracks(tracks)
    end
  end

  update_cover_art(false)
  render_ui()
  return buf
end

function M.play_index(idx)
  local p = ensure_player()
  if not p then
    return false
  end
  local n = math.floor(tonumber(idx) or 0)
  if n < 0 then
    n = 0
  end
  state.play_gen = state.play_gen + 1
  p:command({ "playlist-play-index", n })
  p:set("pause", false)
  return true
end

function M.pause()
  local p = ensure_player()
  if not p then
    return false
  end
  p:command({ "cycle", "pause" })
  return true
end

function M.next()
  local p = ensure_player()
  if not p then
    return false
  end
  p:command({ "playlist-next" })
  return true
end

function M.prev()
  local p = ensure_player()
  if not p then
    return false
  end
  p:command({ "playlist-prev" })
  return true
end

function M.stop()
  local p = state.player
  if not p or p.state == "kapali" then
    return false
  end
  p:command({ "stop", "keep-playlist" })
  state.play_gen = state.play_gen + 1
  state.paused = false
  state.time_pos = 0
  state.duration = 0
  state.playing_pos = -1
  state.playing_id = nil
  state.current_path, state.art = nil, nil
  state.media_title = nil
  close_cover_window()
  cleanup_cover_tmp()
  render_ui()
  if state.publish then state.publish() end
  return true
end

function M.volume(n)
  local v = tonumber(n)
  if not is_finite(v) then
    notify_err("geçersiz ses değeri: " .. tostring(n))
    return false
  end
  v = math.max(0, math.min(130, v))
  local p = ensure_player()
  if not p then
    return false
  end
  state.volume = v
  p:set("volume", v)
  render_ui()
  return true
end

function M.seek(delta)
  local n = tonumber(delta)
  if not is_finite(n) then
    notify_err("geçersiz sarma değeri: " .. tostring(delta))
    return false
  end
  local p = ensure_player()
  if not p then
    return false
  end
  p:command({ "seek", n, "relative" })
  return true
end

function M.toggle_mute()
  local p = ensure_player()
  if not p then
    return false
  end
  p:command({ "cycle", "mute" })
  return true
end

function M.cycle_repeat()
  local p = ensure_player()
  if not p then
    return false
  end
  if state.loop_file ~= "inf" and state.loop_playlist ~= "inf" then
    state.loop_file = "inf"
    state.loop_playlist = "no"
  elseif state.loop_file == "inf" then
    state.loop_file = "no"
    state.loop_playlist = "inf"
  else
    state.loop_file = "no"
    state.loop_playlist = "no"
  end
  p:set("loop-file", state.loop_file)
  p:set("loop-playlist", state.loop_playlist)
  render_ui()
  return true
end

function M.toggle_shuffle()
  local p = ensure_player()
  if not p then
    return false
  end
  flush_sync_to_mpv()
  if state.publish then state.publish() end
  if state.shuffle then
    state.shuffle = false
    p:command({ "playlist-unshuffle" })
  else
    state.shuffle = true
    p:command({ "playlist-shuffle" })
  end
  p:command({ "get_property", "playlist" }, function(err, data)
    if not err and type(data) == "table" and not state.sync_dirty and state.in_flight_syncs == 0 then
      local items = {}
      for i = 1, #data do
        local entry = data[i]
        if type(entry) == "table" and type(entry.filename) == "string" and entry.filename ~= "" then
          local id = type(entry.id) == "number" and math.floor(entry.id) or nil
          items[#items + 1] = { id = id, path = entry.filename }
        end
      end
      state.mpv_items = items
      if state.buf and vim.api.nvim_buf_is_valid(state.buf) then
        sync_buffer_from_mpv_items()
      end
    end
  end)
  render_ui()
  return true
end

--- Müzik penceresini kapatır; çalma sürer.
function M.close_window()
  close_cover_window()
  local win = find_music_win_in_tab()
  if not win or not vim.api.nvim_win_is_valid(win) then
    return false
  end
  local wins = vim.api.nvim_tabpage_list_wins(0)
  if #wins > 1 then
    pcall(vim.api.nvim_win_close, win, false)
  else
    -- Son pencereyse buffer'ı gizle (müzik sürer).
    local alt = vim.fn.bufnr("#")
    if alt > 0 and alt ~= state.buf and vim.api.nvim_buf_is_valid(alt) then
      pcall(vim.api.nvim_win_set_buf, win, alt)
    else
      local scratch = vim.api.nvim_create_buf(false, true)
      pcall(vim.api.nvim_win_set_buf, win, scratch)
    end
  end
  return true
end

--- Testler ve tam kapatma için mpv sürecini ve buffer durumunu temizler.
function M.close()
  stop_timer(state.sync_timer)
  state.sync_timer = nil
  close_cover_window()
  cleanup_cover_tmp()
  if state.player then
    pcall(state.player.close, state.player)
    state.player = nil
  end
  state.play_gen = state.play_gen + 1
  state.publish, state.art, state.shuffle = nil, nil, false
  state.mpv_state = "kapali"
  state.mpv_items = {}
  state.buf_ids = {}
  state.deleted_pool = {}
  state.sync_dirty = false
  state.in_flight_syncs = 0
  state.resync_after_inflight = false
  state.playing_pos = -1
  state.playing_id = nil
  state.current_path = nil
  state.media_title = nil
  state.paused = false
  state.time_pos = 0
  state.duration = 0
  state.cover_track = nil
  state.cover_path = nil
  state.last_launcher = nil
  if state.augroup then
    pcall(vim.api.nvim_del_augroup_by_id, state.augroup)
    state.augroup = nil
  end
  if state.buf and vim.api.nvim_buf_is_valid(state.buf) then
    pcall(vim.api.nvim_buf_delete, state.buf, { force = true })
  end
  state.buf = nil
  state.attached_buf = nil
end

function M.command(args)
  args = args or {}
  if #args == 0 then
    return M.open()
  end

  local sub = args[1]
  local sub_exists = vim.fn.filereadable(sub) == 1 or vim.fn.isdirectory(sub) == 1

  if not sub_exists then
    if sub == "pause" and #args == 1 then
      return M.pause()
    elseif sub == "next" and #args == 1 then
      return M.next()
    elseif sub == "prev" and #args == 1 then
      return M.prev()
    elseif sub == "stop" and #args == 1 then
      return M.stop()
    elseif sub == "volume" and #args == 2 then
      return M.volume(args[2])
    elseif sub == "seek" and #args == 2 then
      return M.seek(args[2])
    end
  end

  return M.open(args)
end

function M._flush_sync()
  flush_sync_to_mpv()
end

return M