-- nvgui.remote: hedef/satır ayrıştırma, ssh config, sahte ssh + waypipe üzerinden gerçek `sh` ile
-- kaçış gidiş dönüşü, parola/host anahtarı akışı, hata iletileri ve temizlik.
local nvgui = require("nvgui")
nvgui.setup({ mpv = { prewarm = false } })
local commands = require("nvgui.commands")
local lifecycle = require("nvgui.lifecycle")
local remote = require("nvgui.remote")

local uv = vim.uv or vim.loop
local passed, failed = 0, 0
local tests = {}

local function test(name, fn)
  tests[#tests + 1] = { name = name, fn = fn }
end

local function eq(actual, expected, msg)
  if not vim.deep_equal(actual, expected) then
    error(string.format("%s: beklenen=%s, gelen=%s", msg or "eşit değil", vim.inspect(expected), vim.inspect(actual)), 2)
  end
end

local function ok(cond, msg)
  if not cond then
    error(msg or "koşul sağlanmadı", 2)
  end
end

local function wait(pred, msg, ms)
  ok(vim.wait(ms or 8000, pred, 10), msg or "zaman aşımı")
end

local root = vim.fn.tempname()
local bin = root .. "/bin"
local rt = root .. "/rt"
vim.fn.mkdir(bin, "p")
vim.fn.mkdir(root .. "/empty", "p")
vim.fn.mkdir(rt, "p", "0700")

local function write(path, text, mode)
  local f = assert(io.open(path, "wb"))
  f:write(text)
  f:close()
  if mode then
    assert(uv.fs_chmod(path, tonumber(mode, 8)))
  end
end

local function read(path)
  local f = io.open(path, "rb")
  if not f then
    return nil
  end
  local data = f:read("*a")
  f:close()
  return data
end

-- Sahte ssh uzak tarafı gerçek `sh` ile oynatır: sözcükleri ssh gibi boşlukla birleştirir.
write(
  bin .. "/ssh",
  [==[#!/bin/sh
batch=0
while [ $# -gt 0 ]; do
  case $1 in
    -o) [ "$2" = BatchMode=yes ] && batch=1; shift 2 ;;
    -p) shift 2 ;;
    *) break ;;
  esac
done
dest=$1; shift
echo "$dest batch=$batch $1" >> "$FAKE/ssh.log"
case $dest in
  refused) echo "ssh: connect to host refused port 22: Connection refused" >&2; exit 255 ;;
  changed) echo "@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @" >&2
           echo "Host key verification failed." >&2; exit 255 ;;
  slow*) [ "$1" = sh ] && [ "$2" = -s ] && sleep 1 ;;
  pass*|unknown*)
    if [ ! -e "$FAKE/master.$dest" ]; then
      if [ $batch = 1 ]; then
        case $dest in
          pass*) echo "$dest: Permission denied (publickey,password)." >&2 ;;
          *) echo "Host key verification failed." >&2 ;;
        esac
        exit 255
      fi
      printf 'soru: '
      read -r answer || exit 255
      [ "$answer" = evet ] || exit 255
      : > "$FAKE/master.$dest"
    fi ;;
  nowaypipe) PATH="$FAKE/empty"; export PATH; exec /bin/sh -s ;;
esac
# Uzak taraf ayrı oturumdadır: yerel süreç grubu ölünce yalnız boruları kapanır.
exec setsid -w /bin/sh -c "$*"
]==],
  "755"
)
write(
  bin .. "/waypipe",
  [==[#!/bin/sh
printf '%s\n' "$@" > "$FAKE/waypipe.args"
while [ "$1" != ssh ]; do shift; done
shift
exec ssh "$@"
]==],
  "755"
)

local app_dir = root .. "/uygulama dizini"
local work_dir = root .. "/ça lış 'ma' $x `y`"
vim.fn.mkdir(app_dir, "p")
vim.fn.mkdir(work_dir, "p")
local printer = app_dir .. "/yaz dır"
write(printer, [==[#!/bin/sh
{ pwd; for a in "$@"; do printf '%s\0' "$a"; done; } > "$FAKE/out.tmp"
mv "$FAKE/out.tmp" "$FAKE/out"
]==], "755")
local sleeper = app_dir .. "/uyu"
write(sleeper, [==[#!/bin/sh
echo $$ > "$FAKE/app.pid"
exec sleep 60
]==], "755")

uv.os_setenv("FAKE", root)
uv.os_setenv("XDG_RUNTIME_DIR", rt)
uv.os_setenv("PATH", bin .. ":" .. uv.os_getenv("PATH"))

