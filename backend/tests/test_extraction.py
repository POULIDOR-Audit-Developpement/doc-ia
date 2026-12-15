# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""Tests extraction — parité extraction.rs (subprocess poppler/tesseract,
sans shell, timeouts par page, troncature UTF-8, vision 1re page).

Les tests nécessitant poppler/tesseract skippen si les binaires sont
absents (ils sont présents sur le poste dev et DANS l'image backend).
Les PDF de fixture sont générés à l'exécution (xref calculé) — aucun
binaire committé.
"""
import base64
import shutil

import pytest

import settings as settings_mod
from config import Config
from extraction import ExtractionError

HAVE_TOOLS = all(shutil.which(t) for t in ("pdftotext", "pdftoppm", "tesseract"))
needs_tools = pytest.mark.skipif(not HAVE_TOOLS, reason="poppler/tesseract absents")

PNG_1X1 = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJ"
    "AAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg=="
)


def _build_pdf(page_texts: list[str]) -> bytes:
    """PDF minimal valide (xref calculé) — 1 page par texte de la liste."""
    n = len(page_texts)
    objs: dict[int, bytes] = {}
    objs[1] = b"<< /Type /Catalog /Pages 2 0 R >>"
    kids = " ".join(f"{4 + 2 * i} 0 R" for i in range(n))
    objs[2] = f"<< /Type /Pages /Kids [{kids}] /Count {n} >>".encode()
    objs[3] = (
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"
    )
    for i, text in enumerate(page_texts):
        page_num = 4 + 2 * i
        content_num = 5 + 2 * i
        objs[page_num] = (
            f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] "
            f"/Contents {content_num} 0 R /Resources << /Font << /F1 3 0 R >> >> >>"
        ).encode()
        stream = f"BT /F1 24 Tf 72 720 Td ({text}) Tj ET".encode()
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


@pytest.fixture
def rs():
    cfg = Config.from_env()
    return settings_mod.apply_db_overrides(cfg, [])[0]


@pytest.fixture
def text_pdf(tmp_path):
    p = tmp_path / "text.pdf"
    p.write_bytes(_build_pdf(["Bonjour DOCIA portage vers FastAPI"]))
    return p


@pytest.fixture
def scan_pdf(tmp_path):
    p = tmp_path / "scan.pdf"
    p.write_bytes(_build_pdf([""]))  # page sans couche texte → chemin OCR
    return p


def test_sniff_mime():
    from extraction import sniff_mime

    assert sniff_mime(b"%PDF-1.7\n...") == "application/pdf"
    assert sniff_mime(b"\x89PNG\r\n\x1a\n" + b"0" * 8) == "image/png"
    assert sniff_mime(b"\xff\xd8\xff\xe0" + b"0" * 12) == "image/jpeg"
    assert sniff_mime(b"II*\x00" + b"0" * 12) == "image/tiff"
    assert sniff_mime(b"MM\x00*" + b"0" * 12) == "image/tiff"
    assert sniff_mime(b"RIFF....WEBPVP8 ") == "image/webp"
    assert sniff_mime(b"PK\x03\x04" + b"0" * 12) == "application/octet-stream"
    assert sniff_mime(b"") == "application/octet-stream"


def test_truncate_respecte_frontiere_utf8():
    from extraction import truncate_text

    text = "ééééé"  # 10 octets
    assert truncate_text(text, 1000) == text
    assert truncate_text(text, 6) == "ééé"
    assert truncate_text(text, 5) == "éé"
    assert truncate_text(text, 1) == ""
    assert truncate_text(text, 0) == ""
    assert truncate_text("abcdefgh", 4) == "abcd"


@needs_tools
async def test_pdf_natif_pdftotext(text_pdf, rs):
    from extraction import run_extraction

    texte = await run_extraction("application/pdf", text_pdf, rs)
    assert "DOCIA" in texte


@needs_tools
async def test_pdf_scan_passe_par_ocr(scan_pdf, rs):
    """Page sans couche texte → heuristique scan (trim < seuil) → OCR."""
    from extraction import run_extraction

    texte = await run_extraction("application/pdf", scan_pdf, rs)
    assert isinstance(texte, str)  # OCR exécuté sans erreur (page blanche → vide)


@needs_tools
async def test_image_tesseract_direct(tmp_path, rs):
    from extraction import run_extraction

    p = tmp_path / "img.png"
    p.write_bytes(PNG_1X1)
    texte = await run_extraction("image/png", p, rs)
    assert isinstance(texte, str)


async def test_format_non_supporte(tmp_path, rs):
    from extraction import ExtractionSkipped, run_extraction

    p = tmp_path / "doc.zip"
    p.write_bytes(b"PK\x03\x04" + b"0" * 64)
    with pytest.raises(ExtractionSkipped) as excinfo:
        await run_extraction("application/octet-stream", p, rs)
    assert excinfo.value.reason == "format_non_supporte"


async def test_timeout_subprocess_message_exact():
    from extraction import _run_capture

    with pytest.raises(ExtractionError) as excinfo:
        await _run_capture(["sleep", "5"], timeout_secs=1)
    assert excinfo.value.args[0] == "sleep : timeout de 1s dépassé"


async def test_lancement_impossible_message_exact():
    from extraction import _run_capture

    with pytest.raises(ExtractionError) as excinfo:
        await _run_capture(["binaire-inexistant-docia", "x"], timeout_secs=5)
    assert "lancement impossible" in excinfo.value.args[0]


@needs_tools
async def test_first_page_image_pdf(text_pdf, rs):
    from extraction import first_page_image

    resultat = await first_page_image("application/pdf", text_pdf, rs)
    assert resultat is not None
    mime, data = resultat
    assert mime == "image/png"
    assert data.startswith(b"\x89PNG")


async def test_first_page_image_tiff_webp_refuses(tmp_path, rs):
    """Review I-1 : tiff/webp NON décodables par Ollama → None (texte seul)."""
    from extraction import first_page_image

    p = tmp_path / "img.tiff"
    p.write_bytes(b"II*\x00" + b"0" * 64)
    assert await first_page_image("image/tiff", p, rs) is None
    p2 = tmp_path / "img.webp"
    p2.write_bytes(b"RIFF....WEBP" + b"0" * 64)
    assert await first_page_image("image/webp", p2, rs) is None


async def test_first_page_image_png_octets_bruts(tmp_path, rs):
    from extraction import first_page_image

    p = tmp_path / "img.png"
    p.write_bytes(PNG_1X1)
    assert await first_page_image("image/png", p, rs) == ("image/png", PNG_1X1)


async def test_first_page_image_best_effort_none(tmp_path, rs):
    """Tout incident → None (jamais d'exception)."""
    from extraction import first_page_image

    assert await first_page_image("application/pdf", tmp_path / "absent.pdf", rs) is None
    assert await first_page_image("application/octet-stream", tmp_path / "x", rs) is None
