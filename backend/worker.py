# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""Worker d'analyses — parité worker.rs (Rust 0.8.1).

- File PostgreSQL : ``FOR UPDATE SKIP LOCKED`` (claim idempotent multi-instances),
  retries ×3 avec backoff ``attempts × 10 s``, budget wall-clock par analyse ;
- annulation : token ( coupe l'appel LLM en vol via appel_annulable) +
  annulation TARDIVE — toute finalisation done/skipped/error diverge vers
  ``cancelled`` si le token a été signalé entre-temps (jamais done après un 202) ;
- breaker Ollama (panne / modele_absent), sonde ``/api/tags`` throttlée 10 s ;
- sweep rétention (24 h) + reset des orphelins ``running`` au boot ;
- chaque tick est isolé (un crash d'une analyse n'abat pas la boucle).
"""
import asyncio
import logging
import os
import time
from dataclasses import dataclass

from sqlalchemy import select, text
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

import settings as settings_mod
from models import Analysis, Job
from ollama import OllamaError, nom_present
from processor import (
    ProcessorCancelled,
    ProcessorFatal,
    ProcessorOther,
    ProcessorSkipped,
)
from state import AppState

logger = logging.getLogger("docia.worker")

MAX_ATTEMPTS = 3
POLL_INTERVAL = 2          # s
SWEEP_INTERVAL = 24 * 3600  # s
BACKOFF_SECS = 10           # × attempts
THROTTLE_SONDE = 10         # s

_CLAIM_SQL = text(
    "UPDATE jobs SET state='running', updated_at=NOW() "
    "WHERE id = ("
    "  SELECT id FROM jobs WHERE state='pending' AND next_attempt_at <= NOW()"
    "  ORDER BY next_attempt_at, id LIMIT 1 FOR UPDATE SKIP LOCKED"
    ") RETURNING id, analysis_id, attempts"
)


@dataclass
class ClaimedJob:
    id: str
    analysis_id: str
    attempts: int


def _annule_tardivement(state: AppState, analysis_id: str) -> bool:
    """Relecture FRAÎCHE du registre de tokens (parité annulation_tardive
    worker.rs l.487-495) : la route cancel peut avoir créé/signalé le token
    APRÈS le claim — toute finalisation diverge alors vers cancelled."""
    token = state.cancel_tokens.get(analysis_id)
    return token is not None and token.is_cancelled()


def raison_breaker(state: AppState, fatal_message: str) -> None:
    """Mapping Fatal → raison d'ouverture du breaker (parité worker.rs
    l.693-706) : budget_depasse n'ouvre RIEN ; 4xx → modele_absent ;
    injoignable/5xx/timeout-sans-modele → panne ; inconnu → rien."""
    if fatal_message.startswith("budget_depasse"):
        return
    if fatal_message.startswith("ollama_4xx"):
        state.breaker.open = True
        state.breaker.reason = "modele_absent"
        logger.error("🧯 Breaker ouvert (modele_absent) : %s", fatal_message)
        return
    if fatal_message.startswith(
        ("ollama_injoignable", "ollama_5xx", "timeout_llm_sans_modele")
    ):
        state.breaker.open = True
        state.breaker.reason = "panne"
        logger.error("🧯 Breaker ouvert (panne) : %s", fatal_message)


async def claim_job(session: AsyncSession) -> ClaimedJob | None:
    """Claim atomique (SKIP LOCKED) + passage de l'analyse en ``running``."""
    result = await session.execute(_CLAIM_SQL)
    row = result.first()
    if row is None:
        await session.rollback()
        return None
    job_id, analysis_id, attempts = row
    await session.execute(
        text("UPDATE analyses SET status='running', updated_at=NOW() WHERE id = :id"),
        {"id": analysis_id},
    )
    await session.commit()
    return ClaimedJob(id=job_id, analysis_id=analysis_id, attempts=attempts)


async def reset_orphans(session_factory) -> None:
    """Au boot : jobs ``running`` (crash serveur) → ``pending``."""
    async with session_factory() as session:
        await session.execute(
            text("UPDATE jobs SET state='pending', updated_at=NOW() WHERE state='running'")
        )
        await session.commit()


async def sweep_retention(session_factory, days: int) -> int:
    """Purge (1 transaction, rollback si échec partiel) : jobs puis analyses
    terminales au-delà de ``days`` jours. Retourne le nb d'analyses purgées."""
    async with session_factory() as session:
        await session.execute(
            text(
                "DELETE FROM jobs WHERE analysis_id IN ("
                "  SELECT id FROM analyses WHERE status IN ('done','error','skipped','cancelled') "
                "  AND finished_at IS NOT NULL AND finished_at < NOW() - make_interval(days => CAST(:days AS int))"
                ")"
            ),
            {"days": days},
        )
        result = await session.execute(
            text(
                "DELETE FROM analyses WHERE status IN ('done','error','skipped','cancelled') "
                "AND finished_at IS NOT NULL AND finished_at < NOW() - make_interval(days => CAST(:days AS int))"
            ),
            {"days": days},
        )
        purged = result.rowcount or 0
        await session.commit()
    return purged


