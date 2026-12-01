-- SPDX-License-Identifier: AGPL-3.0-or-later
-- Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

-- Migration 110 (Task 1, plan 2026-12-01-console-admin, spec §5.1) :
-- 1. `app_settings` — overrides de réglages runtime au-dessus des défauts
--    env (clé/valeur JSONB + traçabilité qui/quoi/quand). Une ligne absente
--    = le défaut boot s'applique ; une ligne présente = override DB.
-- 2. `analyses.requested_by` — traçabilité de l'appelant M2M (sub du token
--    service-account, ex. `doc-ia.ged-am`), posé à l'INSERT par la route
--    POST ; NULL pour l'existant (console : colonne « Appelant » affiche « — »).

CREATE TABLE IF NOT EXISTS app_settings (
    key        TEXT PRIMARY KEY,
    value      JSONB NOT NULL,
    updated_by TEXT NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

ALTER TABLE analyses ADD COLUMN IF NOT EXISTS requested_by TEXT;
