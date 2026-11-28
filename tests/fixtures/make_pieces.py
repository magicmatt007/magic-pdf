#!/usr/bin/env python3
"""Generates pieces.pdf: a paragraph stored the way many programs write text, one
word per text object (one bold word, one word in two pieces), next to a second
column on the same baselines."""
import os

REGULAR = dict(zip(" ,.", (278, 278, 278)))
REGULAR.update(zip("abcdefghijklmnopqrstuvwxyz",
                   (556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500, 222, 833,
                    556, 556, 556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500)))
REGULAR.update(zip("ABCDEFGHIJKLMNOPQRSTUVWXYZ",
                   (667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667, 556, 833,
                    722, 778, 667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611)))
BOLD = dict(zip("abcdefghijklmnopqrstuvwxyz",
                (556, 611, 556, 611, 556, 333, 611, 611, 278, 278, 556, 278, 889,
                 611, 611, 611, 611, 389, 556, 333, 611, 556, 778, 556, 556, 500)))
SIZE = 11


def width(word, bold=False):
    table = BOLD if bold else REGULAR
    return sum(table[c] for c in word) * SIZE / 1000


def main():
    lines = [
        "The quick *brown fox jumps over",
        "the lazy dog and keeps run|ning",
        "until the end.",
    ]
    ops = []
    for row, line in enumerate(lines):
        y = 700 - 14 * row
        x = 72.0
        for word in line.split(" "):
            bold = word.startswith("*")
            word = word.lstrip("*")
            # "run|ning": one word in two pieces, no gap between them.
            for k, part in enumerate(word.split("|")):
                font = "F2" if bold else "F1"
                ops.append(f"BT /{font} {SIZE} Tf {x:.2f} {y} Td ({part}) Tj ET")
                x += width(part, bold)
            x += width(" ")
    ops.append(f"BT /F1 {SIZE} Tf 320 700 Td (Column two) Tj ET")
    ops.append(f"BT /F1 {SIZE} Tf 320 686 Td (stays apart) Tj ET")
    stream = "\n".join(ops).encode()
    objs = {
        1: b"<< /Type /Catalog /Pages 2 0 R >>",
        2: b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        3: b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] "
           b"/Resources << /Font << /F1 4 0 R /F2 5 0 R >> >> /Contents 6 0 R >>",
        4: b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
        5: b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>",
        6: b"<< /Length %d >>\nstream\n" % len(stream) + stream + b"\nendstream",
    }
    out = bytearray(b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n")
    offsets = {}
    for num in sorted(objs):
        offsets[num] = len(out)
        out += f"{num} 0 obj\n".encode() + objs[num] + b"\nendobj\n"
    xref = len(out)
    out += f"xref\n0 {len(objs) + 1}\n".encode() + b"0000000000 65535 f \n"
    for num in sorted(objs):
        out += f"{offsets[num]:010d} 00000 n \n".encode()
    out += f"trailer\n<< /Size {len(objs) + 1} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n".encode()
    path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "pieces.pdf")
    with open(path, "wb") as f:
        f.write(out)


if __name__ == "__main__":
    main()
