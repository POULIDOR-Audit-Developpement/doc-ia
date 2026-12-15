# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""Tests API analyses — contrat byte-exact (annexe A1, miroir
test_analyses_api.rs l.48-233)."""
import asyncio
import dataclasses
import uuid

from httpx import ASGITransport, AsyncClient
from sqlalchemy import select

from models import Analysis, Job

PROFIL_OK = (
    '{"categories":[{"code":"contrat","label":"Contrats","description":null}],'
    '"fields":[{"name":"titre","type":"text","description":null}],"locale":null}'
)
BOUNDARY = "XdociaTest"
M2M_HEADERS = {
    "Authorization": "Bearer m2m_token",
    "content-type": f"multipart/form-data; boundary={BOUNDARY}",
}


def _part(name, filename=None, content=b"", extra_ct=None):
    head = f'Content-Disposition: form-data; name="{name}"'
    if filename:
        head += f'; filename="{filename}"'
    if extra_ct:
        head += f"\r\nContent-Type: {extra_ct}"
    return f"--{BOUNDARY}\r\n".encode() + head.encode() + b"\r\n\r\n" + content + b"\r\n"


def _body(parts):
    return b"".join(parts) + f"--{BOUNDARY}--\r\n".encode()


async def _post(app, body, headers=None):
    async with AsyncClient(transport=ASGITransport(app=app), base_url="http://test") as ac:
        return await ac.post(
            "/api/v1/analyses",
            content=body,
            headers=headers or M2M_HEADERS,
        )


async def _get(app, path, headers=None):
    async with AsyncClient(transport=ASGITransport(app=app), base_url="http://test") as ac:
        return await ac.get(path, headers=headers or M2M_HEADERS)


def _post_sync(app, body, headers=None):
    return asyncio.run(_post(app, body, headers))


def _get_sync(app, path, headers=None):
    return asyncio.run(_get(app, path, headers))


async def test_post_202(docia_client, docia_app, db_session):
    body = _body([
        _part("file", "doc.pdf", b"%PDF-1.4 contenu test", "application/pdf"),
        _part("profile", None, PROFIL_OK.encode()),
    ])
    response = await _post(docia_app, body)
    assert response.status_code == 202
    data = response.json()
    uuid.UUID(data["id"])
    assert data["status"] == "pending"

    # analyses + jobs insérés (même transaction), requested_by, processor
    analysis = await db_session.get(Analysis, data["id"])
    assert analysis is not None
    assert analysis.requested_by == "sa_gedam"
    assert analysis.processor == "text-v1"
    jobs = (await db_session.execute(select(Job).where(Job.analysis_id == data["id"]))).scalars().all()
    assert len(jobs) == 1
    # chemin publié dans temp_paths APRÈS commit
    assert data["id"] in docia_app.state.docia.temp_paths


async def test_413_sans_persistance(docia_client, docia_app, db_session):
    docia_state = docia_app.state.docia
    docia_state.settings = dataclasses.replace(docia_state.settings, max_file_bytes=100)
    body = _body([
        _part("file", "gros.pdf", b"a" * 300, "application/pdf"),
        _part("profile", None, PROFIL_OK.encode()),
    ])
    response = await _post(docia_app, body)
    assert response.status_code == 413
    assert response.json()["error"].startswith("Fichier trop volumineux : gros.pdf (")
    assert "maximum 0.0 Mo" in response.json()["error"] or "maximum 0 Mo" in response.json()["error"]
    # rien persisté (aucune ligne analyses)
    rows = (await db_session.execute(select(Analysis))).scalars().all()
    assert rows == []


async def test_422_sans_file(docia_client, docia_app):
    response = await _post(docia_app, _body([_part("profile", None, PROFIL_OK.encode())]))
    assert response.status_code == 422
    assert response.json() == {"error": "Champ 'file' requis"}


async def test_422_sans_profile(docia_client, docia_app):
    body = _body([_part("file", "doc.pdf", b"%PDF-1.4 x", "application/pdf")])
    response = await _post(docia_app, body)
    assert response.status_code == 422
    assert response.json() == {"error": "Champ 'profile' requis"}


async def test_422_profil_invalide_json(docia_client, docia_app):
    body = _body([
        _part("file", "doc.pdf", b"%PDF-1.4 x", "application/pdf"),
        _part("profile", None, b"{pas du json"),
    ])
    response = await _post(docia_app, body)
    assert response.status_code == 422
    assert response.json()["error"].startswith("Profil invalide : ")


async def test_422_profil_sans_categorie(docia_client, docia_app):
    body = _body([
        _part("file", "doc.pdf", b"%PDF-1.4 x", "application/pdf"),
        _part("profile", None, b'{"categories":[],"fields":[]}'),
    ])
    response = await _post(docia_app, body)
    assert response.status_code == 422
    assert response.json() == {"error": "Le profil doit définir au moins une catégorie"}


async def test_champs_inconnus_ignores(docia_client, docia_app, db_session):
    body = _body([
        _part("meta", None, b"bruit"),
        _part("file", "doc.pdf", b"%PDF-1.4 x", "application/pdf"),
        _part("profile", None, PROFIL_OK.encode()),
    ])
    response = await _post(docia_app, body)
    assert response.status_code == 202


async def test_get_404(docia_client, docia_app):
    response = await _get(docia_app, "/api/v1/analyses/inconnu")
    assert response.status_code == 404
    assert response.json() == {"error": "Analyse introuvable"}


async def test_get_200_shape(docia_client, docia_app, db_session):
    a_id = str(uuid.uuid4())
    db_session.add(Analysis(id=a_id, profile={"categories": [], "fields": []}, status="pending"))
    await db_session.commit()
    response = await _get(docia_app, f"/api/v1/analyses/{a_id}")
    assert response.status_code == 200
    data = response.json()
    assert set(data.keys()) == {"id", "status", "processor", "result", "error", "created_at", "finished_at"}
    assert data["id"] == a_id
    assert data["status"] == "pending"
    assert data["result"] is None
    assert data["finished_at"] is None
    assert "T" in data["created_at"]  # RFC3339


async def test_get_404(docia_client, docia_app):
    response = await _get(docia_app, "/api/v1/analyses/inconnu")
    assert response.status_code == 404
    assert response.json() == {"error": "Analyse introuvable"}


async def test_403_token_admin_utilisateur(docia_app, mock_hub_auth):
    """Token admin UTILISATEUR sur route service-only → 403 byte-exact."""
    from tests.conftest import create_mock_token

    mock_hub_auth.decode_token.return_value = create_mock_token(
        username="admin", app_role="admin"
    )
    response = await _get(docia_app, "/api/v1/analyses/x", {"Authorization": "Bearer admin_token"})
    assert response.status_code == 403
    assert response.json() == {"detail": "Accès réservé aux service accounts"}


# ── Fix pass revue finale (I1 : POST profil typé strict) ──────────────────


async def test_422_profil_categorie_sans_code(docia_client, docia_app):
    body = _body([
        _part("file", "doc.pdf", b"%PDF-1.4 x", "application/pdf"),
        _part("profile", None, b'{"categories":[{"label":"x"}],"fields":[]}'),
    ])
    response = await _post(docia_app, body)
    assert response.status_code == 422
    assert response.json()["error"].startswith("Profil invalide : ")


async def test_422_profil_est_une_liste(docia_client, docia_app):
    body = _body([
        _part("file", "doc.pdf", b"%PDF-1.4 x", "application/pdf"),
        _part("profile", None, b"[]"),
    ])
    response = await _post(docia_app, body)
    assert response.status_code == 422
    assert response.json()["error"].startswith("Profil invalide : ")


async def test_422_profil_type_inconnu(docia_client, docia_app):
    body = _body([
        _part("file", "doc.pdf", b"%PDF-1.4 x", "application/pdf"),
        _part("profile", None,
              b'{"categories":[{"code":"a","label":"A","description":null}],'
              b'"fields":[{"name":"x","type":"inconnu","description":null}]}'),
    ])
    response = await _post(docia_app, body)
    assert response.status_code == 422
    assert response.json()["error"].startswith("Profil invalide : ")
