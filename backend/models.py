# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""Modèles SQLAlchemy doc-ia — schéma final (parité migrations Rust 100+110+120).

Base vide au portage : l'évolution incrémentale Rust (100 → 110 → 120) est
fusionnée en un schéma final unique (migration ``020_docia_schema.sql``) ;
les modèles portent les mêmes contraintes CHECK (create_all les émet aussi,
pour les tests SQLite/PG jetable).

Règle parc : ``DateTime(timezone=True)`` obligatoire (TIMESTAMPTZ en base).
JSON : type générique avec variant PostgreSQL JSONB (compat SQLite tests).
"""
from sqlalchemy import (
    JSON,
    CheckConstraint,
    DateTime,
    ForeignKey,
    Integer,
    Text,
    VARCHAR,
    func,
)
from sqlalchemy.dialects.postgresql import JSONB
from sqlalchemy.orm import Mapped, mapped_column

from hub_socle.database import Base

#: JSON générique (SQLite tests) avec variant JSONB en PostgreSQL (prod).
JSONVariant = JSON().with_variant(JSONB(), "postgresql")


class Analysis(Base):
    __tablename__ = "analyses"
    __table_args__ = (
        # Parité migration 120 Rust : contrainte nommée identique.
        CheckConstraint(
            "status IN ('pending','running','done','error','skipped','cancelled')",
            name="analyses_status_check",
        ),
    )

    id: Mapped[str] = mapped_column(VARCHAR(36), primary_key=True)
    status: Mapped[str] = mapped_column(Text, nullable=False, default="pending")
    processor: Mapped[str | None] = mapped_column(VARCHAR(32), nullable=True)
    profile: Mapped[dict] = mapped_column(JSONVariant, nullable=False)
    result: Mapped[dict | None] = mapped_column(JSONVariant, nullable=True)
    warnings: Mapped[list] = mapped_column(JSONVariant, nullable=False, default=list)
    error: Mapped[str | None] = mapped_column(Text, nullable=True)
    requested_by: Mapped[str | None] = mapped_column(Text, nullable=True)
    created_at: Mapped[str] = mapped_column(
        DateTime(timezone=True), nullable=False, server_default=func.now()
    )
    updated_at: Mapped[str] = mapped_column(
        DateTime(timezone=True), nullable=False, server_default=func.now()
    )
    finished_at: Mapped[str | None] = mapped_column(DateTime(timezone=True), nullable=True)


class Job(Base):
    __tablename__ = "jobs"
    __table_args__ = (
        CheckConstraint(
            "state IN ('pending','running','done','error','cancelled')",
            name="jobs_state_check",
        ),
    )

    id: Mapped[str] = mapped_column(VARCHAR(36), primary_key=True)
    analysis_id: Mapped[str] = mapped_column(
        VARCHAR(36), ForeignKey("analyses.id"), nullable=False
    )
    state: Mapped[str] = mapped_column(Text, nullable=False, default="pending")
    attempts: Mapped[int] = mapped_column(Integer, nullable=False, default=0)
    next_attempt_at: Mapped[str] = mapped_column(
        DateTime(timezone=True), nullable=False, server_default=func.now()
    )
    updated_at: Mapped[str] = mapped_column(
        DateTime(timezone=True), nullable=False, server_default=func.now()
    )


class AppSetting(Base):
    __tablename__ = "app_settings"

    key: Mapped[str] = mapped_column(Text, primary_key=True)
    value: Mapped[dict] = mapped_column(JSONVariant, nullable=False)
    updated_by: Mapped[str] = mapped_column(Text, nullable=False)
    updated_at: Mapped[str] = mapped_column(
        DateTime(timezone=True), nullable=False, server_default=func.now()
    )
