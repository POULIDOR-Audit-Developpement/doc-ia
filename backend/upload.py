# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""Upload multipart STREAMÉ — parité streamer_fichier (routes/analyses.rs).

Le corps de la requête est consommé chunk par chunk : le champ ``file`` est
écrit au fil de l'eau dans un temporaire STABLE (prefix ``.docia-upload-``,
suppression EXPLICITE seulement) ; au dépassement de la limite (snapshot
runtime), levée immédiate de ``UploadTooLarge`` — la suite du flux n'est
PAS lue et le temporaire est purgé. ``file`` dupliquée = dernier gagnant
(le précédent est purgé) ; champs inconnus ignorés.
"""
import os
import tempfile
from typing import Any

from multipart.multipart import MultipartParseError, MultipartParser, parse_options_header


class UploadTooLarge(Exception):
    """args[0] = message EXACT attendu par le contrat 413."""


class MissingFieldError(Exception):
    """Champ obligatoire absent (``field`` = 'file' ou 'profile')."""

    def __init__(self, field: str) -> None:
        super().__init__(field)
        self.field = field


class MultipartInvalide(Exception):
    """Corps multipart illisible / content-type inattendu."""


def _purger(path: str | None) -> None:
    """Purge explicite (parité purger_fichier Rust) — best-effort."""
    if path is None:
        return
    try:
        os.unlink(path)
    except OSError:
        pass


async def streamer_fichier(request: Any, limite_bytes: int) -> tuple[str, str]:
    """Stream les champs ``file`` (→ disque) et ``profile`` (→ str).

    Retourne ``(chemin_temp, profile_json)``. Levées :
    - ``UploadTooLarge`` (message exact 413) — flux interrompu, fichier purgé ;
    - ``MissingFieldError('file'|'profile')`` ;
    - ``MultipartInvalide``.
    """
    content_type = request.headers.get("content-type", "")
    ctype_raw, options_raw = parse_options_header(content_type)
    # python-multipart (0.0.9) retourne clés ET valeurs en bytes → str.
    options = {
        (k.decode("latin-1") if isinstance(k, bytes) else k): (
            v.decode("latin-1") if isinstance(v, bytes) else v
        )
        for k, v in options_raw.items()
    }
    ctype = ctype_raw.decode("latin-1") if isinstance(ctype_raw, bytes) else ctype_raw
    boundary = options.get("boundary")
    if ctype != "multipart/form-data" or not boundary:
        raise MultipartInvalide()

    ctx: dict[str, Any] = {
        "name": None,
        "filename": None,
        "temp_handle": None,
        "temp_path": None,
        "size": 0,
        "file_seen": False,
        "profile_seen": False,
        "profile_parts": [],
        "header_field": [],
        "header_value": [],
        "headers": [],
        "disposition": None,
    }

    def _nouveau_temp() -> Any:
        return tempfile.NamedTemporaryFile(prefix=".docia-upload-", delete=False)

    def on_part_begin() -> None:
        ctx["name"] = None
        ctx["filename"] = None
        ctx["header_field"] = []
        ctx["header_value"] = []
        ctx["headers"] = []

    def on_header_field(data: bytes, start: int, end: int) -> None:
        ctx["header_field"].append(data[start:end])

    def on_header_value(data: bytes, start: int, end: int) -> None:
        ctx["header_value"].append(data[start:end])

    def on_header_end() -> None:
        # Une paire en-tête complète (Content-Disposition, Content-Type…)
        ctx["headers"].append(
            (
                b"".join(ctx["header_field"]).decode("latin-1").lower(),
                b"".join(ctx["header_value"]).decode("latin-1"),
            )
        )
        ctx["header_field"] = []
        ctx["header_value"] = []

    def on_headers_finished() -> None:
        disposition = next(
            (v for k, v in ctx["headers"] if k == "content-disposition"), None
        )
        if disposition is None:
            return
        _, disposition_raw = parse_options_header(disposition)
        disposition_parsed = {
            (k.decode("latin-1") if isinstance(k, bytes) else k): (
                v.decode("latin-1") if isinstance(v, bytes) else v
            )
            for k, v in disposition_raw.items()
        }
        name = disposition_parsed.get("name")
        ctx["name"] = name if isinstance(name, str) else None
        filename = disposition_parsed.get("filename")
        ctx["filename"] = filename if isinstance(filename, str) else ""
        if ctx["name"] == "file":
            # Dernier gagnant : purge du temporaire d'une part file précédente.
            if ctx["temp_handle"] is not None:
                ctx["temp_handle"].close()
                _purger(ctx["temp_path"])
                ctx["temp_handle"] = None
                ctx["temp_path"] = None
            handle = _nouveau_temp()
            ctx["temp_handle"] = handle
            ctx["temp_path"] = handle.name
            ctx["size"] = 0
            ctx["file_seen"] = True

    def on_part_data(data: bytes, start: int, end: int) -> None:
        chunk = data[start:end]
        if ctx["name"] == "file":
            handle = ctx["temp_handle"]
            if handle is None:
                # part data sans headers terminés (malformé) → invalide
                raise MultipartInvalide()
            ctx["size"] += (end - start)
            if ctx["size"] > limite_bytes:
                nom = ctx["filename"] or ""
                mo = ctx["size"] / 1_048_576.0
                max_mo = limite_bytes / 1_048_576.0
                handle.close()
                purger_erreur = ctx["temp_path"]
                ctx["temp_path"] = None
                _purger(purger_erreur)
                raise UploadTooLarge(
                    f"Fichier trop volumineux : {nom} ({mo:.1f} Mo, maximum {max_mo:.0f} Mo)"
                )
            handle.write(chunk)
        elif ctx["name"] == "profile":
            # I4 (review) : le profile est accumulé EN RAM — cap 1 Mo (aucun
            # appelant du parc n'en envoie davantage ; DoS M2M écarté).
            ctx["profile_size"] = ctx.get("profile_size", 0) + (end - start)
            if ctx["profile_size"] > 1048576:
                raise MultipartInvalide()
            ctx["profile_parts"].append(chunk)
            ctx["profile_seen"] = True

    def on_part_end() -> None:
        if ctx["name"] == "profile" and ctx["profile_parts"]:
            pass  # décodage en fin de flux (dernier gagnant)

    def on_end() -> None:
        pass

    parser = MultipartParser(
        boundary,
        callbacks={
            "on_part_begin": on_part_begin,
            "on_part_data": on_part_data,
            "on_part_end": on_part_end,
            "on_header_begin": lambda: None,
            "on_header_field": on_header_field,
            "on_header_value": on_header_value,
            "on_header_end": on_header_end,
            "on_headers_finished": on_headers_finished,
            "on_end": on_end,
        },
    )

    try:
        async for chunk in request.stream():
            try:
                parser.write(chunk)
            except MultipartParseError as err:
                raise MultipartInvalide() from err
        parser.finalize()
    except UploadTooLarge:
        raise

    profile = (
        b"".join(ctx["profile_parts"]).decode("utf-8", errors="replace")
        if ctx["profile_seen"]
        else None
    )

    if not ctx["file_seen"]:
        raise MissingFieldError("file")
    if profile is None:
        _purger(ctx["temp_path"])
        raise MissingFieldError("profile")

    return ctx["temp_path"], profile
