"""nvgui embed köprüsü için minimal msgpack kodlayıcı/çözücü (yalnız standart kitaplık)."""

from __future__ import annotations

import struct
from typing import Any, NamedTuple

#: İç içe kötü niyetli/bozuk yapılar için derinlik sınırı.
MAX_DEPTH = 32


class Ext(NamedTuple):
    """Neovim metadata ya da yok sayılan çerçevelerdeki msgpack uzantı değeri."""

    code: int
    data: bytes


class DecodeError(ValueError):
    """Bozuk ya da desteklenmeyen msgpack verisi."""


class Incomplete(Exception):
    """Akışta tek bir değer için henüz yeterli bayt yok."""


def pack(value: Any) -> bytes:
    """Değeri msgpack baytlarına çevirir."""
    out = bytearray()
    _pack(value, out)
    return bytes(out)


def _head(
    out: bytearray,
    n: int,
    fix: int,
    fixmax: int,
    codes: tuple[tuple[int, str], ...],
) -> None:
    if n <= fixmax:
        out.append(fix | n)
        return
    for code, fmt in codes:
        if n < 1 << (8 * struct.calcsize(fmt)):
            out.append(code)
            out += struct.pack(">" + fmt, n)
            return
    raise ValueError(f"msgpack için çok büyük: {n}")


def _pack(value: Any, out: bytearray) -> None:
    if value is None:
        out.append(0xC0)
    elif value is True or value is False:
        out.append(0xC3 if value else 0xC2)
    elif isinstance(value, int):
        if 0 <= value < 128:
            out.append(value)
        elif 0 <= value < 1 << 64:
            for code, fmt, limit in ((0xCC, "B", 8), (0xCD, "H", 16), (0xCE, "I", 32), (0xCF, "Q", 64)):
                if value < 1 << limit:
                    out.append(code)
                    out += struct.pack(">" + fmt, value)
                    break
        elif -32 <= value < 0:
            out += struct.pack("b", value)
        elif -(1 << 63) <= value < 0:
            out.append(0xD3)
            out += struct.pack(">q", value)
        else:
            raise ValueError(f"tamsayı 64 bite sığmıyor: {value}")
    elif isinstance(value, float):
        out.append(0xCB)
        out += struct.pack(">d", value)
    elif isinstance(value, str):
        data = value.encode("utf-8")
        _head(out, len(data), 0xA0, 31, ((0xD9, "B"), (0xDA, "H"), (0xDB, "I")))
        out += data
    elif isinstance(value, (bytes, bytearray, memoryview)):
        data = bytes(value)
        _head(out, len(data), 0, -1, ((0xC4, "B"), (0xC5, "H"), (0xC6, "I")))
        out += data
    elif isinstance(value, (list, tuple)):
        _head(out, len(value), 0x90, 15, ((0xDC, "H"), (0xDD, "I")))
        for item in value:
            _pack(item, out)
    elif isinstance(value, dict):
        _head(out, len(value), 0x80, 15, ((0xDE, "H"), (0xDF, "I")))
        for key, item in value.items():
            _pack(key, out)
            _pack(item, out)
    else:
        raise TypeError(f"msgpack'e çevrilemeyen tür: {type(value).__name__}")


def unpack_one(data: bytes | bytearray | memoryview, pos: int = 0) -> tuple[Any, int]:
    """`pos` konumundan tek bir değer çözer; yarım kalırsa `Incomplete` fırlatır."""
    return _unpack(data, pos, 0)


def unpack(data: bytes) -> Any:
    """Tek bir değeri çözer; artan bayt kalırsa hata verir."""
    value, pos = _unpack(data, 0, 0)
    if pos != len(data):
        raise DecodeError("çerçeve sonunda beklenmeyen baytlar")
    return value


def _take(data: bytes | bytearray | memoryview, pos: int, n: int) -> tuple[bytes, int]:
    if n < 0 or pos + n > len(data):
        raise Incomplete()
    return bytes(data[pos : pos + n]), pos + n


