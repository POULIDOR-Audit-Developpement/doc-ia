# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""doc-ia — service d'intelligence documentaire du parc POULIDOR (portage
FastAPI du backend Rust 0.8.1, spec 2026-12-15-portage-fastapi-design).

App fine : crée ses routes dans backend/routes/ et les passe à
``create_app(routers=[...])`` — tout le transverse (auth, config, database,
hub_client, backup, outbox, routes core/preferences/m2m) vient du socle
``poulidor/socle-api``.

Assembly doc-ia :
- CRUD démo ``items`` du socle NON servi (parité app Rust) ;
- modèles doc-ia enregistrés sur ``Base.metadata`` ;
- ``lifespan_docia`` (lancé APRÈS les migrations socle) : état partagé
  AppState + client Ollama + réglages DB + worker (interrupteur maître
  ``DOCIA_WORKER_ENABLED``).
"""
import asyncio
import logging
import os
from contextlib import asynccontextmanager

from hub_socle import create_app
from hub_socle.database import async_session_maker
from hub_socle.routes import items as demo_items

# CRUD démo du socle NON servi (parité app Rust : seules analyses+admin).
demo_items.router.routes.clear()

import models  # noqa: E402,F401 — enregistre les tables sur Base.metadata
from config import Config  # noqa: E402
from ollama import OllamaClient  # noqa: E402
from routes.admin import router as admin_router  # noqa: E402
from routes.analyses import router as analyses_router  # noqa: E402
from state import AppState  # noqa: E402

logger = logging.getLogger("docia.main")


@asynccontextmanager
async def lifespan_docia(app):
    """État doc-ia après le boot socle (migrations appliquées) : AppState +
    réglages DB + worker. Échec de lecture des réglages → mode dégradé
    (réconcilié au tick / GET settings)."""
    from sqlalchemy import select

    from models import AppSetting
    from settings import apply_db_overrides

    cfg = Config.from_env()
    state = await AppState.from_config(cfg)
    state.ollama = OllamaClient(cfg.ollama_url, cfg.model, cfg.llm_timeout_secs)
    try:
        async with async_session_maker() as session:
            rows = (await session.execute(select(AppSetting))).scalars().all()
        rs, _ = apply_db_overrides(cfg, [(r.key, r.value) for r in rows])
        state.store_settings(rs)
        await state.semaphore.set_target(rs.max_concurrent_analyses)
    except Exception as err:
        logger.warning("⚠️ Réglages DB illisibles au boot — mode dégradé : %s", err)
        state.degraded = True
    app.state.docia = state

    # Interrupteur MAÎTRE au boot (parité worker.rs l.157) : "0" → pas de spawn.
    worker_task = None
    if os.getenv("DOCIA_WORKER_ENABLED", "1") != "0":
        from worker import worker_loop

        worker_task = asyncio.create_task(worker_loop(state, async_session_maker))

    yield

    if worker_task is not None:
        worker_task.cancel()
        await asyncio.gather(worker_task, return_exceptions=True)


app = create_app(
    routers=[analyses_router, admin_router],
    models=[models.Analysis, models.Job, models.AppSetting],
    lifespan_extra=lifespan_docia,
)
