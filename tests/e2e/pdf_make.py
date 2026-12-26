"""Sınama PDF'i üretir: pdf_make.py <çıktı> <sayfa sayısı> <vurgu rengi r,g,b>"""
import sys

out, count, accent = sys.argv[1], int(sys.argv[2]), sys.argv[3].replace(",", " ")
objs = {}
kids = " ".join(f"{10 + 2 * i} 0 R" for i in range(count))
objs[1] = b"<< /Type /Catalog /Pages 2 0 R /Outlines 4 0 R >>"
objs[2] = f"<< /Type /Pages /Count {count} /Kids [{kids}] /MediaBox [0 0 595 842] >>".encode()
objs[3] = b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"
objs[4] = b"<< /Type /Outlines /First 5 0 R /Last 6 0 R /Count 2 >>"
last = 10 + 2 * (count - 1)
objs[5] = b"<< /Title (Birinci bolum) /Parent 4 0 R /Next 6 0 R /Dest [10 0 R /Fit] >>"
objs[6] = f"<< /Title (Son bolum) /Parent 4 0 R /Prev 5 0 R /Dest [{last} 0 R /Fit] >>".encode()
objs[7] = f"<< /Type /Annot /Subtype /Link /Rect [50 600 550 700] /Border [0 0 0] /Dest [{10 + 2 * (count // 2)} 0 R /XYZ 0 842 0] >>".encode()
objs[8] = b"<< /Type /Annot /Subtype /Link /Rect [50 300 550 400] /Border [0 0 0] /A << /S /Launch /F (touch) >> >>"
for i in range(count):
    n = i + 1
    color = accent if n in (1, count // 2 + 1, count) else "0 0.8 0"
    word = "aranan kelime" if n % 100 == 22 else "metin"
    s = (
        f"{color} rg 50 100 495 150 re f 0 g BT /F 28 Tf 60 760 Td (Sayfa {n}) Tj "
        f"0 -40 Td ({word}) Tj ET"
    ).encode()
    annots = "/Annots [7 0 R 8 0 R]" if n == 1 else ""
    objs[10 + 2 * i] = (
        f"<< /Type /Page /Parent 2 0 R /Resources << /Font << /F 3 0 R >> >> /Contents {11 + 2 * i} 0 R {annots} >>"
    ).encode()
    objs[11 + 2 * i] = b"<< /Length %d >>\nstream\n%s\nendstream" % (len(s), s)
data = bytearray(b"%PDF-1.7\n")
pos = {}
for k in sorted(objs):
    pos[k] = len(data)
    data += b"%d 0 obj\n%s\nendobj\n" % (k, objs[k])
size = max(objs) + 1
xref = len(data)
data += b"xref\n0 %d\n" % size
data += b"".join(
    b"%010d 00000 n \n" % pos[k] if k in pos else b"0000000000 65535 f \n" for k in range(size)
)
data += b"trailer << /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (size, xref)
with open(out, "wb") as f:
    f.write(data)