local events = {}
vim.rpcnotify = function(_, _, kind, payload)
  events[#events + 1] = { kind = kind, payload = payload }
end
local warnings = {}
vim.notify = function(msg)
  warnings[#warnings + 1] = msg
end
nvgui._attach(5, {})

local function spawned(buf)
  for _, ev in ipairs(events) do
    if ev.kind == "spawn_wayland" and ev.payload.buf == buf then
      return ev.payload
    end
  end
end

local function state_of(buf)
  local entry = lifecycle.get(buf)
  return entry and entry.state, entry and (entry.info.error or entry.info.message)
end

local function text_of(buf)
  return table.concat(vim.api.nvim_buf_get_lines(buf, 0, -1, false), "\n")
end

local function wait_failed(buf, fragment)
  wait(function()
    return state_of(buf) == "Failed"
  end, "Failed bekleniyordu, durum: " .. vim.inspect({ state_of(buf) }))
  local _, detail = state_of(buf)
  ok(detail:find(fragment, 1, true), "neden '" .. fragment .. "' içermeli: " .. detail)
  ok(not spawned(buf), "başarısız sınama uygulama başlatmamalı")
end

local function run_spawned(payload)
  local res = vim.system(payload.argv, { cwd = root }):wait(10000)
  return res
end

local WEIRD = {
  "boşluklu argüman",
  "tek ' tırnak",
  'çift " tırnak',
  "$HOME ${x}",
  "`touch kacak`",
  "$(touch kacak)",
  "iki\nsatır",
  "",
  "-başta-tire",
  "ğüşiöç İI",
  "a;b|c&d>e<f*?[g]",
  "ters \\ eğik \\' \\n",
  "~",
  "%s",
}

test("hedef: kabul edilenler ve reddedilenler", function()
  eq(remote.parse_target("efe@sunucu"), { dest = "efe@sunucu", key = "efe@sunucu:" })
  eq(remote.parse_target("ev"), { dest = "ev", key = "ev:" })
  eq(remote.parse_target("ssh://efe@sunucu:2222"), { dest = "efe@sunucu", port = 2222, key = "efe@sunucu:2222" })
  eq(remote.parse_target("ssh://sunucu/"), { dest = "sunucu", key = "sunucu:" })
  eq(remote.parse_target("ssh://efe@[::1]:22").dest, "efe@::1")
  for _, bad in ipairs({
    "",
    "-oProxyCommand=x",
    "a b",
    "a;b",
    "$(x)",
    "`x`",
    "a|b",
    "efe@-x",
    "-u@host",
    "a@b@c",
    "host:22",
    "ssh://",
    "ssh://host:0",
    "ssh://host:70000",
    "ssh://host:x",
    "ssh://host/yol",
    "a\nb",
  }) do
    ok(not pcall(remote.parse_target, bad), "reddedilmeliydi: " .. vim.inspect(bad))
  end
end)

test("komut satırı sözcükleri: tırnak, ters bölü, boş argüman", function()
  eq(remote.split_args([[remote ev foot -T "a b"]]), { "remote", "ev", "foot", "-T", "a b" })
  eq(remote.split_args([[x 'a "b" $c' "d 'e' \"f\" \\" g\ h "" '' k"l m"n %]]), {
    "x",
    'a "b" $c',
    [[d 'e' "f" \]],
    "g h",
    "",
    "",
    "kl mn",
    "%",
  })
  ok(not pcall(remote.split_args, [[a "b]]))
  ok(not pcall(remote.split_args, "a 'b"))
end)

test("ssh config: Host adları, joker hariç, Include (glob ve göreli), döngü", function()
  local home = root .. "/ev"
  vim.fn.mkdir(home .. "/.ssh/conf.d", "p")
  write(home .. "/.ssh/config", table.concat({
    "Include conf.d/*.conf",
    "  Include=~/.ssh/ek",
    "Include `touch " .. root .. "/kacak-include`",
    "Host ev is  *.local !gizli # açıklama",
    "  HostName example",
    "host=eşit",
    'Host "tirnakli"',
    "Host *",
  }, "\n"))
  write(home .. "/.ssh/conf.d/a.conf", "Host dahil\nInclude config\n")
  write(home .. "/.ssh/ek", "Host ek-host\n")
  -- Göreli ve `~/` Include yolları HOME'a göredir.
  local old = uv.os_getenv("HOME")
  uv.os_setenv("HOME", home)
  local hosts = remote.ssh_hosts()
  local want = { "dahil", "ek-host", "eşit", "ev", "is", "tirnakli" }
  table.sort(want)
  eq(hosts, want)
  ok(not uv.fs_stat(root .. "/kacak-include"), "Include ters tırnağı çalıştırmamalı")

  local done = vim.fn.getcompletion("Nvgui remote e", "cmdline")
  uv.os_setenv("HOME", old)
  table.sort(done)
  eq(done, { "ek-host", "ev", "eşit" }, "tamamlama")
  eq(commands.complete("", "Nvgui remote ev ", 16), {}, "komut argümanında yerel tamamlama yok")
end)

test("denetim soketi: 0700 dizin, uzun XDG_RUNTIME_DIR'de 108 bayt sınırı", function()
  local path, dir = remote.control_path("efe@sunucu:22")
  eq(dir, rt .. "/nvgui/ssh")
  eq(bit.band(uv.fs_stat(dir).mode, 511), tonumber("700", 8))
  ok(#path + 17 <= 107)
  eq(remote.control_path("efe@sunucu:22"), path, "aynı hedef aynı soket")
  ok(remote.control_path("efe@sunucu:23") ~= path)
  uv.os_setenv("XDG_RUNTIME_DIR", "/tmp/" .. string.rep("u", 90))
  local long = remote.control_path("efe@sunucu:22")
  uv.os_setenv("XDG_RUNTIME_DIR", rt)
  ok(#long + 17 <= 107, "uzun dizinde kısa yola düşmeli: " .. long)
  eq(bit.band(uv.fs_stat(vim.fs.dirname(long)).mode, 511), tonumber("700", 8))
end)

test("argv: waypipe/ssh seçenekleri", function()
  local target = remote.parse_target("ssh://efe@sunucu:2222")
  local argv = remote.spawn_argv(target, "/run/x/r-1", "/run/x/l", "/usr/bin/waypipe", { "foot" }, nil)
  eq({ argv[1], argv[2], argv[4], argv[5] }, { "sh", "-c", "nvgui-remote", "/run/x/l" })
  eq(vim.list_slice(argv, 6, 10), { "waypipe", "--no-gpu", "--remote-bin", "/usr/bin/waypipe", "ssh" })
  local joined = table.concat(argv, "\31")
  for _, opt in ipairs({
    "BatchMode=yes",
    "ControlMaster=no",
    "ControlPath=/run/x/r-1",
    "ServerAliveInterval=5",
    "ServerAliveCountMax=2",
    "-p\0312222",
    "efe@sunucu\031sh\031-c",
  }) do
    ok(joined:find(opt, 1, true), "eksik seçenek: " .. opt)
  end
  ok(not joined:find("StrictHostKeyChecking", 1, true), "host anahtarı denetimi gevşetilmemeli")
end)

test("gidiş dönüş: tuhaf argümanlar ve cwd gerçek sh'tan aynen geçer", function()
  local argv = { printer }
  vim.list_extend(argv, WEIRD)
  local obj = nvgui.remote({ host = "ev", argv = argv, cwd = work_dir })
  wait(function()
    return spawned(obj.buf)
  end, "spawn_wayland gelmedi: " .. vim.inspect({ state_of(obj.buf) }))
  local payload = spawned(obj.buf)
  local res = run_spawned(payload)
  eq(res.code, 0, "uzak kabuk: " .. tostring(read(payload.argv[5])))
  local out = assert(read(root .. "/out"))
  local head = work_dir .. "\n"
  eq(out:sub(1, #head), head, "cwd")
  local got = vim.split(out:sub(#head + 1), "\0", { plain = true })
  eq(table.remove(got), "", "son ayraç")
  eq(got, WEIRD)
  ok(not uv.fs_stat(work_dir .. "/kacak") and not uv.fs_stat(root .. "/kacak"), "argüman kabukta çalıştı")
  ok(read(root .. "/ssh.log"):find("ev batch=1 sh", 1, true))
  ok(text_of(obj.buf):find("Sunucu:   ev", 1, true))
  eq(lifecycle.list()[#lifecycle.list()].argv, argv, "listede sarmalayıcı değil uzak komut görünür")
  local snap = lifecycle.get_surfaces()
  eq(snap[#snap].argv, payload.argv, "yeniden bağlanan GUI aynı süreci başlatır")
  nvgui.close(obj.buf)
end)

test(":Nvgui remote tırnaklı argümanı tek parça iletir", function()
  local line = string.format([[Nvgui remote ev '%s' -T "a b" 'c\d' ""]], printer)
  local before = #events
  vim.cmd(line)
  local buf
  wait(function()
    for i = before + 1, #events do
      if events[i].kind == "spawn_wayland" then
        buf = events[i].payload.buf
        return true
      end
    end
  end, "spawn yok: " .. vim.inspect(warnings))
  eq(lifecycle.get(buf).argv, { printer, "-T", "a b", "c\\d", "" })
  eq(run_spawned(spawned(buf)).code, 0)
  eq(vim.split(read(root .. "/out"), "\n")[2], "-T\0a b\0c\\d\0\0")
  nvgui.close(buf)
end)

test("kapatınca (yerel süreç grubu ölünce) uzak uygulama da ölür; çıkış kodu taşınır", function()
  local obj = nvgui.remote({ host = "ev", argv = { sleeper } })
  wait(function()
    return spawned(obj.buf)
  end)
  local job = vim.fn.jobstart(spawned(obj.buf).argv)
  wait(function()
    return tonumber(read(root .. "/app.pid"))
  end, "uzak uygulama başlamadı")
  local pid = tonumber(read(root .. "/app.pid"))
  -- Compositor gibi: sinyal süreç grubuna.
  uv.kill(-vim.fn.jobpid(job), "sigterm")
  wait(function()
    return uv.kill(pid, 0) ~= 0
  end, "uzak uygulama yaşıyor", 6000)
  nvgui.close(obj.buf)

  local fail = app_dir .. "/bozul"
  write(fail, "#!/bin/sh\necho patladı >&2\nexit 7\n", "755")
  local bad = nvgui.remote({ host = "ev", argv = { fail } })
  wait(function()
    return spawned(bad.buf)
  end)
  local res = run_spawned(spawned(bad.buf))
  eq(res.code, 7)
  nvgui._on_state(bad.buf, "Disconnected", { exited = true, code = res.code })
  local _, detail = state_of(bad.buf)
  ok(detail:find("7 koduyla", 1, true) and detail:find("patladı", 1, true), detail)
  nvgui.close(bad.buf)
end)

test("bağlantı kopması yalnız o yüzeyi etkiler ve neden okunur", function()
  local a = nvgui.remote({ host = "ev", argv = { sleeper } })
  local b = nvgui.remote({ host = "ev", argv = { sleeper } })
  wait(function()
    return spawned(a.buf) and spawned(b.buf)
  end)
  write(spawned(a.buf).argv[5], table.concat({
    "warn: wayland.c:1: text input interface not implemented",
    "Connection to sunucu closed by remote host.",
    "[39.504696 ERR waypipe-server(920) tracking.rs:1968] degenerate damage",
    "",
  }, "\n"))
  nvgui._on_state(a.buf, "Ready", { width = 10, height = 10 })
  ok(a.first_window_ms and text_of(a.buf):find("İlk pencere:", 1, true))
  local before = text_of(b.buf)
  nvgui._on_state(a.buf, "Disconnected", { exited = true, code = 255 })
  ok(text_of(a.buf):find("SSH bağlantısı koptu: Connection to sunucu closed", 1, true), text_of(a.buf))
  ok(not text_of(a.buf):find("warn:", 1, true) and not text_of(a.buf):find("degenerate", 1, true), "gürültü neden değil")
  eq(text_of(b.buf), before)
  nvgui.close(a.buf)
  nvgui.close(b.buf)
end)

test("hata iletileri ayrıdır: waypipe yok, komut yok, dizin yok, ret, değişmiş anahtar", function()
  local cases = {
    { "nowaypipe", { printer }, nil, "uzakta waypipe yok" },
    { "ev", { "boyle-komut-yok" }, nil, "uzakta komut bulunamadı" },
    { "ev", { printer }, "/yok/dizin", "uzak dizine girilemedi" },
    { "refused", { printer }, nil, "bağlantı reddedildi" },
    { "changed", { printer }, nil, "DEĞİŞMİŞ" },
  }
  for _, case in ipairs(cases) do
    local wins = #vim.api.nvim_list_wins()
    local obj = nvgui.remote({ host = case[1], argv = case[2], cwd = case[3] })
    wait_failed(obj.buf, case[4])
    eq(#vim.api.nvim_list_wins(), wins + 1, "terminal açılmamalı: " .. case[1])
    for _, surface in ipairs(lifecycle.get_surfaces()) do
      ok(surface.buf ~= obj.buf or surface.argv[1] ~= "sh", "başarısız yüzey süreç taşımamalı")
    end
    vim.api.nvim_win_close(vim.fn.bufwinid(obj.buf), true)
    nvgui.close(obj.buf)
  end
end)

local function terminal_buf()
  for _, buf in ipairs(vim.api.nvim_list_bufs()) do
    if vim.api.nvim_buf_is_valid(buf) and vim.bo[buf].buftype == "terminal" then
      return buf
    end
  end
end

local function answer(text)
  local term
  wait(function()
    term = terminal_buf()
    return term and text_of(term):find("soru:", 1, true)
  end, "terminal sorusu gelmedi")
  vim.fn.chansend(vim.bo[term].channel, text .. "\n")
  return term
end

test("parola ve bilinmeyen anahtar: terminalde sorulur, Neovim kilitlenmez, sonra devam eder", function()
  for _, host in ipairs({ "pass1", "unknown1" }) do
    local a = nvgui.remote({ host = host, argv = { printer } })
    local b = nvgui.remote({ host = host, argv = { printer } })
    eq(lifecycle.get_surfaces()[1] and spawned(a.buf), nil, "sormadan başlatılmamalı")
    local term = answer("evet")
    wait(function()
      return spawned(a.buf) and spawned(b.buf)
    end, "kimlik doğrulamadan sonra sürmedi: " .. vim.inspect({ state_of(a.buf), state_of(b.buf) }))
    ok(not vim.api.nvim_buf_is_valid(term), "terminal kapanmalı")
    local log = read(root .. "/ssh.log")
    eq(select(2, log:gsub(host .. " batch=0", "")), 1, "aynı hedefe tek kez sorulur")
    nvgui.close(a.buf)
    nvgui.close(b.buf)
  end

  local c = nvgui.remote({ host = "pass2", argv = { printer } })
  local term = answer("hayır")
  wait_failed(c.buf, "kimlik doğrulama tamamlanmadı")
  vim.api.nvim_buf_delete(term, { force = true })
  nvgui.close(c.buf)

  -- Soru beklerken surface silinirse terminal de gider.
  local d = nvgui.remote({ host = "pass3", argv = { printer } })
  wait(terminal_buf)
  nvgui.close(d.buf)
  wait(function()
    return not terminal_buf()
  end, "terminal kaldı")
  ok(not spawned(d.buf))
end)

test("sınama sürerken silinen surface başlatılmaz, sıradaki ilerler", function()
  local a = nvgui.remote({ host = "slow", argv = { printer } })
  local b = nvgui.remote({ host = "slow", argv = { printer } })
  for _, surface in ipairs(lifecycle.get_surfaces()) do
    ok(surface.buf ~= a.buf and surface.buf ~= b.buf, "bekleyen uzak yüzey snapshot'a girmez")
  end
  nvgui.close(a.buf)
  wait(function()
    return spawned(b.buf)
  end)
  ok(not spawned(a.buf))
  nvgui.close(b.buf)
end)

test("yerel waypipe yoksa ve geçersiz girdide açık hata, yarım buffer yok", function()
  local bufs = #vim.api.nvim_list_bufs()
  local path = uv.os_getenv("PATH")
  uv.os_setenv("PATH", root .. "/empty")
  local good, err = pcall(nvgui.remote, { host = "ev", argv = { "foot" } })
  uv.os_setenv("PATH", path)
  ok(not good and tostring(err):find("requires waypipe", 1, true), tostring(err))
  ok(not pcall(nvgui.remote, { host = "-x", argv = { "foot" } }))
  ok(not pcall(nvgui.remote, { host = "ev", argv = {} }))
  ok(not pcall(nvgui.remote, { host = "ev", argv = { "-rf" } }))
  ok(not pcall(nvgui.remote, { host = "ev", argv = { "foot" }, placement = "x" }))
  eq(#vim.api.nvim_list_bufs(), bufs)
  nvgui._detach(5)
  good, err = pcall(nvgui.remote, { host = "ev", argv = { "foot" } })
  ok(not good and tostring(err):find("GUI bağlı değil", 1, true))
  nvgui._attach(5, {})
end)

for _, t in ipairs(tests) do
  local good, err = pcall(t.fn)
  if good then
    passed = passed + 1
    print("OK: " .. t.name .. "\n")
  else
    failed = failed + 1
    print("HATA: " .. t.name .. "\n" .. tostring(err) .. "\n")
  end
end

vim.fn.delete(root, "rf")
print(string.format("test_remote: %d geçti, %d kaldı\n", passed, failed))
if failed > 0 then
  os.exit(1)
end
