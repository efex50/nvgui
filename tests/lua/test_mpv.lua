-- Sahte vim.uv Unix soket IPC sunucusu ile mpv.lua, music.lua ve video.lua testleri.
-- mpv kuruluysa ses çıkışsız (--ao=null) gerçek süreçle duman testi de koşar.
local nvgui = require("nvgui")
local commands = require("nvgui.commands")
local image = require("nvgui.image")
local mpv = require("nvgui.mpv")
local music = require("nvgui.music")
local video = require("nvgui.video")

local uv = vim.uv or vim.loop
local MUSIC_NS = vim.api.nvim_create_namespace("nvgui_music_ui")

local passed = 0
local failed = 0
local tests = {}

local function test(name, fn)
  tests[#tests + 1] = { name = name, fn = fn }
end

local function assert_eq(actual, expected, msg)
  if actual ~= expected then
    error(
      string.format("%s: beklenen=%s, gelen=%s", msg or "eşitlik hatası", vim.inspect(expected), vim.inspect(actual)),
      2
    )
  end
end

local function assert_true(cond, msg)
  if not cond then
    error(msg or "koşul sağlanmadı", 2)
  end
end

local function assert_contains(haystack, needle, msg)
  if type(haystack) ~= "string" or not haystack:find(needle, 1, true) then
    error(string.format("%s: '%s' içinde '%s' bulunamadı", msg or "içerik hatası", tostring(haystack), needle), 2)
  end
end

local function assert_not_contains(haystack, needle, msg)
  if type(haystack) == "string" and haystack:find(needle, 1, true) then
    error(string.format("%s: '%s' içinde '%s' olmamalıydı", msg or "içerik hatası", tostring(haystack), needle), 2)
  end
end

local function wait_for(pred, timeout_ms, msg)
  local ok = vim.wait(timeout_ms or 1000, pred, 5)
  assert_true(ok, msg or "zaman aşımı")
end

local function drain(ms)
  vim.wait(ms or 30, function()
    return false
  end, 5)
end

local function feed_keys(keys)
  local tc = vim.api.nvim_replace_termcodes(keys, true, false, true)
  vim.api.nvim_feedkeys(tc, "tx", false)
end

local tmp_paths = {}

local function make_tmp_dir(prefix)
  local dir = string.format("/tmp/%s-%d-%d", prefix or "nvgui-mpv-test", vim.fn.getpid(), uv.hrtime() % 1000000)
  assert(uv.fs_mkdir(dir, tonumber("700", 8)))
  tmp_paths[#tmp_paths + 1] = { path = dir, is_dir = true }
  return dir
end

local function write_file(path, data)
  local f = assert(io.open(path, "wb"))
  f:write(data or "")
  f:close()
  tmp_paths[#tmp_paths + 1] = { path = path, is_dir = false }
  return path
end

local function cleanup_tmp()
  for i = #tmp_paths, 1, -1 do
    local e = tmp_paths[i]
    if e.is_dir then
      pcall(uv.fs_rmdir, e.path)
    else
      pcall(uv.fs_unlink, e.path)
    end
    tmp_paths[i] = nil
  end
end

local function extract_ipc_sock(argv)
  for i = 1, #argv do
    local s = argv[i]:match("^%-%-input%-ipc%-server=(.+)$")
    if s then
      return s
    end
  end
  return nil
end

--- Sahte mpv IPC sunucusu (gerçek vim.uv Unix stream pipe).
local function new_fake_server(opts)
  opts = opts or {}
  local srv = {
    sock_path = nil,
    server = nil,
    client = nil,
    clients = {},
    read_buf = "",
    commands = {},
    all_argv = {},
    on_exit_cbs = {},
    launches = 0,
    delay_listen_ms = opts.delay_listen_ms or 0,
    auto_reply = opts.auto_reply ~= false,
    on_command = opts.on_command,
    playlist = {},
    next_entry_id = 1,
  }

  function srv:send_raw(bytes)
    if self.client and not self.client:is_closing() then
      self.client:write(bytes)
      return true
    end
    return false
  end

  function srv:send_json(tbl)
    return self:send_raw(vim.json.encode(tbl) .. "\n")
  end

  function srv:send_fragmented(str, chunk_size)
    local sz = math.max(1, chunk_size or 7)
    for i = 1, #str, sz do
      local chunk = str:sub(i, i + sz - 1)
      self:send_raw(chunk)
    end
  end

  function srv:close_client()
    if self.client and not self.client:is_closing() then
      pcall(self.client.shutdown, self.client)
      pcall(self.client.close, self.client)
    end
    self.client = nil
  end

  function srv:crash(code, signal)
    self:close_client()
    local cb = self.on_exit_cbs[#self.on_exit_cbs]
    if cb then
      cb(code or 137, signal or 9)
    end
  end

  function srv:close()
    self:close_client()
    for i = 1, #self.clients do
      local c = self.clients[i]
      if c and not c:is_closing() then
        pcall(c.close, c)
      end
    end
    self.clients = {}
    if self.server and not self.server:is_closing() then
      pcall(self.server.close, self.server)
    end
    self.server = nil
  end

  function srv:handle_line(line)
    local ok, msg = pcall(vim.json.decode, line)
    if not ok or type(msg) ~= "table" then
      return
    end
    local cmd = msg.command
    local req_id = msg.request_id
    if type(cmd) ~= "table" then
      return
    end
    self.commands[#self.commands + 1] = { cmd = cmd, request_id = req_id, raw = msg }

    if self.on_command then
      local handled = self.on_command(self, cmd, req_id)
      if handled then
        return
      end
    end

    if not self.auto_reply then
      return
    end

    local name = cmd[1]
    if name == "loadfile" then
      local id = self.next_entry_id
      self.next_entry_id = self.next_entry_id + 1
      local url = cmd[2]
      local flag = cmd[3] or "replace"
      if flag == "replace" then
        self.playlist = { { id = id, filename = url } }
      elseif flag == "insert-at" and type(cmd[4]) == "number" then
        table.insert(self.playlist, math.min(#self.playlist + 1, math.max(1, cmd[4] + 1)), { id = id, filename = url })
      else
        self.playlist[#self.playlist + 1] = { id = id, filename = url }
      end
      self:send_json({ request_id = req_id, error = "success", data = { playlist_entry_id = id } })
    elseif name == "playlist-remove" then
      local idx = (cmd[2] or 0) + 1
      table.remove(self.playlist, idx)
      self:send_json({ request_id = req_id, error = "success", data = vim.NIL })
    elseif name == "playlist-move" then
      local i1 = (cmd[2] or 0) + 1
      local i2 = (cmd[3] or 0) + 1
      if i1 >= 1 and i1 <= #self.playlist then
        local moved = table.remove(self.playlist, i1)
        local ins = i1 < i2 and (i2 - 1) or i2
        ins = math.max(1, math.min(#self.playlist + 1, ins))
        table.insert(self.playlist, ins, moved)
      end
      self:send_json({ request_id = req_id, error = "success", data = vim.NIL })
    elseif name == "get_property" and cmd[2] == "playlist" then
      self:send_json({ request_id = req_id, error = "success", data = vim.deepcopy(self.playlist) })
    elseif name == "quit" then
      self:send_json({ request_id = req_id, error = "success", data = vim.NIL })
      self:close_client()
    else
      self:send_json({ request_id = req_id, error = "success", data = vim.NIL })
    end
  end

  function srv:listen(sock_path)
    self.sock_path = sock_path
    if self.server and not self.server:is_closing() then
      pcall(self.server.close, self.server)
    end
    local server = uv.new_pipe(false)
    self.server = server
    assert(server:bind(sock_path))
    assert(server:listen(16, function(err)
      if err then
        return
      end
      local client = uv.new_pipe(false)
      assert(server:accept(client))
      self.client = client
      self.clients[#self.clients + 1] = client
      self.read_buf = ""
      client:read_start(function(rerr, data)
        if rerr or not data then
          return
        end
        self.read_buf = self.read_buf .. data
        while true do
          local nl = self.read_buf:find("\n", 1, true)
          if not nl then
            break
          end
          local line = self.read_buf:sub(1, nl - 1)
          self.read_buf = self.read_buf:sub(nl + 1)
          vim.schedule(function()
            self:handle_line(line)
          end)
        end
      end)
    end))
  end

  function srv:launcher()
    return function(argv, on_exit)
      self.launches = self.launches + 1
      self.all_argv[#self.all_argv + 1] = argv
      self.on_exit_cbs[#self.on_exit_cbs + 1] = on_exit
      local sock = extract_ipc_sock(argv)
      assert_true(sock ~= nil, "argv içinde --input-ipc-server olmalı")
      if self.delay_listen_ms > 0 and self.launches == 1 then
        local t = uv.new_timer()
        t:start(self.delay_listen_ms, 0, function()
          t:stop()
          t:close()
          vim.schedule(function()
            self:listen(sock)
          end)
        end)
      else
        self:listen(sock)
      end
      return {
        close = function()
          -- Sunucu kapanışını ayrıca test ediyoruz.
        end,
      }
    end
  end

  function srv:cmds_named(name)
    local out = {}
    for i = 1, #self.commands do
      if self.commands[i].cmd[1] == name then
        out[#out + 1] = self.commands[i].cmd
      end
    end
    return out
  end

  function srv:playlist_paths()
    local out = {}
    for i = 1, #self.playlist do
      out[i] = self.playlist[i].filename
    end
    return out
  end

  return srv
end

local function reset_env(attach)
  pcall(music.close)
  local cur_v = video.current()
  if cur_v then
    pcall(cur_v.close, cur_v)
  end
  nvgui._detach()

  local recorded = {}
  local notices = {}

  vim.rpcnotify = function(chan, method, kind, payload)
    if chan == 0 then
      error("KANAL 0 YASAK")
    end
    recorded[#recorded + 1] = { chan = chan, method = method, kind = kind, payload = vim.deepcopy(payload) }
    return 1
  end

  vim.notify = function(msg, level)
    notices[#notices + 1] = { msg = tostring(msg), level = level }
  end

  vim.cmd("silent! tabonly!")
  vim.cmd("silent! only!")
  local fresh = vim.api.nvim_create_buf(true, true)
  local cur_win = vim.api.nvim_get_current_win()
  vim.api.nvim_win_set_buf(cur_win, fresh)
  vim.wo[cur_win].winbar = ""
  vim.o.laststatus = 2
  vim.o.showtabline = 1
  vim.o.cmdheight = 1
  for _, b in ipairs(vim.api.nvim_list_bufs()) do
    if b ~= fresh and vim.api.nvim_buf_is_valid(b) then
      pcall(vim.api.nvim_buf_delete, b, { force = true })
    end
  end

  nvgui.setup({
    mpv = {
      cmd = "mpv",
      args = {},
      pause_hidden = true,
    },
  })
  if attach then
    nvgui._attach(42, { canvas = true })
  end
  return recorded, notices
end

-- ---------------------------------------------------------------------------
-- 1. mpv.lua: IPC çerçeveleme, eşleme, kuyruk, izinler, çökme sonrası devam
-- ---------------------------------------------------------------------------
test("mpv: eksik ikili Türkçe hata verir ve ayarlar init.lua üzerinden geçer", function()
  reset_env(false)
  nvgui.setup({ mpv = { cmd = "/tmp/olmayan-mpv-ikilisi-nvgui", args = { "--mute=yes" }, pause_hidden = false, volume = 65 } })
  local cfg = nvgui.get_config().mpv
  assert_eq(cfg.cmd, "/tmp/olmayan-mpv-ikilisi-nvgui")
  assert_eq(cfg.args[1], "--mute=yes")
  assert_eq(cfg.pause_hidden, false)
  assert_eq(cfg.volume, 65)

  local ok, err = pcall(mpv.new, { kind = "audio" })
  assert_eq(ok, false)
  assert_contains(tostring(err), "mpv bulunamadı")
end)

test("mpv: parçalı/birleşik JSON, request_id eşleme, sınır aşımı ve 0700 soket temizliği", function()
  reset_env(false)
  local srv = new_fake_server({ auto_reply = false })
  local errors = {}
  local p = mpv.new({
    kind = "audio",
    launcher = srv:launcher(),
    max_line_bytes = 256,
    retry_interval_ms = 10,
  })
  p:on("error", function(e)
    errors[#errors + 1] = e
  end)

  wait_for(function()
    return p.state == "calisiyor" and srv.client ~= nil
  end, 1000, "sahte IPC bağlanmadı")

  -- Özel dizin izni 0700 olmalı.
  local sock_dir = vim.fn.fnamemodify(srv.sock_path, ":h")
  local st = uv.fs_stat(sock_dir)
  assert_true(st ~= nil, "soket dizini mevcut olmalı")
  assert_eq(st.mode % 512, tonumber("700", 8), "soket dizini izni 0700 olmalı")

  -- '-' ile başlayan yol argv'de bulunmamalı, yalnızca IPC loadfile ile gitmeli.
  local argv = srv.all_argv[1]
  for i = 1, #argv do
    assert_not_contains(argv[i], "-tuhaf.mp3")
  end

  local got = {}
  p:command({ "loadfile", "/tmp/-tuhaf.mp3", "replace" }, function(err, data)
    got.first = { err = err, data = data }
  end)
  p:command({ "get_property", "volume" }, function(err, data)
    got.second = { err = err, data = data }
  end)
  p:command({ "bad_cmd" }, function(err, data)
    got.third = { err = err, data = data }
  end)

  wait_for(function()
    return #srv:cmds_named("loadfile") == 1 and #srv:cmds_named("bad_cmd") == 1
  end, 500, "komutlar sunucuya ulaşmadı")

  local r1 = srv:cmds_named("loadfile")[1]
  assert_eq(r1[2], "/tmp/-tuhaf.mp3")
  local id1, id2, id3
  for i = 1, #srv.commands do
    local c = srv.commands[i]
    if c.cmd[1] == "loadfile" then id1 = c.request_id end
    if c.cmd[1] == "get_property" then id2 = c.request_id end
    if c.cmd[1] == "bad_cmd" then id3 = c.request_id end
  end

  -- Sırasız ve parçalı JSON + aynı pakette birleşik iki satır + CRLF.
  local msg2 = vim.json.encode({ request_id = id2, error = "success", data = 77.5 })
  local msg1 = vim.json.encode({ request_id = id1, error = "success", data = { playlist_entry_id = 9 } })
  local msg3 = vim.json.encode({ request_id = id3, error = "property unavailable" })
  srv:send_fragmented(msg2 .. "\r\n", 5)
  srv:send_raw(msg1 .. "\n" .. msg3 .. "\n")

  wait_for(function()
    return got.first ~= nil and got.second ~= nil and got.third ~= nil
  end, 500, "yanıtlar eşleşmedi")

  assert_eq(got.second.err, nil)
  assert_eq(got.second.data, 77.5)
  assert_eq(got.first.err, nil)
  assert_eq(got.first.data.playlist_entry_id, 9)
  assert_eq(got.third.err, "property unavailable")

  -- Sınır aşan satır ve geçersiz JSON süreci düşürmemeli.
  srv:send_raw(string.rep("x", 400) .. "\n")
  srv:send_raw("{bozuk-json\n")
  wait_for(function()
    return #errors >= 2
  end, 500, "hatalı/aşırı büyük satır raporlanmalı")
  assert_eq(p.state, "calisiyor")

  -- Kapatınca soket ve 0700 dizin silinmeli.
  local old_sock = srv.sock_path
  p:close()
  assert_eq(p.state, "kapali")
  assert_eq(uv.fs_stat(old_sock), nil, "soket dosyası silinmeli")
  assert_eq(uv.fs_stat(sock_dir), nil, "soket dizini silinmeli")
  srv:close()
end)

test("mpv: bağlanana kadar komut kuyruğu ve yeniden deneme", function()
  reset_env(false)
  local srv = new_fake_server({ delay_listen_ms = 120 })
  local p = mpv.new({
    kind = "audio",
    launcher = srv:launcher(),
    retry_interval_ms = 15,
    connect_timeout_ms = 1000,
  })

  local order = {}
  p:command({ "loadfile", "/tmp/1.mp3", "append" }, function() order[#order + 1] = "1" end)
  p:command({ "loadfile", "/tmp/2.mp3", "append" }, function() order[#order + 1] = "2" end)
  p:set("volume", 55, function() order[#order + 1] = "vol" end)

  wait_for(function()
    return #order == 3
  end, 1500, "kuyruktaki komutlar bağlandıktan sonra gitmeli")

  assert_eq(order[1], "1")
  assert_eq(order[2], "2")
  assert_eq(order[3], "vol")
  assert_eq(srv:playlist_paths()[1], "/tmp/1.mp3")
  assert_eq(srv:playlist_paths()[2], "/tmp/2.mp3")

  p:close()
  srv:close()
end)

test("mpv: çökme sonrası durum 'durdu' olur ve sonraki komut kaldığı yerden yeniden başlatır", function()
  reset_env(false)
  local srv = new_fake_server()
  local states = {}
  local p = mpv.new({
    kind = "audio",
    launcher = srv:launcher(),
    retry_interval_ms = 10,
  })
  p:on("state", function(st)
    states[#states + 1] = st
  end)

  wait_for(function()
    return p.state == "calisiyor" and srv.client ~= nil
  end, 500)

  srv:send_json({ event = "property-change", name = "playlist", data = { { id = 1, filename = "/tmp/a.mp3" }, { id = 2, filename = "/tmp/b.mp3" } } })
  srv:send_json({ event = "property-change", name = "playlist-pos", data = 1 })
  srv:send_json({ event = "property-change", name = "path", data = "/tmp/b.mp3" })
  srv:send_json({ event = "property-change", name = "time-pos", data = 42.5 })
  srv:send_json({ event = "property-change", name = "volume", data = 80 })
  drain(40)

  -- Çökme benzetimi.
  srv:crash(137, 9)
  wait_for(function()
    return p.state == "durdu"
  end, 500, "çökme sonrası durum 'durdu' olmalı")
  assert_eq(srv.launches, 1)

  -- Sonraki komut yeniden başlatmalı ve kaldığı parça/konuma dönmeli.
  local cmd_start = #srv.commands + 1
  p:command({ "set_property", "pause", false })
  wait_for(function()
    return srv.launches == 2 and p.state == "calisiyor" and #srv.commands >= cmd_start + 5
  end, 1000, "sonraki komut mpv'yi yeniden başlatmalı")

  local saw_a, saw_b, saw_idx, saw_vol = false, false, false, false
  for i = cmd_start, #srv.commands do
    local c = srv.commands[i].cmd
    if c[1] == "loadfile" and c[2] == "/tmp/a.mp3" then saw_a = true end
    if c[1] == "loadfile" and c[2] == "/tmp/b.mp3" then saw_b = true end
    if c[1] == "playlist-play-index" and c[2] == 1 then saw_idx = true end
    if c[1] == "set_property" and c[2] == "volume" and c[3] == 80 then saw_vol = true end
  end
  assert_true(saw_a and saw_b, "çökme sonrası çalma listesi geri yüklenmeli")
  assert_true(saw_idx, "çökme sonrası kaldığı parça (indis 1) açılmalı")
  assert_true(saw_vol, "çökme sonrası ses seviyesi geri yüklenmeli")

  -- file-loaded gelince kaldığı konuma (42.5) seek gitmeli.
  local seek_start = #srv.commands + 1
  srv:send_json({ event = "file-loaded" })
  wait_for(function()
    for i = seek_start, #srv.commands do
      local c = srv.commands[i].cmd
      if c[1] == "seek" and c[2] == 42.5 and c[3] == "absolute" then
        return true
      end
    end
    return false
  end, 500, "file-loaded sonrası kaldığı konuma seek gitmeli")

  p:close()
  srv:close()
end)

-- ---------------------------------------------------------------------------
-- 2. music.lua: liste düzenleme (yinelenen dosyalar, dd/p), extmark, m3u, kapak
-- ---------------------------------------------------------------------------
test("music: GUI'siz çalışır, yinelenen dosya silme/taşıma, m3u yazma, status ve pencere kapatma", function()
  reset_env(false) -- GUI bağlı değil!
  local tmp = make_tmp_dir("nvgui-music")
  local fA = write_file(tmp .. "/a.mp3", "")
  local fB = write_file(tmp .. "/b.mp3", "")
  local fC = write_file(tmp .. "/c.mp3", "")
  local fD = write_file(tmp .. "/d.mp3", "")
  local m3u_out = tmp .. "/saved.m3u"
  tmp_paths[#tmp_paths + 1] = { path = m3u_out, is_dir = false }

  local srv = new_fake_server()
  local buf = music.open({ fA, fB, fA, fC }, { launcher = srv:launcher() })
  assert_true(buf ~= nil)
  assert_eq(vim.bo[buf].buftype, "acwrite")

  wait_for(function()
    return #srv.playlist == 4
  end, 1000, "4 parça yüklenmeli")
  assert_eq(srv:playlist_paths()[1], fA)
  assert_eq(srv:playlist_paths()[2], fB)
  assert_eq(srv:playlist_paths()[3], fA)
  assert_eq(srv:playlist_paths()[4], fC)

  -- Kapak yok + GUI yok: ekstra pencere açılmamalı (başlangıç penceresi + müzik penceresi = 2).
  assert_eq(#vim.api.nvim_tabpage_list_wins(0), 2)

  -- Durum güncellemesi -> extmark ve music.status() (IPC çağrısı yapmadan).
  srv:send_json({ event = "property-change", name = "playlist-pos", data = 1 })
  srv:send_json({ event = "property-change", name = "media-title", data = "Test Parça" })
  srv:send_json({ event = "property-change", name = "time-pos", data = 65 })
  srv:send_json({ event = "property-change", name = "duration", data = 180 })
  drain(40)

  local before_cmds = #srv.commands
  local st_txt = music.status()
  assert_eq(#srv.commands, before_cmds, "music.status() IPC çağrısı yapmamalı")
  assert_contains(st_txt, "Test Parça")
  assert_contains(st_txt, "01:05/03:00")

  local marks = vim.api.nvim_buf_get_extmarks(buf, -1, 0, -1, { details = true })
  local saw_next, saw_conceal = false, false
  for i = 1, #marks do
    local d = marks[i][4]
    if d.conceal == "" then saw_conceal = true end
    if d.virt_text then
      for _, chunk in ipairs(d.virt_text) do
        if chunk[1]:find("sıradaki", 1, true) then
          saw_next = true
        end
      end
    end
  end
  local bar = vim.wo[vim.fn.bufwinid(buf)].winbar
  assert_contains(bar, "Test Parça")
  assert_contains(bar, "01:05 / 03:00")
  assert_true(saw_next, "sıradaki işaret extmark'ı olmalı")
  assert_true(saw_conceal, "yol kısaltma conceal extmark'ı olmalı")

  -- 1) Yinelenen dosyalardan İKİNCİ kopyayı (satır 3) dd ile sil -> playlist-remove 2 gitmeli.
  local cmark = #srv.commands + 1
  vim.api.nvim_win_set_cursor(0, { 3, 0 })
  feed_keys("dd")
  wait_for(function()
    return #srv.commands >= cmark and #srv.playlist == 3
  end, 1000, "ikinci kopya silinmeli")
  assert_eq(srv:cmds_named("playlist-remove")[1][2], 2, "ikinci yinelenen kopya (indis 2) silinmeli")
  assert_eq(srv:playlist_paths()[1], fA)
  assert_eq(srv:playlist_paths()[2], fB)
  assert_eq(srv:playlist_paths()[3], fC)

  -- 2) Çalan parçayı (satır 2 = fB) dd+p ile aşağı taşı -> playlist-move gitmeli, playlist-remove GİTMEMELİ!
  local rem_before = #srv:cmds_named("playlist-remove")
  local mov_before = #srv:cmds_named("playlist-move")
  vim.api.nvim_win_set_cursor(0, { 2, 0 })
  feed_keys("ddp")
  wait_for(function()
    return #srv:cmds_named("playlist-move") > mov_before
  end, 1000, "ddp sonrası playlist-move gitmeli")
  assert_eq(#srv:cmds_named("playlist-remove"), rem_before, "ddp çalan parçayı silmemeli")
  assert_eq(srv:playlist_paths()[1], fA)
  assert_eq(srv:playlist_paths()[2], fC)
  assert_eq(srv:playlist_paths()[3], fB)

  -- 3) Satır 1'deki ilk dosyayı yeni eklenen fD ile en sona taşı (LIS: tek move kontrolü).
  vim.api.nvim_buf_set_lines(buf, 3, 3, false, { fD })
  wait_for(function()
    return #srv.playlist == 4 and srv:playlist_paths()[4] == fD
  end, 1000, "yeni satır loadfile ile eklenmeli")

  local mov_before_rot = #srv:cmds_named("playlist-move")
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, { fC, fB, fD, fA })
  wait_for(function()
    return srv:playlist_paths()[1] == fC and srv:playlist_paths()[4] == fA
  end, 1000, "liste döndürme uygulanmalı")
  assert_eq(#srv:cmds_named("playlist-move") - mov_before_rot, 1, "tek döngüsel taşıma 1 playlist-move üretmeli")

  -- 4) :w dosya.m3u gerçek yolları yazmalı.
  vim.cmd("write " .. vim.fn.fnameescape(m3u_out))
  local f = assert(io.open(m3u_out, "rb"))
  local m3u_text = f:read("*a")
  f:close()
  assert_contains(m3u_text, "#EXTM3U")
  assert_contains(m3u_text, fA)
  assert_contains(m3u_text, fD)

  -- 5) Alt komutlar (:Nvgui music pause|volume|seek|next|prev|stop).
  local cmd_mark = #srv.commands + 1
  vim.cmd("Nvgui music pause")
  vim.cmd("Nvgui music volume 40")
  vim.cmd("Nvgui music seek 15")
  vim.cmd("Nvgui music next")
  vim.cmd("Nvgui music prev")
  wait_for(function()
    return #srv.commands >= cmd_mark + 4
  end, 1000)

  -- 6) `q` pencereyi kapatmalı, mpv çalışmaya devam etmeli.
  feed_keys("q")
  wait_for(function()
    return #vim.api.nvim_tabpage_list_wins(0) == 1
  end, 500, "q müzik penceresini kapatmalı")
  assert_not_contains(music.status(), "durdu")

  -- Alt komut tamamlama.
  local mcomp = commands.complete("pa", "Nvgui music pa", 14)
  assert_eq(mcomp[1], "pause")

  music.close()
  srv:close()
end)

test("music: kapak resmi (cover.png) yalnızca GUI ve image.available() varken açılır", function()
  local tmp = make_tmp_dir("nvgui-music-cover")
  local song = write_file(tmp .. "/song.mp3", "")
  local cover = write_file(tmp .. "/cover.png", "\137PNG\r\n\26\nfake")

  -- GUI bağlı ve image ikilisi mevcut.
  reset_env(true)
  image.setup({ cmd = "/bin/true" })
  local srv = new_fake_server()
  music.open({ song }, { launcher = srv:launcher() })
  wait_for(function()
    return #srv.playlist == 1
  end, 500)
  local music_win = vim.api.nvim_get_current_win()
  srv:send_json({ event = "property-change", name = "path", data = song })
  wait_for(function()
    return #vim.api.nvim_tabpage_list_wins(0) == 3
  end, 1000, "cover.png için küçük kapak penceresi açılmalı")
  assert_eq(vim.api.nvim_get_current_win(), music_win, "odak müzik penceresinde kalmalı")
  assert_true(cover ~= "")

  music.close()
  srv:close()
end)

-- ---------------------------------------------------------------------------
-- 3. video.lua: flag'ler, winbar, gizlenince duraklama, tam ekran, tuşlar
-- ---------------------------------------------------------------------------
test("video: bayraklar, winbar, gizlenince duraklama, tam ekran geri dönüşü ve tuşlar", function()
  reset_env(true)
  local srv = new_fake_server()
  local fake_surf_buf = vim.api.nvim_create_buf(true, true)
  local fake_surface = {
    buf = fake_surf_buf,
    close = function()
      if vim.api.nvim_buf_is_valid(fake_surf_buf) then
        pcall(vim.api.nvim_buf_delete, fake_surf_buf, { force = true })
      end
    end,
  }

  vim.cmd("split")
  local vid_win = vim.api.nvim_get_current_win()
  vim.api.nvim_win_set_buf(vid_win, fake_surf_buf)

  local sess = video.open({ "/tmp/-film.mkv" }, {
    launcher = srv:launcher(),
    surface = fake_surface,
  })
  assert_true(sess ~= nil)

  wait_for(function()
    return #srv:cmds_named("loadfile") == 1
  end, 1000, "video loadfile ile yüklenmeli")

  local argv = srv.all_argv[1]
  local joined = table.concat(argv, " ")
  assert_contains(joined, "--force-window")
  assert_contains(joined, "--idle")
  assert_contains(joined, "--no-terminal")
  assert_contains(joined, "--osc=no")
  assert_contains(joined, "--input-default-bindings=no")
  assert_contains(joined, "--hwdec=auto-safe")
  assert_contains(joined, "--save-position-on-quit")
  assert_contains(joined, "--watch-later-dir=")
  assert_not_contains(joined, "--no-config")
  assert_not_contains(joined, "-film.mkv")

  -- Durum -> winbar.
  srv:send_json({ event = "property-change", name = "time-pos", data = 90 })
  srv:send_json({ event = "property-change", name = "duration", data = 300 })
  srv:send_json({ event = "property-change", name = "volume", data = 85 })
  srv:send_json({ event = "property-change", name = "sub-visibility", data = true })
  srv:send_json({ event = "property-change", name = "track-list", data = {
    { id = 1, type = "audio", lang = "eng", selected = true },
    { id = 2, type = "sub", lang = "tur", selected = true },
  } })
  srv:send_json({ event = "property-change", name = "chapter-list", data = {
    { title = "Giriş", time = 0 },
    { title = "Doruk", time = 120 },
  } })
  srv:send_json({ event = "property-change", name = "chapter", data = 1 })
  drain(40)

  local wb = vim.wo[vid_win].winbar
  assert_contains(wb, "01:30/05:00")
  assert_contains(wb, "85%%")
  assert_contains(wb, "sub:tur")
  assert_contains(wb, "ses_izi:eng")
  assert_contains(wb, "böl:Doruk")

  -- Gizlenince durakla, görününce sürdür.
  local before_pause = #srv.commands + 1
  vim.cmd("tabnew")
  wait_for(function()
    for i = before_pause, #srv.commands do
      local c = srv.commands[i].cmd
      if c[1] == "set_property" and c[2] == "pause" and c[3] == true then
        return true
      end
    end
    return false
  end, 500, "sekme gizlenince video duraklamalı")

  local before_resume = #srv.commands + 1
  vim.cmd("tabclose")
  wait_for(function()
    for i = before_resume, #srv.commands do
      local c = srv.commands[i].cmd
      if c[1] == "set_property" and c[2] == "pause" and c[3] == false then
        return true
      end
    end
    return false
  end, 500, "sekme görününce video sürdürmeli")

  -- Kullanıcı kendisi duraklatırsa gizlenip görününce duraklamış kalmalı.
  vim.api.nvim_set_current_win(vid_win)
  feed_keys("<Space>")
  drain(30)
  local before_user_hide = #srv.commands + 1
  vim.cmd("tabnew")
  drain(30)
  vim.cmd("tabclose")
  drain(40)
  local resumed_after_user_pause = false
  for i = before_user_hide, #srv.commands do
    local c = srv.commands[i].cmd
    if c[1] == "set_property" and c[2] == "pause" and c[3] == false then
      resumed_after_user_pause = true
    end
  end
  assert_eq(resumed_after_user_pause, false, "kullanıcı duraklattıysa otomatik sürdürülmemeli")

  -- Tam ekran toggle (f -> yeni sekme ve gizli chrome, ikinci f -> eski haline).
  vim.o.laststatus = 2
  vim.o.showtabline = 1
  vim.o.cmdheight = 1
  vim.api.nvim_set_current_win(vid_win)
  feed_keys("f")
  assert_eq(#vim.api.nvim_list_tabpages(), 2, "f yeni sekme açmalı")
  assert_eq(vim.o.laststatus, 0)
  assert_eq(vim.o.showtabline, 0)
  assert_eq(vim.o.cmdheight, 0)

  feed_keys("f")
  assert_eq(#vim.api.nvim_list_tabpages(), 1, "ikinci f tam ekran sekmesini kapatmalı")
  assert_eq(vim.o.laststatus, 2)
  assert_eq(vim.o.showtabline, 1)
  assert_eq(vim.o.cmdheight, 1)

  -- kare ilerlet/geri, hız, altyazı/ses izi, bölüm seçimi.
  local orig_select = vim.ui.select
  vim.ui.select = function(items, _, on_choice)
    on_choice(items[1])
  end
  local extra_start = #srv.commands + 1
  vim.api.nvim_set_current_win(vid_win)
  for _, k in ipairs({ ".", "]", "[", "a", "v", "J", "c" }) do
    feed_keys(k)
  end
  vim.ui.select = orig_select
  wait_for(function()
    return #srv.commands >= extra_start + 6
  end, 500, "video tuş komutları sunucuya ulaşmadı")

  local saw_step, saw_up, saw_down, saw_aid, saw_sub, saw_sid, saw_ch = false, false, false, false, false, false, false
  for i = extra_start, #srv.commands do
    local c = srv.commands[i].cmd
    if c[1] == "frame-step" then saw_step = true end
    if c[1] == "set_property" and c[2] == "speed" and c[3] == 1.1 then saw_up = true end
    if c[1] == "set_property" and c[2] == "speed" and c[3] == 1.0 then saw_down = true end
    if c[1] == "cycle" and c[2] == "aid" then saw_aid = true end
    if c[1] == "cycle" and c[2] == "sub-visibility" then saw_sub = true end
    if c[1] == "cycle" and c[2] == "sid" then saw_sid = true end
    if c[1] == "set_property" and c[2] == "chapter" and c[3] == 0 then saw_ch = true end
  end
  assert_true(saw_step, ". kare ilerletmeli")
  assert_true(saw_up, "] hızı artırmalı")
  assert_true(saw_down, "[ hızı azaltmalı")
  assert_true(saw_aid, "a ses izini değiştirmeli")
  assert_true(saw_sub, "v altyazı görünürlüğünü değiştirmeli")
  assert_true(saw_sid, "J altyazı izini değiştirmeli")
  assert_true(saw_ch, "c bölüm seçimi chapter ayarlamalı")

  feed_keys(",")
  wait_for(function()
    for i = extra_start, #srv.commands do
      if srv.commands[i].cmd[1] == "frame-back-step" then
        return true
      end
    end
    return false
  end, 500, ", kare geri gitmeli")

  feed_keys("q")
  assert_eq(sess.closed, true)
  srv:close()
end)

-- ---------------------------------------------------------------------------
-- 4. Gerçek mpv duman testi (--ao=null); yoksa atla
-- ---------------------------------------------------------------------------
test("mpv: gerçek süreç duman testi (--ao=null)", function()
  if vim.fn.executable("mpv") ~= 1 then
    print("SKIP: mpv kurulu değil, gerçek süreç duman testi atlandı")
    return
  end
  reset_env(false)
  local p = mpv.new({
    kind = "audio",
    args = { "--no-config", "--ao=null" },
    connect_timeout_ms = 5000,
  })
  local sock_path = p._sock_path
  local sock_dir = p._sock_dir

  wait_for(function()
    return p.state == "calisiyor"
  end, 5000, "gerçek mpv IPC bağlanamadı")

  local got_vol = nil
  p:set("volume", 42)
  p:command({ "get_property", "volume" }, function(err, data)
    got_vol = { err = err, data = data }
  end)
  wait_for(function()
    return got_vol ~= nil
  end, 3000, "gerçek mpv volume yanıtı gelmedi")
  assert_eq(got_vol.err, nil)
  assert_eq(got_vol.data, 42)

  p:close({ sync = true })
  assert_eq(p.state, "kapali")
  assert_eq(uv.fs_stat(sock_path), nil, "gerçek mpv soketi silinmeli")
  assert_eq(uv.fs_stat(sock_dir), nil, "gerçek mpv dizini silinmeli")
end)

-- ---------------------------------------------------------------------------
-- Çalıştırıcı
-- ---------------------------------------------------------------------------
for _, t in ipairs(tests) do
  local ok, err = pcall(t.fn)
  if ok then
    passed = passed + 1
    print("PASS: " .. t.name)
  else
    failed = failed + 1
    print("FAIL: " .. t.name .. "\n  " .. tostring(err))
  end
end

cleanup_tmp()
print(string.format("\nSonuç: %d geçti, %d kaldı", passed, failed))
if failed > 0 then
  os.exit(1)
end