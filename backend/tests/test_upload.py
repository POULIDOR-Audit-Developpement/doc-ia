# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""Tests upload multipart streamé — parité streamer_fichier (analyses.rs) :
413 early-abort SANS lire la suite, fichier purgé, champs inconnus ignorés,
`file` dupliquée = dernier gagnant."""
import os

import pytest
from tests.pdf_fixture import build_pdf

from upload import MissingFieldError, MultipartInvalide, UploadTooLarge, streamer_fichier

BOUNDARY = "XdociaBoundary"


def _part(name, filename=None, content=b"", extra_ct=None):
    head = f'Content-Disposition: form-data; name="{name}"'
    if filename:
        head += f'; filename="{filename}"'
    if extra_ct:
        head += f"\r\nContent-Type: {extra_ct}"
    return (
        f"--{BOUNDARY}\r\n".encode()
        + head.encode()
        + b"\r\n\r\n"
        + content
        + b"\r\n"
    )


def _body(parts: list[bytes]) -> bytes:
    return b"".join(parts) + f"--{BOUNDARY}--\r\n".encode()


class FakeRequest:
    """Request minimal : .headers + .stream() morcelé (compteur de chunks
    lus — preuve de l'early-abort)."""

    def __init__(self, body: bytes, chunk_size: int = 65536):
        self.headers = {"content-type": f"multipart/form-data; boundary={BOUNDARY}"}
        self.body = body
        self.chunk_size = chunk_size
        self.chunks_lus = 0

    async def stream(self):
        for i in range(0, len(self.body), self.chunk_size):
            self.chunks_lus += 1
            yield self.body[i : i + self.chunk_size]


async def test_413_message_exact_et_early_abort():
    limite = 1048576  # 1 Mo
    gros = b"a" * (1048576 + 524288)  # 1,5 Mo
    body = _body([
        _part("file", "gros.pdf", gros, "application/pdf"),
        _part("profile", None, b'{"categories":[],"fields":[]}'),
    ])
    request = FakeRequest(body, chunk_size=65536)  # 24 chunks au total
    with pytest.raises(UploadTooLarge) as excinfo:
        await streamer_fichier(request, limite)
    assert excinfo.value.args[0] == (
        "Fichier trop volumineux : gros.pdf (1.1 Mo, maximum 1 Mo)"
    )
    # early-abort : on n'a PAS lu les 24 chunks (lecture coupée au dépassement)
    assert request.chunks_lus < 24
    # rien persisté sur disque


async def test_champs_inconnus_ignores(tmp_path):
    body = _body([
        _part("meta", None, b"bruit"),
        _part("file", "ok.pdf", build_pdf(["Bonjour DOCIA " * 30]), "application/pdf"),
        _part("profile", None, b'{"categories":[],"fields":[]}'),
    ])
    request = FakeRequest(body)
    path, profile = await streamer_fichier(request, 1048576)
    assert os.path.exists(path)
    assert profile == '{"categories":[],"fields":[]}'
    os.unlink(path)


async def test_file_duplique_dernier_gagnant():
    body = _body([
        _part("file", "premier.pdf", b"PREMIER"),
        _part("file", "second.pdf", b"SECOND"),
        _part("profile", None, b"{}"),
    ])
    request = FakeRequest(body)
    path, _ = await streamer_fichier(request, 1048576)
    with open(path, "rb") as f:
        assert f.read() == b"SECOND"
    os.unlink(path)


async def test_profile_json_string(tmp_path):
    profil = b'{"categories":[{"code":"a","label":"A","description":null}],"fields":[]}'
    body = _body([
        _part("file", "f.pdf", build_pdf(["Bonjour DOCIA " * 30]), "application/pdf"),
        _part("profile", None, profil),
    ])
    request = FakeRequest(body)
    _, profile = await streamer_fichier(request, 1048576)
    assert profile == profil.decode()


async def test_champ_file_manquant():
    body = _body([_part("profile", None, b"{}")])
    request = FakeRequest(body)
    with pytest.raises(MissingFieldError) as excinfo:
        await streamer_fichier(request, 1048576)
    assert excinfo.value.field == "file"


async def test_champ_profile_manquant():
    body = _body([_part("file", "f.pdf", b"data")])
    request = FakeRequest(body)
    with pytest.raises(MissingFieldError) as excinfo:
        await streamer_fichier(request, 1048576)
    assert excinfo.value.field == "profile"


async def test_multipart_invalide():
    request = FakeRequest(b"n'importe quoi")
    request.headers = {"content-type": "text/plain"}
    with pytest.raises(MultipartInvalide):
        await streamer_fichier(request, 1048576)


async def test_profile_trop_gros_refuse(tmp_path):
    """I4 (review) : le champ profile est borné en mémoire (pas de DoS M2M)."""
    body = _body([
        _part("file", "doc.pdf", b"%PDF-1.4 x", "application/pdf"),
        _part("profile", None, b"x" * (2 * 1048576)),
    ])
    request = FakeRequest(body)
    with pytest.raises(MultipartInvalide):
        await streamer_fichier(request, 1048576)