async def sonde_ollama(state: AppState) -> None:
    """Sonde du breaker : GET /api/tags (5 s), throttlée à 10 s. Modèle
    actif présent (tag-tolérant) → refermé ; sinon re-ouvert avec raison."""
    rs = state.snapshot()
    now = time.monotonic()
    if now - state.breaker.last_probe_monotonic < THROTTLE_SONDE:
        return
    state.breaker.last_probe_monotonic = now
    try:
        models = await state.ollama.list_models()
    except OllamaError as err:
        state.breaker.open = True
        state.breaker.reason = "panne"
        logger.error("🧯 Sonde Ollama KO — breaker maintenu/ouvert (panne) : %s", err)
        return
    if nom_present(models, rs.model):
        state.breaker.open = False
        state.breaker.reason = None
        logger.info("✅ Sonde Ollama OK + modèle '%s' présent — breaker refermé", rs.model)
    else:
        state.breaker.open = True
        state.breaker.reason = "modele_absent"
        logger.error("🧯 Modèle actif '%s' absent d'Ollama — breaker ouvert (modele_absent)", rs.model)


def _purge_source(state: AppState, analysis_id: str) -> None:
    """retirer_chemin_source : retrait de la carte + unlink best-effort."""
    path = state.temp_paths.pop(analysis_id, None)
    if path is not None:
        try:
            os.unlink(path)
        except FileNotFoundError:
            pass
        except OSError as err:
            logger.warning("⚠️ Purge du fichier source impossible (%s) : %s", path, err)
    state.cancel_tokens.pop(analysis_id, None)


async def _abandon(state: AppState, job: ClaimedJob, raison: str, session_factory) -> None:
    """Source introuvable → abandon sans retry : job error + analyse error."""
    async with session_factory() as session:
        await session.execute(
            text("UPDATE jobs SET state='error', updated_at=NOW() WHERE id = :id"),
            {"id": job.id},
        )
        await session.execute(
            text(
                "UPDATE analyses SET status='error', error=:raison, finished_at=NOW(), "
                "updated_at=NOW() WHERE id = :id"
            ),
            {"raison": raison, "id": job.analysis_id},
        )
        await session.commit()
    _purge_source(state, job.analysis_id)
    logger.error("❌ Analyse %s : %s (abandon sans retry)", job.analysis_id, raison)


async def persist_success(state: AppState, job: ClaimedJob, result: dict, texte: str,
                          session_factory) -> None:
    from extraction import truncate_text

    result = dict(result)
    result["text"] = truncate_text(texte, state.snapshot().text_max_bytes)
    async with session_factory() as session:
        await session.execute(
            text(
                "UPDATE analyses SET status='done', result = CAST(:result AS jsonb), "
                "finished_at=NOW(), updated_at=NOW() WHERE id = :id"
            ),
            {"result": __import__("json").dumps(result), "id": job.analysis_id},
        )
        await session.execute(
            text("UPDATE jobs SET state='done', updated_at=NOW() WHERE id = :id"),
            {"id": job.id},
        )
        await session.commit()
    _purge_source(state, job.analysis_id)
    logger.info("✅ Analyse %s terminée (done)", job.analysis_id)


async def persist_skipped(state: AppState, job: ClaimedJob, raison: str, session_factory) -> None:
    result = {"classification": [], "fields": {}, "warnings": [raison]}
    async with session_factory() as session:
        await session.execute(
            text(
                "UPDATE analyses SET status='skipped', result = CAST(:result AS jsonb), "
                "finished_at=NOW(), updated_at=NOW() WHERE id = :id"
            ),
            {"result": __import__("json").dumps(result), "id": job.analysis_id},
        )
        await session.execute(
            text("UPDATE jobs SET state='done', updated_at=NOW() WHERE id = :id"),
            {"id": job.id},
        )
        await session.commit()
    _purge_source(state, job.analysis_id)
    logger.info("⏭️ Analyse %s skipped (%s)", job.analysis_id, raison)


async def persist_cancelled(state: AppState, job: ClaimedJob, session_factory) -> None:
    async with session_factory() as session:
        await session.execute(
            text(
                "UPDATE analyses SET status='cancelled', finished_at=NOW(), updated_at=NOW() "
                "WHERE id = :id"
            ),
            {"id": job.analysis_id},
        )
        await session.execute(
            text("UPDATE jobs SET state='cancelled', updated_at=NOW() WHERE id = :id"),
            {"id": job.id},
        )
        await session.commit()
    _purge_source(state, job.analysis_id)
    logger.info("🛑 Analyse %s annulée", job.analysis_id)


