-- Yerel split'te tek uzak Wayland uygulaması: `waypipe ssh`, paylaşılan ssh ana bağlantısı.
local deps = require("nvgui.deps")
local lifecycle = require("nvgui.lifecycle")
local sync = require("nvgui.sync")
local wayland = require("nvgui.wayland")

local uv = vim.uv or vim.loop

local M = {}

-- Uzakta yeni bağlantı yaklaşık bir el sıkışma; ConnectTimeout'tan uzun olmalı.
local PROBE_TIMEOUT = 30000
local PERSIST = "ControlPersist=60"
-- ssh ana soketi geçici adla (nokta + 16 karakter) kurar.
local SOCKET_MAX = 107 - 17

-- Kalp atışı kesilirse (kapanış, kopma, donma) uzaktaki uygulama süreç grubuyla öldürülür.
local LOCAL_WRAPPER = [[log=$1; shift; exec 2>"$log"; while printf .; do sleep 2; done 2>/dev/null | "$@"]]

local REMOTE_PATH = [[PATH="$PATH:$HOME/.local/bin:$HOME/bin:/usr/local/bin"]]

local PROBE_CODES = {
  [66] = "uzakta waypipe yok (Fedora: sudo dnf install waypipe)",
  [67] = "uzak dizine girilemedi",
  [68] = "uzakta komut bulunamadı",
  [69] = "uzakta XDG_RUNTIME_DIR tanımlı değil",
}

local targets = {}
local jobs = {}
local serial = 0
local leave_ready = false

function M.sh_quote(s)
  return "'" .. s:gsub("'", [['\'']]) .. "'"
end

--- `user@host`, ssh takma adı ya da `ssh://[user@]host[:port]`.
function M.parse_target(raw)
  local usage = "beklenen: [kullanıcı@]sunucu ya da ssh://[kullanıcı@]sunucu[:port]"
  local function bad()
    error("nvgui: geçersiz uzak hedef " .. vim.inspect(raw) .. "; " .. usage, 0)
  end
  if type(raw) ~= "string" or raw == "" then
    bad()
  end
  local uri = raw:match("^ssh://(.*)$")
  local authority = uri and uri:gsub("/$", "") or raw
  local user, addr = authority:match("^(.*)@([^@]*)$")
  addr = addr or authority
  local host, port = addr, nil
  if uri then
    local v6, tail = addr:match("^%[([%x:.%%%w]+)%](.*)$")
    if v6 then
      host = v6
      if tail ~= "" then
        port = tail:match("^:(%d+)$") or bad()
      end
    elseif addr:find(":", 1, true) then
      host, port = addr:match("^([^:]*):(%d+)$")
      if not host then
        bad()
      end
    end
    if not v6 and host:find("%", 1, true) then
      bad()
    end
  end
  local function clean(s, class)
    return s ~= "" and s:sub(1, 1) ~= "-" and not s:find(class)
  end
  if not clean(host, uri and "[^A-Za-z0-9._:%%-]" or "[^A-Za-z0-9._-]") then
    bad()
  end
  if user and not clean(user, "[^A-Za-z0-9._-]") then
    bad()
  end
  if port then
    port = tonumber(port)
    if port < 1 or port > 65535 then
      bad()
    end
  end
  local dest = user and (user .. "@" .. host) or host
  return { dest = dest, port = port, key = dest .. ":" .. tostring(port or "") }
end

