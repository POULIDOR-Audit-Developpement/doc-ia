# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""Routes M2M étendues (models/reprocess/cancel — gate composite) + console
admin (analyses/jobs/stats/settings/engine — rôle admin STRICT).

Shapes et messages byte-exact (annexe A1 du plan, miroir routes/admin.rs) :
- composite : service-account OU rôle app ≥ admin, refus 403
  ``Rôle insuffisant. Requis: admin, Actuel: <rôle>`` (routes/deps) ;
- console : admin STRICT (require_role("admin") socle) ;
- erreurs 500 console : ``{error, detail}`` valeurs identiques.
"""
import dataclasses
import json
import uuid
from typing import Any
from datetime import datetime, timezone

from fastapi import APIRouter, Depends, Request
from fastapi.responses import JSONResponse
from sqlalchemy import text
from sqlalchemy.ext.asyncio import AsyncSession

from hub_socle.auth import TokenPayload, require_role
from hub_socle.database import get_db

from models import Analysis, AppSetting, Job
from ollama import OllamaError
from routes.deps import autorise_console
from settings import CATALOG, apply_db_overrides, build_defaults, validate_value

import logging

logger = logging.getLogger("docia.admin")

router = APIRouter()


def _erreur_c(status_code: int, message: str, detail: str | None = None) -> JSONResponse:
    """Shape console ``{error, detail}`` (miroir helper admin.rs)."""
    content: dict = {"error": message}
    if detail is not None:
        content["detail"] = detail
    return JSONResponse(status_code=status_code, content=content)


def _admin_dep(user: TokenPayload = Depends(require_role("admin"))) -> TokenPayload:
    return user


# ── M2M étendu (gate composite) ──────────────────────────────────────────


@router.get("/api/v1/models")
async def get_models(
    request: Request,
    user: TokenPayload = Depends(autorise_console),
):
    state = request.app.state.docia
    rs = state.snapshot()
    try:
        installed = await state.ollama.list_models()
        return JSONResponse(
            status_code=200,
            content={"active": rs.model, "installed": installed, "ollama_ok": True},
        )
    except OllamaError:
        return JSONResponse(
            status_code=200,
            content={"active": rs.model, "installed": [], "ollama_ok": False},
        )


@router.post("/api/v1/analyses/{analysis_id}/reprocess")
async def reprocess_analysis(
    analysis_id: str,
    request: Request,
    user: TokenPayload = Depends(autorise_console),
    db: AsyncSession = Depends(get_db),
):
    state = request.app.state.docia
    # (1) job running → 409 SANS aucune écriture
    running = await db.execute(
        text(
            "SELECT COUNT(*) FROM jobs WHERE analysis_id = :id AND state = 'running'"
        ),
        {"id": analysis_id},
    )
    if (running.scalar() or 0) > 0:
        return _erreur_c(409, "analyse_en_cours", "analyse_en_cours")
    # (2) analyse inconnue → 404
    analysis = await db.get(Analysis, analysis_id)
    if analysis is None:
        return _erreur_c(404, "Analyse introuvable", "Analyse introuvable")
    # (3) reset + nouveau job (même transaction)
    new_job_id = str(uuid.uuid4())
    await db.execute(
        text("DELETE FROM jobs WHERE analysis_id = :id AND state = 'pending'"),
        {"id": analysis_id},
    )
    analysis.status = "pending"
    analysis.result = None
    analysis.warnings = []
    analysis.error = None
    analysis.finished_at = None
    analysis.updated_at = datetime.now(timezone.utc)
    db.add(Job(id=new_job_id, analysis_id=analysis_id))
    await db.commit()
    return JSONResponse(
        status_code=202, content={"id": analysis_id, "status": "pending"}
    )


@router.post("/api/v1/analyses/{analysis_id}/cancel")
async def cancel_analysis(
    analysis_id: str,
    request: Request,
    user: TokenPayload = Depends(autorise_console),
    db: AsyncSession = Depends(get_db),
):
    state = request.app.state.docia
    # 1. 404 avant toute écriture
    analysis = await db.get(Analysis, analysis_id)
    if analysis is None:
        return _erreur_c(404, "Analyse introuvable", "Analyse introuvable")
    # 2. terminale → 409
    if analysis.status in ("done", "error", "skipped", "cancelled"):
        return _erreur_c(409, "deja_terminee", "deja_terminee")
    # 3. pending → cancelled immédiat + purge
    if analysis.status == "pending":
        result = await db.execute(
            text("DELETE FROM jobs WHERE analysis_id = :id AND state = 'pending'"),
            {"id": analysis_id},
        )
        if (result.rowcount or 0) == 0:
            # course claim → bascule sur le chemin running
            token = state.cancel_tokens.get(analysis_id) or _cree_token(state, analysis_id)
            token.cancel()
            return JSONResponse(
                status_code=202,
                content={"id": analysis_id, "status": "running", "cancel_requested": True},
            )
        analysis.status = "cancelled"
        analysis.finished_at = datetime.now(timezone.utc)
        analysis.updated_at = analysis.finished_at
        await db.commit()
        state.cancel_tokens.pop(analysis_id, None)
        source = state.temp_paths.pop(analysis_id, None)
        from routes.analyses import _purger

        if source is not None:
            _purger(source)
        return JSONResponse(
            status_code=200, content={"id": analysis_id, "status": "cancelled"}
        )
    # 4. running → token + 202 (l'appel LLM en vol est coupé par appel_annulable)
    token = state.cancel_tokens.get(analysis_id)
    if token is None:
        token = _cree_token(state, analysis_id)
    token.cancel()
    return JSONResponse(
        status_code=202,
        content={"id": analysis_id, "status": "running", "cancel_requested": True},
    )


def _cree_token(state, analysis_id: str):
    from state import CancellationToken

    token = CancellationToken()
    state.cancel_tokens[analysis_id] = token
    return token


# ── Console admin (admin STRICT) ─────────────────────────────────────────


@router.get("/api/v1/admin/analyses")
async def admin_list_analyses(
    status_filter: str | None = None,
    q: str | None = None,
    requested_by: str | None = None,
    limit: int = 50,
    offset: int = 0,
    user: TokenPayload = Depends(_admin_dep),
    db: AsyncSession = Depends(get_db),
):
    limit = max(1, min(100, limit))
    offset = max(0, offset)
    result = await db.execute(
        text(
            "SELECT id, status, processor, requested_by, created_at, updated_at, "
            "finished_at, EXTRACT(EPOCH FROM (finished_at - created_at))::float8 "
            "AS duration_secs, error, result->'warnings'->>0 AS warning, "
            "COUNT(*) OVER() AS total FROM analyses "
            "WHERE (CAST(:status AS text) IS NULL OR status = :status) "
            "AND (CAST(:q AS text) IS NULL OR id LIKE CAST(:q AS text) || '%') "
            "AND (CAST(:req AS text) IS NULL OR requested_by = :req) "
            "ORDER BY created_at DESC LIMIT CAST(:limit AS int) OFFSET CAST(:offset AS int)"
        ),
        {
            "status": status_filter,
            "q": q,
            "req": requested_by,
            "limit": limit,
            "offset": offset,
        },
    )
    rows = result.mappings().all()
    total = int(rows[0]["total"]) if rows else 0
    items = []
    for row in rows:
        items.append(
            {
                "id": row["id"],
                "status": row["status"],
                "processor": row["processor"],
                "requested_by": row["requested_by"],
                "created_at": row["created_at"].isoformat() if row["created_at"] else None,
                "updated_at": row["updated_at"].isoformat() if row["updated_at"] else None,
                "finished_at": row["finished_at"].isoformat() if row["finished_at"] else None,
                "duration_secs": row["duration_secs"],
                "error": row["error"],
                "warning": row["warning"],
            }
        )
    return JSONResponse(
        status_code=200,
        content={"items": items, "total": total, "limit": limit, "offset": offset},
    )


@router.get("/api/v1/admin/analyses/{analysis_id}")
async def admin_get_analysis(
    analysis_id: str,
    user: TokenPayload = Depends(_admin_dep),
    db: AsyncSession = Depends(get_db),
):
    analysis = await db.get(Analysis, analysis_id)
    if analysis is None:
        return _erreur_c(404, "Analyse introuvable", "Analyse introuvable")
    duration = None
    if analysis.finished_at is not None and analysis.created_at is not None:
        duration = (analysis.finished_at - analysis.created_at).total_seconds()
    return JSONResponse(
        status_code=200,
        content={
            "id": analysis.id,
            "status": analysis.status,
            "processor": analysis.processor,
            "requested_by": analysis.requested_by,
            "profile": analysis.profile,
            "result": analysis.result,
            "warnings": analysis.warnings,
            "error": analysis.error,
            "created_at": analysis.created_at.isoformat() if analysis.created_at else None,
            "updated_at": analysis.updated_at.isoformat() if analysis.updated_at else None,
            "finished_at": analysis.finished_at.isoformat() if analysis.finished_at else None,
            "duration_secs": duration,
        },
    )


@router.get("/api/v1/admin/jobs")
async def admin_list_jobs(
    user: TokenPayload = Depends(_admin_dep),
    db: AsyncSession = Depends(get_db),
):
    rows = (
        await db.execute(
            text(
                "SELECT id, analysis_id, state, attempts, next_attempt_at, updated_at "
                "FROM jobs ORDER BY updated_at DESC LIMIT 100"
            )
        )
    ).mappings().all()
    counts_rows = (
        await db.execute(text("SELECT state, COUNT(*) FROM jobs GROUP BY state"))
    ).all()
    counts = {k: 0 for k in ("pending", "running", "done", "error")}
    for state_name, count in counts_rows:
        if state_name in counts:
            counts[state_name] = int(count)
    items = []
    for row in rows:
        items.append(
            {
                "id": row["id"],
                "analysis_id": row["analysis_id"],
                "state": row["state"],
                "attempts": row["attempts"],
                "next_attempt_at": row["next_attempt_at"].isoformat()
                if row["next_attempt_at"]
                else None,
                "updated_at": row["updated_at"].isoformat() if row["updated_at"] else None,
            }
        )
    return JSONResponse(
        status_code=200, content={"items": items, "counts": counts, "limit": 100}
    )


@router.get("/api/v1/admin/stats")
async def admin_stats(
    request: Request,
    user: TokenPayload = Depends(_admin_dep),
    db: AsyncSession = Depends(get_db),
):
    state = request.app.state.docia
    row = (
        await db.execute(
            text(
                "SELECT "
                "COUNT(*) FILTER (WHERE status='pending') AS pending, "
                "COUNT(*) FILTER (WHERE status='running') AS running, "
                "COUNT(*) FILTER (WHERE status='done') AS done, "
                "COUNT(*) FILTER (WHERE status='skipped') AS skipped, "
                "COUNT(*) FILTER (WHERE status='error') AS error, "
                "COUNT(*) FILTER (WHERE status='cancelled') AS cancelled, "
                "COUNT(*) FILTER (WHERE created_at > NOW() - INTERVAL '24 hours') AS l24_total, "
                "COUNT(*) FILTER (WHERE created_at > NOW() - INTERVAL '24 hours' AND status='done') AS l24_done, "
                "COUNT(*) FILTER (WHERE created_at > NOW() - INTERVAL '24 hours' AND status='error') AS l24_error, "
                "AVG(EXTRACT(EPOCH FROM (finished_at - created_at))) "
                "  FILTER (WHERE status='done' AND finished_at IS NOT NULL) AS avg_duration "
                "FROM analyses"
            )
        )
    ).mappings().one()
    queue = (
        await db.execute(
            text(
                "SELECT COUNT(*) FROM jobs WHERE state IN ('pending','running')"
            )
        )
    ).scalar()
    done = int(row["done"] or 0)
    skipped = int(row["skipped"] or 0)
    error = int(row["error"] or 0)
    cancelled = int(row["cancelled"] or 0)
    denominateur = done + skipped + error + cancelled
    error_rate = (error / denominateur) if denominateur > 0 else 0.0
    avg = float(row["avg_duration"]) if row["avg_duration"] is not None else 0.0
    return JSONResponse(
        status_code=200,
        content={
            "counts": {
                "pending": int(row["pending"] or 0),
                "running": int(row["running"] or 0),
                "done": done,
                "skipped": skipped,
                "error": error,
                "cancelled": cancelled,
            },
            "last_24h": {
                "total": int(row["l24_total"] or 0),
                "done": int(row["l24_done"] or 0),
                "error": int(row["l24_error"] or 0),
            },
            "avg_duration_secs": avg,
            "error_rate": error_rate,
            "queue_depth": int(queue or 0),
            "retention_days": state.snapshot().result_retention_days,
        },
    )


@router.get("/api/v1/admin/settings")
async def admin_get_settings(
    request: Request,
    user: TokenPayload = Depends(_admin_dep),
    db: AsyncSession = Depends(get_db),
):
    state = request.app.state.docia
    cfg = state.config
    rows = (
        await db.execute(text("SELECT key, value, updated_by, updated_at FROM app_settings"))
    ).mappings().all()
    rows_by_key = {r["key"]: r for r in rows}
    defaults = build_defaults()  # défauts CODE (env vide), parité settings.rs l.379
    rs = state.snapshot()
    settings_out = {}
    for key, spec in CATALOG.items():
        entry: dict = {"value": getattr(rs, key.removeprefix("docia_")), "label": spec["label"]}
        if key in rows_by_key:
            entry["source"] = "db"
            entry["updated_by"] = rows_by_key[key]["updated_by"]
            entry["updated_at"] = (
                rows_by_key[key]["updated_at"].isoformat()
                if rows_by_key[key]["updated_at"]
                else None
            )
        elif entry["value"] == defaults[key]:
            entry["source"] = "default"
        else:
            entry["source"] = "env"
        settings_out[key] = entry
    return JSONResponse(
        status_code=200,
        content={"settings": settings_out, "defaults": defaults},
    )


async def _upsert_setting(db: AsyncSession, key: str, value, updated_by: str) -> None:
    await db.execute(
        text(
            "INSERT INTO app_settings (key, value, updated_by, updated_at) "
            "VALUES (:key, CAST(:value AS jsonb), :by, NOW()) "
            "ON CONFLICT (key) DO UPDATE SET value = CAST(:value AS jsonb), "
            "updated_by = :by, updated_at = NOW()"
        ),
        {"key": key, "value": json.dumps(value), "by": updated_by},
    )


@router.put("/api/v1/admin/settings")
async def admin_put_settings(
    request: Request,
    user: TokenPayload = Depends(_admin_dep),
    db: AsyncSession = Depends(get_db),
):
    state = request.app.state.docia
    try:
        payload = await request.json()
    except ValueError:
        payload = None
    if not isinstance(payload, dict):
        return _erreur_c(422, "objet {clé: valeur} attendu", "objet {clé: valeur} attendu")
    # Validation EN BLOC : une seule clé invalide → 422, aucune écriture.
    details: dict[str, str] = {}
    for key, value in payload.items():
        raison = validate_value(key, value)
        if raison is not None:
            details[key] = raison
    if details:
        detail = "réglages invalides — " + " ; ".join(
            f"{k} : {v}" for k, v in details.items()
        )
        return JSONResponse(
            status_code=422,
            content={"error": "réglages invalides", "detail": detail, "details": details},
        )
    async with state.write_lock:
        for key, value in payload.items():
            await _upsert_setting(db, key, value, user.sub)
        await db.commit()
        rows = (
            await db.execute(text("SELECT key, value FROM app_settings"))
        ).all()
        rs, _ = apply_db_overrides(state.config, rows)
        state.store_settings(rs)
        await state.semaphore.set_target(rs.max_concurrent_analyses)
        state.degraded = False
    return JSONResponse(status_code=200, content={"updated": sorted(payload.keys())})


@router.delete("/api/v1/admin/settings/{key}")
async def admin_delete_setting(
    key: str,
    request: Request,
    user: TokenPayload = Depends(_admin_dep),
    db: AsyncSession = Depends(get_db),
):
    state = request.app.state.docia
    if key not in CATALOG:
        return _erreur_c(422, f"clé non pilotable : {key}", f"clé non pilotable : {key}")
    async with state.write_lock:
        await db.execute(text("DELETE FROM app_settings WHERE key = :key"), {"key": key})
        await db.commit()
        rows = (await db.execute(text("SELECT key, value FROM app_settings"))).all()
        rs, _ = apply_db_overrides(state.config, rows)
        state.store_settings(rs)
        await state.semaphore.set_target(rs.max_concurrent_analyses)
    return JSONResponse(status_code=200, content={"reset": [key]})


@router.get("/api/v1/admin/engine")
async def admin_engine(
    request: Request,
    user: TokenPayload = Depends(_admin_dep),
):
    state = request.app.state.docia
    rs = state.snapshot()
    installed: list[str] = []
    loaded: list[dict] = []
    ollama_ok = True
    try:
        installed = await state.ollama.list_models()
    except OllamaError:
        ollama_ok = False
    if ollama_ok:
        try:
            loaded = await state.ollama.list_loaded()
        except OllamaError:
            loaded = []  # /api/ps KO seule → ollama_ok reste true
    return JSONResponse(
        status_code=200,
        content={
            "active": rs.model,
            "installed": installed,
            "loaded": loaded,
            "ollama_ok": ollama_ok,
            "worker_enabled": rs.worker_enabled,
            "ollama_breaker_open": state.breaker.open,
            "ollama_breaker_reason": state.breaker.reason,
        },
    )
