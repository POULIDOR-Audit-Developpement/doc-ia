# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""Tests des modèles doc-ia — schéma final (parité migrations Rust 100+110+120).

La base « base vide » du portage fusionne l'évolution incrémentale Rust en un
schéma final unique : les contraintes CHECK incluent d'emblée 'cancelled'.
Exécutés sur PostgreSQL réel jetable (fixture pg_engine) — les contraintes
CHECK et le JSON ne sont prouvés que sur le vrai moteur.
"""
import pytest
from sqlalchemy import select
from sqlalchemy.exc import IntegrityError
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

ANALYSE_SCHEMA = {
    "categories": [{"code": "contrat", "label": "Contrats", "description": None}],
    "fields": [],
    "locale": None,
}

RESULT_JSON = {
    "classification": [{"code": "contrat", "confidence": 0.9, "alternates": []}],
    "fields": {"titre": {"value": "Contrat de travail", "confidence": 0.8}},
    "warnings": [],
}


async def test_models_create_all_and_constraints(pg_engine):
    from models import Analysis, Job

    maker = async_sessionmaker(pg_engine, class_=AsyncSession, expire_on_commit=False)

    async with maker() as s:
        s.add(Analysis(id="a1", profile=ANALYSE_SCHEMA))
        s.add(Job(id="j1", analysis_id="a1"))
        await s.commit()

    async with maker() as s:
        a = (await s.execute(select(Analysis).where(Analysis.id == "a1"))).scalar_one()
        assert a.status == "pending"          # défaut NOT NULL DEFAULT 'pending'
        assert a.warnings == []               # défaut NOT NULL DEFAULT '[]'
        j = (await s.execute(select(Job).where(Job.id == "j1"))).scalar_one()
        assert j.state == "pending"
        assert j.attempts == 0

    async with maker() as s:
        # 'cancelled' fait partie du schéma final (parité migration 120 Rust)
        s.add(Analysis(id="a3", status="cancelled", profile=ANALYSE_SCHEMA))
        s.add(Job(id="j3", analysis_id="a3", state="cancelled"))
        await s.commit()

    async with maker() as s:
        # CHECK : statut hors énumération refusé
        s.add(Analysis(id="a2", status="bogus", profile=ANALYSE_SCHEMA))
        with pytest.raises(IntegrityError):
            await s.commit()

    async with maker() as s:
        # CHECK : état de job hors énumération refusé
        s.add(Job(id="j2", analysis_id="a1", state="bogus"))
        with pytest.raises(IntegrityError):
            await s.commit()


async def test_json_roundtrip(pg_engine):
    from models import Analysis

    maker = async_sessionmaker(pg_engine, class_=AsyncSession, expire_on_commit=False)

    async with maker() as s:
        s.add(
            Analysis(
                id="r1",
                profile=ANALYSE_SCHEMA,
                result=RESULT_JSON,
                warnings=["texte_insuffisant"],
                requested_by="sa_test",
            )
        )
        await s.commit()

    async with maker() as s:
        a = (await s.execute(select(Analysis).where(Analysis.id == "r1"))).scalar_one()
        assert a.result == RESULT_JSON
        assert a.warnings == ["texte_insuffisant"]
        assert a.requested_by == "sa_test"
        assert a.created_at is not None
        assert a.finished_at is None
