#!/usr/bin/env python3
"""Adversarial & stress canvas producer for M2 acceptance tests."""
import array
import errno
import fcntl
import mmap
import os
import signal
import socket
import struct
import sys
import time
import msgpack

F_GET_SEALS = 1034
F_SEAL_SHRINK = 0x0002
F_SEAL_GROW = 0x0004


def send_frame(sock, obj, fds=()):
    payload = msgpack.packb(obj, use_bin_type=True)
    header = struct.pack("<I", len(payload))
    if fds:
        anc = [(socket.SOL_SOCKET, socket.SCM_RIGHTS, array.array("i", fds))]
        sock.sendmsg([header + payload], anc)
    else:
        sock.sendall(header + payload)


def recv_frame(sock):
    buf = bytearray()
    fds = []
    while len(buf) < 4:
        chunk, anc, _, _ = sock.recvmsg(4 - len(buf), socket.CMSG_SPACE(8 * 4))
        if not chunk:
            raise EOFError("socket closed")
        buf.extend(chunk)
        for level, ctype, data in anc:
            if level == socket.SOL_SOCKET and ctype == socket.SCM_RIGHTS:
                arr = array.array("i")
                arr.frombytes(data[: len(data) - (len(data) % arr.itemsize)])
                fds.extend(arr)
    (n,) = struct.unpack("<I", buf)
    body = bytearray()
    while len(body) < n:
        chunk, anc, _, _ = sock.recvmsg(n - len(body), socket.CMSG_SPACE(8 * 4))
        if not chunk:
            raise EOFError("socket closed mid-frame")
        body.extend(chunk)
        for level, ctype, data in anc:
            if level == socket.SOL_SOCKET and ctype == socket.SCM_RIGHTS:
                arr = array.array("i")
                arr.frombytes(data[: len(data) - (len(data) % arr.itemsize)])
                fds.extend(arr)
    return msgpack.unpackb(body, raw=False), fds


def connect_and_hello():
    sock_path = os.environ["NVGUI_CANVAS_SOCKET"]
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.settimeout(5.0)
    s.connect(sock_path)
    send_frame(s, ["hello", 1])
    msg, fds = recv_frame(s)
    assert msg[0] == "welcome", f"expected welcome, got {msg}"
    for fd in fds:
        os.close(fd)
    return s, msg[2]  # [id, generation]


def mode_bad_stride():
    s, _ = connect_and_hello()
    # Stride smaller than width * 4
    send_frame(s, ["configure", [64, 64, 128, "rgba8", "opaque"], 2])
    try:
        recv_frame(s)
    except (EOFError, ConnectionResetError, BrokenPipeError, OSError):
        pass
    s.close()


def mode_unsealed_fd():
    s, surface = connect_and_hello()
    # 1) Verify server-provided memfd IS sealed (F_SEAL_SHRINK | F_SEAL_GROW).
    send_frame(s, ["configure", [64, 64, 256, "rgba8", "opaque"], 2])
    msg, fds = recv_frame(s)
    while msg[0] != "buffers":
        for fd in fds:
            os.close(fd)
        msg, fds = recv_frame(s)
    assert len(fds) == 2
    for fd in fds:
        seals = fcntl.fcntl(fd, F_GET_SEALS)
        assert (seals & F_SEAL_SHRINK) and (seals & F_SEAL_GROW), f"missing seals: {seals:#x}"
        try:
            os.ftruncate(fd, 0)
            raise AssertionError("ftruncate unexpectedly succeeded on sealed memfd")
        except OSError as e:
            assert e.errno in (errno.EPERM, errno.EINVAL), f"unexpected errno: {e}"
        os.close(fd)
    # 2) Send an unsolicited unsealed memfd on Present; server must reject & stay alive.
    unsealed = os.memfd_create("evil-unsealed", 0)
    os.ftruncate(unsealed, 64 * 64 * 4)
    try:
        send_frame(s, ["present", [surface, 0, 1], [[0, 0, 64, 64]]], fds=[unsealed])
    finally:
        os.close(unsealed)
    try:
        while True:
            _, fds = recv_frame(s)
            for fd in fds:
                os.close(fd)
    except (EOFError, ConnectionResetError, BrokenPipeError, OSError):
        pass
    s.close()


