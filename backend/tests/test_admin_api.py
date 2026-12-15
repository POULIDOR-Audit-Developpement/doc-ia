# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""Tests routes admin — contrat byte-exact (annexe A1, miroir
test_admin_api.rs l.482-1277). PostgreSQL réel (SQL window/functions)."""
import asyncio
import uuid
from datetime import datetime, timedelta, timezone

import pytest
from httpx import ASGITransport, AsyncClient
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from config import Config
from hub_socle.database import get_db
from models import Analysis, AppSetting, Job
from ollama import OllamaReseau, OllamaStatut
from state import AppState
from tests.conftest import create_mock_token

PROFIL = {"categories": [{"code": "c", "label": "C", "description": None}], "fields": [], "locale": None}


@pytest.fixture
def sf(pg_engine):
    return async_sessionmaker(pg_engine, class_=AsyncSession, expire_on_commit=False)


@pytest.fixture
async def pg_app(app, pg_engine, docia_state, mock_hub_client, mock_hub_auth):
    maker = async_sessionmaker(pg_engine, class_=AsyncSession, expire_on_commit=False)

    async def override():
        async with maker() as session:
            yield session

    app.dependency_overrides[get_db] = override
    app.state.docia = docia_state
    return app


@pytest.fixture
async def pg_m2m(pg_app, mock_hub_auth):
    mock_hub_auth.decode_token.return_value = create_mock_token(
        username="sa_gedam", app_role="service", token_type="m2m"
    )
    async with AsyncClient(
        transport=ASGITransport(app=pg_app),
        base_url="http://test",
        headers={"Authorization": "Bearer m2m_token"},
    ) as ac:
        yield ac


@pytest.fixture
async def pg_admin(pg_app, mock_hub_auth):
    mock_hub_auth.decode_token.return_value = create_mock_token(
        username="admin", app_role="admin"
    )
    async with AsyncClient(
        transport=ASGITransport(app=pg_app),
        base_url="http://test",
        headers={"Authorization": "Bearer admin_token"},
    ) as ac:
        yield ac


@pytest.fixture
async def pg_viewer(pg_app, mock_hub_auth):
    mock_hub_auth.decode_token.return_value = create_mock_token(
        username="viewer", app_role="viewer"
    )
    async with AsyncClient(
        transport=ASGITransport(app=pg_app),
        base_url="http://test",
        headers={"Authorization": "Bearer viewer_token"},
    ) as ac:
        yield ac


@pytest.fixture
async def pg_anon(pg_app):
    async with AsyncClient(transport=ASGITransport(app=pg_app), base_url="http://test") as ac:
        yield ac


async def _seed_analysis(sf, status="pending", result=None, finished_at=None,
                         created_at=None, requested_by="sa_x", warnings=None):
    a_id = f"a-{uuid.uuid4().hex[:8]}"
    j_id = f"j-{uuid.uuid4().hex[:8]}"
    async with sf() as session:
        analysis = Analysis(id=a_id, profile=PROFIL, status=status,
                            requested_by=requested_by, result=result,
                            warnings=warnings or [])
        if created_at is not None:
            analysis.created_at = created_at
            analysis.updated_at = created_at
        session.add(analysis)
        if finished_at is not None:
            analysis = await session.get(Analysis, a_id)
            analysis.finished_at = finished_at
        session.add(Job(id=j_id, analysis_id=a_id))
        await session.commit()
    return a_id, j_id


def _source(tmp_path):
    p = tmp_path / f"{uuid.uuid4().hex}.pdf"
    p.write_bytes(build_pdf_bytes())
    return p


def build_pdf_bytes():
    from tests.pdf_fixture import build_pdf

    return build_pdf([["Bonjour DOCIA " * 30]])


# ── Gate composite ────────────────────────────────────────────────────────


async def test_gate_composite(pg_m2m, pg_admin, pg_viewer, pg_anon, pg_app, mock_hub_auth):
    # Routage par token : chaque client porte un jeton distinct (les fixtures
    # partagent decode_token.return_value — dernier gagnant sinon).
    sa = create_mock_token(username="sa_gedam", app_role="service", token_type="m2m")
    admin = create_mock_token(username="admin", app_role="admin")
    viewer = create_mock_token(username="viewer", app_role="viewer")
    sans_role = create_mock_token(username="x", app_role=None)

    def route_token(token):
        return {
            "m2m_token": sa,
            "admin_token": admin,
            "viewer_token": viewer,
            "sansrole_token": sans_role,
        }.get(token, viewer)

    mock_hub_auth.decode_token.side_effect = route_token

    ok_m2m = await pg_m2m.get("/api/v1/models")
    assert ok_m2m.status_code == 200, ok_m2m.text
    ok_admin = await pg_admin.get("/api/v1/models")
    assert ok_admin.status_code == 200
    refus = await pg_viewer.get("/api/v1/models")
    assert refus.status_code == 403
    assert refus.json() == {"detail": "Rôle insuffisant. Requis: admin, Actuel: viewer"}
    # token sans rôle app → 403 « aucun »
    sans = await pg_viewer.get(
        "/api/v1/models", headers={"Authorization": "Bearer sansrole_token"}
    )
    assert sans.status_code == 403
    assert sans.json() == {"detail": "Rôle insuffisant. Requis: admin, Actuel: aucun"}
    # I5 : token ABSENT → 401 socle (pas 403)
    anon = await pg_anon.get("/api/v1/models")
    assert anon.status_code == 401


# ── Models ────────────────────────────────────────────────────────────────


async def test_models_ok(pg_m2m, pg_app):
    response = await pg_m2m.get("/api/v1/models")
    assert response.status_code == 200
    data = response.json()
    assert data == {"active": "docia-llm", "installed": ["docia-llm:latest"], "ollama_ok": True}


async def test_models_ollama_ko(pg_m2m, pg_app):
    async def _ko():
        raise OllamaReseau("KO")

    pg_app.state.docia.ollama.list_models = _ko
    response = await pg_m2m.get("/api/v1/models")
    assert response.status_code == 200
    data = response.json()
    assert data["installed"] == []
    assert data["ollama_ok"] is False


# ── Reprocess ─────────────────────────────────────────────────────────────


async def test_reprocess_running_409_sans_ecriture(pg_m2m, pg_app, sf, tmp_path):
    a_id, j_id = await _seed_analysis(sf, status="running")
    async with sf() as session:
        session.add(Job(id=f"j-{uuid.uuid4().hex[:6]}", analysis_id=a_id, state="running"))
        await session.commit()
    response = await pg_m2m.post(f"/api/v1/analyses/{a_id}/reprocess")
    assert response.status_code == 409
    assert response.json() == {"error": "analyse_en_cours", "detail": "analyse_en_cours"}
    async with sf() as session:
        analysis = await session.get(Analysis, a_id)
        assert analysis.status == "running"   # aucune écriture


async def test_reprocess_202_reset(pg_m2m, sf):
    result = {"classification": [{"code": "c", "confidence": 0.5, "alternates": []}],
              "fields": {}, "warnings": []}
    a_id, j_id = await _seed_analysis(sf, status="done", result=result)
    response = await pg_m2m.post(f"/api/v1/analyses/{a_id}/reprocess")
    assert response.status_code == 202
    assert response.json() == {"id": a_id, "status": "pending"}
    async with sf() as session:
        analysis = await session.get(Analysis, a_id)
        assert analysis.status == "pending"
        assert analysis.result is None
        assert analysis.warnings == []
        assert analysis.error is None
        assert analysis.finished_at is None
        jobs = (await session.execute(
            __import__("sqlalchemy").select(Job).where(Job.analysis_id == a_id)
        )).scalars().all()
        assert len(jobs) == 1 and jobs[0].state == "pending"


async def test_reprocess_404(pg_m2m):
    response = await pg_m2m.post("/api/v1/analyses/inconnu/reprocess")
    assert response.status_code == 404
    assert response.json() == {"error": "Analyse introuvable", "detail": "Analyse introuvable"}


# ── Cancel ────────────────────────────────────────────────────────────────


async def test_cancel_pending_200_et_purge(pg_m2m, pg_app, sf, tmp_path):
    source = tmp_path / f"{uuid.uuid4().hex}.pdf"
    source.write_bytes(build_pdf_bytes())
    a_id, j_id = await _seed_analysis(sf)
    pg_app.state.docia.temp_paths[a_id] = str(source)
    response = await pg_m2m.post(f"/api/v1/analyses/{a_id}/cancel")
    assert response.status_code == 200
    assert response.json() == {"id": a_id, "status": "cancelled"}
    async with sf() as session:
        analysis = await session.get(Analysis, a_id)
        assert analysis.status == "cancelled"
        assert analysis.finished_at is not None
    assert a_id not in pg_app.state.docia.temp_paths
    assert not os.path.exists(source)


async def test_cancel_running_202(pg_m2m, pg_app, sf):
    a_id, _ = await _seed_analysis(sf, status="running")
    response = await pg_m2m.post(f"/api/v1/analyses/{a_id}/cancel")
    assert response.status_code == 202
    assert response.json() == {"id": a_id, "status": "running", "cancel_requested": True}
    # le token est posé (le worker divergera vers cancelled)
    assert a_id in pg_app.state.docia.cancel_tokens


async def test_cancel_terminal_409(pg_m2m, sf):
    a_id, _ = await _seed_analysis(sf, status="done")
    response = await pg_m2m.post(f"/api/v1/analyses/{a_id}/cancel")
    assert response.status_code == 409
    assert response.json() == {"error": "deja_terminee", "detail": "deja_terminee"}


async def test_cancel_404(pg_m2m):
    response = await pg_m2m.post("/api/v1/analyses/inconnu/cancel")
    assert response.status_code == 404
    assert response.json() == {"error": "Analyse introuvable", "detail": "Analyse introuvable"}


# ── Console : analyses ────────────────────────────────────────────────────


async def test_list_filtres_et_shapes(pg_admin, sf):
    now = datetime.now(timezone.utc).replace(tzinfo=None)
    fin = now + timedelta(seconds=12)
    a_done, _ = await _seed_analysis(sf, status="done", requested_by="sa_gedam",
                                     finished_at=fin, created_at=now)
    async with sf() as session:
        a = await session.get(Analysis, a_done)
        a.result = {"warnings": ["texte_insuffisant"], "classification": [], "fields": {}}
        a.error = None
        await session.commit()
    a_error, _ = await _seed_analysis(sf, status="error", requested_by="sa_autre")
    a_running, _ = await _seed_analysis(sf, status="running", requested_by="sa_gedam")

    response = await pg_admin.get("/api/v1/admin/analyses?limit=50&offset=0")
    assert response.status_code == 200
    data = response.json()
    assert data["total"] == 3
    assert data["limit"] == 50
    assert {i["status"] for i in data["items"]} == {"done", "error", "running"}
    done_item = next(i for i in data["items"] if i["id"] == a_done)
    assert done_item["warning"] == "texte_insuffisant"
    assert done_item["duration_secs"] == 12.0
    assert done_item["requested_by"] == "sa_gedam"

    # filtre par préfixe d'id
    response = await pg_admin.get(f"/api/v1/admin/analyses?q={a_done[:8]}")
    data = response.json()
    assert data["total"] == 1
    assert data["items"][0]["id"] == a_done

    # filtre requested_by + statut
    response = await pg_admin.get("/api/v1/admin/analyses?status=error&requested_by=sa_autre")
    data = response.json()
    assert data["total"] == 1
    assert data["items"][0]["id"] == a_error

    # clamp limit
    response = await pg_admin.get("/api/v1/admin/analyses?limit=500")
    assert response.json()["limit"] == 100


async def test_detail_200_et_404(pg_admin, sf):
    a_id, _ = await _seed_analysis(sf, status="done", requested_by="sa_x")
    response = await pg_admin.get(f"/api/v1/admin/analyses/{a_id}")
    assert response.status_code == 200
    data = response.json()
    assert set(data.keys()) == {
        "id", "status", "processor", "requested_by", "profile", "result",
        "warnings", "error", "created_at", "updated_at", "finished_at",
        "duration_secs",
    }
    missing = await pg_admin.get("/api/v1/admin/analyses/inconnu")
    assert missing.status_code == 404
    assert missing.json() == {"error": "Analyse introuvable", "detail": "Analyse introuvable"}


# ── Console : jobs / stats ────────────────────────────────────────────────


async def test_jobs_counts_cles_en_dur(pg_admin, sf):
    a_id, j_id = await _seed_analysis(sf)
    async with sf() as session:
        job = await session.get(Job, j_id)
        job.state = "cancelled"   # absente du GROUP BY attendu → counts 0
        await session.commit()
    response = await pg_admin.get("/api/v1/admin/jobs")
    assert response.status_code == 200
    data = response.json()
    assert data["limit"] == 100
    assert set(data["counts"].keys()) == {"pending", "running", "done", "error"}
    assert data["counts"]["pending"] == 0      # clés en dur (cancelled → 0)
    assert any(i["id"] == j_id and i["state"] == "cancelled" for i in data["items"])


async def test_stats_formules(pg_admin, sf):
    now = datetime.now(timezone.utc).replace(tzinfo=None)
    fin = now + timedelta(seconds=10)
    seeds = [
        ("done", now + timedelta(seconds=10)),
        ("skipped", None),
        ("error", None),
        ("cancelled", None),
    ]
    for status, fin_at in seeds:
        a_id, _ = await _seed_analysis(sf, status=status,
                                       finished_at=fin_at, created_at=now)
    response = await pg_admin.get("/api/v1/admin/stats")
    data = response.json()
    assert data["counts"]["done"] == 1
    assert data["counts"]["cancelled"] == 1
    assert data["last_24h"]["total"] == 4
    assert data["avg_duration_secs"] == 10.0
    # error_rate = error / (done+skipped+error+cancelled) = 1/4
    assert data["error_rate"] == 0.25
    assert "retention_days" in data


# ── Console : settings ────────────────────────────────────────────────────


async def test_settings_get_sources(pg_admin, pg_app, sf):
    await _seed_analysis(sf)
    response = await pg_admin.get("/api/v1/admin/settings")
    data = response.json()
    assert len(data["settings"]) == 18
    assert data["settings"]["docia_ocr_lang"]["source"] == "default"
    assert data["settings"]["docia_ocr_lang"]["value"] == "fra"
    assert data["defaults"]["docia_ocr_lang"] == "fra"


async def test_settings_put_atomic(pg_admin, pg_app, sf):
    """Une seule clé invalide → 422 + détail composite + AUCUNE écriture
    (Review Focus 3)."""
    body = {
        "docia_ocr_lang": "deu",       # valide
        "docia_ocr_dpi": 99999,        # hors plage
    }
    response = await pg_admin.put("/api/v1/admin/settings", json=body)
    import sys as _sys
    print("PUT resp:", response.status_code, response.text[:300], file=_sys.stderr)
    assert response.status_code == 422
    data = response.json()
    assert data["error"] == "réglages invalides"
    assert "docia_ocr_dpi : hors plage [72, 600]" in data["detail"]
    assert data["details"] == {"docia_ocr_dpi": "docia_ocr_dpi : hors plage [72, 600]"}
    # aucune écriture : la clé valide n'est PAS en DB
    async with sf() as session:
        from sqlalchemy import select

        rows = (await session.execute(
            select(AppSetting).where(AppSetting.key == "docia_ocr_lang")
        )).scalars().all()
        assert rows == []


async def test_settings_put_ok_et_snapshot(pg_admin, pg_app, sf):
    body = {"docia_ocr_lang": "deu", "docia_model": "autre-modele"}
    response = await pg_admin.put("/api/v1/admin/settings", json=body)
    assert response.status_code == 200
    assert response.json() == {"updated": ["docia_model", "docia_ocr_lang"]}
    rs = pg_app.state.docia.snapshot()
    assert rs.ocr_lang == "deu"
    assert rs.model == "autre-modele"
    # source db au GET
    response = await pg_admin.get("/api/v1/admin/settings")
    assert response.json()["settings"]["docia_ocr_lang"]["source"] == "db"
    assert "updated_by" in response.json()["settings"]["docia_ocr_lang"]


async def test_settings_put_body_non_objet(pg_admin):
    response = await pg_admin.put(
        "/api/v1/admin/settings",
        content='["une liste"]',
        headers={"content-type": "application/json"},
    )
    assert response.status_code == 422
    assert response.json() == {"error": "objet {clé: valeur} attendu",
                               "detail": "objet {clé: valeur} attendu"}


async def test_settings_delete(pg_admin, pg_app):
    # clé inconnue → 422
    response = await pg_admin.delete("/api/v1/admin/settings/docia_inconnue")
    assert response.status_code == 422
    assert response.json() == {"error": "clé non pilotable : docia_inconnue",
                               "detail": "clé non pilotable : docia_inconnue"}
    # put puis delete → reset
    await pg_admin.put("/api/v1/admin/settings", json={"docia_ocr_lang": "deu"})
    response = await pg_admin.delete("/api/v1/admin/settings/docia_ocr_lang")
    assert response.status_code == 200
    assert response.json() == {"reset": ["docia_ocr_lang"]}
    rs = pg_app.state.docia.snapshot()
    assert rs.ocr_lang == "fra"   # défaut restauré


# ── Console : engine ──────────────────────────────────────────────────────


async def test_engine_probes(pg_m2m, pg_admin, pg_app):
    async def _models_ok():
        return ["docia-llm:latest"]

    # tout OK
    pg_app.state.docia.ollama.list_models = _models_ok
    response = await pg_admin.get("/api/v1/admin/engine")
    data = response.json()
    assert data["installed"] == ["docia-llm:latest"]
    assert data["ollama_ok"] is True
    assert data["worker_enabled"] is True
    # tags KO → tout vide, ollama_ok false
    async def _tags_ko():
        raise OllamaReseau("KO")

    pg_app.state.docia.ollama.list_models = _tags_ko
    data = (await pg_admin.get("/api/v1/admin/engine")).json()
    assert data["installed"] == [] and data["loaded"] == [] and data["ollama_ok"] is False
    # tags OK mais /api/ps KO → loaded [] et ollama_ok TRUE
    async def _models_ok_2():
        return ["docia-llm:latest"]

    async def _ps_ko():
        raise OllamaReseau("ps KO")

    pg_app.state.docia.ollama.list_models = _models_ok_2
    pg_app.state.docia.ollama.list_loaded = _ps_ko
    data = (await pg_admin.get("/api/v1/admin/engine")).json()
    assert data["ollama_ok"] is True
    assert data["loaded"] == []
    assert data["ollama_breaker_open"] is False
    assert data["ollama_breaker_reason"] is None


# besoin système pour test_cancel purge
import os  # noqa: E402


async def test_settings_source_env_vs_defaut_code(pg_admin, pg_app, monkeypatch):
    """I3 (review) : `source: env` quand une variable DOCIA_* écrase le
    défaut CODE ; `defaults` retourne les défauts CODE (pas les valeurs env)."""
    monkeypatch.setenv("DOCIA_MODEL", "modele-env")
    from config import Config
    from settings import apply_db_overrides

    cfg = Config.from_env()
    pg_app.state.docia.config = cfg
    rs, _ = apply_db_overrides(cfg, [])
    pg_app.state.docia.store_settings(rs)
    response = await pg_admin.get("/api/v1/admin/settings")
    data = response.json()
    assert data["settings"]["docia_model"]["source"] == "env"
    assert data["defaults"]["docia_model"] == "docia-llm"   # défaut CODE


async def test_composite_token_invalide_401(pg_app, mock_hub_auth):
    """I5 (review) : token PRÉSENT mais invalide → 401 socle (pas 403)."""
    from fastapi import HTTPException

    def decode_pourri(token):
        raise HTTPException(status_code=401, detail="Token invalide ou expiré")

    mock_hub_auth.decode_token.side_effect = decode_pourri
    async with AsyncClient(
        transport=ASGITransport(app=pg_app), base_url="http://test"
    ) as ac:
        response = await ac.get(
            "/api/v1/models", headers={"Authorization": "Bearer pourri"}
        )
    assert response.status_code == 401
