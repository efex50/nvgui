#!/usr/bin/env python3
"""Telescope stres sürücüsü: gerçek klavye girdisi (vkbd) ve seçilmiş denetimler (RPC)."""
import argparse
import collections
import os
import random
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from nvim_rpc import NvimRpc  # noqa: E402

args = None
rpc = None
fifo = None
pings = []
busy_until = 0.0
recent = collections.deque(maxlen=14)
stuck = []


def vk(cmd):
    global busy_until
    recent.append(cmd)
    # vkbd satırları sırayla işler (tuş başına ~20 ms); bitiş zamanı tahmin edilir.
    cost = int(cmd.split()[1]) / 1000 if cmd.startswith("sleep ") else 0.025 * max(1, len(cmd) - 4 if cmd.startswith("type ") else 1)
    busy_until = max(busy_until, time.monotonic()) + cost
    fifo.write(cmd + "\n")
    fifo.flush()


def unblock():
    """Küçük pencerede iletiler "-- more --"/ENTER istemi doğurur; kullanıcı gibi geçilir."""
    end = time.monotonic() + 3.0
    while (m := rpc.call("nvim_get_mode", []))["mode"].startswith("r"):
        if time.monotonic() > end:
            fail(f"nvim istemden çıkmadı: {m}")
        vk("key q" if m["mode"] == "rm" else "key Return")
        time.sleep(0.05)


def lua(code, *a):
    unblock()
    return rpc.call("nvim_exec_lua", [code, list(a)])


def drain():
    """Gönderilen tuşların vkbd'den çıkmasını bekler; denetimler kuyrukla yarışmasın."""
    time.sleep(max(0.0, busy_until - time.monotonic()) + 0.05)


def alive():
    try:
        with open(f"/proc/{args.pid}/stat") as f:
            return f.read().rsplit(")", 1)[1].split()[0] not in "ZX"
    except FileNotFoundError:
        return False


def dump_processes():
    """Donmada kimin beklediği görünsün: iş parçacıklarının durumu, wchan ve CPU süresi."""
    def snapshot():
        out = {}
        for d in os.listdir("/proc"):
            if not d.isdigit():
                continue
            try:
                with open(f"/proc/{d}/comm") as f:
                    comm = f.read().strip()
                if comm not in ("nvim", "nvgui", "rg"):
                    continue
                for t in os.listdir(f"/proc/{d}/task"):
                    with open(f"/proc/{d}/task/{t}/stat") as f:
                        st = f.read()
                    with open(f"/proc/{d}/task/{t}/wchan") as f:
                        wchan = f.read()
                    fields = st.rsplit(")", 1)[1].split()
                    name = st[st.index("(") + 1:st.rindex(")")]
                    out[(int(d), int(t))] = (comm, name, fields[0], wchan, int(fields[11]) + int(fields[12]))
            except OSError:
                continue
        return out
    first = snapshot()
    time.sleep(1.0)
    for key, (comm, name, state, wchan, ticks) in sorted(snapshot().items()):
        print(f"  {key} {comm}/{name} {state} wchan={wchan} cpu+={ticks - first.get(key, (0,) * 5)[4]}",
              file=sys.stderr)


def fail(msg):
    print(f"BAŞARISIZ (tur {turn}, tohum {args.seed}): {msg}", file=sys.stderr)
    print(f"son tuşlar: {list(recent)}", file=sys.stderr)
    dump_processes()
    try:
        # get_mode "fast" bir istektir: nvim bir istemde beklerken de yanıtlar.
        side = NvimRpc(args.sock, timeout=2.0)
        print(f"nvim kipi: {side.call('nvim_get_mode', [])}", file=sys.stderr)
        print(lua("return vim.inspect({ft = vim.bo.filetype, last_cmd = vim.fn.histget(':', -1),"
                  " cols = vim.o.columns, lines = vim.o.lines,"
                  " msg = vim.fn.execute('messages'):sub(-600)})"), file=sys.stderr)
    except Exception as e:  # nvim de ölmüş olabilir; asıl hata yine yazılsın.
        print(f"nvim durumu alınamadı: {e}", file=sys.stderr)
    with open(args.log, errors="replace") as f:
        sys.stderr.write("".join(f.readlines()[-30:]))
    sys.exit(1)


def ping(n):
    """nvim -> GUI -> nvim turu: bilinmeyen font isteği GUI ana thread'inden geri döner."""
    name = f"__ping{n}"
    start = time.monotonic()
    lua("require('nvgui.sync').notify('font', {family = ..., size = 0})", name)
    while not lua("return _G.pong == ...", name):
        if not alive():
            fail("nvgui süreci öldü")
        if time.monotonic() - start > 1.0:
            fail("GUI 1 sn içinde yanıtlamadı (donma)")
        time.sleep(0.01)
    pings.append(time.monotonic() - start)


