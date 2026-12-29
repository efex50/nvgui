"""Çerçeveleme (u32 LE uzunluk + msgpack), SCM_RIGHTS ve memfd denetimi."""

from __future__ import annotations

import array
import fcntl
import mmap
import os
import socket
import struct
import sys

#: Sunucudaki `MAX_FRAME_BYTES` (16 MiB ileti + başlık).
MAX_FRAME = 16 * 1024 * 1024 + 1024
MAX_FDS = 8

# Bazı Python derlemelerinde sabitler yoktur; değerler Linux ABI'sindendir.
_F_GET_SEALS = getattr(fcntl, "F_GET_SEALS", 1034)
_REQUIRED_SEALS = 0x1 | 0x2 | 0x4  # F_SEAL_SEAL | F_SEAL_SHRINK | F_SEAL_GROW


class ProtocolError(RuntimeError):
    """Sunucudan gelen veri protokole uymuyor; bağlantı kapatılır."""


def close_fds(fds: list[int]) -> None:
    for fd in fds:
        os.close(fd)
    fds.clear()


class FrameReader:
    """Kısmi okumada bayt ve FD kaybetmeyen okuyucu.

    Başlık ve gövde tam boylarıyla istenir: fazladan okunmadığı için FD'ler doğru
    çerçeveyle kalır ve soketin okunabilirliği bekleyen veriyi doğru yansıtır.
    """

    def __init__(self) -> None:
        self._buf = bytearray()
        self._need = 4
        self._in_body = False
        self.fds: list[int] = []

    def read(self, sock: socket.socket) -> tuple[bytes, list[int]] | None:
        """Bloklamadan okur; çerçeve tamamlanmadıysa None. Kapanışta `EOFError`."""
        while True:
            try:
                data, ancillary, flags, _ = sock.recvmsg(
                    min(self._need - len(self._buf), 1 << 20),
                    socket.CMSG_SPACE(MAX_FDS * 4),
                    socket.MSG_DONTWAIT | socket.MSG_CMSG_CLOEXEC,
                )
            except BlockingIOError:
                return None
            except InterruptedError:
                continue
            except ConnectionError as err:
                close_fds(self.fds)
                raise EOFError(str(err)) from err
            for level, kind, payload in ancillary:
                if level == socket.SOL_SOCKET and kind == socket.SCM_RIGHTS:
                    got = array.array("i")
                    got.frombytes(payload[: len(payload) - len(payload) % got.itemsize])
                    self.fds.extend(got)
            if flags & socket.MSG_CTRUNC or len(self.fds) > MAX_FDS:
                close_fds(self.fds)
                raise ProtocolError("kontrol mesajı kesildi ya da çok fazla FD geldi")
            if not data:
                close_fds(self.fds)
                raise EOFError("bağlantı kapandı")
            self._buf += data
            if len(self._buf) < self._need:
                continue
            if not self._in_body:
                (length,) = struct.unpack("<I", self._buf)
                if not 0 < length <= MAX_FRAME:
                    close_fds(self.fds)
                    raise ProtocolError(f"geçersiz çerçeve uzunluğu: {length}")
                self._buf = bytearray()
                self._need = length
                self._in_body = True
                continue
            payload_out, fds = bytes(self._buf), self.fds
            self._buf, self._need, self._in_body, self.fds = bytearray(), 4, False, []
            return payload_out, fds

    def close(self) -> None:
        close_fds(self.fds)


def send_frame(sock: socket.socket, payload: bytes) -> None:
    sock.sendall(struct.pack("<I", len(payload)) + payload)


def map_buffer(fd: int, size: int) -> mmap.mmap:
    """Sunucunun memfd'sini mühür ve boyut denetiminden sonra eşler; `fd` hep kapanır."""
    try:
        try:
            seals = fcntl.fcntl(fd, _F_GET_SEALS)
        except OSError as err:
            raise ProtocolError("tampon FD'si memfd değil") from err
        if seals & _REQUIRED_SEALS != _REQUIRED_SEALS:
            raise ProtocolError(f"tampon mühürsüz (mühürler: {seals:#x})")
        actual = os.fstat(fd).st_size
        if actual != size:
            raise ProtocolError(f"tampon boyutu uyuşmuyor: beklenen {size}, gelen {actual}")
        # 3.13 öncesinde mmap FD'yi kopyalar; kopya mmap kapanınca bırakılır.
        extra = {"trackfd": False} if sys.version_info >= (3, 13) else {}
        return mmap.mmap(fd, size, mmap.MAP_SHARED, mmap.PROT_READ | mmap.PROT_WRITE, **extra)
    finally:
        os.close(fd)