def _num(data: bytes | bytearray | memoryview, pos: int, fmt: str) -> tuple[Any, int]:
    raw, pos = _take(data, pos, struct.calcsize(fmt))
    return struct.unpack(">" + fmt, raw)[0], pos


def _text(data: bytes | bytearray | memoryview, pos: int, n: int) -> tuple[str, int]:
    raw, pos = _take(data, pos, n)
    try:
        return raw.decode("utf-8"), pos
    except UnicodeDecodeError as err:
        raise DecodeError("geçersiz UTF-8") from err


def _array(data: bytes | bytearray | memoryview, pos: int, n: int, depth: int) -> tuple[list[Any], int]:
    if depth >= MAX_DEPTH:
        raise DecodeError("dizi çok derin")
    if n > len(data) - pos:
        raise Incomplete()
    items = []
    for _ in range(n):
        item, pos = _unpack(data, pos, depth + 1)
        items.append(item)
    return items, pos


def _map(data: bytes | bytearray | memoryview, pos: int, n: int, depth: int) -> tuple[dict[Any, Any], int]:
    if depth >= MAX_DEPTH:
        raise DecodeError("eşleme çok derin")
    if n * 2 > len(data) - pos:
        raise Incomplete()
    out: dict[Any, Any] = {}
    for _ in range(n):
        key, pos = _unpack(data, pos, depth + 1)
        val, pos = _unpack(data, pos, depth + 1)
        try:
            out[key] = val
        except TypeError as err:
            raise DecodeError("hashlenemeyen eşleme anahtarı") from err
    return out, pos


def _ext(data: bytes | bytearray | memoryview, pos: int, n: int) -> tuple[Ext, int]:
    code, pos = _num(data, pos, "b")
    raw, pos = _take(data, pos, n)
    return Ext(code, raw), pos


_SCALARS = {
    0xCA: "f",
    0xCB: "d",
    0xCC: "B",
    0xCD: "H",
    0xCE: "I",
    0xCF: "Q",
    0xD0: "b",
    0xD1: "h",
    0xD2: "i",
    0xD3: "q",
}
_FIXEXT = {0xD4: 1, 0xD5: 2, 0xD6: 4, 0xD7: 8, 0xD8: 16}
_LENGTHS = {
    0xC4: "B",
    0xC5: "H",
    0xC6: "I",
    0xC7: "B",
    0xC8: "H",
    0xC9: "I",
    0xD9: "B",
    0xDA: "H",
    0xDB: "I",
    0xDC: "H",
    0xDD: "I",
    0xDE: "H",
    0xDF: "I",
}


def _unpack(data: bytes | bytearray | memoryview, pos: int, depth: int) -> tuple[Any, int]:
    if pos >= len(data):
        raise Incomplete()
    code = data[pos]
    pos += 1
    if code < 0x80:
        return code, pos
    if code >= 0xE0:
        return code - 256, pos
    if 0x80 <= code <= 0x8F:
        return _map(data, pos, code & 0x0F, depth)
    if 0x90 <= code <= 0x9F:
        return _array(data, pos, code & 0x0F, depth)
    if 0xA0 <= code <= 0xBF:
        return _text(data, pos, code & 0x1F)
    if code == 0xC0:
        return None, pos
    if code in (0xC2, 0xC3):
        return code == 0xC3, pos
    if code in _SCALARS:
        return _num(data, pos, _SCALARS[code])
    if code in _FIXEXT:
        return _ext(data, pos, _FIXEXT[code])
    if code in _LENGTHS:
        n, pos = _num(data, pos, _LENGTHS[code])
        if code <= 0xC6:
            return _take(data, pos, n)
        if code <= 0xC9:
            return _ext(data, pos, n)
        if code <= 0xDB:
            return _text(data, pos, n)
        if code <= 0xDD:
            return _array(data, pos, n, depth)
        return _map(data, pos, n, depth)
    raise DecodeError(f"desteklenmeyen msgpack kodu: 0x{code:02x}")