def mode():
    unblock()
    return rpc.call("nvim_get_mode", [])["mode"]


def restore():
    size_window(1280, 800)
    wait(lambda: lua("return vim.o.lines > 20 and vim.o.columns > 100"), "pencere büyümedi")


def floats():
    return lua("local n = 0 for _, w in ipairs(vim.api.nvim_list_wins()) do "
               "if vim.api.nvim_win_get_config(w).relative ~= '' then n = n + 1 end end return n")


def wait(pred, what, secs=3.0):
    end = time.monotonic() + secs
    while not pred():
        if not alive():
            fail("nvgui süreci öldü")
        if time.monotonic() > end:
            fail(f"zaman aşımı: {what} (kip {mode()}, float {floats()})")
        time.sleep(0.01)


def sway(*cmd):
    subprocess.run(["swaymsg", "-q", "--", *cmd], timeout=3, check=False, capture_output=True)


def resources():
    fds = len(os.listdir(f"/proc/{args.pid}/fd"))
    rss = 0
    with open(f"/proc/{args.pid}/status") as f:
        for line in f:
            if line.startswith("VmRSS:"):
                rss = int(line.split()[1])
    procs = []
    for d in os.listdir("/proc"):
        if d.isdigit():
            try:
                with open(f"/proc/{d}/comm") as f:
                    comm = f.read().strip()
                with open(f"/proc/{d}/stat") as f:
                    state = f.read().rsplit(")", 1)[1].split()[:2]
                with open(f"/proc/{d}/cmdline", "rb") as f:
                    cmdline = f.read().replace(b"\0", b" ").decode(errors="replace")
            except OSError:
                continue
            if comm.startswith(("nvgui-image", "nvgui-pdf", "ffmpeg", "ffprobe", "mpv")):
                procs.append(f"{comm} {state} {cmdline[:200]}")
    return fds, rss, procs


def open_picker(rng):
    key = rng.choice(["F2", "F2", "F3", "F3", "F4", "F5"])
    if mode().startswith(("i", "t")) and lua("return vim.bo.buftype == 'terminal'"):
        vk("key ctrl+backslash")
        vk("key ctrl+n")
    vk(f"key {key}")
    end = time.monotonic() + 1.0
    while floats() < 2 and time.monotonic() < end:
        time.sleep(0.01)
    if floats() < 2:
        # Çok küçük pencerede Telescope açılamayabilir; büyütüp yeniden dene.
        vk("key Escape")
        restore()
        lua("pcall(vim.cmd, 'stopinsert') pcall(vim.cmd, 'fclose!') pcall(vim.cmd, 'fclose!')")
        wait(lambda: floats() == 0, "yarım seçici kapanmadı")
        vk(f"key {key}")
        wait(lambda: floats() >= 2, f"{key} seçiciyi açmadı")
    if key == "F5":
        vk("type ş" if rng.random() < 0.3 else "type a")
    return key


def navigate(rng):
    for _ in range(rng.randint(1, 25)):
        vk(rng.choice(["key Down", "key Up", "key ctrl+n", "key ctrl+p", "key ctrl+d", "key ctrl+u",
                       "key Down", "key Down"]))
        if rng.random() < 0.25:
            vk(f"sleep {rng.choice([1, 10, 40, 120])}")


def size_window(w, h):
    sway("[app_id=nvgui]", "resize", "set", str(w), str(h))
    # Yüzen pencere küçük boyuttan büyüyünce ekran dışına taşabiliyor.
    sway("[app_id=nvgui]", "move", "position", "center")


def resize(rng):
    w, h = rng.choice([(1280, 800), (900, 500), (320, 200), (80, 40), (20, 20), (1, 1),
                       (1280, 60), (60, 800)])
    sway("[app_id=nvgui]", "floating", "enable")
    size_window(w, h)


