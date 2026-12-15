# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""Fixtures PDF/PNG générées à l'exécution (xref calculé) — aucun binaire
committé ; partagées par les tests extraction/processor/worker.

⚠️ poppler ÉCARTE les glyphes positionnés hors MediaBox : chaque ligne est
dessinée à 12 pt avec un pas de 20 pt depuis y=760 — tenir les lignes
≤ ~65 caractères pour que tout reste dans la page.
"""
import base64

PNG_1X1 = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJ"
    "AAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg=="
)

_FONT_SIZE = 12
_STEP = 20
_Y_START = 760


def build_pdf(pages_lines: list[list[str]]) -> bytes:
    """PDF minimal valide — ``pages_lines[p]`` = liste de lignes de texte
    de la page p (chacune sur son propre Td/Tj, dans la page)."""
    n = len(pages_lines)
    objs: dict[int, bytes] = {}
    objs[1] = b"<< /Type /Catalog /Pages 2 0 R >>"
    kids = " ".join(f"{4 + 2 * i} 0 R" for i in range(n))
    objs[2] = f"<< /Type /Pages /Kids [{kids}] /Count {n} >>".encode()
    objs[3] = b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"
    for i, lines in enumerate(pages_lines):
        page_num = 4 + 2 * i
        content_num = 5 + 2 * i
        ops = [b"BT", f"/F1 {_FONT_SIZE} Tf".encode()]
        y = _Y_START
        for line in lines:
            safe = line.replace("\\", r"\\").replace("(", r"\(").replace(")", r"\)")
            ops.append(f"1 0 0 1 72 {y} Tm ({safe}) Tj".encode())
            y -= _STEP
        ops.append(b"ET")
        stream = b"\n".join(ops)
        objs[page_num] = (
            f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] "
            f"/Contents {content_num} 0 R /Resources << /Font << /F1 3 0 R >> >> >>"
        ).encode()
        objs[content_num] = (
            b"<< /Length " + str(len(stream)).encode() + b" >>\nstream\n"
            + stream + b"\nendstream"
        )
    out = b"%PDF-1.4\n"
    offsets: dict[int, int] = {}
    for num in sorted(objs):
        offsets[num] = len(out)
        out += f"{num} 0 obj\n".encode() + objs[num] + b"\nendobj\n"
    xref_pos = len(out)
    total = len(objs) + 1
    out += f"xref\n0 {total}\n".encode()
    out += b"0000000000 65535 f \n"
    for num in sorted(objs):
        out += f"{offsets[num]:010d} 00000 n \n".encode()
    out += (
        f"trailer\n<< /Size {total} /Root 1 0 R >>\n"
        f"startxref\n{xref_pos}\n%%EOF\n"
    ).encode()
    return out