def mode_stale_gen():
    s, surface = connect_and_hello()
    send_frame(s, ["configure", [64, 64, 256, "rgba8", "opaque"], 2])
    # Wait for buffers + release
    releases = []
    while len(releases) < 1:
        msg, fds = recv_frame(s)
        for fd in fds:
            os.close(fd)
        if msg[0] == "release":
            releases.append(msg[1])
    stale_surface = [surface[0], surface[1] + 99]
    stale_lease = [stale_surface, releases[0][1], releases[0][2]]
    send_frame(s, ["present", stale_lease, [[0, 0, 64, 64]]])
    try:
        while True:
            _, fds = recv_frame(s)
            for fd in fds:
                os.close(fd)
    except (EOFError, ConnectionResetError, BrokenPipeError, OSError):
        pass
    s.close()


def mode_sigkill():
    s, _ = connect_and_hello()
    send_frame(s, ["configure", [64, 64, 256, "rgba8", "opaque"], 2])
    msg, fds = recv_frame(s)
    while msg[0] != "buffers":
        for fd in fds:
            os.close(fd)
        msg, fds = recv_frame(s)
    for fd in fds:
        os.close(fd)
    os.kill(os.getpid(), signal.SIGKILL)


def mode_fast(duration_s: float):
    s, _ = connect_and_hello()
    w, h = 512, 512
    stride = w * 4
    send_frame(s, ["configure", [w, h, stride, "rgba8", "opaque"], 2])
    mmaps = []
    releases = []
    while len(mmaps) < 2:
        msg, fds = recv_frame(s)
        if msg[0] == "buffers":
            for fd in fds:
                mmaps.append(mmap.mmap(fd, stride * h, mmap.MAP_SHARED, mmap.PROT_WRITE | mmap.PROT_READ))
                os.close(fd)
        else:
            for fd in fds:
                os.close(fd)
            if msg[0] == "release":
                releases.append(msg[1])

    s.settimeout(0.2)
    frames = 0
    end = time.monotonic() + duration_s
    # Pre-built solid frame bytes
    pattern = [bytes([i & 255, (i * 37) & 255, 128, 255]) * (w * h) for i in range(4)]
    while time.monotonic() < end:
        while not releases:
            try:
                msg, fds = recv_frame(s)
            except socket.timeout:
                break
            except (EOFError, ConnectionResetError, BrokenPipeError, OSError):
                for mm in mmaps:
                    mm.close()
                s.close()
                return
            for fd in fds:
                os.close(fd)
            if msg[0] == "release":
                releases.append(msg[1])
            elif msg[0] == "closed":
                for mm in mmaps:
                    mm.close()
                s.close()
                return
        if not releases:
            continue
        lease = releases.pop(0)
        slot = lease[1]
        mmaps[slot][:] = pattern[frames & 3]
        try:
            send_frame(s, ["present", lease, [[0, 0, w, h]]])
        except (BrokenPipeError, ConnectionResetError, OSError):
            break
        frames += 1

    print(f"fast frames={frames}", file=sys.stderr)
    for mm in mmaps:
        mm.close()
    s.close()


def main():
    mode = sys.argv[1]
    if mode == "bad_stride":
        mode_bad_stride()
    elif mode == "unsealed_fd":
        mode_unsealed_fd()
    elif mode == "stale_gen":
        mode_stale_gen()
    elif mode == "sigkill":
        mode_sigkill()
    elif mode == "fast":
        mode_fast(float(sys.argv[2]) if len(sys.argv) > 2 else 10.0)
    else:
        sys.exit(f"unknown mode: {mode}")


if __name__ == "__main__":
    main()