def close_picker(rng):
    how = rng.choice(["esc", "esc", "quit", "ctrlc", "enter"])
    if how == "enter" and rng.random() < 0.5:
        how = "esc"
    if how == "ctrlc":
        vk("key ctrl+c")
    elif how == "enter":
        vk("key Return")
    else:
        # Zaten normal kipteyse tek Escape seçiciyi kapatır; ardından yazılan ":q" seçiciye değil
        # son pencereye gider ve Neovim'i bitirirdi.
        drain()
        if mode() != "n":
            vk("key Escape")
            drain()
        end = time.monotonic() + 1.0
        while mode() != "n" and floats() and time.monotonic() < end:
            time.sleep(0.01)
        if mode() != "n" and floats():
            restore()
            stuck.append(f"{turn}:insert")
            vk("key Escape")
            drain()
        wait(lambda: mode() == "n" or floats() == 0, "normal kipe dönülmedi")
        # Odak seçicide değilse ":q" son pencereyi kapatıp Neovim'i bitirirdi.
        if floats() and lua("return vim.bo.filetype == 'TelescopePrompt'"):
            if how == "quit":
                vk("type :q")
                vk("key Return")
            else:
                vk("key Escape")
    drain()
    end = time.monotonic() + 1.0
    while floats() and time.monotonic() < end:
        time.sleep(0.01)
    if floats():
        # Çok küçük pencerede Telescope'un kendisi kapanamayabiliyor (E36); büyütüp yeniden dene.
        restore()
        ping(f"k{turn}")
        lua("pcall(vim.cmd, 'fclose!') pcall(vim.cmd, 'fclose!') pcall(vim.cmd, 'fclose!')")
        stuck.append(f"{turn}:{how}")
    wait(lambda: floats() == 0, f"seçici kapanmadı ({how})")
    # Enter ile medya açılmış olabilir: boş bir buffer'a dön.
    if how == "enter":
        vk("key Escape")
        lua("vim.schedule(function() vim.cmd('stopinsert') pcall(vim.cmd, 'only') vim.cmd('enew') end)")


def main():
    global args, rpc, fifo, turn
    p = argparse.ArgumentParser()
    p.add_argument("--sock", required=True)
    p.add_argument("--fifo", required=True)
    p.add_argument("--pid", type=int, required=True)
    p.add_argument("--log", required=True)
    p.add_argument("--turns", type=int, default=60)
    p.add_argument("--seed", type=int, default=1)
    args = p.parse_args()
    rng = random.Random(args.seed)
    rpc = NvimRpc(args.sock, timeout=3.0)
    fifo = open(args.fifo, "w")
    lua("require('nvgui')._on_font_rejected = function(f) _G.pong = f end")
    sway("[app_id=nvgui]", "floating", "enable")

    # Terminal ve gömülü uygulama sürenin ortasında açılır.
    term_at, app_at = args.turns // 3, args.turns // 2
    baseline = None
    started = time.monotonic()
    for turn in range(args.turns):
        if turn in (term_at, app_at):
            restore()
        if turn == term_at:
            lua("vim.cmd('botright 6split | terminal sh -c \"while :; do date; sleep 0.02; done\"')"
                " vim.cmd('wincmd p')")
        if turn == app_at:
            lua("vim.cmd('topleft vsplit') vim.cmd('Nvgui run foot') vim.cmd('wincmd p')")
        if not alive():
            fail("nvgui süreci öldü")
        open_picker(rng)
        r = rng.random()
        if r < 0.25:
            resize(rng)
        navigate(rng)
        if 0.25 <= r < 0.45:
            resize(rng)
            navigate(rng)
        # Kimi turda önizleme yüklenmeden kapatılır.
        if rng.random() < 0.6:
            vk(f"sleep {rng.choice([30, 80, 200])}")
        close_picker(rng)
        if rng.random() < 0.2:
            resize(rng)
        ping(turn)
        if turn == min(5, args.turns - 1):
            size_window(1280, 800)
            time.sleep(0.5)
            baseline = resources()

    size_window(1280, 800)
    ping(args.turns)
    # Açılan medya buffer'ları silinince üretici kalmamalı (kapanış süresi kadar beklenir).
    lua("vim.cmd('silent! only') vim.cmd('silent! %bwipeout!')")
    end = time.monotonic() + 5
    while True:
        fds, rss, procs = resources()
        if not procs or time.monotonic() > end:
            break
        time.sleep(0.1)
    ms = sorted(x * 1000 for x in pings)
    print(f"{args.turns} tur, {time.monotonic() - started:.1f} sn; ping ortanca {ms[len(ms) // 2]:.0f} ms,"
          f" en büyük {ms[-1]:.0f} ms; FD {baseline[0]} -> {fds}; RSS {baseline[1]} -> {rss} KiB;"
          f" kalan üretici: {procs}; elle kapatılan seçici: {stuck}")
    # Terminal ve foot sonradan açıldığı için birkaç FD eklenir.
    if fds > baseline[0] + 20:
        fail("FD sızıntısı")
    if rss > baseline[1] * 2 + 100_000:
        fail("bellek sızıntısı")
    if procs:
        print(lua("return vim.inspect({nvgui = require('nvgui').list(), bufs = vim.tbl_map(function(b) return {b, vim.api.nvim_buf_get_name(b), vim.bo[b].filetype} end, vim.api.nvim_list_bufs()), wins = #vim.api.nvim_list_wins()})"), file=sys.stderr)
        fail(f"üretici süreçleri kaldı: {procs}")


turn = 0
try:
    main()
except (TimeoutError, OSError, RuntimeError, EOFError) as e:
    fail(f"nvim yanıt vermedi: {e!r}")
