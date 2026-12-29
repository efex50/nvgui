"""nvgui protokolünün kullandığı msgpack alt kümesi (yalnız standart kitaplık).

Uzantı (ext) ve eşleme türleri protokolde yoktur; gelirse hata sayılır.
"""

from __future__ import annotations

import struct
from typing import Any

#: Kötü niyetli iç içe yapılar için derinlik sınırı (sunucudaki ile aynı).
MAX_DEPTH = 16


class DecodeError(ValueError):
    """Bozuk ya da desteklenmeyen msgpack verisi."""


class F32(float):
    """Kodlanırken float32 yazılır."""


def pack(value: Any) -> bytes:
    out = bytearray()
    _pack(value, out)
    return bytes(out)


def _head(out: bytearray, n: int, fix: int, fixmax: int, codes: tuple[tuple[int, str], ...]) -> None:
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
    elif isinstance(value, F32):
        out.append(0xCA)
        out += struct.pack(">f", value)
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
    else:
        raise TypeError(f"msgpack'e çevrilemeyen tür: {type(value).__name__}")


def unpack(data: bytes) -> Any:
    """Tek bir değeri çözer; artan bayt kalırsa hata verir."""
    value, pos = _unpack(data, 0, 0)
    if pos != len(data):
        raise DecodeError("çerçeve sonunda beklenmeyen baytlar")
    return value


def _take(data: bytes, pos: int, n: int) -> tuple[bytes, int]:
    if pos + n > len(data):
        raise DecodeError("kesik msgpack verisi")
    return data[pos : pos + n], pos + n


def _num(data: bytes, pos: int, fmt: str) -> tuple[Any, int]:
    raw, pos = _take(data, pos, struct.calcsize(fmt))
    return struct.unpack(">" + fmt, raw)[0], pos


def _text(data: bytes, pos: int, n: int) -> tuple[str, int]:
    raw, pos = _take(data, pos, n)
    try:
        return raw.decode("utf-8"), pos
    except UnicodeDecodeError as err:
        raise DecodeError("geçersiz UTF-8") from err


def _array(data: bytes, pos: int, n: int, depth: int) -> tuple[list[Any], int]:
    # Her öğe en az bir bayttır; sahte uzunlukla bellek ayırtılamasın.
    if depth >= MAX_DEPTH or n > len(data) - pos:
        raise DecodeError("dizi çok derin ya da uzunluğu geçersiz")
    items = []
    for _ in range(n):
        item, pos = _unpack(data, pos, depth + 1)
        items.append(item)
    return items, pos


_SCALARS = {0xCA: "f", 0xCB: "d", 0xCC: "B", 0xCD: "H", 0xCE: "I", 0xCF: "Q",
            0xD0: "b", 0xD1: "h", 0xD2: "i", 0xD3: "q"}
_LENGTHS = {0xC4: "B", 0xC5: "H", 0xC6: "I", 0xD9: "B", 0xDA: "H", 0xDB: "I", 0xDC: "H", 0xDD: "I"}


def _unpack(data: bytes, pos: int, depth: int) -> tuple[Any, int]:
    raw, pos = _take(data, pos, 1)
    code = raw[0]
    if code < 0x80:
        return code, pos
    if code >= 0xE0:
        return code - 256, pos
    if 0xA0 <= code <= 0xBF:
        return _text(data, pos, code & 0x1F)
    if 0x90 <= code <= 0x9F:
        return _array(data, pos, code & 0x0F, depth)
    if code == 0xC0:
        return None, pos
    if code in (0xC2, 0xC3):
        return code == 0xC3, pos
    if code in _SCALARS:
        return _num(data, pos, _SCALARS[code])
    if code in _LENGTHS:
        n, pos = _num(data, pos, _LENGTHS[code])
        if code <= 0xC6:
            return _take(data, pos, n)
        if code <= 0xDB:
            return _text(data, pos, n)
        return _array(data, pos, n, depth)
    raise DecodeError(f"desteklenmeyen msgpack kodu: 0x{code:02x}")
