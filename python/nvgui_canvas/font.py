"""Gömülü 5x11 bitmap yazı tipi: ASCII 32..126 ve Türkçe harfler.

Glifler sütun sütun tutulur (bit 0 = üst satır). Temel ASCII 5x7'dir; hücrede
2 satır üstte aksanlar, 2 satır altta çengeller için boşluk vardır.
"""

from __future__ import annotations

WIDTH = 5
HEIGHT = 11
ADVANCE = 6
_TOP = 2

_ASCII = (
    "0000000000 00005f0000 0007000700 147f147f14 242a7f2a12 2313086462 3649552250 0005030000 "
    "001c224100 0041221c00 082a1c2a08 08083e0808 0050300000 0808080808 0060600000 2010080402 "
    "3e5149453e 00427f4000 4261514946 2141454b31 1814127f10 2745454539 3c4a494930 0171090503 "
    "3649494936 064949291e 0036360000 0056360000 0008142241 1414141414 4122140800 0201510906 "
    "324979413e 7e1111117e 7f49494936 3e41414122 7f4141221c 7f49494941 7f09090901 3e41415132 "
    "7f0808087f 00417f4100 2040413f01 7f08142241 7f40404040 7f0204027f 7f0408107f 3e4141413e "
    "7f09090906 3e4151215e 7f09192946 4649494931 01017f0101 3f4040403f 1f2040201f 7f2018207f "
    "6314081463 0304780403 6151494543 00007f4141 0204081020 41417f0000 0402010204 4040404040 "
    "0001020400 2054545478 7f48444438 3844444420 384444487f 3854545418 087e090102 081454543c "
    "7f08040478 00447d4000 2040443d00 007f102844 00417f4000 7c04180478 7c08040478 3844444438 "
    "7c14141408 081414187c 7c08040408 4854545420 043f444020 3c4040207c 1c2040201c 3c4030403c "
    "4428102844 0c5050503c 4464544c44 0008364100 00007f0000 0041360800 0808102010"
).split()


def _columns(hexstr: str) -> list[int]:
    return [b << _TOP for b in bytes.fromhex(hexstr)]


GLYPHS: dict[str, list[int]] = {chr(32 + i): _columns(h) for i, h in enumerate(_ASCII)}


# Kuyruklu harfler 7 satıra sığmaz; alttaki iki satırı kullanır.
for _ch, _cols in {
    "g": (0x38, 0x144, 0x144, 0x144, 0xFC),
    "p": (0x1FC, 0x44, 0x44, 0x44, 0x38),
    "q": (0x38, 0x44, 0x44, 0x44, 0x1FC),
    "y": (0x3C, 0x140, 0x140, 0x140, 0xFC),
}.items():
    GLYPHS[_ch] = [c << _TOP for c in _cols]


def _mark(base: str, marks: dict[int, tuple[int, ...]]) -> list[int]:
    """`marks`: satır -> yakılacak sütunlar."""
    cols = list(GLYPHS[base])
    for row, xs in marks.items():
        for x in xs:
            cols[x] |= 1 << row
    return cols


_DOTS_UPPER = {0: (1, 3)}
_DOTS_LOWER = {2: (1, 3)}
_CEDILLA = {9: (2,), 10: (1, 2)}
GLYPHS["ı"] = [0, 0x44 << _TOP, 0x7C << _TOP, 0x40 << _TOP, 0]
GLYPHS.update(
    {
        "İ": _mark("I", {0: (2,)}),
        "Ç": _mark("C", _CEDILLA),
        "ç": _mark("c", _CEDILLA),
        "Ş": _mark("S", _CEDILLA),
        "ş": _mark("s", _CEDILLA),
        "Ğ": _mark("G", {0: (1, 3), 1: (2,)}),
        "ğ": _mark("g", {1: (1, 3), 2: (2,)}),
        "Ö": _mark("O", _DOTS_UPPER),
        "ö": _mark("o", _DOTS_LOWER),
        "Ü": _mark("U", _DOTS_UPPER),
        "ü": _mark("u", _DOTS_LOWER),
    }
)
#: Bilinmeyen karakter kutu olarak çizilir.
UNKNOWN = _columns("7f4141417f")
