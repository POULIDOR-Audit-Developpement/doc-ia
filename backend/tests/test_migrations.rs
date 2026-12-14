// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Migration `100_docia_analyses.sql` (Task 3, plan 2026-11-23-doc-ia-v0.1)
//! — tables `analyses` + `jobs` :
//! - CHECK `status IN ('pending','running','done','error','skipped')` :
//!   INSERT `status='bogus'` → erreur de contrainte, `skipped` accepté ;
//! - CHECK `state IN ('pending','running','done','error')` sur jobs ;
//! - FK `jobs.analysis_id → analyses(id)` : job orphelin rejeté ;
//! - INSERT valide (analysis + job) → lecture retourne les champs ;
//! - index `analyses(status)` et `jobs(state, next_attempt_at)` présents.
//!
//! Migration `120_docia_cancelled_status.sql` (Task 1, plan 2026-12-14) :
//! CHECK étendus avec `cancelled` — analyses ET jobs (annulation
//! utilisateur, statut « Annulée »).
//!
//! PostgreSQL jetable du harness (porté ged-am, ruling C2) ; skip gracieux
//! sans `DATABASE_URL`.

mod common;

use common::{apply_app_migrations, fresh_pool, setup_test_db, teardown_db};
use serde_json::json;

#[tokio::test]
async fn migration_100_analyses_jobs_constraints_and_roundtrip() {
    let Some(db) = setup_test_db().await else { return };
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;

    // 1. CHECK status : 'bogus' rejeté (posé explicitement — sans lui le
    //    DEFAULT 'pending' passerait le CHECK sans l'éprouver).
    let bogus = sqlx::query(
        "INSERT INTO analyses (id, status, profile) VALUES ('a-bogus', 'bogus', $1::jsonb)",
    )
    .bind(json!({"categories": [{"code": "contrat", "label": "Contrat"}], "fields": []}))
    .execute(&pool)
    .await;
    assert!(
        bogus.is_err(),
        "status='bogus' doit violer le CHECK analyses_status"
    );

    // 2. INSERT valide : defaults appliqués (status pending, warnings [],
    //    created_at/updated_at now()) et lecture round-trip de tous les
    //    champs.
    sqlx::query(
        "INSERT INTO analyses (id, processor, profile, result, error, finished_at) \
         VALUES ('a1', 'text-v1', $1::jsonb, $2::jsonb, NULL, NULL)",
    )
    .bind(json!({
        "categories": [{"code": "contrat", "label": "Contrat", "description": null}],
        "fields": [{"name": "date_debut", "type": "date", "description": null}],
        "locale": "fra"
    }))
    .bind(json!({
        "classification": [{"code": "contrat", "confidence": 0.87, "alternates": []}],
        "fields": {"date_debut": {"value": "2026-01-15", "confidence": 0.9}},
        "warnings": []
    }))
    .execute(&pool)
    .await
    .expect("INSERT analysis valide");
    let row: (
        String,
        String,
        String,
        serde_json::Value,
        Option<serde_json::Value>,
        serde_json::Value,
    ) = sqlx::query_as(
        "SELECT id, status, processor, profile, result, warnings FROM analyses WHERE id = 'a1'",
    )
    .fetch_one(&pool)
    .await
    .expect("lecture analysis");
    assert_eq!(row.0, "a1");
    assert_eq!(row.1, "pending", "défaut status='pending'");
    assert_eq!(row.2, "text-v1", "processor VARCHAR(32) relu");
    assert!(row.3.is_object(), "profile JSONB relu tel quel");
    assert_eq!(row.4.unwrap()["fields"]["date_debut"]["value"], "2026-01-15");
    assert_eq!(
        row.5,
        json!([]),
        "défaut warnings='[]' (JSONB NOT NULL DEFAULT)"
    );

    // 3. status='skipped' accepté (5e valeur de l'enum — un CHECK trop
    //    court casserait le cycle skipped du spec §5).
    sqlx::query("UPDATE analyses SET status = 'skipped' WHERE id = 'a1'")
        .execute(&pool)
        .await
        .expect("status='skipped' accepté");
    let status: (String,) = sqlx::query_as("SELECT status FROM analyses WHERE id = 'a1'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(status.0, "skipped");

    // 4. FK jobs.analysis_id : job orphelin rejeté.
    let orphelin = sqlx::query(
        "INSERT INTO jobs (id, analysis_id) VALUES ('j-orphelin', 'inconnu')",
    )
    .execute(&pool)
    .await;
    assert!(orphelin.is_err(), "FK jobs.analysis_id → analyses(id)");

    // 5. CHECK state sur jobs : 'bogus' rejeté, defaults relu (pending,
    //    attempts 0, next_attempt_at now()).
    let bad_state = sqlx::query(
        "INSERT INTO jobs (id, analysis_id, state) VALUES ('j-bogus', 'a1', 'bogus')",
    )
    .execute(&pool)
    .await;
    assert!(bad_state.is_err(), "state='bogus' doit violer le CHECK");
    sqlx::query("INSERT INTO jobs (id, analysis_id) VALUES ('j1', 'a1')")
        .execute(&pool)
        .await
        .expect("INSERT job valide");
    let job: (String, String, i32) = sqlx::query_as(
        "SELECT state, analysis_id, attempts FROM jobs WHERE id = 'j1'",
    )
    .fetch_one(&pool)
    .await
    .expect("lecture job");
    assert_eq!(job.0, "pending", "défaut state='pending'");
    assert_eq!(job.1, "a1", "FK résolue");
    assert_eq!(job.2, 0, "défaut attempts=0");
    let next_attempt: (chrono::DateTime<chrono::Utc>,) =
        sqlx::query_as("SELECT next_attempt_at FROM jobs WHERE id = 'j1'")
            .fetch_one(&pool)
            .await
            .unwrap();
    let ecart = (chrono::Utc::now() - next_attempt.0).num_seconds().abs();
    assert!(ecart < 60, "défaut next_attempt_at = now() (écart {ecart} s)");

    // 6. Index attendus (interface Task 3) : analyses(status) et
    //    jobs(state, next_attempt_at).
    for (table, index) in [("analyses", "idx_analyses_status"), ("jobs", "idx_jobs_state_next_attempt")] {
        let n: (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM pg_indexes \
             WHERE schemaname = current_schema() AND tablename = $1 AND indexname = $2",
        )
        .bind(table)
        .bind(index)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(n.0, 1, "index {index} manquant sur {table}");
    }

    pool.close().await;
    teardown_db(&db.name).await;
}

/// Migration `110_docia_settings.sql` (Task 1, plan 2026-12-01-console-admin)
/// — table `app_settings` + colonne `analyses.requested_by` :
/// - `app_settings(key TEXT PK, value JSONB NOT NULL, updated_by TEXT NOT NULL,
///   updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW())` : INSERT/round-trip ;
/// - `analyses.requested_by TEXT NULL` : NULL par défaut (existant),
///   round-trip d'une valeur posée (sub du service-account).
#[tokio::test]
async fn migration_110_settings_et_requested_by() {
    let Some(db) = setup_test_db().await else { return };
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;

    // 1. Table app_settings : INSERT + round-trip (PK sur key, defaults).
    sqlx::query(
        "INSERT INTO app_settings (key, value, updated_by) \
         VALUES ('docia_temperature', $1::jsonb, 'admin-console')",
    )
    .bind(json!(0.4))
    .execute(&pool)
    .await
    .expect("INSERT app_settings");
    let row: (serde_json::Value, String, chrono::DateTime<chrono::Utc>) = sqlx::query_as(
        "SELECT value, updated_by, updated_at FROM app_settings WHERE key = 'docia_temperature'",
    )
    .fetch_one(&pool)
    .await
    .expect("lecture app_settings");
    assert_eq!(row.0, json!(0.4), "value JSONB relu tel quel");
    assert_eq!(row.1, "admin-console", "updated_by relu");
    let ecart = (chrono::Utc::now() - row.2).num_seconds().abs();
    assert!(ecart < 60, "défaut updated_at = NOW() (écart {ecart} s)");

    // 2. PK sur key : doublon rejeté.
    let doublon = sqlx::query(
        "INSERT INTO app_settings (key, value, updated_by) \
         VALUES ('docia_temperature', $1::jsonb, 'x')",
    )
    .bind(json!(0.5))
    .execute(&pool)
    .await;
    assert!(doublon.is_err(), "PK app_settings.key : doublon rejeté");

    // 3. analyses.requested_by : NULL par défaut, round-trip d'une valeur.
    sqlx::query("INSERT INTO analyses (id, profile) VALUES ('a-req', $1::jsonb)")
        .bind(json!({"categories": [], "fields": []}))
        .execute(&pool)
        .await
        .expect("INSERT analysis (requested_by absent)");
    let nul: (Option<String>,) =
        sqlx::query_as("SELECT requested_by FROM analyses WHERE id = 'a-req'")
            .fetch_one(&pool)
            .await
            .expect("lecture requested_by");
    assert!(nul.0.is_none(), "requested_by NULL par défaut (existant)");
    sqlx::query("UPDATE analyses SET requested_by = 'doc-ia.ged-am' WHERE id = 'a-req'")
        .execute(&pool)
        .await
        .expect("UPDATE requested_by");
    let pose: (Option<String>,) =
        sqlx::query_as("SELECT requested_by FROM analyses WHERE id = 'a-req'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(pose.0.as_deref(), Some("doc-ia.ged-am"));

    pool.close().await;
    teardown_db(&db.name).await;
}

/// Non-régression du 29/11/2026 : le runner socle saute par NUMÉRO de
/// version seul (`schema_migrations.version`) — en prod, la base avait
/// déjà la `001_create_items.sql` du crate socle, si bien que l'ancien
/// fichier `001_docia_analyses.sql` était silencieusement ignoré (« 0
/// migration(s) appliquée(s) », tables métier absentes, worker en
/// « relation "jobs" does not exist » en boucle). Avec un numéro app
/// supérieur aux versions socle (100 > 001/090/091), la migration doit
/// s'appliquer même quand la 001 est déjà enregistrée.
#[tokio::test]
async fn migration_100_applies_despite_recorded_lower_version() {
    let Some(db) = setup_test_db().await else { return };
    let pool = fresh_pool(&db.url).await;

    // État prod reproduit : tracker présent avec la version 001 du socle.
    sqlx::query(
        "CREATE TABLE schema_migrations (\
         version VARCHAR(10) PRIMARY KEY, \
         filename VARCHAR(255) NOT NULL, \
         applied_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP)",
    )
    .execute(&pool)
    .await
    .expect("create tracker");
    sqlx::query(
        "INSERT INTO schema_migrations (version, filename) VALUES ('001', '001_create_items.sql')",
    )
    .execute(&pool)
    .await
    .expect("seed version 001");

    apply_app_migrations(&pool).await;

    let analyses: (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM information_schema.tables \
         WHERE table_schema = current_schema() AND table_name = 'analyses'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        analyses.0, 1,
        "la migration app 100 doit s'appliquer malgré la 001 déjà enregistrée"
    );
    let jobs: (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM information_schema.tables \
         WHERE table_schema = current_schema() AND table_name = 'jobs'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(jobs.0, 1, "table jobs créée par la migration 100");
    let marked: (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM schema_migrations WHERE version = '100'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(marked.0, 1, "version 100 marquée appliquée");
    pool.close().await;
    teardown_db(&db.name).await;
}

/// Migration `120_docia_cancelled_status.sql` (plan 2026-12-14-echecs-ia-
/// abrege-annulation, Task 1) — le statut « annulée par l'utilisateur » :
/// - CHECK analyses : `cancelled` accepté (6ᵉ valeur), `annule` rejeté ;
/// - CHECK jobs : `cancelled` accepté sur `state` ;
/// - round-trip d'une analyse annulée (finished_at posé côté worker).
#[tokio::test]
async fn migration_120_cancelled_status_accepte_et_rejette() {
    let Some(db) = setup_test_db().await else { return };
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;

    // 1. CHECK analyses : 'cancelled' accepté, 'annule' (fr) rejeté.
    sqlx::query(
        "INSERT INTO analyses (id, status, profile) VALUES ('a-cancel', 'cancelled', $1::jsonb)",
    )
    .bind(json!({"categories": [], "fields": []}))
    .execute(&pool)
    .await
    .expect("status='cancelled' accepté par le CHECK analyses");
    let mauvais = sqlx::query(
        "INSERT INTO analyses (id, status, profile) VALUES ('a-annule', 'annule', $1::jsonb)",
    )
    .bind(json!({"categories": [], "fields": []}))
    .execute(&pool)
    .await;
    assert!(
        mauvais.is_err(),
        "status='annule' doit violer le CHECK analyses_status_check"
    );

    // 2. CHECK jobs : state='cancelled' accepté (FK résolue sur a-cancel).
    sqlx::query("INSERT INTO jobs (id, analysis_id, state) VALUES ('j-cancel', 'a-cancel', 'cancelled')")
        .execute(&pool)
        .await
        .expect("state='cancelled' accepté par le CHECK jobs");
    let bad_state = sqlx::query(
        "INSERT INTO jobs (id, analysis_id, state) VALUES ('j-annule', 'a-cancel', 'annule')",
    )
    .execute(&pool)
    .await;
    assert!(bad_state.is_err(), "state='annule' doit violer le CHECK jobs_state_check");

    // 3. Round-trip : le worker posera finished_at (persist_cancelled T4).
    let row: (String, Option<chrono::DateTime<chrono::Utc>>) =
        sqlx::query_as("SELECT status, finished_at FROM analyses WHERE id = 'a-cancel'")
            .fetch_one(&pool)
            .await
            .expect("lecture analyse annulée");
    assert_eq!(row.0, "cancelled");
    sqlx::query("UPDATE analyses SET finished_at = NOW() WHERE id = 'a-cancel'")
        .execute(&pool)
        .await
        .expect("finished_at posé");
    let fini: (Option<chrono::DateTime<chrono::Utc>>,) =
        sqlx::query_as("SELECT finished_at FROM analyses WHERE id = 'a-cancel'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(fini.0.is_some(), "finished_at horodaté");

    pool.close().await;
    teardown_db(&db.name).await;
}
