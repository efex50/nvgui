-- Tek bir mpv süreci ve JSON IPC (`--input-ipc-server`) sarmalayıcısı.
local deps = require("nvgui.deps")
local M = {}

local uv = vim.uv or vim.loop

local DEFAULT_CONNECT_TIMEOUT_MS = 5000
local DEFAULT_RETRY_INTERVAL_MS = 10
local DEFAULT_MAX_LINE_BYTES = 1024 * 1024
-- Büyük bir klasör, mpv bağlanmadan eklenebilir.
local MAX_QUEUE = 50000
local MAX_UNIX_PATH = 104
local DIR_MODE = tonumber("700", 8)
local QUIT_WAIT_MS = 200

local INTERNAL_OBSERVED_PROPS = {
  "path",
  "time-pos",
  "pause",
  "volume",
  "mute",
  "speed",
  "loop-file",
  "loop-playlist",
  "playlist",
  "playlist-pos",
}

local VALID_KINDS = {
  audio = true,
  video = true,
}

local config = {
  cmd = "mpv",
  args = {},
  pause_hidden = true,
  prewarm = true,
  volume = nil,
  autoplay_next = false,
}

local active_instances = {}
local vim_leave_ready = false
local sock_seq = 0
local random_seeded = false

local function is_finite(x)
  return type(x) == "number" and x == x and x ~= math.huge and x ~= -math.huge
end

local function copy_list(list)
  local out = {}
  if type(list) ~= "table" then
    return out
  end
  for i = 1, #list do
    out[i] = list[i]
  end
  return out
end

local function validate_string_list(list, label)
  if type(list) ~= "table" then
    error("nvgui mpv: " .. label .. " bir dize dizisi olmalı", 3)
  end
  local out = {}
  for i = 1, #list do
    if type(list[i]) ~= "string" then
      error("nvgui mpv: " .. label .. "[" .. tostring(i) .. "] dize olmalı", 3)
    end
    out[i] = list[i]
  end
  return out
end

local function safe_call(fn, ...)
  if type(fn) ~= "function" then
    return
  end
  local ok, err = pcall(fn, ...)
  if not ok then
    vim.schedule(function()
      vim.notify("nvgui mpv: geri çağrı hatası: " .. tostring(err), vim.log.levels.ERROR)
    end)
  end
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

local function close_handle(handle)
  if not handle then
    return
  end
  pcall(function()
    if not handle:is_closing() then
      handle:close()
    end
  end)
end

local function choose_runtime_base()
  local xdg = vim.env.XDG_RUNTIME_DIR
  if type(xdg) == "string" and xdg ~= "" then
    local st = uv.fs_stat(xdg)
    if st and st.type == "directory" and #xdg + 36 <= MAX_UNIX_PATH then
      return xdg
    end
  end
  return "/tmp"
end

local function create_private_dir()
  if not random_seeded then
    random_seeded = true
    local seed = (uv.hrtime() % 2147483647) + vim.fn.getpid()
    math.randomseed(seed)
  end
  local base = choose_runtime_base()
  local pid = vim.fn.getpid()
  for _ = 1, 16 do
    sock_seq = sock_seq + 1
    local rnd = math.random(0, 0xFFFFFF)
    local dir = string.format("%s/nvgui-mpv-%d-%d-%06x", base, pid, sock_seq, rnd)
    if #dir + 2 <= MAX_UNIX_PATH then
      local ok = uv.fs_mkdir(dir, DIR_MODE)
      if ok then
        uv.fs_chmod(dir, DIR_MODE)
        return dir
      end
    end
  end
  error("nvgui mpv: özel IPC soket dizini oluşturulamadı", 3)
end

local function unlink_quiet(path)
  if type(path) == "string" and path ~= "" then
    pcall(uv.fs_unlink, path)
  end
end

local function rmdir_quiet(dir)
  if type(dir) == "string" and dir ~= "" then
    pcall(uv.fs_rmdir, dir)
  end
