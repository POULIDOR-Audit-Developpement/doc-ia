# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""Tests worker — parité worker.rs (claim FOR UPDATE SKIP LOCKED, retries
backoff attempts×10 s, budget wall-clock, annulation en vol + tardive,
breaker Ollama, sweep rétention, reset orphans). PostgreSQL réel jetable."""
import asyncio
import dataclasses
import uuid
from datetime import datetime, timedelta, timezone

import pytest
from sqlalchemy import select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

import worker
from config import Config
from models import Analysis, Job
from ollama import OllamaDelai, OllamaReponse, OllamaReseau, OllamaStatut
from state import AppState, CancellationToken
from tests.pdf_fixture import build_pdf

PROFIL = {
    "categories": [{"code": "contrat", "label": "Contrats", "description": None}],
    "fields": [{"name": "titre", "type": "text", "description": None}],
    "locale": None,
}

LLM_OK = {
    "classification": [{"code": "contrat", "confidence": 0.9, "alternates": []}],
    "fields": {"titre": {"value": "Le contrat", "confidence": 0.8}},
    "warnings": [],
}


class FakeOllama:
    def __init__(self):
        self.chat_v_result = lambda: LLM_OK
        self.loaded_result = lambda: []
        self.models_result = lambda: ["docia-llm:latest"]

    async def chat_json_v(self, system, user, images, opts):
        result = self.chat_v_result()
        if isinstance(result, Exception):
            raise result
        return result

    async def chat_json(self, system, user, opts=None):
        result = self.chat_v_result()
        if isinstance(result, Exception):
            raise result
        return result

    async def list_loaded(self):
        result = self.loaded_result()
        if isinstance(result, Exception):
            raise result
        return result

    async def list_models(self):
        result = self.models_result()
        if isinstance(result, Exception):
            raise result
        return result


@pytest.fixture
def sf(pg_engine):
    return async_sessionmaker(pg_engine, class_=AsyncSession, expire_on_commit=False)


@pytest.fixture
async def state():
    cfg = Config.from_env()
    st = await AppState.from_config(cfg)
    st.ollama = FakeOllama()
    return st


async def _seed(pg_session, state, tmp_path, analysis_id=None, job_state="pending",
                analysis_status="pending", with_source=True):
    """Sème analyse + job + fichier source ; retourne (analysis_id, job_id)."""
    analysis_id = analysis_id or f"a-{uuid.uuid4().hex[:8]}"
    job_id = f"j-{uuid.uuid4().hex[:8]}"
    pg_session.add(Analysis(id=analysis_id, profile=PROFIL, status=analysis_status))
    pg_session.add(Job(id=job_id, analysis_id=analysis_id, state=job_state))
    await pg_session.commit()
    if with_source:
        source = tmp_path / f"{analysis_id}.pdf"
        source.write_bytes(build_pdf(["Bonjour DOCIA " * 30]))
        state.temp_paths[analysis_id] = str(source)
    return analysis_id, job_id


def _rs_1s_budget(state):
    return dataclasses.replace(state.settings, analysis_budget_secs=1)


async def test_claim_skip_locked(pg_session, sf, state, tmp_path):
    """Deux claims concurrents → jobs DISTINCTS (FOR UPDATE SKIP LOCKED)."""
    id1, j1 = await _seed(pg_session, state, tmp_path)
    id2, j2 = await _seed(pg_session, state, tmp_path)

    async def claim():
        async with sf() as session:
            return await worker.claim_job(session)

    r1, r2 = await asyncio.gather(claim(), claim())
    assert r1 is not None and r2 is not None
    assert r1.id != r2.id
    ids = {r1.id, r2.id}
    assert ids == {j1, j2}
    async with sf() as session:
        analyses = (await session.execute(select(Analysis))).scalars().all()
        assert {a.status for a in analyses} == {"running"}


async def test_retry_backoff_attempts_x10(pg_session, sf, state, tmp_path):
    """Incident retryable (Reponse→Other) → re-queue pending, attempts=1,
    next_attempt ≈ +10 s, analyse laissée running, source intacte."""
    a_id, j_id = await _seed(pg_session, state, tmp_path)
    state.ollama.chat_v_result = lambda: OllamaReponse("contenu non-JSON")

    assert await worker.run_once(state, sf) is True

    async with sf() as session:
        job = (await session.execute(select(Job).where(Job.id == j_id))).scalar_one()
        analysis = (await session.execute(select(Analysis).where(Analysis.id == a_id))).scalar_one()
    assert job.state == "pending"
    assert job.attempts == 1
    na = job.next_attempt_at
    if na.tzinfo is None:
        na = na.replace(tzinfo=timezone.utc)
    now = datetime.now(timezone.utc)
    assert na > now - timedelta(seconds=1)
    delta = (na - now).total_seconds()
    assert 8 <= delta <= 15  # backoff attempts × 10 s
    assert analysis.status == "running"          # laissée running (parité)
    assert a_id in state.temp_paths              # source intacte (retry re-copie)


async def test_trois_echecs_puis_error(pg_session, sf, state, tmp_path):
    """attempts >= 3 → job error + analyse error + purge source."""
    a_id, j_id = await _seed(pg_session, state, tmp_path)
    state.ollama.chat_v_result = lambda: OllamaReponse("x")
    async with sf() as session:
        job = (await session.execute(select(Job).where(Job.id == j_id))).scalar_one()
        job.attempts = 2                            # déjà 2 échecs
        await session.commit()

    await worker.run_once(state, sf)

    async with sf() as session:
        job = (await session.execute(select(Job).where(Job.id == j_id))).scalar_one()
        analysis = (await session.execute(select(Analysis).where(Analysis.id == a_id))).scalar_one()
    assert job.state == "error"
    assert analysis.status == "error"
    assert a_id not in state.temp_paths             # purge


async def test_fatal_sans_retry(pg_session, sf, state, tmp_path):
    """Ollama 5xx → Fatal → error immédiat (1 seule tentative)."""
    a_id, j_id = await _seed(pg_session, state, tmp_path)
    state.ollama.chat_v_result = lambda: OllamaStatut(500, "boom")
    await worker.run_once(state, sf)
    async with sf() as session:
        job = (await session.execute(select(Job).where(Job.id == j_id))).scalar_one()
        analysis = (await session.execute(select(Analysis).where(Analysis.id == a_id))).scalar_one()
    assert job.state == "error"
    assert analysis.status == "error"
    assert "ollama_5xx : HTTP 500 — boom" in (analysis.error or "")


async def test_success_persist_done(pg_session, sf, state, tmp_path):
    a_id, j_id = await _seed(pg_session, state, tmp_path)
    await worker.run_once(state, sf)
    async with sf() as session:
        analysis = (await session.execute(select(Analysis).where(Analysis.id == a_id))).scalar_one()
        job = (await session.execute(select(Job).where(Job.id == j_id))).scalar_one()
    assert analysis.status == "done"
    # parité persist_success : result["text"] tronqué à docia_text_max_bytes
    assert analysis.result["text"]
    assert analysis.result["classification"][0]["code"] == "contrat"
    assert analysis.finished_at is not None
    assert job.state == "done"
    assert a_id not in state.temp_paths             # purge terminal


async def test_budget_depasse_message_exact(pg_session, sf, state, tmp_path):
    """Budget wall-clock dépassé → Fatal budget_depasse (le LLM en vol est coupé)."""
    a_id, j_id = await _seed(pg_session, state, tmp_path)
    state.settings = _rs_1s_budget(state)

    async def chat_lent(*a, **k):
        await asyncio.sleep(5)
        return LLM_OK

    state.ollama.chat_json_v = chat_lent
    await worker.run_once(state, sf)
    async with sf() as session:
        analysis = (await session.execute(select(Analysis).where(Analysis.id == a_id))).scalar_one()
    assert analysis.status == "error"
    assert analysis.error.startswith("budget_depasse : budget d'analyse dépassé")
    assert "docia_analysis_budget_secs" in analysis.error


async def test_cancel_running_annule_et_purge(pg_session, sf, state, tmp_path):
    """Annulation d'une analyse running (token) → l'appel LLM en vol est
    coupé, le worker persiste cancelled + purge."""
    a_id, j_id = await _seed(pg_session, state, tmp_path)
    token = CancellationToken()
    state.cancel_tokens[a_id] = token

    async def chat_lent(*a, **k):
        await asyncio.sleep(30)
        return LLM_OK

    state.ollama.chat_json_v = chat_lent

    async def run():
        await worker.run_once(state, sf)

    task = asyncio.create_task(run())
    await asyncio.sleep(0.5)            # le claim + l'appel LLM sont en vol
    token.cancel()                       # parité cancel route (running)
    await asyncio.wait_for(task, timeout=3)

    async with sf() as session:
        analysis = (await session.execute(select(Analysis).where(Analysis.id == a_id))).scalar_one()
        job = (await session.execute(select(Job).where(Job.id == j_id))).scalar_one()
    assert analysis.status == "cancelled"
    assert job.state == "cancelled"
    assert a_id not in state.temp_paths


async def test_annulation_tardive_jamais_done_apres_202(pg_session, sf, state, tmp_path):
    """Token annulé pendant l'appel (mais l'appel aboutit) → la finalisation
    diverge vers cancelled : JAMAIS done après un 202 cancel."""
    a_id, j_id = await _seed(pg_session, state, tmp_path)
    token = CancellationToken()
    state.cancel_tokens[a_id] = token

    def chat_puis_annule():
        token.cancel()                   # annulation EN VOL
        return LLM_OK                    # … mais la réponse arrive quand même

    state.ollama.chat_v_result = chat_puis_annule
    await worker.run_once(state, sf)
    async with sf() as session:
        analysis = (await session.execute(select(Analysis).where(Analysis.id == a_id))).scalar_one()
    assert analysis.status == "cancelled"   # PAS done


async def test_fichier_source_introuvable(pg_session, sf, state, tmp_path):
    """temp_paths sans entrée → abandon sans retry : job error + analyse
    error « fichier_source_introuvable »."""
    a_id, j_id = await _seed(pg_session, state, tmp_path, with_source=False)
    await worker.run_once(state, sf)
    async with sf() as session:
        job = (await session.execute(select(Job).where(Job.id == j_id))).scalar_one()
        analysis = (await session.execute(select(Analysis).where(Analysis.id == a_id))).scalar_one()
    assert job.state == "error"
    assert analysis.status == "error"
    assert "fichier_source_introuvable" in (analysis.error or "")


async def test_sweep_retention(pg_session, sf, state, tmp_path):
    """Analyses terminales au-delà de la rétention purgées (jobs d'abord),
    récentes conservées ; rollback si échec partiel."""
    now = datetime.now(timezone.utc).replace(tzinfo=None)
    vieux, _ = await _seed(pg_session, state, tmp_path, with_source=False)
    recent, _ = await _seed(pg_session, state, tmp_path, with_source=False)
    async with sf() as session:
        for aid, age in ((vieux, 100), (recent, 1)):
            a = (await session.execute(select(Analysis).where(Analysis.id == aid))).scalar_one()
            a.status = "done"
            a.finished_at = now - timedelta(days=age)
        await session.commit()

    purged = await worker.sweep_retention(sf, days=90)
    assert purged == 1
    async with sf() as session:
        restants = (await session.execute(select(Analysis))).scalars().all()
    assert [a.id for a in restants] == [recent]


async def test_reset_orphans(pg_session, sf, state, tmp_path):
    a_id, j_id = await _seed(pg_session, state, tmp_path, job_state="running")
    await worker.reset_orphans(sf)
    async with sf() as session:
        job = (await session.execute(select(Job).where(Job.id == j_id))).scalar_one()
    assert job.state == "pending"


async def test_breaker_reouverture_et_fermeture(pg_session, sf, state, tmp_path):
    """Breaker ouvert + sonde KO → pas de claim (attempts intactes) ;
    sonde OK + modèle présent (tag-tolérant) → refermé."""
    import os

    a_id, j_id = await _seed(pg_session, state, tmp_path)
    state.breaker.open = True
    state.breaker.reason = "panne"
    state.ollama.models_result = lambda: OllamaReseau("KO")

    await worker.run_once(state, sf)
    assert state.breaker.open is True
    async with sf() as session:
        job = (await session.execute(select(Job).where(Job.id == j_id))).scalar_one()
    assert job.state == "pending"
    assert job.attempts == 0

    state.ollama.models_result = lambda: ["docia-llm:latest"]
    state.breaker.last_probe_monotonic = 0.0   # bypass throttle (test direct)
    await worker.sonde_ollama(state)
    assert state.breaker.open is False


async def test_pause_worker_setting(pg_session, sf, state, tmp_path):
    """docia_worker_enabled=False → run_once sans claim (jobs restent pending)."""
    a_id, j_id = await _seed(pg_session, state, tmp_path)
    state.settings = dataclasses.replace(state.settings, worker_enabled=False)
    assert await worker.run_once(state, sf) is False
    async with sf() as session:
        job = (await session.execute(select(Job).where(Job.id == j_id))).scalar_one()
    assert job.state == "pending"


async def test_annulation_tardive_sur_error(pg_session, sf, state, tmp_path):
    """Finalisation error avec token annulé entre-temps → cancelled."""
    a_id, j_id = await _seed(pg_session, state, tmp_path)
    token = CancellationToken()
    state.cancel_tokens[a_id] = token
    state.ollama.chat_v_result = lambda: OllamaStatut(500, "boom")

    def chat_puis_annule():
        token.cancel()
        return OllamaStatut(500, "boom")

    state.ollama.chat_v_result = chat_puis_annule
    await worker.run_once(state, sf)
    async with sf() as session:
        analysis = (await session.execute(select(Analysis).where(Analysis.id == a_id))).scalar_one()
    assert analysis.status == "cancelled"


# ── Fix pass revue finale (C1, C2, I2, I7, I1-worker) ─────────────────────


async def test_cancel_token_cree_apres_claim_converge_cancelled(
    pg_session, sf, state, tmp_path
):
    """C1 (review) : la route cancel CRÉE le token s'il est absent — la
    finalisation doit re-lire le registre FRAÎCHEMENT (annulation_tardive
    Rust worker.rs l.487-495) : jamais done/error après un 202."""
    a_id, j_id = await _seed(pg_session, state, tmp_path)

    def chat_puis_cancel():
        # Simule la route cancel : crée le token PENDANT l'appel LLM.
        token = CancellationToken()
        state.cancel_tokens[a_id] = token
        token.cancel()
        return LLM_OK

    state.ollama.chat_v_result = chat_puis_cancel
    await worker.run_once(state, sf)
    async with sf() as session:
        analysis = (await session.execute(select(Analysis).where(Analysis.id == a_id))).scalar_one()
    assert analysis.status == "cancelled"   # PAS done


async def test_fatal_ouvre_breaker_panne(pg_session, sf, state, tmp_path):
    """C2 (review) : un Fatal « ollama_5xx » ouvre le breaker (raison panne)."""
    a_id, j_id = await _seed(pg_session, state, tmp_path)
    state.ollama.chat_v_result = lambda: OllamaStatut(500, "boom")
    await worker.run_once(state, sf)
    assert state.breaker.open is True
    assert state.breaker.reason == "panne"


async def test_budget_n_ouvre_pas_breaker(pg_session, sf, state, tmp_path):
    """budget_depasse → breaker NON ouvert (parité raison_breaker Rust)."""
    a_id, j_id = await _seed(pg_session, state, tmp_path)
    state.settings = _rs_1s_budget(state)

    async def chat_lent(*a, **k):
        await asyncio.sleep(3)
        return LLM_OK

    state.ollama.chat_json_v = chat_lent
    await worker.run_once(state, sf)
    assert state.breaker.open is False


async def test_budget_timeout_apres_cancel_converge_cancelled(
    pg_session, sf, state, tmp_path
):
    """I2 (review) : budget dépassé APRÈS une annulation → cancelled (jamais
    error — pas de double finalisation)."""
    a_id, j_id = await _seed(pg_session, state, tmp_path)
    state.settings = _rs_1s_budget(state)
    token = CancellationToken()
    state.cancel_tokens[a_id] = token

    async def chat_lent_puis_annule(*a, **k):
        await asyncio.sleep(0.3)
        token.cancel()
        await asyncio.sleep(5)
        return LLM_OK

    state.ollama.chat_json_v = chat_lent_puis_annule
    await worker.run_once(state, sf)
    async with sf() as session:
        analysis = (await session.execute(select(Analysis).where(Analysis.id == a_id))).scalar_one()
    assert analysis.status == "cancelled"   # PAS error


async def test_profil_malforme_ne_bloque_pas_le_job(pg_session, sf, state, tmp_path):
    """I1 (review) : profil non conforme en base (vieux dépôt) → l'incident
    est traité en Other (retry/backoff) — job JAMAIS bloqué running."""
    a_id, j_id = await _seed(pg_session, state, tmp_path)
    async with sf() as session:
        analysis = await session.get(Analysis, a_id)
        analysis.profile = {"fields": [{"name": "x"}]}   # champ sans type
        await session.commit()
    await worker.run_once(state, sf)
    async with sf() as session:
        job = (await session.execute(select(Job).where(Job.id == j_id))).scalar_one()
    assert job.state == "pending"
    assert job.attempts == 1


async def test_persist_echec_requeue(pg_session, sf, state, tmp_path, monkeypatch):
    """I7a (review) : échec d'ÉCRITURE de la persistance → re-queue (jamais
    job running pour toujours)."""
    a_id, j_id = await _seed(pg_session, state, tmp_path)

    async def persist_ko(*a, **k):
        raise RuntimeError("DB un instant injoignable")

    monkeypatch.setattr(worker, "persist_success", persist_ko)
    await worker.run_once(state, sf)
    async with sf() as session:
        job = (await session.execute(select(Job).where(Job.id == j_id))).scalar_one()
    assert job.state == "pending"
    assert job.attempts == 1


async def test_worker_loop_survit_reset_orphans_ko(pg_session, sf, state, monkeypatch):
    """I7b (review) : reset_orphans KO au boot → la boucle SURVIT."""
    async def reset_ko(session_factory):
        raise RuntimeError("PG injoignable au boot")

    monkeypatch.setattr(worker, "reset_orphans", reset_ko)

    async def fake_loop_inner(state, session_factory):
        return "tick"

    monkeypatch.setattr(worker, "run_once", fake_loop_inner)
    task = asyncio.create_task(worker.worker_loop(state, sf))
    await asyncio.sleep(0.3)
    assert not task.done()                    # la boucle a survécu
    task.cancel()
    with pytest.raises(asyncio.CancelledError):
        await task