--- Komut satırı sözcükleri: tek tırnak olduğu gibi, çift tırnakta `\"` ve `\\`, dışarıda `\x`.
--- Değişken ya da `%` açılımı yoktur.
function M.split_args(line)
  local out, cur = {}, nil
  local i, n = 1, #line
  while i <= n do
    local c = line:sub(i, i)
    if c:match("%s") then
      if cur then
        out[#out + 1] = cur
        cur = nil
      end
    elseif c == "'" then
      local j = line:find("'", i + 1, true)
      if not j then
        error("nvgui: kapanmamış tek tırnak", 0)
      end
      cur = (cur or "") .. line:sub(i + 1, j - 1)
      i = j
    elseif c == '"' then
      cur = cur or ""
      i = i + 1
      while true do
        if i > n then
          error("nvgui: kapanmamış çift tırnak", 0)
        end
        local d = line:sub(i, i)
        if d == '"' then
          break
        end
        local next_char = line:sub(i + 1, i + 1)
        if d == "\\" and (next_char == '"' or next_char == "\\") then
          d = next_char
          i = i + 1
        end
        cur = cur .. d
        i = i + 1
      end
    elseif c == "\\" and i < n then
      i = i + 1
      cur = (cur or "") .. line:sub(i, i)
    else
      cur = (cur or "") .. c
    end
    i = i + 1
  end
  if cur then
    out[#out + 1] = cur
  end
  return out
end

local function home_dir()
  return uv.os_getenv("HOME") or uv.os_homedir() or ""
end

local function read_hosts(path, seen_files, seen_hosts, out, depth)
  if depth > 16 or seen_files[path] then
    return
  end
  seen_files[path] = true
  local f = io.open(path, "r")
  if not f then
    return
  end
  local text = f:read("*a") or ""
  f:close()
  for line in text:gmatch("[^\n]+") do
    local key, rest = line:match("^%s*(%a+)[%s=]+(.-)%s*$")
    key = key and key:lower()
    if key == "host" or key == "include" then
      for word in rest:gmatch("%S+") do
        word = word:gsub('^"(.*)"$', "%1")
        if word:sub(1, 1) == "#" then
          break
        end
        if key == "host" then
          if not word:find("[*?!]") and not seen_hosts[word] then
            seen_hosts[word] = true
            out[#out + 1] = word
          end
        elseif not word:find("[`$]") then
          -- glob() ters tırnağı kabukta çalıştırır; yukarıda elendi.
          if word:sub(1, 2) == "~/" then
            word = home_dir() .. word:sub(2)
          elseif word:sub(1, 1) ~= "/" then
            word = home_dir() .. "/.ssh/" .. word
          end
          for _, file in ipairs(vim.fn.glob(word, true, true)) do
            read_hosts(file, seen_files, seen_hosts, out, depth + 1)
          end
        end
      end
    end
  end
end

--- `~/.ssh/config` Host adları (joker ve olumsuzlar hariç, Include izlenir).
function M.ssh_hosts(path)
  local out = {}
  read_hosts(path or (home_dir() .. "/.ssh/config"), {}, {}, out, 0)
  table.sort(out)
  return out
end

local function private_dir(path)
  local st = uv.fs_lstat(path)
  if not st then
    vim.fn.mkdir(path, "p", "0700")
    st = uv.fs_lstat(path)
  end
  if not st or st.type ~= "directory" or st.uid ~= uv.getuid() then
    error("nvgui: ssh denetim dizini güvenli değil: " .. path, 0)
  end
  uv.fs_chmod(path, tonumber("700", 8))
  return path
end

--- Denetim soketi ve günlükler için 0700 dizin; soket yolu 108 bayt sınırına sığmalı.
function M.control_path(key)
  local name = "r-" .. vim.fn.sha256(key):sub(1, 16)
  local runtime = uv.os_getenv("XDG_RUNTIME_DIR")
  local dir
  if runtime and runtime:sub(1, 1) == "/" and #runtime + #"/nvgui/ssh/" + #name <= SOCKET_MAX then
    private_dir(runtime .. "/nvgui")
    dir = private_dir(runtime .. "/nvgui/ssh")
  else
    dir = private_dir("/tmp/nvgui-ssh-" .. uv.getuid())
  end
  -- ControlPath içinde `%` belirteç açar.
  return dir .. "/" .. name, dir
end

local function ssh_options(target, control, extra)
  local out = {}
  for _, opt in ipairs(extra) do
    out[#out + 1] = "-o"
    out[#out + 1] = opt
  end
  for _, opt in ipairs({
    "ControlPath=" .. control:gsub("%%", "%%%%"),
    "ServerAliveInterval=5",
    "ServerAliveCountMax=2",
    "ConnectTimeout=10",
  }) do
    out[#out + 1] = "-o"
    out[#out + 1] = opt
  end
  if target.port then
    out[#out + 1] = "-p"
    out[#out + 1] = tostring(target.port)
  end
  return out
end

local function cd_line(cwd)
  if not cwd or cwd == "" or cwd == "~" then
    return nil
  end
  if cwd:sub(1, 2) == "~/" then
    return 'cd -- "$HOME"/' .. M.sh_quote(cwd:sub(3))
  end
  return "cd -- " .. M.sh_quote(cwd)
end

function M.probe_script(argv, cwd)
  local cd = cd_line(cwd)
  return table.concat({
    REMOTE_PATH,
    "w=$(command -v waypipe) || exit 66",
    '[ -n "${XDG_RUNTIME_DIR:-}" ] || exit 69',
    cd and (cd .. " || exit 67") or ":",
    "command -v " .. M.sh_quote(argv[1]) .. " >/dev/null 2>&1 || exit 68",
    [[printf 'waypipe=%s\n' "$w"]],
    "",
  }, "\n")
end

function M.run_script(argv, cwd)
  local words = {}
  for i = 1, #argv do
    words[i] = M.sh_quote(argv[i])
  end
  local cd = cd_line(cwd)
  return table.concat({
    REMOTE_PATH,
    cd and (cd .. " || exit 67") or ":",
    "export XDG_SESSION_TYPE=wayland GDK_BACKEND=wayland QT_QPA_PLATFORM=wayland SDL_VIDEO_DRIVER=wayland",
    "unset DISPLAY",
    "exec 3<&0",
    "s=; command -v setsid >/dev/null 2>&1 && s=setsid",
    "$s " .. table.concat(words, " ") .. " </dev/null 3<&- &",
    "p=$!",
    'g=$p; [ -n "$s" ] && g=-$p',
    "t=; command -v timeout >/dev/null 2>&1 && t='timeout 20'",
    '( while [ -n "$($t head -c 1 <&3)" ]; do :; done',
    '  kill -TERM "$g"; sleep 2; kill -KILL "$g" ) >/dev/null 2>&1 &',
    "d=$!",
    "exec 3<&-",
    "wait $p; rc=$?",
    "kill $d 2>/dev/null",
    'if kill -TERM "$g" 2>/dev/null; then sleep 1; kill -KILL "$g" 2>/dev/null; fi',
    "exit $rc",
  }, "\n")
end

--- Compositor'ün yerelde çalıştıracağı argv. waypipe uzak sözcükleri ssh gibi uzak kabuğa verir.
function M.spawn_argv(target, control, log, waypipe, argv, cwd)
  if not waypipe:match("^[%w%._/+-]+$") then
    waypipe = M.sh_quote(waypipe)
  end
  local out = { "sh", "-c", LOCAL_WRAPPER, "nvgui-remote", log }
  vim.list_extend(out, { "waypipe", "--no-gpu", "--remote-bin", waypipe, "ssh" })
  vim.list_extend(out, ssh_options(target, control, { "BatchMode=yes", "ControlMaster=no" }))
  vim.list_extend(out, { target.dest, "sh", "-c", M.sh_quote(M.run_script(argv, cwd)) })
  return out
end

local function one_line(text)
  local lines = {}
  for line in (text or ""):gmatch("[^\r\n]+") do
    local clean = vim.trim((line:gsub("\27%[[%d;]*m", ""):gsub("%c", " ")))
    if clean ~= "" then
      lines[#lines + 1] = clean
    end
  end
  local out = table.concat(lines, " | ", math.max(1, #lines - 1))
  if #out > 300 then
    out = vim.fn.strcharpart(out, 0, 200) .. "…"
  end
  return out
end

--- Sınama ssh'ının hatası: `auth` ve `hostkey` terminalde kullanıcıya sorulur.
function M.classify_probe(code, stderr)
  if code ~= 255 then
    local msg = PROBE_CODES[code]
    if msg then
      return "remote", msg
    end
    return "remote", "uzak sunucu hazırlanamadı (kod " .. tostring(code) .. "): " .. one_line(stderr)
  end
  stderr = stderr or ""
  if stderr:find("REMOTE HOST IDENTIFICATION HAS CHANGED", 1, true) then
    return "changed", "sunucu anahtarı DEĞİŞMİŞ; bağlanılmadı (known_hosts dosyanızı denetleyin)"
  end
  if stderr:find("Host key verification failed", 1, true) then
    return "hostkey", "sunucu anahtarı bilinmiyor"
  end
  if stderr:find("Permission denied", 1, true) or stderr:find("Too many authentication failures", 1, true) then
    return "auth", "parola ya da anahtar parolası gerekiyor"
  end
  if stderr:find("Connection refused", 1, true) then
    return "net", "bağlantı reddedildi"
  end
  if stderr:find("Could not resolve hostname", 1, true) then
    return "net", "sunucu adı çözülemedi"
  end
  if stderr:find("timed out", 1, true) then
    return "net", "bağlantı zaman aşımına uğradı"
  end
  return "net", "SSH bağlantısı kurulamadı: " .. one_line(stderr)
end

--- waypipe ve uzak uygulamanın olağan uyarıları neden sayılmaz.
local function relevant(code, log)
  local lines = {}
  for line in (log or ""):gmatch("[^\r\n]+") do
    local noise = line:match("^warn:") or line:match("^%s*info:") or line:match("^%[%s*%d+%.%d+ %u+ waypipe")
    if code == 255 then
      noise = noise or not (line:find("ssh", 1, true) or line:find("onnect", 1, true) or line:find("mux_", 1, true) or line:find("client_loop", 1, true))
    end
    if not noise then
      lines[#lines + 1] = line
    end
  end
  return table.concat(lines, "\n")
end

function M.exit_message(code, log)
  local detail = one_line(relevant(code, log))
  local msg
  if code == 0 then
    return "uygulama kapandı"
  elseif code == 255 then
    msg = "SSH bağlantısı koptu"
  elseif code == nil then
    msg = "waypipe sinyalle sonlandı"
  else
    msg = "uzak uygulama " .. code .. " koduyla çıktı"
  end
  return detail ~= "" and (msg .. ": " .. detail) or msg
end

local function alive(job)
  return not job.cancelled and lifecycle.get(job.buf) == job.entry and vim.api.nvim_buf_is_valid(job.buf)
end

local next_job

--- Aynı hedefe sınama ve kimlik doğrulama sırayla yapılır: ana bağlantı bir kez kurulur.
local function release(job)
  if job.released then
    return
  end
  job.released = true
  local slot = targets[job.target.key]
  if slot and slot.active == job then
    slot.active = nil
    next_job(job.target.key)
  end
end

local function fail(job, message)
  release(job)
  if alive(job) then
    job.entry.pending = nil
    lifecycle._on_state(job.buf, "Failed", { error = message })
    vim.notify("nvgui: " .. job.host .. ": " .. message, vim.log.levels.WARN)
  end
end

local function status(job, message)
  lifecycle._on_state(job.buf, "Initializing", { message = message })
end

local probe

local function start_app(job, waypipe)
  local argv = M.spawn_argv(job.target, job.control, job.log, waypipe, job.argv, job.remote_cwd)
  job.entry.pending = nil
  job.entry.spawn_argv = argv
  release(job)
  status(job, "uygulama başlatılıyor")
  job.obj:start(argv)
  if job.focus then
    job.obj:focus()
  end
end

local function authenticate(job, reason)
  status(job, reason .. "; alttaki terminalde yanıtlayın")
  local argv = { "ssh" }
  vim.list_extend(argv, ssh_options(job.target, job.control, { "ControlMaster=auto", PERSIST }))
  vim.list_extend(argv, { job.target.dest, "true" })

  local back = vim.api.nvim_get_current_win()
  vim.cmd("botright 10new")
  local term_buf = vim.api.nvim_get_current_buf()
  job.term_buf = term_buf
  job.term = vim.fn.jobstart(argv, {
    term = true,
    on_exit = vim.schedule_wrap(function(_, code)
      job.term = nil
      if code ~= 0 then
        fail(job, "kimlik doğrulama tamamlanmadı (terminal çıktısına bakın)")
        return
      end
      if vim.api.nvim_buf_is_valid(term_buf) then
        pcall(vim.api.nvim_buf_delete, term_buf, { force = true })
      end
      if vim.api.nvim_win_is_valid(back) then
        pcall(vim.api.nvim_set_current_win, back)
      end
      if alive(job) then
        probe(job, true)
      else
        release(job)
      end
    end),
  })
  if job.term <= 0 then
    job.term = nil
    fail(job, "ssh çalıştırılamadı")
    return
  end
  vim.cmd("startinsert")
end

probe = function(job, authenticated)
  status(job, "bağlanılıyor")
  local argv = { "ssh" }
  vim.list_extend(argv, ssh_options(job.target, job.control, { "BatchMode=yes", "ControlMaster=auto", PERSIST }))
  vim.list_extend(argv, { job.target.dest, "sh", "-s" })
  local ok, proc = pcall(vim.system, argv, {
    stdin = M.probe_script(job.argv, job.remote_cwd),
    text = true,
    timeout = PROBE_TIMEOUT,
  }, vim.schedule_wrap(function(res)
    job.proc = nil
    if not alive(job) then
      release(job)
      return
    end
    if res.code == 0 then
      local waypipe = (res.stdout or ""):match("waypipe=([^\n]+)")
      if waypipe then
        start_app(job, waypipe)
      else
        fail(job, "sunucudan beklenmeyen yanıt")
      end
      return
    end
    if res.code == 124 then
      fail(job, "bağlantı zaman aşımına uğradı")
      return
    end
    local kind, message = M.classify_probe(res.code, res.stderr)
    if (kind == "auth" or kind == "hostkey") and not authenticated then
      authenticate(job, message)
    else
      fail(job, message)
    end
  end))
  if ok then
    job.proc = proc
  else
    fail(job, "ssh çalıştırılamadı: " .. tostring(proc))
  end
end

next_job = function(key)
  local slot = targets[key]
  if not slot or slot.active then
    return
  end
  while #slot.waiting > 0 do
    local job = table.remove(slot.waiting, 1)
    if alive(job) then
      slot.active = job
      probe(job)
      return
    end
  end
end

local function cancel(job)
  if job.cancelled then
    return
  end
  job.cancelled = true
  jobs[job] = nil
  if job.proc then
    job.proc:kill("sigterm")
  end
  if job.term then
    pcall(vim.fn.jobstop, job.term)
  end
  if job.term_buf and vim.api.nvim_buf_is_valid(job.term_buf) then
    pcall(vim.api.nvim_buf_delete, job.term_buf, { force = true })
  end
  release(job)
  uv.fs_unlink(job.log)
end

local function setup_leave()
  if leave_ready then
    return
  end
  leave_ready = true
  vim.api.nvim_create_autocmd("VimLeavePre", {
    group = vim.api.nvim_create_augroup("nvgui_remote", { clear = true }),
    callback = function()
      for job in pairs(jobs) do
        cancel(job)
      end
    end,
  })
end

local function on_state(job, state, info)
  if state == "Ready" and not job.entry.first_window_ms then
    job.entry.first_window_ms = math.floor((uv.hrtime() - job.started) / 1e6)
    job.obj.first_window_ms = job.entry.first_window_ms
    lifecycle.annotate(job.buf)
  elseif state == "Disconnected" and info.exited then
    local f = io.open(job.log, "r")
    local log = ""
    if f then
      f:seek("end", -math.min(f:seek("end"), 4096))
      log = f:read("*a") or ""
      f:close()
    end
    lifecycle.annotate(job.buf, M.exit_message(info.code, log))
  end
end

--- `{ host=, argv=, cwd=, placement=, name=, focus= }`
function M.open(opts)
  if type(opts) ~= "table" then
    error("nvgui: remote() tablo argümanı bekler", 2)
  end
  if not sync.is_attached() then
    error("nvgui: GUI bağlı değil", 2)
  end
  local target = M.parse_target(opts.host)
  local argv = lifecycle.validate_argv(opts.argv)
  for i = 1, #argv do
    if argv[i]:find("%z") then
      error("nvgui: argv NUL baytı içeremez", 2)
    end
  end
  if argv[1] == "" or argv[1]:sub(1, 1) == "-" then
    error("nvgui: geçersiz uzak komut: " .. vim.inspect(argv[1]), 2)
  end
  if opts.cwd ~= nil and (type(opts.cwd) ~= "string" or opts.cwd:find("%z")) then
    error("nvgui: cwd dize olmalı", 2)
  end
  local placement = lifecycle.validate_placement(opts.placement)
  local missing = deps.remote()
  if missing then
    error("nvgui: " .. missing, 0)
  end
  local control, dir = M.control_path(target.key)
  serial = serial + 1
  setup_leave()

  local obj = wayland.spawn({
    argv = argv,
    name = opts.name or vim.fn.fnamemodify(argv[1], ":t"),
    cwd = "",
    placement = placement,
    deferred = true,
    remote = true,
  })
  local entry = lifecycle.get(obj.buf)
  entry.host = opts.host
  entry.remote_cwd = opts.cwd
  entry.pending = true

  local job = {
    buf = obj.buf,
    entry = entry,
    obj = obj,
    host = opts.host,
    target = target,
    argv = argv,
    remote_cwd = opts.cwd,
    control = control,
    log = string.format("%s/%d-%d.log", dir, uv.os_getpid(), serial),
    focus = opts.focus == true,
    started = uv.hrtime(),
  }
  jobs[job] = true
  obj:on("state", function(state, info)
    on_state(job, state, info)
  end)
  vim.api.nvim_create_autocmd("BufWipeout", {
    buffer = obj.buf,
    once = true,
    callback = function()
      vim.schedule(function()
        cancel(job)
      end)
    end,
  })

  status(job, "sırada")
  local slot = targets[target.key]
  if not slot then
    slot = { waiting = {} }
    targets[target.key] = slot
  end
  slot.waiting[#slot.waiting + 1] = job
  next_job(target.key)
  return obj
end

return M
