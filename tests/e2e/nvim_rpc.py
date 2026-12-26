#!/usr/bin/env python3
"""Minimal Neovim msgpack-rpc client for E2E tests."""
import json
import socket
import sys
import time
import msgpack


class NvimRpc:
    def __init__(self, path: str, timeout: float = 5.0):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.settimeout(timeout)
        self.sock.connect(path)
        self.unpacker = msgpack.Unpacker(raw=False)
        self.msgid = 0

    def close(self):
        try:
            self.sock.close()
        except OSError:
            pass

    def call(self, method: str, args):
        self.msgid += 1
        req_id = self.msgid
        self.sock.sendall(msgpack.packb([0, req_id, method, args], use_bin_type=True))
        while True:
            for msg in self.unpacker:
                if isinstance(msg, list) and len(msg) == 4 and msg[0] == 1 and msg[1] == req_id:
                    _, _, err, res = msg
                    if err is not None:
                        raise RuntimeError(f"RPC error in {method}: {err}")
                    return res
            chunk = self.sock.recv(65536)
            if not chunk:
                raise EOFError("Neovim RPC socket closed")
            self.unpacker.feed(chunk)


def to_jsonable(v):
    if isinstance(v, bytes):
        return v.decode("utf-8", errors="replace")
    if isinstance(v, list):
        return [to_jsonable(x) for x in v]
    if isinstance(v, dict):
        return {str(to_jsonable(k)): to_jsonable(val) for k, val in v.items()}
    return v


def main():
    if len(sys.argv) < 3:
        sys.exit("usage: nvim_rpc.py <sock> <lua|cmd|wait_attached|wait_lua> [arg]")
    sock_path = sys.argv[1]
    action = sys.argv[2]
    rpc = NvimRpc(sock_path)
    try:
        if action == "lua":
            res = rpc.call("nvim_exec_lua", [sys.argv[3], []])
            res = to_jsonable(res)
            if isinstance(res, str):
                print(res)
            elif res is not None:
                print(json.dumps(res, ensure_ascii=False))
        elif action == "cmd":
            try:
                rpc.call("nvim_command", [sys.argv[3]])
            except (EOFError, BrokenPipeError, ConnectionResetError):
                if "qa" not in sys.argv[3] and "quit" not in sys.argv[3]:
                    raise
        elif action == "wait_attached":
            ok = rpc.call(
                "nvim_exec_lua",
                ["local ok, m = pcall(require, 'nvgui'); return ok and m.is_attached() and #vim.api.nvim_list_uis() > 0", []],
            )
            sys.exit(0 if ok else 1)
        elif action == "wait_lua":
            ok = rpc.call("nvim_exec_lua", [sys.argv[3], []])
            sys.exit(0 if ok else 1)
        else:
            sys.exit(f"unknown action: {action}")
    finally:
        rpc.close()


if __name__ == "__main__":
    main()
