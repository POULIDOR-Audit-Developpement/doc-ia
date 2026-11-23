// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Migration `001_docia_analyses.sql` (Task 3, plan 2026-11-23-doc-ia-v0.1)
//! — tables `analyses` + `jobs` :
//! - CHECK `status IN ('pending','running','done','error','skipped')` :
//!   INSERT `status='bogus'` → erreur de contrainte, `skipped` accepté ;
//! - CHECK `state IN ('pending','running','done','error')` sur jobs ;
//! - FK `jobs.analysis_id → analyses(id)` : job orphelin rejeté ;
//! - INSERT valide (analysis + job) → lecture retourne les champs ;
//! - index `analyses(status)` et `jobs(state, next_attempt_at)` présents.
//!
//! PostgreSQL jetable du harness (porté ged-am, ruling C2) ; skip gracieux
//! sans `DATABASE_URL`.

mod common;

use common::{apply_app_migrations, fresh_pool, setup_test_db, teardown_db};
use serde_json::json;

#[tokio::test]
async fn migration_001_analyses_jobs_constraints_and_roundtrip() {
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
