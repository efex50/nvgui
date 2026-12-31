-- nvgui terminal köprüsü (`lua/nvgui/embed.lua`), `source.lua` ve `app.run()` testleri.
local api = vim.api
local app_kit = require("nvgui.app")
local canvas = require("nvgui.canvas")
local embed = require("nvgui.embed")

local passed = 0
local failed = 0
local tests = {}

local function test(name, fn)
  tests[#tests + 1] = { name = name, fn = fn }
end

local function eq(actual, expected, msg)
  if not vim.deep_equal(actual, expected) then
    error(
      string.format("%s: beklenen=%s, gelen=%s", msg or "eşitlik hatası", vim.inspect(expected), vim.inspect(actual)),
      2
    )
  end
end

local function ok(cond, msg)
  if not cond then
    error(msg or "koşul sağlanmadı", 2)
  end
end

local function reset_editor(w, h)
  vim.cmd("silent! tabonly!")
  vim.cmd("silent! only!")
  local fresh = api.nvim_create_buf(true, true)
  api.nvim_win_set_buf(0, fresh)
  if w then
    vim.o.columns = math.max(w, 12)
  end
  if h then
    vim.o.lines = math.max(h + 2, 6)
  end
  if w then
    api.nvim_win_set_width(0, w)
  end
  if h then
    api.nvim_win_set_height(0, h)
  end
  for _, b in ipairs(api.nvim_list_bufs()) do
    if b ~= fresh and api.nvim_buf_is_valid(b) then
      pcall(api.nvim_buf_delete, b, { force = true })
    end
  end
  return fresh
end

local function all_bufs()
  local out = {}
  for _, b in ipairs(api.nvim_list_bufs()) do
    if api.nvim_buf_is_valid(b) then
      out[#out + 1] = b
    end
  end
  table.sort(out)
  return out
end

local function with_fake_sync(fn)
  local sync = require("nvgui.sync")
  local orig_notify = sync.notify
  local orig_rpc = vim.rpcnotify
  local notifies = {}

  vim.rpcnotify = function(chan, method, kind, payload)
    if method == "nvgui" then
      notifies[#notifies + 1] = { chan = chan, kind = kind, payload = vim.deepcopy(payload) }
      return 1
    end
    return orig_rpc(chan, method, kind, payload)
  end
  sync.notify = function(kind, payload)
    if not sync.is_attached() then
      return false
    end
    notifies[#notifies + 1] = { kind = kind, payload = vim.deepcopy(payload) }
    return true
  end

  local good, err = pcall(fn, {
    sync = sync,
    notifies = notifies,
    clear_logs = function()
      for k in pairs(notifies) do
        notifies[k] = nil
      end
    end,
  })

  sync._detach()
  sync.notify = orig_notify
  vim.rpcnotify = orig_rpc

  if not good then
    error(err, 0)
  end
end

local PY_CLIENT = [=[
import json
import os
import socket
import struct
import sys
import threading
import time

def mp_pack(v):
    if v is None:
        return b"\xc0"
    if v is False:
        return b"\xc2"
    if v is True:
        return b"\xc3"
    if isinstance(v, int):
        if 0 <= v <= 0x7F:
            return bytes([v])
        if -32 <= v < 0:
            return bytes([v & 0xFF])
        if 0 <= v <= 0xFF:
            return b"\xcc" + struct.pack(">B", v)
        if 0 <= v <= 0xFFFF:
            return b"\xcd" + struct.pack(">H", v)
        if 0 <= v <= 0xFFFFFFFF:
            return b"\xce" + struct.pack(">I", v)
        if 0 <= v <= 0xFFFFFFFFFFFFFFFF:
            return b"\xcf" + struct.pack(">Q", v)
        if -128 <= v < 0:
            return b"\xd0" + struct.pack(">b", v)
        if -32768 <= v < 0:
            return b"\xd1" + struct.pack(">h", v)
        if -2147483648 <= v < 0:
            return b"\xd2" + struct.pack(">i", v)
        return b"\xd3" + struct.pack(">q", v)
    if isinstance(v, float):
        return b"\xcb" + struct.pack(">d", v)
    if isinstance(v, bytes):
        n = len(v)
        if n <= 0xFF:
            return b"\xc4" + struct.pack(">B", n) + v
        if n <= 0xFFFF:
            return b"\xc5" + struct.pack(">H", n) + v
        return b"\xc6" + struct.pack(">I", n) + v
    if isinstance(v, str):
        b = v.encode("utf-8")
        n = len(b)
        if n <= 31:
            return bytes([0xA0 | n]) + b
        if n <= 0xFF:
            return b"\xd9" + struct.pack(">B", n) + b
        if n <= 0xFFFF:
            return b"\xda" + struct.pack(">H", n) + b
        return b"\xdb" + struct.pack(">I", n) + b
    if isinstance(v, (list, tuple)):
        n = len(v)
        if n <= 15:
            head = bytes([0x90 | n])
        elif n <= 0xFFFF:
            head = b"\xdc" + struct.pack(">H", n)
        else:
            head = b"\xdd" + struct.pack(">I", n)
        return head + b"".join(mp_pack(x) for x in v)
    if isinstance(v, dict):
        n = len(v)
        if n <= 15:
            head = bytes([0x80 | n])
        elif n <= 0xFFFF:
            head = b"\xde" + struct.pack(">H", n)
        else:
            head = b"\xdf" + struct.pack(">I", n)
        return head + b"".join(mp_pack(k) + mp_pack(val) for k, val in v.items())
    raise TypeError(f"unsupported type: {type(v)}")

class Reader:
    def __init__(self, sock):
        self.sock = sock
        self.buf = bytearray()
        self.pos = 0

    def need(self, n):
        while len(self.buf) - self.pos < n:
            chunk = self.sock.recv(65536)
            if not chunk:
                raise EOFError("socket closed")
            self.buf.extend(chunk)
        out = bytes(self.buf[self.pos:self.pos + n])
        self.pos += n
        if self.pos > 65536:
            del self.buf[:self.pos]
            self.pos = 0
        return out

    def read(self):
        b = self.need(1)[0]
        if b <= 0x7F:
            return b
        if 0x80 <= b <= 0x8F:
            return self.read_map(b & 0x0F)
        if 0x90 <= b <= 0x9F:
            return self.read_arr(b & 0x0F)
        if 0xA0 <= b <= 0xBF:
            return self.need(b & 0x1F).decode("utf-8", errors="replace")
        if b >= 0xE0:
            return b - 256
        if b == 0xC0:
            return None
        if b == 0xC2:
            return False
        if b == 0xC3:
            return True
        if b == 0xC4:
            return self.need(struct.unpack(">B", self.need(1))[0])
        if b == 0xC5:
            return self.need(struct.unpack(">H", self.need(2))[0])
        if b == 0xC6:
            return self.need(struct.unpack(">I", self.need(4))[0])
        if b == 0xCA:
            return struct.unpack(">f", self.need(4))[0]
        if b == 0xCB:
            return struct.unpack(">d", self.need(8))[0]
        if b == 0xCC:
            return struct.unpack(">B", self.need(1))[0]
        if b == 0xCD:
            return struct.unpack(">H", self.need(2))[0]
        if b == 0xCE:
            return struct.unpack(">I", self.need(4))[0]
        if b == 0xCF:
            return struct.unpack(">Q", self.need(8))[0]
        if b == 0xD0:
            return struct.unpack(">b", self.need(1))[0]
        if b == 0xD1:
            return struct.unpack(">h", self.need(2))[0]
        if b == 0xD2:
            return struct.unpack(">i", self.need(4))[0]
        if b == 0xD3:
            return struct.unpack(">q", self.need(8))[0]
        if b in (0xD4, 0xD5, 0xD6, 0xD7, 0xD8):
            sizes = {0xD4: 1, 0xD5: 2, 0xD6: 4, 0xD7: 8, 0xD8: 16}
            ext_type = struct.unpack(">b", self.need(1))[0]
            return {"_ext": ext_type, "data": self.need(sizes[b]).hex()}
        if b == 0xC7:
            n = struct.unpack(">B", self.need(1))[0]
            ext_type = struct.unpack(">b", self.need(1))[0]
            return {"_ext": ext_type, "data": self.need(n).hex()}
        if b == 0xC8:
            n = struct.unpack(">H", self.need(2))[0]
            ext_type = struct.unpack(">b", self.need(1))[0]
            return {"_ext": ext_type, "data": self.need(n).hex()}
        if b == 0xC9:
            n = struct.unpack(">I", self.need(4))[0]
            ext_type = struct.unpack(">b", self.need(1))[0]
            return {"_ext": ext_type, "data": self.need(n).hex()}
        if b == 0xD9:
            return self.need(struct.unpack(">B", self.need(1))[0]).decode("utf-8", errors="replace")
        if b == 0xDA:
            return self.need(struct.unpack(">H", self.need(2))[0]).decode("utf-8", errors="replace")
        if b == 0xDB:
            return self.need(struct.unpack(">I", self.need(4))[0]).decode("utf-8", errors="replace")
        if b == 0xDC:
            return self.read_arr(struct.unpack(">H", self.need(2))[0])
        if b == 0xDD:
            return self.read_arr(struct.unpack(">I", self.need(4))[0])
        if b == 0xDE:
            return self.read_map(struct.unpack(">H", self.need(2))[0])
        if b == 0xDF:
            return self.read_map(struct.unpack(">I", self.need(4))[0])
        raise ValueError(f"unknown byte {b:#x}")

    def read_arr(self, n):
        return [self.read() for _ in range(n)]

    def read_map(self, n):
        out = {}
        for _ in range(n):
            k = self.read()
            if isinstance(k, bytes):
                k = k.decode("utf-8", errors="replace")
            out[k] = self.read()
        return out

def norm(v):
    if isinstance(v, bytes):
        return v.decode("utf-8", errors="replace")
    if isinstance(v, list):
        return [norm(x) for x in v]
    if isinstance(v, dict):
        return {str(norm(k)): norm(val) for k, val in v.items()}
    return v

out_path = sys.argv[1]
sock_path = os.environ["NVIM"]
sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
sock.connect(sock_path)
write_lock = threading.Lock()
log_lock = threading.Lock()
pending = {}
pending_lock = threading.Lock()
next_id = 1

def log(obj):
    with log_lock:
        with open(out_path, "a", encoding="utf-8") as f:
            f.write(json.dumps(obj) + "\n")
            f.flush()

def send_msg(msg):
    data = mp_pack(msg)
    with write_lock:
        sock.sendall(data)

def reader_loop():
    r = Reader(sock)
    try:
        while True:
            msg = r.read()
            if not isinstance(msg, list) or len(msg) < 3:
                continue
            kind = msg[0]
            if kind == 1 and len(msg) == 4:
                msgid, err, res = msg[1], norm(msg[2]), norm(msg[3])
                with pending_lock:
                    slot = pending.pop(msgid, None)
                if slot:
                    slot["err"] = err
                    slot["res"] = res
                    slot["ev"].set()
            elif kind == 2:
                method = norm(msg[1])
                params = norm(msg[2]) if len(msg) > 2 else []
                if method == "nvgui_embed" and isinstance(params, list) and params:
                    log({"type": "notify", "ts": time.monotonic(), "payload": params[0]})
            elif kind == 0 and len(msg) == 4:
                send_msg([1, msg[1], "unsupported", None])
    except EOFError:
        pass
    except Exception as e:
        log({"type": "reader_error", "error": str(e)})

threading.Thread(target=reader_loop, daemon=True).start()

def rpc_call(method, params):
    global next_id
    ev = threading.Event()
    slot = {"ev": ev, "err": None, "res": None}
    with pending_lock:
        msgid = next_id
        next_id += 1
        pending[msgid] = slot
    send_msg([0, msgid, method, params])
    if not ev.wait(5.0):
        raise TimeoutError(f"timeout on {method}")
    return slot["err"], slot["res"]

def rpc_notify(method, params):
    send_msg([2, method, params])

err, info = rpc_call("nvim_get_api_info", [])
if err:
    log({"type": "error", "error": str(err)})
    sys.exit(2)
chan = info[0]
pid = os.getpid()
log({"type": "ready", "chan": chan, "pid": pid})

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    cmd = json.loads(line)
    op = cmd["op"]
    tag = cmd.get("tag")
    if op == "hello":
        payload = {
            "chan": cmd.get("chan", chan),
            "pid": cmd.get("pid", pid),
            "v": cmd.get("v", 1),
        }
        e, r = rpc_call("nvim_exec_lua", ['return require("nvgui.embed").hello(...)', [payload]])
        log({"type": "reply", "tag": tag, "err": e, "res": r})
    elif op == "call":
        e, r = rpc_call("nvim_exec_lua", [cmd["code"], cmd.get("args", [])])
        log({"type": "reply", "tag": tag, "err": e, "res": r})
    elif op == "notify":
        rpc_notify("nvim_exec_lua", [cmd["code"], cmd.get("args", [])])
    elif op == "quit":
        log({"type": "bye", "tag": tag})
        break
sock.close()
]=]

local tmp_root = vim.fn.tempname()
vim.fn.mkdir(tmp_root .. "/bin", "p")
local client_py = tmp_root .. "/client.py"
vim.fn.writefile(vim.split(PY_CLIENT, "\n", { plain = true }), client_py)
local fake_img = tmp_root .. "/bin/nvgui-image"
local fake_vid = tmp_root .. "/bin/nvgui-video"
vim.fn.writefile({ "#!/bin/sh", "exit 0" }, fake_img)
vim.fn.writefile({ "#!/bin/sh", "exit 0" }, fake_vid)
vim.fn.setfperm(fake_img, "rwxr-xr-x")
vim.fn.setfperm(fake_vid, "rwxr-xr-x")

local img_a = tmp_root .. "/a.png"
local img_b = tmp_root .. "/b.png"
local vid_a = tmp_root .. "/v.mkv"
for _, p in ipairs({ img_a, img_b, vid_a }) do
  local f = assert(io.open(p, "wb"))
  f:write("\137PNG\r\n\26\n")
  f:close()
end

local orig_path = vim.env.PATH
vim.env.PATH = tmp_root .. "/bin:" .. (orig_path or "")

-- Test her zaman kendi izole dinleme soketini açsın (dış $NVIM oturumuna dokunmasın).
local test_server = vim.fn.serverstart(tmp_root .. "/nvim.sock")
ok(type(test_server) == "string" and test_server ~= "", "test soketi açılamadı")

local function read_events(path)
  if vim.fn.filereadable(path) ~= 1 then
    return {}
  end
  local lines = vim.fn.readfile(path)
  local out = {}
  for i = 1, #lines do
    if lines[i] ~= "" then
      local dec_ok, item = pcall(vim.json.decode, lines[i])
      if dec_ok then
        out[#out + 1] = item
      end
    end
  end
  return out
end

local function spawn_term_client(sock_path, opts)
  opts = opts or {}
  local log_path = vim.fn.tempname() .. ".jsonl"
  local buf = api.nvim_create_buf(false, true)
  local prev_win = api.nvim_get_current_win()
  if opts.reuse_buf then
    api.nvim_buf_delete(buf, { force = true })
    buf = opts.reuse_buf
  end
  api.nvim_win_set_buf(prev_win, buf)
  local cmd = opts.cmd_override
    or (opts.wrapped_sh
      and { "sh", "-c", string.format("python3 -u %q %q; cat >/dev/null", client_py, log_path) }
      or { "python3", "-u", client_py, log_path })
  local exited = false
  local job = vim.fn.jobstart(cmd, {
    term = true,
    env = { NVIM = sock_path },
    on_exit = function()
      exited = true
    end,
  })
  ok(job and job > 0, "terminal istemci başlatılamadı")

  local ready = nil
  local ready_ok = vim.wait(5000, function()
    for _, ev in ipairs(read_events(log_path)) do
      if ev.type == "ready" then
        ready = ev
        return true
      end
    end
    return false
  end, 20)
  ok(ready_ok and ready ~= nil, "istemci ready olmadı")

  local client = {
    buf = buf,
    job = job,
    chan = ready.chan,
    pid = ready.pid,
    log_path = log_path,
  }
  function client:send(obj)
    api.nvim_chan_send(self.job, vim.json.encode(obj) .. "\n")
  end
  function client:events()
    return read_events(self.log_path)
  end
  function client:wait_reply(tag, timeout_ms)
    local found = nil
    local got = vim.wait(timeout_ms or 5000, function()
      for _, ev in ipairs(self:events()) do
        if ev.type == "reply" and ev.tag == tag then
          found = ev
          return true
        end
      end
      return false
    end, 15)
    ok(got and found ~= nil, "yanıt zaman aşımı: " .. tostring(tag))
    return found
  end
  function client:wait_notify(pred, timeout_ms, msg)
    local found = nil
    local got = vim.wait(timeout_ms or 5000, function()
      for _, ev in ipairs(self:events()) do
        if ev.type == "notify" and pred(ev.payload, ev) then
          found = ev.payload
          return true
        end
      end
      return false
    end, 15)
    ok(got and found ~= nil, msg or "bildirim zaman aşımı")
    return found
  end
  function client:close()
    if not exited then
      pcall(function()
        self:send({ op = "quit", tag = "quit" })
      end)
      vim.wait(1000, function()
        return exited
      end, 15)
    end
    if not exited then
      pcall(vim.fn.jobstop, self.job)
      vim.wait(1000, function()
        return exited
      end, 15)
    end
    pcall(vim.fn.delete, self.log_path)
    if api.nvim_buf_is_valid(self.buf) then
      pcall(api.nvim_buf_delete, self.buf, { force = true })
    end
  end
  return client
end

local function wait_for(pred, timeout_ms, msg)
  local got = vim.wait(timeout_ms or 5000, pred, 15)
  ok(got, msg or "koşul zaman aşımına uğradı")
end

-- 1. Gerçek :terminal istemcisiyle hello/set/ready/resize/path değişimi/yanlış chan/video/remove/bye.
test("gerçek terminal istemcisiyle hello, set, ready, resize, path değişimi, yanlış chan, video ve remove", function()
  local root = reset_editor(40, 12)
  local baseline = all_bufs()
  with_fake_sync(function(ctx)
    ctx.sync._attach(42, {})
    local c = spawn_term_client(test_server)
    local term_buf = c.buf

    -- Terminali olmayan pid (bu nvim'in kendi pid'i) reddedilmeli.
    c:send({ op = "hello", tag = "bad_pid", pid = vim.fn.getpid() })
    local r_bad = c:wait_reply("bad_pid")
    eq(r_bad.err, vim.NIL)
    eq(r_bad.res.ok, false)

    -- Geçerli hello
    c:send({ op = "hello", tag = "hello1" })
    local r1 = c:wait_reply("hello1")
    eq(r1.err, vim.NIL)
    eq(r1.res, { ok = true, attached = true })

    -- Image set -> embed bildirimi gitmeli
    ctx.clear_logs()
    c:send({
      op = "notify",
      code = 'require("nvgui.embed").set(...)',
      args = { { chan = c.chan, id = 1, kind = "image", path = img_a, rows = 4, cols = 10, background = "#112233" } },
    })
    wait_for(function()
      for _, n in ipairs(ctx.notifies) do
        if n.kind == "embed" and n.payload.app == term_buf and n.payload.id == 1 then
          return true
        end
      end
      return false
    end, 3000, "image embed bildirimi gelmedi")

    local src1 = nil
    for _, n in ipairs(ctx.notifies) do
      if n.kind == "embed" and n.payload.app == term_buf and n.payload.id == 1 then
        src1 = n.payload.source
        eq(n.payload.rows, 4)
        eq(n.payload.cols, 10)
      end
    end
    ok(src1 ~= nil and api.nvim_buf_is_valid(src1))

    -- Üreticiden loaded gelince istemciye ready bildirimi gitmeli
    canvas._on_message(src1, vim.mpack.encode({ type = "loaded", id = 1, width = 10, height = 10 }))
    local ready_ev = c:wait_notify(function(p)
      return p.event == "ready" and p.id == 1
    end, 3000, "ready bildirimi gelmedi")
    eq(ready_ev, { event = "ready", id = 1 })

    -- Boyut güncellemesi üreticiyi yeniden başlatmamalı (aynı source buffer!)
    ctx.clear_logs()
    c:send({
      op = "notify",
      code = 'require("nvgui.embed").set(...)',
      args = { { chan = c.chan, id = 1, kind = "image", path = img_a, rows = 6, cols = 14 } },
    })
    wait_for(function()
      for _, n in ipairs(ctx.notifies) do
        if n.kind == "embed" and n.payload.app == term_buf and n.payload.id == 1 then
          return true
        end
      end
      return false
    end, 3000, "boyut güncellemesi embed bildirimi gelmedi")
    ok(api.nvim_buf_is_valid(src1), "eski üretici buffer kapanmamalı")
    for _, n in ipairs(ctx.notifies) do
      if n.kind == "embed" and n.payload.id == 1 then
        eq(n.payload.source, src1, "boyut değişince aynı source kalmalı")
        eq(n.payload.rows, 6)
        eq(n.payload.cols, 14)
      end
    end

    -- Farklı path: eski buffer silinir, yeni source açılır
    ctx.clear_logs()
    c:send({
      op = "notify",
      code = 'require("nvgui.embed").set(...)',
      args = { { chan = c.chan, id = 1, kind = "image", path = img_b, rows = 6, cols = 14 } },
    })
    wait_for(function()
      for _, n in ipairs(ctx.notifies) do
        if n.kind == "embed" and n.payload.app == term_buf and n.payload.id == 1 and n.payload.source ~= src1 then
          return true
        end
      end
      return false
    end, 3000, "path değişimi yeni embed getirmedi")
    ok(not api.nvim_buf_is_valid(src1), "path değişince eski buffer silinmeli")
    local src2 = nil
    for _, n in ipairs(ctx.notifies) do
      if n.kind == "embed" and n.payload.id == 1 and n.payload.source ~= src1 then
        src2 = n.payload.source
      end
    end
    ok(src2 ~= nil and api.nvim_buf_is_valid(src2))

    -- Yanlış chan: remove, set, video ve bye etkisiz kalmalı
    ctx.clear_logs()
    local bad_chan = c.chan + 9999
    c:send({
      op = "notify",
      code = 'local a, b, d = ...; local e = require("nvgui.embed"); e.remove(a); e.set(b); e.bye(d)',
      args = {
        { chan = bad_chan, id = 1 },
        { chan = bad_chan, id = 1, kind = "image", path = img_a, rows = 2, cols = 2 },
        { chan = bad_chan },
      },
    })
    -- Sonrasında geçerli bir ping çağrısı yapıp önceki bildirimin işlendiğinden emin ol.
    c:send({ op = "call", tag = "sync1", code = "return true" })
    c:wait_reply("sync1")
    ok(api.nvim_buf_is_valid(src2), "yanlış chan mevcut buffer'ı silememeli")
    for _, n in ipairs(ctx.notifies) do
      ok(n.kind ~= "embed_remove", "yanlış chan embed_remove yollamamalı")
    end

    -- Video set + ready + video olay hız sınırı + video() komutları + kısmi bozuk komut
    ctx.clear_logs()
    c:send({
      op = "notify",
      code = 'require("nvgui.embed").set(...)',
      args = { { chan = c.chan, id = 2, kind = "video", path = vid_a, rows = 3, cols = 8, paused = true, volume = 80 } },
    })
    wait_for(function()
      for _, n in ipairs(ctx.notifies) do
        if n.kind == "embed" and n.payload.app == term_buf and n.payload.id == 2 then
          return true
        end
      end
      return false
    end, 3000, "video embed bildirimi gelmedi")
    local vbuf = nil
    for _, n in ipairs(ctx.notifies) do
      if n.kind == "embed" and n.payload.id == 2 then
        vbuf = n.payload.source
      end
    end
    ok(vbuf ~= nil and api.nvim_buf_is_valid(vbuf))

    -- ready + info + hızlı clock patlaması
    canvas._on_message(vbuf, vim.json.encode({ v = 1, id = 0, seq = 0, kind = "ready", value = 5555 }))
    canvas._on_message(vbuf, vim.json.encode({
      v = 1, id = 1, seq = 1, kind = "info",
      value = { duration = 60, tracks = {}, chapters = {} },
    }))
    c:wait_notify(function(p)
      return p.event == "ready" and p.id == 2
    end, 3000, "video ready gelmedi")

    -- Arka arkaya 10 clock olayı -> 250 ms sınırı nedeniyle 1 sn içinde en çok 4 video bildirimi
    for i = 1, 10 do
      canvas._on_message(vbuf, vim.json.encode({
        v = 1, id = 1, seq = 1, kind = "clock",
        value = { pos = i, pause = false, drops = 0 },
      }))
    end
    c:wait_notify(function(p)
      return p.event == "video" and p.id == 2 and p.time == 10
    end, 1500, "son video time=10 bildirimi ulaşmadı")
    local vid_evs = {}
    for _, ev in ipairs(c:events()) do
      if ev.type == "notify" and ev.payload.event == "video" and ev.payload.id == 2 then
        vid_evs[#vid_evs + 1] = ev
      end
    end
    ok(#vid_evs >= 1 and #vid_evs <= 4, "video bildirim sayısı en çok 4 olmalı: " .. #vid_evs)

    -- video() komutları (geçerli + kısmi bozuk + varsayılan mutlak seek)
    ctx.clear_logs()
    c:send({
      op = "notify",
      code = 'local a, b, d = ...; local e = require("nvgui.embed"); e.video(a); e.video(b); e.video(d)',
      args = {
        { chan = c.chan, id = 2, pause = true, volume = 999 }, -- kısmi bozuk: yok sayılmalı
        { chan = c.chan, id = 2, pause = false, volume = 40, seek = 5, relative = true },
        { chan = c.chan, id = 2, seek = 12 },
      },
    })
    c:send({ op = "call", tag = "sync2", code = "return true" })
    c:wait_reply("sync2")
    local vcmds = {}
    for _, n in ipairs(ctx.notifies) do
      if n.kind == "canvas_message" and n.payload.buf == vbuf then
        vcmds[#vcmds + 1] = vim.json.decode(n.payload.data).cmd
      end
    end
    eq(vcmds, {
      { pause = false },
      { gain = 40 },
      { seek = { pos = 5, relative = true } },
      { seek = { pos = 12, relative = false } },
    }, "video komut sırası")

    -- Resim üreticisi hatası -> embed_remove + istemciye error olayı
    ctx.clear_logs()
    canvas._on_message(src2, vim.mpack.encode({ type = "error", id = 1, path = img_b, message = "bozuk" }))
    local err_ev = c:wait_notify(function(p)
      return p.event == "error" and p.id == 1
    end, 3000, "image error bildirimi gelmedi")
    eq(err_ev, { event = "error", id = 1, message = "bozuk" })
    local saw_err_rem = false
    for _, n in ipairs(ctx.notifies) do
      if n.kind == "embed_remove" and n.payload.app == term_buf and n.payload.id == 1 then
        saw_err_rem = true
      end
    end
    ok(saw_err_rem, "image error sonrası embed_remove gelmeli")

    -- detach / attach: üreticiler kapanır, attached=false/true gider, geri bağlanınca embed tekrar kurulur
    ctx.clear_logs()
    ctx.sync._detach(42)
    c:wait_notify(function(p)
      return p.event == "attached" and p.attached == false
    end, 3000, "detach bildirimi gelmedi")
    ok(not api.nvim_buf_is_valid(src2), "detach sonrası resim buffer kapanmalı")
    ok(not api.nvim_buf_is_valid(vbuf), "detach sonrası video buffer kapanmalı")

    ctx.clear_logs()
    ctx.sync._attach(99, {})
    c:wait_notify(function(p)
      return p.event == "attached" and p.attached == true
    end, 3000, "attach bildirimi gelmedi")
    local re_img, re_vid = nil, nil
    for _, n in ipairs(ctx.notifies) do
      if n.kind == "embed" and n.payload.app == term_buf then
        if n.payload.id == 1 then re_img = n.payload.source end
        if n.payload.id == 2 then re_vid = n.payload.source end
      end
    end
    ok(re_img ~= nil and api.nvim_buf_is_valid(re_img), "attach sonrası resim yeniden kurulmalı")
    ok(re_vid ~= nil and api.nvim_buf_is_valid(re_vid), "attach sonrası video yeniden kurulmalı")

    -- remove: embed_remove gider ve buffer kapanır
    ctx.clear_logs()
    c:send({
      op = "notify",
      code = 'require("nvgui.embed").remove(...)',
      args = { { chan = c.chan, id = 1 } },
    })
    wait_for(function()
      for _, n in ipairs(ctx.notifies) do
        if n.kind == "embed_remove" and n.payload.app == term_buf and n.payload.id == 1 then
          return true
        end
      end
      return false
    end, 3000, "embed_remove gelmedi")
    ok(not api.nvim_buf_is_valid(re_img), "remove sonrası buffer silinmeli")

    -- bye: kalan video kaydı da temizlenmeli
    ctx.clear_logs()
    c:send({
      op = "notify",
      code = 'require("nvgui.embed").bye(...)',
      args = { { chan = c.chan } },
    })
    wait_for(function()
      return not api.nvim_buf_is_valid(re_vid)
    end, 3000, "bye sonrası video buffer silinmeli")
    local saw_rem2 = false
    for _, n in ipairs(ctx.notifies) do
      if n.kind == "embed_remove" and n.payload.id == 2 then saw_rem2 = true end
    end
    ok(saw_rem2, "bye sonrası embed_remove(2) gelmeli")

    c:close()
    api.nvim_set_current_buf(root)
    eq(all_bufs(), baseline, "buffer sızıntısı olmamalı")
  end)
end)

-- 2. ppid zinciri, aynı terminal buffer'da ikinci hello, SIGKILL (1 sn zamanlayıcı) ve BufWipeout temizliği.
test("ppid zinciri, ikinci hello devralması, SIGKILL (zamanlayıcı) ve BufWipeout temizliği", function()
  local root = reset_editor(40, 12)
  local baseline = all_bufs()
  with_fake_sync(function(ctx)
    ctx.sync._attach(42, {})
    -- sh içinde python3: c1.pid != terminal_job_pid olduğu için ppid zinciri gerçekten sınanır.
    local c1 = spawn_term_client(test_server, { wrapped_sh = true })
    ok(c1.pid ~= vim.b[c1.buf].terminal_job_pid, "ppid zinciri için alt süreç olmalı")
    c1:send({ op = "hello", tag = "h1" })
    eq(c1:wait_reply("h1").res.ok, true)

    c1:send({
      op = "notify",
      code = 'require("nvgui.embed").set(...)',
      args = { { chan = c1.chan, id = 1, kind = "image", path = img_a, rows = 2, cols = 4 } },
    })
    wait_for(function()
      for _, n in ipairs(ctx.notifies) do
        if n.kind == "embed" and n.payload.app == c1.buf and n.payload.id == 1 then
          return true
        end
      end
      return false
    end, 3000, "c1 embed gelmedi")
    local src1 = nil
    for _, n in ipairs(ctx.notifies) do
      if n.kind == "embed" and n.payload.id == 1 then src1 = n.payload.source end
    end
    ok(src1 and api.nvim_buf_is_valid(src1))

    -- İkinci istemci aynı terminal buffer'ının pid'i ile hello atar -> önceki kayıtlar silinmeli.
    local c2 = spawn_term_client(test_server)
    ctx.clear_logs()
    c2:send({ op = "hello", tag = "h2", pid = c1.pid })
    eq(c2:wait_reply("h2").res.ok, true)
    ok(not api.nvim_buf_is_valid(src1), "yeni hello eski istemcinin buffer'ını silmeli")

    -- c2 bir yüzey açsın; eski istemci c1 artık ona dokunamamalı.
    ctx.clear_logs()
    c2:send({
      op = "notify",
      code = 'require("nvgui.embed").set(...)',
      args = { { chan = c2.chan, id = 3, kind = "image", path = img_b, rows = 3, cols = 5 } },
    })
    wait_for(function()
      for _, n in ipairs(ctx.notifies) do
        if n.kind == "embed" and n.payload.app == c1.buf and n.payload.id == 3 then
          return true
        end
      end
      return false
    end, 3000, "c2 embed gelmedi")
    local src2 = nil
    for _, n in ipairs(ctx.notifies) do
      if n.kind == "embed" and n.payload.id == 3 then src2 = n.payload.source end
    end
    ok(src2 and api.nvim_buf_is_valid(src2))

    ctx.clear_logs()
    c1:send({
      op = "notify",
      code = 'require("nvgui.embed").remove(...)',
      args = { { chan = c1.chan, id = 3 } },
    })
    c1:send({ op = "call", tag = "c1_sync", code = "return true" })
    c1:wait_reply("c1_sync")
    ok(api.nvim_buf_is_valid(src2), "eski istemci yeni istemcinin kaydını silememeli")

    -- c1'in python alt süreci SIGKILL ile öldürülünce sh açık kalır -> 1 sn zamanlayıcısı c2 değil c1 için değil,
    -- yeni bir c3'ü kendi sh'ı içinde öldürüp 1 sn zamanlayıcısını sınayalım.
    c2:close()
    c1:close()

    local c3 = spawn_term_client(test_server, { wrapped_sh = true })
    ctx.clear_logs()
    c3:send({ op = "hello", tag = "h3" })
    eq(c3:wait_reply("h3").res.ok, true)
    c3:send({
      op = "notify",
      code = 'require("nvgui.embed").set(...)',
      args = { { chan = c3.chan, id = 4, kind = "image", path = img_b, rows = 3, cols = 5 } },
    })
    wait_for(function()
      for _, n in ipairs(ctx.notifies) do
        if n.kind == "embed" and n.payload.app == c3.buf and n.payload.id == 4 then
          return true
        end
      end
      return false
    end, 3000, "c3 embed gelmedi")
    local src3 = nil
    for _, n in ipairs(ctx.notifies) do
      if n.kind == "embed" and n.payload.id == 4 then src3 = n.payload.source end
    end
    ok(src3 and api.nvim_buf_is_valid(src3))

    ctx.clear_logs()
    vim.uv.kill(c3.pid, "sigkill")
    wait_for(function()
      return not api.nvim_buf_is_valid(src3)
    end, 4000, "SIGKILL sonrası (1 sn zamanlayıcı) üretici buffer silinmeli")
    local saw_rem4 = false
    for _, n in ipairs(ctx.notifies) do
      if n.kind == "embed_remove" and n.payload.id == 4 then saw_rem4 = true end
    end
    ok(saw_rem4, "SIGKILL sonrası embed_remove(4) gelmeli")
    c3:close()

    -- BufWipeout temizliği
    local c4 = spawn_term_client(test_server)
    ctx.clear_logs()
    c4:send({ op = "hello", tag = "h4" })
    eq(c4:wait_reply("h4").res.ok, true)
    c4:send({
      op = "notify",
      code = 'require("nvgui.embed").set(...)',
      args = { { chan = c4.chan, id = 5, kind = "image", path = img_a, rows = 2, cols = 3 } },
    })
    wait_for(function()
      for _, n in ipairs(ctx.notifies) do
        if n.kind == "embed" and n.payload.app == c4.buf and n.payload.id == 5 then
          return true
        end
      end
      return false
    end, 3000, "c4 embed gelmedi")
    local src4 = nil
    for _, n in ipairs(ctx.notifies) do
      if n.kind == "embed" and n.payload.id == 5 then src4 = n.payload.source end
    end
    ok(src4 and api.nvim_buf_is_valid(src4))

    ctx.clear_logs()
    api.nvim_buf_delete(c4.buf, { force = true })
    ok(not api.nvim_buf_is_valid(src4), "BufWipeout sonrası üretici buffer silinmeli")
    local saw_rem5 = false
    for _, n in ipairs(ctx.notifies) do
      if n.kind == "embed_remove" and n.payload.id == 5 then saw_rem5 = true end
    end
    ok(saw_rem5, "BufWipeout sonrası embed_remove(5) gelmeli")
    c4:close()

    api.nvim_set_current_buf(root)
    eq(all_bufs(), baseline, "buffer sızıntısı olmamalı")
  end)
end)

-- 3. Bozuk girdiler hata fırlatmaz ve durumu bozmaz.
test("bozuk girdiler sessizce yok sayılır ve hata fırlatmaz", function()
  local r
  r = embed.hello(nil)
  eq(r.ok, false)
  r = embed.hello(123)
  eq(r.ok, false)
  r = embed.hello({ v = 2, chan = 1, pid = 1 })
  eq(r.ok, false)
  r = embed.hello({ v = 1, chan = 0, pid = 1 })
  eq(r.ok, false)
  r = embed.hello({ v = 1, chan = 99999999, pid = 1 })
  eq(r.ok, false)
  r = embed.hello({ v = 1, chan = 1.5, pid = 1 })
  eq(r.ok, false)
  r = embed.hello({ v = 1, chan = 1, pid = -5 })
  eq(r.ok, false)

  for _, bad in ipairs({
    nil,
    "x",
    {},
    { chan = 0 },
    { chan = 0 / 0 },
    { chan = math.huge },
    { chan = 99999999, id = 1, kind = "image", path = img_a, rows = 2, cols = 2 },
    { chan = 1, id = 0, kind = "image", path = img_a, rows = 2, cols = 2 },
    { chan = 1, id = 112, kind = "image", path = img_a, rows = 2, cols = 2 },
    { chan = 1, id = 1, kind = "pdf", path = img_a, rows = 2, cols = 2 },
    { chan = 1, id = 1, kind = "image", path = "goreli.png", rows = 2, cols = 2 },
    { chan = 1, id = 1, kind = "image", path = "/tmp/a\nb.png", rows = 2, cols = 2 },
    { chan = 1, id = 1, kind = "image", path = img_a, rows = 113, cols = 2 },
    { chan = 1, id = 1, kind = "image", path = img_a, rows = 2, cols = 2001 },
    { chan = 1, id = 1, kind = "image", path = img_a, rows = 2, cols = 2, volume = 101 },
    { chan = 1, id = 1, kind = "image", path = img_a, rows = 2, cols = 2, background = "red" },
    { chan = 1, id = 1, kind = "image", path = img_a, rows = 2, cols = 2, paused = "yes" },
  }) do
    embed.set(bad)
    embed.video(bad)
    embed.remove(bad)
    embed.bye(bad)
  end
end)

-- 4. app.run(): executable olmayan, çıkış 0 (tab/split/vsplit/current), çıkış != 0, COLORTERM/env/cwd.
test("app.run() hata, çıkış 0, çıkış != 0, pencere seçenekleri ve COLORTERM davranışı", function()
  local root = reset_editor(40, 12)
  local win = api.nvim_get_current_win()
  vim.wo[win].number = true
  vim.wo[win].wrap = true
  local base_bufs = all_bufs()
  local base_wins = #api.nvim_list_wins()
  local base_tabs = #api.nvim_list_tabpages()

  -- Executable değil veya bozuk argüman -> nil, err ve pencere/buffer kalmaz
  local h, err = app_kit.run({ "/olmayan/nvgui-yok-program" })
  eq(h, nil)
  ok(type(err) == "string" and #err > 0)
  eq(all_bufs(), base_bufs)
  eq(#api.nvim_list_wins(), base_wins)
  eq(#api.nvim_list_tabpages(), base_tabs)

  h, err = app_kit.run({})
  eq(h, nil)
  ok(type(err) == "string")
  h, err = app_kit.run({ "true" }, { placement = "bogus" })
  eq(h, nil)
  ok(type(err) == "string")

  -- Çıkış kodu 0 (varsayılan placement = tab), env/COLORTERM/cwd doğrulaması
  local probe_out = tmp_root .. "/run_probe.json"
  local exit_code = nil
  local h0, err0 = app_kit.run({
    "python3", "-c",
    "import json,os,sys; open(sys.argv[1],'w').write(json.dumps({'ct':os.environ.get('COLORTERM'),'x':os.environ.get('NVGUI_TEST_X'),'cwd':os.getcwd()}))",
    probe_out,
  }, {
    title = "test-run",
    cwd = tmp_root,
    env = { NVGUI_TEST_X = "merhaba" },
    enter = false,
    on_exit = function(code)
      exit_code = code
    end,
  })
  ok(h0 ~= nil, "run başarısız: " .. tostring(err0))
  eq(vim.wo[api.nvim_get_current_win()].number, false, "pencere number kapalı olmalı")
  eq(vim.wo[api.nvim_get_current_win()].wrap, false, "pencere wrap kapalı olmalı")
  wait_for(function()
    return exit_code ~= nil
  end, 4000, "run(0) bitmedi")
  eq(exit_code, 0)
  ok(h0.closed(), "çıkış 0 sonrası closed() true olmalı")
  ok(not api.nvim_buf_is_valid(h0.buf), "çıkış 0 sonrası buffer silinmeli")
  eq(#api.nvim_list_tabpages(), base_tabs, "çıkış 0 sonrası sekme kapanmalı")
  eq(#api.nvim_list_wins(), base_wins, "çıkış 0 sonrası pencere kapanmalı")
  eq(all_bufs(), base_bufs, "çıkış 0 sonrası buffer sızıntısı olmamalı")
  local probed = vim.json.decode(table.concat(vim.fn.readfile(probe_out), "\n"))
  eq(probed.ct, "truecolor")
  eq(probed.x, "merhaba")
  eq(probed.cwd, vim.fn.resolve(tmp_root))

  -- Çıkış kodu 0 değil -> buffer ve açtığı sekme açık kalır, vim.notify çağrılır
  local orig_notify = vim.notify
  local notes = {}
  vim.notify = function(msg, level)
    notes[#notes + 1] = { msg = msg, level = level }
  end
  local fail_code = nil
  local h1, err1 = app_kit.run({
    "python3", "-c",
    "import sys; print('HATA_SATIRI'); sys.exit(7)",
  }, {
    title = "hata-isi",
    placement = "vsplit",
    enter = false,
    on_exit = function(code)
      fail_code = code
    end,
  })
  local ok_run, run_err = pcall(function()
    ok(h1 ~= nil, "run(7) başlatılamadı: " .. tostring(err1))
    wait_for(function()
      return fail_code ~= nil
    end, 4000, "run(7) bitmedi")
    eq(fail_code, 7)
    eq(h1.closed(), false, "çıkış != 0 sonrası açık kalmalı")
    ok(api.nvim_buf_is_valid(h1.buf), "çıkış != 0 sonrası buffer kalmalı")
    eq(#api.nvim_list_wins(), base_wins + 1, "çıkış != 0 sonrası bölme kalmalı")
    local text = table.concat(api.nvim_buf_get_lines(h1.buf, 0, -1, false), "\n")
    ok(text:find("HATA_SATIRI", 1, true) ~= nil, "hata çıktısı buffer'da görünmeli")
    ok(#notes >= 1 and notes[#notes].level == vim.log.levels.ERROR, "vim.notify ERROR çağrılmalı")
  end)
  vim.notify = orig_notify
  if h1 then
    h1.close()
    ok(h1.closed(), "close() sonrası closed() true olmalı")
  end
  if not ok_run then
    error(run_err, 0)
  end

  -- Eski pencere seçenekleri korunmalı / geri dönmeli
  api.nvim_set_current_buf(root)
  eq(vim.wo[win].number, true)
  eq(vim.wo[win].wrap, true)
  eq(#api.nvim_list_wins(), base_wins)
  eq(all_bufs(), base_bufs, "buffer sızıntısı olmamalı")

  -- placement = current: çıkış 0'da buffer kapanır, pencere kalır
  local cur_exit = nil
  local h2, err2 = app_kit.run({ "true" }, {
    placement = "current",
    enter = false,
    on_exit = function(code) cur_exit = code end,
  })
  ok(h2 ~= nil, "run(current) başarısız: " .. tostring(err2))
  wait_for(function() return cur_exit ~= nil end, 4000, "run(current) bitmedi")
  eq(cur_exit, 0)
  ok(h2.closed())
  ok(not api.nvim_buf_is_valid(h2.buf))
  eq(#api.nvim_list_wins(), base_wins)
  eq(vim.wo[win].number, true)
  eq(vim.wo[win].wrap, true)
end)

for _, t in ipairs(tests) do
  local good, err = pcall(t.fn)
  if good then
    passed = passed + 1
    print("OK: " .. t.name)
  else
    failed = failed + 1
    print("HATA: " .. t.name .. "\n  " .. tostring(err))
  end
end

-- Temizlik
if test_server then
  pcall(vim.fn.serverstop, test_server)
end
vim.env.PATH = orig_path
pcall(vim.fn.delete, tmp_root, "rf")

print(string.format("\nSonuç: %d geçti, %d başarısız", passed, failed))
if failed > 0 then
  os.exit(1)
end
