"""Not/SyncTeX senaryoları için PDF: notes_make.py <çıktı> <sol satır yazısı...>

Sayfa 300x200 pt; her argüman sayfanın üstünden 60, 140 pt aşağıda büyük bir satır olur.
"""
import sys

out, lines = sys.argv[1], sys.argv[2:]
s = "".join(f"BT /F 20 Tf 20 {200 - 60 - 80 * i} Td ({t}) Tj ET " for i, t in enumerate(lines)).encode()
objs = [
    b"<< /Type /Catalog /Pages 2 0 R >>",
    b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
    b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Resources << /Font << /F 4 0 R >> >> /Contents 5 0 R >>",
    b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    b"<< /Length %d >>\nstream\n%s\nendstream" % (len(s), s),
]
data = bytearray(b"%PDF-1.7\n")
pos = []
for i, o in enumerate(objs):
    pos.append(len(data))
    data += b"%d 0 obj\n%s\nendobj\n" % (i + 1, o)
xref = len(data)
data += b"xref\n0 %d\n0000000000 65535 f \n" % (len(objs) + 1)
data += b"".join(b"%010d 00000 n \n" % p for p in pos)
data += b"trailer << /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (len(objs) + 1, xref)
open(out, "wb").write(data)