async def fail_job_fatal(state: AppState, job: ClaimedJob, raison: str, session_factory) -> None:
    async with session_factory() as session:
        await session.execute(
            text(
                "UPDATE jobs SET state='error', attempts = attempts + 1, updated_at=NOW() "
                "WHERE id = :id"
            ),
            {"id": job.id},
        )
        await session.execute(
            text(
                "UPDATE analyses SET status='error', error=:raison, finished_at=NOW(), "
                "updated_at=NOW() WHERE id = :id"
            ),
            {"raison": raison, "id": job.analysis_id},
        )
        await session.commit()
    _purge_source(state, job.analysis_id)
    logger.error("❌ Analyse %s : %s (fatal, sans retry)", job.analysis_id, raison)


async def fail_job(state: AppState, job: ClaimedJob, raison: str, session_factory) -> None:
    """Échec retryable : re-queue avec backoff attempts × 10 s — l'analyse
    reste ``running`` et la source est intacte (le retry re-copie)."""
    new_attempts = job.attempts + 1
    async with session_factory() as session:
        if new_attempts >= MAX_ATTEMPTS:
            await session.execute(
                text(
                    "UPDATE jobs SET state='error', attempts=:a, updated_at=NOW() WHERE id = :id"
                ),
                {"a": new_attempts, "id": job.id},
            )
            await session.execute(
                text(
                    "UPDATE analyses SET status='error', error=:raison, finished_at=NOW(), "
                    "updated_at=NOW() WHERE id = :id"
                ),
                {"raison": raison, "id": job.analysis_id},
            )
            await session.commit()
            _purge_source(state, job.analysis_id)
            logger.error("❌ Analyse %s : %s (après %d tentatives)", job.analysis_id, raison, new_attempts)
            return
        from datetime import datetime, timedelta, timezone

        next_attempt = datetime.now(timezone.utc) + timedelta(
            seconds=new_attempts * BACKOFF_SECS
        )
        await session.execute(
            text(
                "UPDATE jobs SET state='pending', attempts=:a, next_attempt_at=:na, "
                "updated_at=NOW() WHERE id = :id"
            ),
            {"a": new_attempts, "na": next_attempt, "id": job.id},
        )
        await session.commit()
    logger.warning("⏳ Analyse %s : %s — retry #%d dans %d s",
                   job.analysis_id, raison, new_attempts, new_attempts * BACKOFF_SECS)


async def _finalise_terminal(state: AppState, job: ClaimedJob, token,
                             session_factory, *, done: bool, result: dict | None,
                             texte: str, raison: str | None, purge: bool) -> None:
    """Finalisation avec annulation TARDIVE : token signalé entre-temps →
    divergence vers cancelled (jamais done/skipped/error après un 202)."""
    if token is not None and token.is_cancelled():
        return await persist_cancelled(state, job, session_factory)
    if done:
        return await persist_success(state, job, result, texte, session_factory)
    # error (fatal ou épuisé) : raison portée par l'appelant via UPDATE dédié
    if purge:
        _purge_source(state, job.analysis_id)


async def run_once(state: AppState, session_factory) -> bool:
    """UN tick : pause/breaker/claim/traitement. True si un job a été pris."""
    rs = state.snapshot()

    # Pause à chaud : jobs restent pending, POST M2M accepté.
    if not rs.worker_enabled:
        return False

    # Breaker ouvert → sonde (throttlée) ; toujours ouvert → pas de claim.
    if state.breaker.open:
        await sonde_ollama(state)
        if state.breaker.open:
            return False

    async with session_factory() as session:
        job = await claim_job(session)
    if job is None:
        return False

    await process_job(state, job, session_factory)
    return True


async def process_job(state: AppState, job: ClaimedJob, session_factory) -> None:
    try:
        await _process_job_interne(state, job, session_factory)
    except Exception as err:
        # I7a (review) : échec d'ÉCRITURE de la persistance → re-queue
        # (parité worker.rs l.524-527) — jamais job running pour toujours.
        if isinstance(err, asyncio.CancelledError):
            raise
        logger.error("❌ Persistance échouée pour %s — re-queue : %s",
                     job.analysis_id, err)
        await fail_job(state, job, f"échec de persistance : {err}", session_factory)


