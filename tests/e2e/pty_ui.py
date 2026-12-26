#!/usr/bin/env python3
"""Terminal UI devri: `nvim --remote-ui`'ı PTY içinde N kez bağlar ve ayırır.

Kullanım: pty_ui.py <nvim soketi> <devir>
Her devirde terminal bağlıyken grafik UI'ın ayrıldığını, sonra geri geldiğini doğrular.
"""
import fcntl
import os
import pty
import signal
import struct
import sys
import termios
import time

sys.path.insert(0, os.path.dirname(__file__))
from nvim_rpc import NvimRpc  # noqa: E402


def uis(rpc):
    return [(u["width"], bool(u.get("ext_multigrid"))) for u in rpc.call("nvim_list_uis", [])]


def wait(rpc, pred, what, fd=None):
    end = time.monotonic() + 5
    while True:
        if fd is not None:
            try:
                while os.read(fd, 65536):
                    pass
            except (BlockingIOError, OSError):
                pass
        got = uis(rpc)
        if pred(got):
            return got
        if time.monotonic() > end:
            sys.exit(f"BAŞARISIZ: {what}; UI'lar: {got}")
        time.sleep(0.005)


def main():
    sock, cycles = sys.argv[1], int(sys.argv[2])
    rpc = NvimRpc(sock)
    base = wait(rpc, lambda u: len(u) == 1 and u[0][1], "grafik UI baştan bağlı olmalı")
    for i in range(cycles):
        pid, fd = pty.fork()
        if pid == 0:
            os.environ["TERM"] = "xterm-256color"
            os.execvp("nvim", ["nvim", "--server", sock, "--remote-ui"])
        fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 30, 100, 0, 0))
        os.set_blocking(fd, False)
        wait(rpc, lambda u: len(u) == 1 and not u[0][1], f"{i}: terminal tek UI olmalı", fd)
        # Yarısı düzgün ayrılır, yarısı ölür.
        os.kill(pid, signal.SIGTERM if i % 2 else signal.SIGKILL)
        os.waitpid(pid, 0)
        os.close(fd)
        got = wait(rpc, lambda u: len(u) == 1 and u[0][1], f"{i}: grafik UI dönmeli")
        if got != base:
            sys.exit(f"BAŞARISIZ: {i}: UI boyutu değişti {base} -> {got}")
    print(f"terminal devri: {cycles}/{cycles}, grid genişliği {base[0][0]}")


main()
