-- doc-ia — schéma final du portage FastAPI (base vide : l'évolution
-- incrémentale Rust 100 + 110 + 120 est fusionnée ici, contraintes finales
-- y compris 'cancelled').
--
-- Numérotation app 001-08x (le runner socle réserve 090+ ; la 001 du
-- template existe déjà). Idempotent (CREATE IF NOT EXISTS) : les tables
-- peuvent déjà exister via Base.metadata.create_all (init_db socle).

CREATE TABLE IF NOT EXISTS analyses (
    id VARCHAR(36) PRIMARY KEY,
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending','running','done','error','skipped','cancelled')),
    processor VARCHAR(32),
    profile JSONB NOT NULL,
    result JSONB,
    warnings JSONB NOT NULL DEFAULT '[]',
    error TEXT,
    requested_by TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    finished_at TIMESTAMPTZ
);

CREATE TABLE IF NOT EXISTS jobs (
    id VARCHAR(36) PRIMARY KEY,
    analysis_id VARCHAR(36) NOT NULL REFERENCES analyses(id),
    state TEXT NOT NULL DEFAULT 'pending'
        CHECK (state IN ('pending','running','done','error','cancelled')),
    attempts INT NOT NULL DEFAULT 0,
    next_attempt_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_jobs_state_next_attempt ON jobs (state, next_attempt_at);
CREATE INDEX IF NOT EXISTS idx_analyses_status ON analyses (status);

CREATE TABLE IF NOT EXISTS app_settings (
    key TEXT PRIMARY KEY,
    value JSONB NOT NULL,
    updated_by TEXT NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
