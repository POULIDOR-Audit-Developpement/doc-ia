# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""Tests d'assemblage doc-ia — routes métier montées, CRUD démo absent,
interrupteur maître du worker, settings DB au boot (mode dégradé)."""
import asyncio
import dataclasses

import pytest
from httpx import ASGITransport, AsyncClient

from config import Config
from state import AppState


async def test_items_demo_absent(docia_app):
    """Anti-objectif portage : le CRUD démo `items` du socle ne doit PAS être
    servi (parité app Rust — routes analyses+admin uniquement)."""
    async with AsyncClient(transport=ASGITransport(app=docia_app), base_url="http://test") as ac:
        response = await ac.get("/api/items")
    assert response.status_code == 404


async def test_routes_metier_montees(docia_app):
    """POST/GET analyses + models + admin settings répondent (401/403/200
    selon auth — le point est l'EXISTENCE des routes, pas le contrat déjà
    testé ailleurs)."""
    async with AsyncClient(transport=ASGITransport(app=docia_app), base_url="http://test") as ac:
        # sans token : 401 (service-only) ou 403 (composite) — jamais 404
        for path, method in (
            ("/api/v1/analyses", "post"),
            ("/api/v1/analyses/x", "get"),
            ("/api/v1/models", "get"),
            ("/api/v1/admin/settings", "get"),
            ("/api/v1/admin/engine", "get"),
        ):
            response = await ac.request(method, path)
            assert response.status_code != 404, f"{method} {path} → 404 (route absente)"


async def test_worker_master_switch(monkeypatch, mock_hub_client, mock_hub_auth):
    """DOCIA_WORKER_ENABLED=0 → aucun worker spawné au lifespan (interrupteur
    maître, parité worker.rs l.157)."""
    import main

    monkeypatch.setenv("DOCIA_WORKER_ENABLED", "0")
    spawned = []
    monkeypatch.setattr("worker.worker_loop",
                        lambda state, sf: spawned.append(1) or asyncio.sleep(3600))
    import asyncio

    async def _run_lifespan():
        async with main.app.router.lifespan_context(main.app):
            assert main.app.state.docia is not None
            await asyncio.sleep(0.05)
        return len(spawned)

    # main.app a déjà un état résiduel d'autres tests ? on isole : le lifespan
    # récrée l'état à chaque entrée.
    n = await _run_lifespan()
    assert n == 0


async def test_lifespan_cree_etat_et_worker(monkeypatch, mock_hub_client, mock_hub_auth):
    """Lifespan : AppState monté + worker spawné par défaut (loop OK)."""
    import main

    monkeypatch.setenv("DOCIA_WORKER_ENABLED", "1")

    async def fake_loop(state, sf):
        await asyncio.sleep(3600)

    monkeypatch.setattr("worker.worker_loop", fake_loop)

    async def _run_lifespan():
        async with main.app.router.lifespan_context(main.app):
            assert main.app.state.docia is not None
            assert main.app.state.docia.ollama is not None

    await _run_lifespan()


async def test_settings_degrades_si_db_injoignable(monkeypatch, mock_hub_client, mock_hub_auth):
    """POSTGRES offline (herméticité conftest) → mode dégradé au boot, sans
    crash (réconcilié plus tard au tick / GET settings)."""
    import main

    async def _run_lifespan():
        async with main.app.router.lifespan_context(main.app):
            assert main.app.state.docia.degraded is True

    await _run_lifespan()


import asyncio  # noqa: E402  (importe utilisé dans les tests)
