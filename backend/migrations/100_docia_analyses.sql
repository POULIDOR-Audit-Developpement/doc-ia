-- SPDX-License-Identifier: AGPL-3.0-or-later
-- Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

-- Task 3, plan 2026-11-23-doc-ia-v0.1 : tables analyses + jobs.
-- SQL exact du brief (types, CHECK, defaults, index) — pattern migrations
-- ged-am. Version 100 (et non 001) : le runner socle (hub-client
-- database.rs) marque les migrations par NUMÉRO de version seul dans
-- schema_migrations — la 001_create_items.sql du crate socle, appliquée
-- à l'init de la base, faisait silencieusement sauter toute 001 app
-- (« 0 migration(s) appliquée(s) » au boot, tables métier absentes,
-- worker en erreur « relation "jobs" does not exist »). Toute
-- migration métier doc-ia doit porter un numéro > 09x socle.
--
-- analyses : une demande d'analyse documentaire (cycle pending → running
-- → done | error | skipped ; skipped = format non analysable, spec §5).
CREATE TABLE analyses (
    id VARCHAR(36) PRIMARY KEY,
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending','running','done','error','skipped')),
    processor VARCHAR(32),
    profile JSONB NOT NULL,
    result JSONB,
    warnings JSONB NOT NULL DEFAULT '[]',
    error TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    finished_at TIMESTAMPTZ
);

-- jobs : file interne du worker (claim FOR UPDATE SKIP LOCKED, pattern
-- worker.rs ged-am) ; retries 3 tentatives, backoff attempts × 10 s.
CREATE TABLE jobs (
    id VARCHAR(36) PRIMARY KEY,
    analysis_id VARCHAR(36) NOT NULL REFERENCES analyses(id),
    state TEXT NOT NULL DEFAULT 'pending' CHECK (state IN ('pending','running','done','error')),
    attempts INT NOT NULL DEFAULT 0,
    next_attempt_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Index du brief : poll du worker (state + next_attempt_at) et listing
-- console admin par statut.
CREATE INDEX idx_jobs_state_next_attempt ON jobs (state, next_attempt_at);
CREATE INDEX idx_analyses_status ON analyses (status);
