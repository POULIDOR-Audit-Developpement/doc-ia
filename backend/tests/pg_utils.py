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

from typing import Any

import asyncpg

TEST_DB_NAME = "docia_test"


def pg_connection_params(real_env: dict[str, str | None]) -> dict[str, Any]:
    """Params de connexion au PG réel (capturés avant l'herméticité conftest).

    Défauts = valeurs standard du compose doc-ia (POSTGRES_* du .env).
    """
    return {
        "host": real_env.get("POSTGRES_HOST") or "postgres",
        "port": int(real_env.get("POSTGRES_PORT") or "5432"),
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
    """DSN asyncpg vers la database jetable ``docia_test``."""
    return (
        f"postgresql+asyncpg://{params['user']}:{params['password']}"
        f"@{params['host']}:{params['port']}/{TEST_DB_NAME}"
    )


async def create_test_db(params: dict[str, Any]) -> str:
    """Recrée ``docia_test`` from scratch, retourne le DSN asyncpg."""
    conn = await asyncpg.connect(**params, database="postgres")
    try:
        await conn.execute(f"DROP DATABASE IF EXISTS {TEST_DB_NAME} WITH (FORCE)")
        await conn.execute(f"CREATE DATABASE {TEST_DB_NAME}")
    finally:
        await conn.close()
    return test_dsn(params)


async def drop_test_db(params: dict[str, Any]) -> None:
    conn = await asyncpg.connect(**params, database="postgres")
    try:
        await conn.execute(f"DROP DATABASE IF EXISTS {TEST_DB_NAME} WITH (FORCE)")
    finally:
        await conn.close()
