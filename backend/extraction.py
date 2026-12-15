# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""Extraction de texte — parité extraction.rs (Rust 0.8.1).

poppler et tesseract en PROCESSUS FILS (arg-list, JAMAIS de shell) :
- PDF : ``pdftotext -enc UTF-8 <fichier> -`` ; heuristique scan
  (texte trim < ``docia_scan_threshold_chars``) → OCR complet ;
- ``image/*`` : tesseract direct ;
- tout autre mime → ``ExtractionSkipped("format_non_supporte")`` ;
- chaque subprocess est borné à ``docia_text_page_timeout_secs`` (kill au
  timeout) ; le texte final est tronqué à ``docia_text_max_bytes`` octets
  (frontière de caractère UTF-8 respectée).
"""
import asyncio
import os
import tempfile
from pathlib import Path


class ExtractionError(Exception):
    """Incident remonté au worker → ``Other`` (retryable) → status error."""


class ExtractionSkipped(Exception):
    """Mime non extractible — raison posée en base (ex. format_non_supporte)."""

    def __init__(self, reason: str) -> None:
        super().__init__(reason)
        self.reason = reason


def sniff_mime(head: bytes) -> str:
    """Signature par magic bytes (16 premiers octets, parité processor.rs)."""
    if head.startswith(b"%PDF-"):
        return "application/pdf"
    if head.startswith(b"\x89PNG\r\n\x1a\n"):
        return "image/png"
    if head.startswith(b"\xff\xd8\xff"):
        return "image/jpeg"
    if head.startswith(b"II*\x00") or head.startswith(b"MM\x00*"):
        return "image/tiff"
    if head.startswith(b"RIFF") and head[8:12] == b"WEBP":
        return "image/webp"
    return "application/octet-stream"


def truncate_text(text: str, max_bytes: int) -> str:
    """Tronque à ``max_bytes`` OCTETS en respectant la frontière de char
    UTF-8 (jamais de coupe sur un octet de continuation)."""
    data = text.encode("utf-8")
    if len(data) <= max_bytes:
        return text
    end = max_bytes
    while end > 0 and (data[end] & 0xC0) == 0x80:
        end -= 1
    return data[:end].decode("utf-8", errors="ignore")


async def _run_capture(args: list[str], timeout_secs: int) -> str:
    """Subprocess borné (arg-list, SANS shell, kill au timeout) — parité
    run_capture Rust : lancement impossible / code non nul / timeout →
    ExtractionError avec la stderr poppler/tesseract."""
    program = args[0]
    try:
        proc = await asyncio.create_subprocess_exec(
            *args,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.PIPE,
        )
    except Exception as err:
        raise ExtractionError(f"{program} : lancement impossible ({err})") from err
    try:
        stdout, stderr = await asyncio.wait_for(proc.communicate(), timeout=timeout_secs)
    except asyncio.TimeoutError:
        try:
            proc.kill()
            await proc.wait()  # reap (parité kill_on_drop : pas d'orphelin)
        except ProcessLookupError:
            pass  # déjà terminé entre le timeout et le kill
        raise ExtractionError(f"{program} : timeout de {timeout_secs}s dépassé") from None
    if proc.returncode != 0:
        # Parité {:?} Rust sur status.code() : signal → None
        code = proc.returncode if proc.returncode is not None and proc.returncode >= 0 else "None"
        stderr_text = stderr.decode("utf-8", errors="replace").strip()
        raise ExtractionError(f"{program} : code {code} — {stderr_text}")
    return stdout.decode("utf-8", errors="replace")


async def _ocr_pdf(path: Path, rs) -> str:
    """OCR d'un PDF scan : pdftoppm -r {dpi} -png dans un tempdir PUIS
    tesseract page par page (tri NUMÉRIQUE du suffixe — page-10 après
    page-2), sorties trim concaténées avec \\n."""
    with tempfile.TemporaryDirectory(prefix="docia-ocr-") as tmp:
        prefix = os.path.join(tmp, "page")
        await _run_capture(
            ["pdftoppm", "-r", str(rs.ocr_dpi), "-png", str(path), prefix],
            rs.text_page_timeout_secs,
        )

        pages: list[tuple[int, str]] = []
        for entry in os.listdir(tmp):
            if entry.endswith(".png"):
                stem = entry[: -len(".png")]
                _, _, number = stem.rpartition("-")
                index = int(number) if number.isdigit() else 0
                pages.append((index, os.path.join(tmp, entry)))
        pages.sort(key=lambda pair: pair[0])
        if not pages:
            raise ExtractionError("pdftoppm : aucune page rasterisée")

        out = ""
        for _, page in pages:
            texte = await _run_capture(
                ["tesseract", page, "-", "-l", rs.ocr_lang],
                rs.text_page_timeout_secs,
            )
            out += texte.strip() + "\n"
        return out


async def run_extraction(mime: str, path: Path, rs) -> str:
    """Extrait le texte d'un document (Text tronqué) — lève
    ExtractionSkipped (mime non supporté) ou ExtractionError (incident)."""
    if mime == "application/pdf":
        direct = await _run_capture(
            ["pdftotext", "-enc", "UTF-8", str(path), "-"],
            rs.text_page_timeout_secs,
        )
        if len(direct.strip()) < rs.scan_threshold_chars:
            texte = await _ocr_pdf(path, rs)  # heuristique scan → OCR
        else:
            texte = direct
    elif mime.startswith("image/"):
        texte = await _run_capture(
            ["tesseract", str(path), "-", "-l", rs.ocr_lang],
            rs.text_page_timeout_secs,
        )
    else:
        raise ExtractionSkipped("format_non_supporte")
    return truncate_text(texte, rs.text_max_bytes)


# Whitelist formats décodables par Ollama/stb_image (review I-1) :
# tiff/webp → None — leurs octets feraient échouer l'appel chat sur des
# analyses qui réussissent en texte seul.
_VISION_DECODABLE = ("image/png", "image/jpeg", "image/gif", "image/bmp")


async def first_page_image(mime: str, path: Path, rs) -> tuple[str, bytes] | None:
    """Rasterise la 1ʳᵉ page pour l'analyse vision — best-effort : tout
    incident → None (le processor garde « texte insuffisant » en filet)."""
    try:
        if mime.startswith("image/"):
            if mime not in _VISION_DECODABLE:
                return None
            data = await asyncio.to_thread(Path(path).read_bytes)
            return (mime, data)
        if mime != "application/pdf":
            return None
        with tempfile.TemporaryDirectory(prefix="docia-vision-") as tmp:
            prefix = os.path.join(tmp, "vision")
            await _run_capture(
                [
                    "pdftoppm", "-f", "1", "-l", "1",
                    "-r", str(rs.vision_dpi), "-png", str(path), prefix,
                ],
                rs.text_page_timeout_secs,
            )
            # pdftoppm pad le suffixe (vision-1.png / vision-01.png) : on
            # prend le (seul) PNG produit, quel que soit son suffixe.
            for entry in os.listdir(tmp):
                if entry.endswith(".png"):
                    page = Path(tmp) / entry
                    data = await asyncio.to_thread(page.read_bytes)
                    return ("image/png", data)
            return None
    except Exception:
        return None