async def _process_job_interne(state: AppState, job: ClaimedJob, session_factory) -> None:
    analysis_id = job.analysis_id
    token = state.cancel_tokens.get(analysis_id)
    rs = state.snapshot()

    source_path = state.temp_paths.get(analysis_id)
    if source_path is None:
        await _abandon(state, job, "fichier_source_introuvable", session_factory)
        return

    # Profil : l'analyse doit toujours exister (FK) ; disparue → job done.
    async with session_factory() as session:
        analysis = await session.get(Analysis, analysis_id)
        if analysis is None:
            await session.execute(
                text("UPDATE jobs SET state='done', updated_at=NOW() WHERE id = :id"),
                {"id": job.id},
            )
            await session.commit()
            return
        profile = analysis.profile

    state.running_tasks[analysis_id] = asyncio.current_task()
    try:
        async with state.semaphore:
            try:
                from processor import process as processor_process

                task = asyncio.ensure_future(
                    processor_process(state, analysis_id, profile, source_path, token)
                )
                result, texte = await asyncio.wait_for(
                    task, timeout=rs.analysis_budget_secs
                )
            except asyncio.TimeoutError:
                # wait_for a DÉJÀ cancellé la tâche : l'appel LLM en vol est coupé.
                raison = (
                    f"budget_depasse : budget d'analyse dépassé ({rs.analysis_budget_secs} s "
                    "— réglage docia_analysis_budget_secs)"
                )
                # I2 (review) : annulation tardive AVANT l'erreur — jamais
                # error après un 202 (parité fail_job_fatal Rust l.637-640).
                if _annule_tardivement(state, analysis_id):
                    return await persist_cancelled(state, job, session_factory)
                await fail_job_fatal(state, job, raison, session_factory)
                return
            except ProcessorCancelled:
                return await persist_cancelled(state, job, session_factory)
            except ProcessorSkipped as skipped:
                if _annule_tardivement(state, analysis_id):
                    return await persist_cancelled(state, job, session_factory)
                return await persist_skipped(state, job, skipped.reason, session_factory)
            except ProcessorFatal as fatal:
                if _annule_tardivement(state, analysis_id):
                    return await persist_cancelled(state, job, session_factory)
                # C2 (review) : le Fatal OUVRE le breaker (raison_breaker,
                # parité worker.rs l.693-706) — sinon jamais ouvert (I7 Rust :
                # panne → claims bloqués, jobs préservés).
                raison_breaker(state, fatal.args[0])
                return await fail_job_fatal(state, job, fatal.args[0], session_factory)
            except ProcessorOther as other:
                if _annule_tardivement(state, analysis_id):
                    return await persist_cancelled(state, job, session_factory)
                return await fail_job(state, job, other.args[0], session_factory)
            except Exception as err:
                # I1 (review) : incident non-Processor (ex. profil malformé en
                # base) = panic du processeur → Other → retry, JAMAIS de job
                # bloqué running pour toujours (parité catch_unwind Rust).
                if isinstance(err, asyncio.CancelledError):
                    raise
                if _annule_tardivement(state, analysis_id):
                    return await persist_cancelled(state, job, session_factory)
                return await fail_job(
                    state, job, f"panic du processeur : {err}", session_factory
                )
    finally:
        state.running_tasks.pop(analysis_id, None)

    if _annule_tardivement(state, analysis_id):
        return await persist_cancelled(state, job, session_factory)
    return await persist_success(state, job, result, texte, session_factory)


async def worker_loop(state: AppState, session_factory) -> None:
    """Boucle principale : reset orphelins → sweep immédiat → ticks isolés
    (2 s) + sweep rétention toutes les 24 h + réconciliation settings."""
    try:
        await reset_orphans(session_factory)
        await sweep_retention(session_factory, state.snapshot().result_retention_days)
    except Exception as err:  # boot dégradé : la boucle SURVIT (I7b review)
        logger.warning("⚠️ Boot worker dégradé (reset/sweep KO) : %s", err)
    next_sweep = time.monotonic() + SWEEP_INTERVAL
    logger.info("🚀 Worker doc-ia démarré (poll=%ds, sweep=%ds)", POLL_INTERVAL, SWEEP_INTERVAL)
    while True:
        try:
            await settings_mod.reconcile_if_degraded(state, session_factory)
            await run_once(state, session_factory)
        except Exception as err:  # isolation par tick (parité catch_unwind)
            logger.error("❌ Tick worker en échec : %s", err)
        await asyncio.sleep(POLL_INTERVAL)
        if time.monotonic() >= next_sweep:
            try:
                purged = await sweep_retention(
                    session_factory, state.snapshot().result_retention_days
                )
                if purged:
                    logger.info("🧹 Sweep rétention : %d analyse(s) purgée(s)", purged)
            except Exception as err:
                logger.warning("⚠️ Sweep rétention échoué : %s", err)
            next_sweep = time.monotonic() + SWEEP_INTERVAL
