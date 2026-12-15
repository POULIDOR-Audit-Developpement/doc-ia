# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""Routes analyses — POST (multipart streamé) + GET résultat.

Contrat M2M partagé (m2m_share.yaml) : auth service-account socle, 202 async
(le résultat arrive via GET), 413 early-abort, 422/404/403/500 messages
byte-exact (annexe A1 du plan).
"""
import json
import os
import uuid

from fastapi import APIRouter, Depends, Request
from fastapi.responses import JSONResponse
from sqlalchemy.ext.asyncio import AsyncSession

from hub_socle.auth import TokenPayload
from hub_socle.database import get_db

from models import Analysis, Job
from hub_socle.auth import require_service_account
from hub_socle.database import get_db

from models import Analysis, Job
from upload import MissingFieldError, MultipartInvalide, UploadTooLarge, streamer_fichier
from validation import validate_profile, valider_structure_profil

router = APIRouter()


def _erreur(status_code: int, message: str) -> JSONResponse:
    """Shape d'erreur métier pur ``{error}`` (parité helper analyses.rs)."""
    return JSONResponse(status_code=status_code, content={"error": message})


def _purger(path: str) -> None:
    """Purge explicite du temporaire sur une sortie en erreur."""
    try:
        os.unlink(path)
    except OSError:
        pass


@router.post("/api/v1/analyses")
async def create_analysis(
    request: Request,
    user: TokenPayload = Depends(require_service_account()),
    db: AsyncSession = Depends(get_db),
):
    state = request.app.state.docia
    limite = state.snapshot().max_file_bytes

    try:
        source_path, profile_raw = await streamer_fichier(request, limite)
    except UploadTooLarge as too_large:
        return _erreur(413, too_large.args[0])
    except MissingFieldError as missing:
        return _erreur(422, f"Champ '{missing.field}' requis")
    except MultipartInvalide:
        return _erreur(422, "Requête multipart invalide")

    try:
        profile = json.loads(profile_raw)
    except ValueError as err:
        _purger(source_path)
        return _erreur(422, f"Profil invalide : {err}")
    erreur_structure = valider_structure_profil(profile)
    if erreur_structure is not None:
        _purger(source_path)
        return _erreur(422, f"Profil invalide : {erreur_structure}")
    erreur_profil = validate_profile(profile)
    if erreur_profil is not None:
        _purger(source_path)
        return _erreur(422, erreur_profil)  # parité Rust : message SANS préfixe

    analysis_id = str(uuid.uuid4())
    try:
        # analyses + jobs dans LA MÊME transaction (parité Rust).
        db.add(
            Analysis(
                id=analysis_id,
                processor=state.config.processor,
                profile=profile,
                requested_by=user.sub,
            )
        )
        db.add(Job(id=str(uuid.uuid4()), analysis_id=analysis_id))
        await db.commit()
    except Exception as err:
        _purger(source_path)
        return _erreur(500, f"Opération impossible : {err}")

    # Chemin publié dans temp_paths APRÈS commit (parité ruling : la purge
    # est le fait explicite du worker/route, jamais du Drop).
    async with state.temp_paths_lock:
        state.temp_paths[analysis_id] = source_path

    return JSONResponse(status_code=202, content={"id": analysis_id, "status": "pending"})


@router.get("/api/v1/analyses/{analysis_id}")
async def get_analysis(
    analysis_id: str,
    user: TokenPayload = Depends(require_service_account()),
    db: AsyncSession = Depends(get_db),
):
    analysis = await db.get(Analysis, analysis_id)
    if analysis is None:
        return _erreur(404, "Analyse introuvable")
    return JSONResponse(
        status_code=200,
        content={
            "id": analysis.id,
            "status": analysis.status,
            "processor": analysis.processor,
            "result": analysis.result,
            "error": analysis.error,
            "created_at": analysis.created_at.isoformat() if analysis.created_at else None,
            "finished_at": analysis.finished_at.isoformat() if analysis.finished_at else None,
        },
    )