end

local function ensure_vim_leave_autocmd()
  if vim_leave_ready then
    return
  end
  vim_leave_ready = true
  vim.api.nvim_create_autocmd("VimLeavePre", {
    group = vim.api.nvim_create_augroup("nvgui_mpv_cleanup", { clear = true }),
    callback = function()
      local snapshot = {}
      for inst in pairs(active_instances) do
        snapshot[#snapshot + 1] = inst
      end
      for i = 1, #snapshot do
        snapshot[i]:close({ sync = true })
      end
    end,
  })
end

local function build_argv(self, sock_path)
  local argv = { self._cmd }
  if self.kind == "audio" then
    argv[#argv + 1] = "--no-video"
    argv[#argv + 1] = "--idle"
    argv[#argv + 1] = "--no-terminal"
  else
    -- İlk kareyi beklemeden pencere açılır; bölme boş kalmaz.
    argv[#argv + 1] = "--force-window=immediate"
    -- Liste bitince son kare duraklatılmış kalır.
    argv[#argv + 1] = "--keep-open=yes"
    -- Boyutu Neovim penceresi belirler; mpv videoya göre büyütüp taşırmasın.
    argv[#argv + 1] = "--auto-window-resize=no"
    argv[#argv + 1] = "--keepaspect-window=no"
    argv[#argv + 1] = "--idle"
    argv[#argv + 1] = "--no-terminal"
    argv[#argv + 1] = "--osc=no"
    argv[#argv + 1] = "--input-default-bindings=no"
    argv[#argv + 1] = "--hwdec=auto-safe"
    if self._save_position then
      argv[#argv + 1] = "--save-position-on-quit"
    end
    if type(self._watch_later_dir) == "string" and self._watch_later_dir ~= "" then
      argv[#argv + 1] = "--watch-later-dir=" .. self._watch_later_dir
    end
  end

  argv[#argv + 1] = "--input-ipc-server=" .. sock_path

  if self._initial_volume ~= nil then
    argv[#argv + 1] = "--volume=" .. tostring(self._initial_volume)
  end

  for i = 1, #self._extra_args do
    argv[#argv + 1] = self._extra_args[i]
  end
  for i = 1, #self._user_args do
    local arg = self._user_args[i]
    if not (self._mpris and arg:lower():match("^%-%-scripts?[^=]*=.*mpris")) then
      argv[#argv + 1] = arg
    end
  end
  if self._mpris then
    -- mpv tek bir otomatik betiği dışlayamaz. Bu müzik sürecinde tuşların tek sahibi MPRIS.
    argv[#argv + 1] = "--input-media-keys=no"
    argv[#argv + 1] = "--load-scripts=no"
  end
  -- Dosyalar komut satırında verilince mpv, IPC bağlanmadan açmaya başlar.
  local files = self._initial_files
  self._initial_files = nil
  if files then
    argv[#argv + 1] = "--"
    vim.list_extend(argv, files)
  end
  return argv
end

local function terminate_proc(proc, sync)
  if not proc then
    return
  end
  if type(proc.close) == "function" then
    pcall(proc.close, proc)
    return
  end
  if type(proc.kill) == "function" then
    pcall(proc.kill, proc, "sigterm")
    if sync and type(proc.wait) == "function" then
      local ok, res = pcall(proc.wait, proc, QUIT_WAIT_MS)
      if not ok or (type(res) == "table" and res.code == nil and res.signal == nil) then
        pcall(proc.kill, proc, "sigkill")
        pcall(proc.wait, proc, 100)
      end
    end
  end
end

local function update_resume_prop(resume, name, value)
  if value == vim.NIL then
    value = nil
  end
  if name == "path" then
    if type(value) == "string" and value ~= "" then
      resume.path = value
    end
  elseif name == "time-pos" then
    if is_finite(value) and value >= 0 then
      resume.time_pos = value
    end
  elseif name == "pause" then
    if type(value) == "boolean" then
      resume.pause = value
    end
  elseif name == "volume" then
    if is_finite(value) then
      resume.volume = value
    end
  elseif name == "mute" then
    if type(value) == "boolean" then
      resume.mute = value
    end
  elseif name == "speed" then
    if is_finite(value) and value > 0 then
      resume.speed = value
    end
  elseif name == "loop-file" then
    if value == "inf" or value == "no" or type(value) == "boolean" then
      resume.loop_file = value == "inf" and "inf" or "no"
    end
  elseif name == "loop-playlist" then
    if value == "inf" or value == "no" or type(value) == "boolean" then
      resume.loop_playlist = value == "inf" and "inf" or "no"
    end
  elseif name == "playlist-pos" then
    if is_finite(value) then
      resume.playlist_pos = math.floor(value)
    end
  elseif name == "playlist" then
    if type(value) == "table" then
      local list = {}
      for i = 1, #value do
        local item = value[i]
        if type(item) == "table" and type(item.filename) == "string" and item.filename ~= "" then
          list[#list + 1] = { filename = item.filename }
        end
      end
      resume.playlist = list
    end
  end
end

local Mpv = {}
Mpv.__index = Mpv

function Mpv:_emit(event, ...)
  local list = self._event_listeners[event]
  if not list or #list == 0 then
    return
  end
  local snap = copy_list(list)
  for i = 1, #snap do
    safe_call(snap[i], ...)
  end
end

function Mpv:_set_state(new_state, info)
  if self.state == new_state then
    return
  end
  self.state = new_state
  self:_emit("state", new_state, info or {})
end

function Mpv:_fail_all(reason)
  local pending = self._pending
  self._pending = {}
  for _, entry in pairs(pending) do
    safe_call(entry.cb, reason, nil)
  end

  local queue = self._queue
  self._queue = {}
  for i = 1, #queue do
    safe_call(queue[i].cb, reason, nil)
  end
end

function Mpv:_write_raw(cmd_args, cb)
  if not self._connected or not self._pipe or self._pipe:is_closing() then
    return false
  end
  self._next_req_id = self._next_req_id + 1
  local req_id = self._next_req_id
  local payload = { command = cmd_args, request_id = req_id }
  local ok_enc, encoded = pcall(vim.json.encode, payload)
  if not ok_enc then
    safe_call(cb, "komut JSON olarak kodlanamadı: " .. tostring(encoded), nil)
    return false
  end
  if cb then
    self._pending[req_id] = { cb = cb }
  end
  local gen = self._conn_gen
  local ok_write, err_write = pcall(function()
    self._pipe:write(encoded .. "\n", function(werr)
      if not werr then
        return
      end
      vim.schedule(function()
        if gen ~= self._conn_gen then
          return
        end
        self:_handle_disconnect(nil, nil, "yazma hatası: " .. tostring(werr))
      end)
    end)
  end)
  if not ok_write then
    self._pending[req_id] = nil
    safe_call(cb, "sokete yazılamadı: " .. tostring(err_write), nil)
    self:_handle_disconnect(nil, nil, "yazma hatası: " .. tostring(err_write))
    return false
  end
  return true
end

function Mpv:_handle_message(msg)
  if type(msg) ~= "table" then
    return
  end

  if msg.request_id ~= nil then
    local req_id = msg.request_id
    local entry = self._pending[req_id]
    if entry then
      self._pending[req_id] = nil
      local err = nil
      if msg.error ~= nil and msg.error ~= "success" then
        err = tostring(msg.error)
      end
      local data = msg.data
      if data == vim.NIL then
        data = nil
      end
      safe_call(entry.cb, err, data)
    end
    return
  end

  local ev = msg.event
  if type(ev) ~= "string" then
    return
  end

  if ev == "property-change" then
    local name = msg.name
    if type(name) == "string" then
      local val = msg.data
      if val == vim.NIL then
        val = nil
      end
      update_resume_prop(self._resume, name, val)
      local obs = self._observers[name]
      if obs then
        local snap = copy_list(obs.fns)
        for i = 1, #snap do
          safe_call(snap[i], val, name)
        end
      end
    end
  elseif ev == "file-loaded" then
    if self._pending_seek and self._pending_seek > 0 then
      local pos = self._pending_seek
      self._pending_seek = nil
      self:_write_raw({ "seek", pos, "absolute" })
    end
  end

  self:_emit(ev, msg)
end

function Mpv:_handle_read(gen, err, data)
  if gen ~= self._conn_gen or self.state == "kapali" then
    return
  end
  if err then
    self:_handle_disconnect(nil, nil, "okuma hatası: " .. tostring(err))
    return
  end
  if data == nil then
    self:_handle_disconnect(nil, nil, "eof")
    return
  end

  if self._dropping_line then
    local nl = data:find("\n", 1, true)
    if not nl then
      return
    end
    self._dropping_line = false
    data = data:sub(nl + 1)
  end

  self._read_buf = self._read_buf .. data

  while true do
    local nl = self._read_buf:find("\n", 1, true)
    if not nl then
      break
    end
    local line = self._read_buf:sub(1, nl - 1)
    self._read_buf = self._read_buf:sub(nl + 1)
    if #line > self._max_line_bytes then
      self:_emit("error", "mpv IPC satırı boyut sınırını aştı")
    else
      if line:sub(-1) == "\r" then
        line = line:sub(1, -2)
      end
      if line ~= "" then
        local ok, msg = pcall(vim.json.decode, line)
        if ok and type(msg) == "table" then
          self:_handle_message(msg)
        else
          self:_emit("error", "mpv IPC geçersiz JSON satırı")
        end
      end
    end
  end

  if #self._read_buf > self._max_line_bytes then
    self._read_buf = ""
    self._dropping_line = true
    self:_emit("error", "mpv IPC satırı boyut sınırını aştı")
  end
end

function Mpv:_send_resume_commands()
  local r = self._resume
  if r.volume ~= nil then
    self:_write_raw({ "set_property", "volume", r.volume })
  end
  if r.mute ~= nil then
    self:_write_raw({ "set_property", "mute", r.mute })
  end
  if r.speed ~= nil then
    self:_write_raw({ "set_property", "speed", r.speed })
  end
  if r.loop_file ~= nil then
    self:_write_raw({ "set_property", "loop-file", r.loop_file })
  end
  if r.loop_playlist ~= nil then
    self:_write_raw({ "set_property", "loop-playlist", r.loop_playlist })
  end
  if r.pause ~= nil then
    self:_write_raw({ "set_property", "pause", r.pause })
  end

  local seek_pos = (is_finite(r.time_pos) and r.time_pos > 0) and r.time_pos or nil

  if type(r.playlist) == "table" and #r.playlist > 0 then
    for i = 1, #r.playlist do
      self:_write_raw({ "loadfile", r.playlist[i].filename, "append" })
    end
    local idx = (is_finite(r.playlist_pos) and r.playlist_pos >= 0) and math.floor(r.playlist_pos) or 0
    if idx >= #r.playlist then
      idx = #r.playlist - 1
    end
    self._pending_seek = seek_pos
    self:_write_raw({ "playlist-play-index", idx })
  elseif type(r.path) == "string" and r.path ~= "" then
    self._pending_seek = seek_pos
    self:_write_raw({ "loadfile", r.path, "replace" })
  end
end

function Mpv:_on_connected(gen, pipe)
  if gen ~= self._conn_gen or self.state == "kapali" then
    close_handle(pipe)
    return
  end

  stop_timer(self._retry_timer)
  self._retry_timer = nil

  self._pipe = pipe
  self._connected = true
  self._read_buf = ""
  self._dropping_line = false

  local ok_read, err_read = pcall(function()
    pipe:read_start(function(rerr, chunk)
      vim.schedule(function()
        self:_handle_read(gen, rerr, chunk)
      end)
    end)
  end)
  if not ok_read then
    self:_handle_disconnect(nil, nil, "read_start hatası: " .. tostring(err_read))
    return
  end

  -- Tüm iç ve kullanıcı gözlemcilerini kaydet.
  local obs_list = {}
  for name, obs in pairs(self._observers) do
    obs_list[#obs_list + 1] = { id = obs.id, name = name }
  end
  table.sort(obs_list, function(a, b)
    return a.id < b.id
  end)
  for i = 1, #obs_list do
    self:_write_raw({ "observe_property", obs_list[i].id, obs_list[i].name })
  end

  local was_restart = self._need_restore
  self._need_restore = false

  self:_set_state("calisiyor", { restarted = was_restart })

  if was_restart then
    self:_send_resume_commands()
  end

  local queue = self._queue
  self._queue = {}
  for i = 1, #queue do
    self:_write_raw(queue[i].args, queue[i].cb)
  end

  self:_emit("connected", { restarted = was_restart })
end

function Mpv:_schedule_connect_retry(gen, deadline_ms)
  if gen ~= self._conn_gen or self.state == "kapali" then
    return
  end
  if uv.now() >= deadline_ms then
    self:_handle_disconnect(nil, nil, "connect_timeout")
    return
  end
  stop_timer(self._retry_timer)
  local timer = uv.new_timer()
  self._retry_timer = timer
  timer:start(self._retry_interval_ms, 0, function()
    vim.schedule(function()
      if gen ~= self._conn_gen or self.state == "kapali" then
        return
      end
      self:_attempt_connect(gen, deadline_ms)
    end)
  end)
end

function Mpv:_attempt_connect(gen, deadline_ms)
  if gen ~= self._conn_gen or self.state == "kapali" then
    return
  end
  local pipe = uv.new_pipe(false)
  self._connecting_pipe = pipe
  local ok_conn = pcall(function()
    pipe:connect(self._sock_path, function(err)
      vim.schedule(function()
        if self._connecting_pipe == pipe then
          self._connecting_pipe = nil
        end
        if gen ~= self._conn_gen or self.state == "kapali" then
          close_handle(pipe)
          return
        end
        if err then
          close_handle(pipe)
          self:_schedule_connect_retry(gen, deadline_ms)
          return
        end
        self:_on_connected(gen, pipe)
      end)
    end)
  end)
  if not ok_conn then
    if self._connecting_pipe == pipe then
      self._connecting_pipe = nil
    end
    close_handle(pipe)
    self:_schedule_connect_retry(gen, deadline_ms)
  end
end

function Mpv:_handle_disconnect(code, signal, reason)
  if self.state == "kapali" or self.state == "durdu" then
    return
  end

  self._conn_gen = self._conn_gen + 1
  self._connected = false
  self._read_buf = ""
  self._dropping_line = false
  self._pending_seek = nil
  self._need_restore = true

  stop_timer(self._retry_timer)
  self._retry_timer = nil

  close_handle(self._connecting_pipe)
  self._connecting_pipe = nil
  close_handle(self._pipe)
  self._pipe = nil

  local proc = self._proc
  self._proc = nil
  self._proc_gen = self._proc_gen + 1
  terminate_proc(proc, false)

  if self._sock_dir_owned then
    unlink_quiet(self._sock_path)
  end

  local err_msg = reason == "connect_timeout" and "mpv IPC bağlantısı zaman aşımına uğradı"
    or ("mpv durdu" .. (reason and (": " .. tostring(reason)) or ""))

  self:_set_state("durdu", { code = code, signal = signal, reason = reason })
  self:_fail_all(err_msg)
  self:_emit("exit", code, signal)
end

function Mpv:_start()
  if self.state == "kapali" then
    return false
  end

  local missing = self._check_cmd and deps.playback(self._cmd)
  if missing then
    error(missing, 0)
  end

  self._conn_gen = self._conn_gen + 1
  self._proc_gen = self._proc_gen + 1
  local conn_gen = self._conn_gen
  local proc_gen = self._proc_gen

  stop_timer(self._retry_timer)
  self._retry_timer = nil
  close_handle(self._connecting_pipe)
  self._connecting_pipe = nil
  close_handle(self._pipe)
  self._pipe = nil
  self._connected = false

  if self._sock_dir_owned then
    unlink_quiet(self._sock_path)
    self._sock_seq = (self._sock_seq or 0) + 1
    self._sock_path = string.format("%s/s%d", self._sock_dir, self._sock_seq)
  end

  self:_set_state("baslatiliyor", { restarted = self._need_restore })

  local argv = build_argv(self, self._sock_path)
  local on_exit = function(code, signal)
    vim.schedule(function()
      if proc_gen ~= self._proc_gen or self.state == "kapali" then
        return
      end
      self:_handle_disconnect(code, signal, "exit")
    end)
  end

  local proc
  if self._launcher then
    local ok, res = pcall(self._launcher, copy_list(argv), on_exit)
    if not ok then
      self:_handle_disconnect(nil, nil, "launcher hatası: " .. tostring(res))
      error("nvgui mpv: başlatıcı hatası: " .. tostring(res), 3)
    end
    proc = res
  else
    local ok, res = pcall(vim.system, argv, { text = false }, function(obj)
      on_exit(obj and obj.code or nil, obj and obj.signal or nil)
    end)
    if not ok then
      self:_handle_disconnect(nil, nil, "başlatma hatası: " .. tostring(res))
      error("nvgui mpv: başlatılamadı: " .. tostring(res), 3)
    end
    proc = res
  end

  self._proc = proc
  local deadline = uv.now() + self._connect_timeout_ms
  self:_attempt_connect(conn_gen, deadline)
  return true
end

local function ensure_observer_slot(self, prop)
  local obs = self._observers[prop]
  if not obs then
    self._next_obs_id = self._next_obs_id + 1
    obs = { id = self._next_obs_id, fns = {} }
    self._observers[prop] = obs
    if self._connected then
      self:_write_raw({ "observe_property", obs.id, prop })
    end
  end
  return obs
end

--- Kullanıcının verdiği yolu mutlak yapar. `expand()` kullanılmaz: ters tırnaklı ad kabukta çalışırdı.
function M.local_path(raw)
  if raw == "%" then
    raw = vim.api.nvim_buf_get_name(0)
  end
  return vim.fn.fnamemodify(raw, ":p")
end

function Mpv:command(args, cb)
  if type(args) ~= "table" or #args == 0 then
    error("nvgui mpv: command() boş olmayan bir dizi bekler", 2)
  end
  if self.state == "kapali" then
    safe_call(cb, "mpv kapatıldı", nil)
    return false
  end

  local cmd_name = args[1]
  if cmd_name == "quit" and self.state == "durdu" then
    safe_call(cb, nil, nil)
    self:close()
    return true
  end

  -- Komut durumunu yerel özete yansıt (erken çökme kurtarması için).
  if cmd_name == "set_property" and type(args[2]) == "string" then
    update_resume_prop(self._resume, args[2], args[3])
  elseif cmd_name == "loadfile" and type(args[2]) == "string" then
    local flag = args[3]
    if flag == nil or flag == "replace" then
      self._resume.path = args[2]
      self._resume.time_pos = 0
      self._resume.playlist = nil
      self._resume.playlist_pos = nil
    end
  end

  if self.state == "durdu" then
    local ok, err = pcall(self._start, self)
    if not ok then
      safe_call(cb, tostring(err), nil)
      return false
    end
  end

  if self._connected then
    return self:_write_raw(copy_list(args), cb)
  end

  if #self._queue >= MAX_QUEUE then
    safe_call(cb, "mpv komut kuyruğu dolu", nil)
    return false
  end
  self._queue[#self._queue + 1] = { args = copy_list(args), cb = cb }
  return true
end

function Mpv:set(prop, value, cb)
  if type(prop) ~= "string" or prop == "" then
    error("nvgui mpv: set() geçerli bir özellik adı bekler", 2)
  end
  return self:command({ "set_property", prop, value }, cb)
end

function Mpv:observe(prop, fn)
  if type(prop) ~= "string" or prop == "" then
    error("nvgui mpv: observe() geçerli bir özellik adı bekler", 2)
  end
  if type(fn) ~= "function" then
    error("nvgui mpv: observe() fonksiyon bekler", 2)
  end
  local obs = ensure_observer_slot(self, prop)
  obs.fns[#obs.fns + 1] = fn
  return self
end

function Mpv:on(event, fn)
  if type(event) ~= "string" or event == "" then
    error("nvgui mpv: on() geçerli bir olay adı bekler", 2)
  end
  if type(fn) ~= "function" then
    error("nvgui mpv: on() fonksiyon bekler", 2)
  end
  local list = self._event_listeners[event]
  if not list then
    list = {}
    self._event_listeners[event] = list
  end
  list[#list + 1] = fn
  return self
end

function Mpv:close(opts)
  if self.state == "kapali" then
    return
  end
  local sync = type(opts) == "table" and opts.sync == true

  self._conn_gen = self._conn_gen + 1
  self._proc_gen = self._proc_gen + 1
  active_instances[self] = nil

  local pipe = self._pipe
  if self._connected and pipe and not pipe:is_closing() then
    pcall(function()
      pipe:write('{"command":["quit"]}\n')
    end)
  end

  self._connected = false
  self._read_buf = ""
  self._dropping_line = false
  self._pending_seek = nil
  self.state = "kapali"

  stop_timer(self._retry_timer)
  self._retry_timer = nil

  close_handle(self._connecting_pipe)
  self._connecting_pipe = nil
  close_handle(pipe)
  self._pipe = nil

  local proc = self._proc
  self._proc = nil
  terminate_proc(proc, sync)

  if self._sock_dir_owned then
    unlink_quiet(self._sock_path)
    rmdir_quiet(self._sock_dir)
  end

  self:_fail_all("mpv kapatıldı")
  self:_emit("state", "kapali", {})
end

function M.setup(opts)
  if opts ~= nil and type(opts) ~= "table" then
    error("nvgui mpv: setup() tablo bekler", 2)
  end
  opts = opts or {}
  if opts.cmd ~= nil then
    if type(opts.cmd) ~= "string" or opts.cmd == "" then
      error("nvgui mpv: cmd boş olmayan bir dize olmalı", 2)
    end
    config.cmd = opts.cmd
  end
  if opts.args ~= nil then
    config.args = validate_string_list(opts.args, "args")
  end
  if opts.pause_hidden ~= nil then
    config.pause_hidden = opts.pause_hidden == true
  end
  if opts.prewarm ~= nil then
    config.prewarm = opts.prewarm == true
  end
  if opts.autoplay_next ~= nil then
    config.autoplay_next = opts.autoplay_next == true
  end
  if opts.volume ~= nil then
    if opts.volume == vim.NIL then
      config.volume = nil
    elseif is_finite(opts.volume) and opts.volume >= 0 and opts.volume <= 1000 then
      config.volume = opts.volume
    else
      error("nvgui mpv: volume 0 ile 1000 arasında bir sayı olmalı", 2)
    end
  end
  return M
end

function M.get_config()
  return vim.deepcopy(config)
end

function M.new(opts)
  opts = opts or {}
  if type(opts) ~= "table" then
    error("nvgui mpv: new() tablo bekler", 2)
  end
  local kind = opts.kind or "audio"
  if not VALID_KINDS[kind] then
    error("nvgui mpv: geçersiz tür: " .. tostring(kind), 2)
  end

  local cmd = opts.cmd ~= nil and opts.cmd or config.cmd
  if type(cmd) ~= "string" or cmd == "" then
    error("nvgui mpv: geçersiz mpv komutu", 2)
  end
  local launcher = opts.launcher
  if launcher ~= nil and type(launcher) ~= "function" then
    error("nvgui mpv: launcher fonksiyon olmalı", 2)
  end

  local user_args = opts.args ~= nil and validate_string_list(opts.args, "args") or copy_list(config.args)
  local extra_args = opts.extra_args ~= nil and validate_string_list(opts.extra_args, "extra_args") or {}

  local volume = opts.volume
  if volume == nil then
    volume = config.volume
  elseif volume == vim.NIL then
    volume = nil
  end
  if volume ~= nil and (not is_finite(volume) or volume < 0 or volume > 1000) then
    error("nvgui mpv: volume 0 ile 1000 arasında bir sayı olmalı", 2)
  end

  local sock_dir = nil
  local sock_path = opts.socket_path
  local sock_dir_owned = false
  if sock_path ~= nil then
    if type(sock_path) ~= "string" or sock_path == "" then
      error("nvgui mpv: socket_path geçerli bir dize olmalı", 2)
    end
  else
    sock_dir = create_private_dir()
    sock_path = sock_dir .. "/s1"
    sock_dir_owned = true
  end

  ensure_vim_leave_autocmd()

  local self = setmetatable({
    kind = kind,
    state = "baslatiliyor",
    _cmd = cmd,
    _mpris = kind == "audio" and opts.mpris,
    _user_args = user_args,
    _extra_args = extra_args,
    _initial_files = opts.files and validate_string_list(opts.files, "files") or nil,
    _initial_volume = volume,
    _watch_later_dir = opts.watch_later_dir,
    _save_position = opts.save_position == true,
    _launcher = launcher,
    _check_cmd = not launcher or opts.check_cmd,
    _connect_timeout_ms = (is_finite(opts.connect_timeout_ms) and opts.connect_timeout_ms > 0)
        and math.floor(opts.connect_timeout_ms)
      or DEFAULT_CONNECT_TIMEOUT_MS,
    _retry_interval_ms = (is_finite(opts.retry_interval_ms) and opts.retry_interval_ms > 0)
        and math.floor(opts.retry_interval_ms)
      or DEFAULT_RETRY_INTERVAL_MS,
    _max_line_bytes = (is_finite(opts.max_line_bytes) and opts.max_line_bytes > 0)
        and math.floor(opts.max_line_bytes)
      or DEFAULT_MAX_LINE_BYTES,
    _sock_dir = sock_dir,
    _sock_path = sock_path,
    _sock_dir_owned = sock_dir_owned,
    _sock_seq = 1,
    _conn_gen = 0,
    _proc_gen = 0,
    _next_req_id = 0,
    _next_obs_id = 0,
    _pipe = nil,
    _connecting_pipe = nil,
    _retry_timer = nil,
    _proc = nil,
    _connected = false,
    _read_buf = "",
    _dropping_line = false,
    _pending = {},
    _queue = {},
    _observers = {},
    _event_listeners = {},
    _resume = {
      volume = volume,
      path = opts.files and opts.files[1] or nil,
    },
    _need_restore = false,
    _pending_seek = nil,
  }, Mpv)

  for i = 1, #INTERNAL_OBSERVED_PROPS do
    ensure_observer_slot(self, INTERNAL_OBSERVED_PROPS[i])
  end

  active_instances[self] = true

  local ok, err = pcall(self._start, self)
  if not ok then
    active_instances[self] = nil
    self.state = "kapali"
    if self._sock_dir_owned then
      unlink_quiet(self._sock_path)
      rmdir_quiet(self._sock_dir)
    end
    error(err, 0)
  end

  return self
end

return M