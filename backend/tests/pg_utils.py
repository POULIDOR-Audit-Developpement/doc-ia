# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""PostgreSQL jetable pour les tests d'intégration doc-ia.

Miroir du harness Rust ``backend/tests/common/`` : une database ``docia_test``
est créée puis détruite autour de chaque test qui la demande. Les fichiers
SQL du runner ne sont PAS rejoués ici — ``Base.metadata.create_all`` (modèles
app, qui portent les mêmes contraintes CHECK que la migration 020) suffit ;
les migrations sont vérifiées au boot réel (Task 13 / verify-feature).

Joignable dans ``make test-docker`` (POSTGRES_* du conteneur) et en local si
compose est up ; sinon les tests PG se skippen (fixtures conftest).
"""
from __future__ import annotations

import os
from typing import Any

import asyncpg


def test_db_name() -> str:
    """Une database PAR worker xdist (sinon CREATE DATABASE concurrent →
    violation d'unicité pg_database). Hors xdist : ``docia_test``."""
    worker = os.environ.get("PYTEST_XDIST_WORKER")
    return f"docia_test_{worker}" if worker else "docia_test"


def pg_connection_params(real_env: dict[str, str | None]) -> dict[str, Any]:
    """Params de connexion au PG réel.

    Sous xdist, les workers forkés héritent de l'os.environ POLLUÉ par le
    bloc d'herméticité du conftest (127.0.0.1:1) — la capture faite avant ne
    survit pas au fork. Détection : valeurs hermétiques connues → retomber
    sur les valeurs standard du compose doc-ia (service ``postgres``).
    """
    host = real_env.get("POSTGRES_HOST")
    port = real_env.get("POSTGRES_PORT")
    if not host or host == "127.0.0.1":
        host = "postgres"
    if not port or port == "1":
        port = "5432"
    return {
        "host": host,
        "port": int(port),
        "user": real_env.get("POSTGRES_USER") or "app_user",
        "password": real_env.get("POSTGRES_PASSWORD") or "app_password_secure_123",
        "database": real_env.get("POSTGRES_DB") or "app_db",
    }


def admin_dsn(params: dict[str, Any]) -> str:
    """DSN vers la base d'administration (pour CREATE/DROP DATABASE)."""
    return (
        f"postgresql://{params['user']}:{params['password']}"
        f"@{params['host']}:{params['port']}/postgres"
    )


def test_dsn(params: dict[str, Any]) -> str:
    """DSN asyncpg vers la database jetable du worker."""
    name = test_db_name()
    return (
        f"postgresql+asyncpg://{params['user']}:{params['password']}"
        f"@{params['host']}:{params['port']}/{name}"
    )


async def create_test_db(params: dict[str, Any]) -> str:
    """Recrée la database jetable du worker, retourne le DSN asyncpg."""
    name = test_db_name()
    conn = await asyncpg.connect(**{**params, "database": "postgres"})
    try:
        await conn.execute(f"DROP DATABASE IF EXISTS {name} WITH (FORCE)")
        await conn.execute(f"CREATE DATABASE {name}")
    finally:
        await conn.close()
    return test_dsn(params)


async def drop_test_db(params: dict[str, Any]) -> None:
    name = test_db_name()
    conn = await asyncpg.connect(**{**params, "database": "postgres"})
    try:
        await conn.execute(f"DROP DATABASE IF EXISTS {name} WITH (FORCE)")
    finally:
        await conn.close()
