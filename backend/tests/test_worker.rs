// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Worker interne (Task 6, plan 2026-11-23-doc-ia-v0.1) — file `jobs`
//! claim `FOR UPDATE SKIP LOCKED`, miroir du worker ged-am, sur base
//! PostgreSQL jetable du harness :
//!
//! - happy path : `run_once` + StubProcessor Ok → analysis `done`,
//!   `result` JSONB persisté (texte + classification + champs), job `done`,
//!   entrée `temp_paths` consommée au claim ;
//! - entrée `temp_paths` absente au claim → job `error` + analysis `error`
//!   `fichier_source_introuvable` (ruling D-② du dispatch Lot D) ;
//! - Err processeur → retry standard : `attempts=1`, `next_attempt_at`
//!   futur, analysis toujours `running` ; 3 échecs → job `error`,
//!   analysis `error` (backoff `attempts × 10 s`) ;
//! - panic du processeur → traitée comme `Err` (pas de crash du worker) ;
//! - jobs `running` orphelins d'un crash → resetés `pending` au boot
//!   (`reset_orphans`) ;
//! - purge rétention : analyses `done` au-delà de
//!   `DOCIA_RESULT_RETENTION_DAYS` supprimées (jobs liés d'abord — FK sans
//!   CASCADE), les récentes conservées.

mod common;

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{apply_app_migrations, fresh_pool, map, setup_test_db, teardown_db};
use serde_json::{json, Value};
use sqlx::PgPool;

use doc_ia::config::Config;
use doc_ia::state::AppState;
use doc_ia::types::{AnalysisResult, FieldSuggestion, Profile, Suggestion};
use doc_ia::worker::{
    reset_orphans, run_once, sweep_retention, Processor, ProcessorError, ProcessorOutput,
};

// ---------------------------------------------------------------------------
// Stub processeur (Ok / Err / panic) — la logique métier réelle est la Task 7
// ---------------------------------------------------------------------------

enum StubMode {
    Succes,
    Echec,
    Panique,
}

struct StubProcessor {
    mode: StubMode,
}

#[async_trait]
impl Processor for StubProcessor {
    async fn process(
        &self,
        _analysis_id: &str,
        _profile: &Profile,
        _temp_path: &std::path::Path,
    ) -> Result<ProcessorOutput, ProcessorError> {
        match self.mode {
            StubMode::Succes => Ok(ProcessorOutput {
                result: AnalysisResult {
                    classification: vec![Suggestion {
                        code: "contrat".into(),
                        confidence: 0.9,
                        alternates: vec![],
                    }],
                    fields: HashMap::from([(
                        "titre".to_string(),
                        FieldSuggestion {
                            value: Some("Contrat X".into()),
                            confidence: 0.8,
                        },
                    )]),
                    warnings: vec![],
                },
                text: "CONTRAT DE TRAVAIL — texte extrait du document.".into(),
            }),
            StubMode::Echec => Err(ProcessorError::Other(
                "ollama injoignable (stub)".into(),
            )),
            StubMode::Panique => panic!("boom processeur (stub)"),
        }
    }
}

// ---------------------------------------------------------------------------
// Harness — base jetable + état doc-ia (socle + extras)
// ---------------------------------------------------------------------------

struct Bench {
    pool: PgPool,
    state: Arc<AppState>,
    db_name: String,
}

/// Base jetable + migrations + AppState doc-ia (socle avec pool injecté —
/// aucune initialisation Hub nécessaire pour le worker). `None` → skip.
async fn bench() -> Option<Bench> {
    let Some(db) = setup_test_db().await else { return None };
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let socle = hub_client::state::AppState::with_pool(
        Arc::new(hub_client::config::Config::from_map(&map(&[]))),
        pool.clone(),
    );
    let state = AppState::new(socle, Arc::new(Config::from_map(&map(&[]))));
    Some(Bench {
        pool,
        state,
        db_name: db.name,
    })
}

/// Profil JSON stocké en base (forme `type` renommée, cf. FieldSpec Task 2).
fn profil_json() -> Value {
    json!({
        "categories": [{"code": "contrat", "label": "Contrat", "description": null}],
        "fields": [{"name": "titre", "type": "text", "description": null}],
        "locale": "fra"
    })
}

async fn insert_analysis(pool: &PgPool, id: &str) {
    sqlx::query("INSERT INTO analyses (id, processor, profile) VALUES ($1, 'text-v1', $2::jsonb)")
        .bind(id)
        .bind(profil_json())
        .execute(pool)
        .await
        .expect("INSERT analysis");
}

async fn insert_job(pool: &PgPool, id: &str, analysis_id: &str) {
    sqlx::query("INSERT INTO jobs (id, analysis_id) VALUES ($1, $2)")
        .bind(id)
        .bind(analysis_id)
        .execute(pool)
        .await
        .expect("INSERT job");
}

/// (state, attempts, next_attempt_at) du job.
async fn job_row(pool: &PgPool, id: &str) -> (String, i32, DateTime<Utc>) {
    sqlx::query_as::<_, (String, i32, DateTime<Utc>)>(
        "SELECT state, attempts, next_attempt_at FROM jobs WHERE id = $1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .expect("lecture job")
}

/// (status, result, error, finished_at) de l'analyse.
async fn analysis_row(
    pool: &PgPool,
    id: &str,
) -> (String, Option<Value>, Option<String>, Option<DateTime<Utc>>) {
    sqlx::query_as::<_, (String, Option<Value>, Option<String>, Option<DateTime<Utc>>)>(
        "SELECT status, result, error, finished_at FROM analyses WHERE id = $1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .expect("lecture analysis")
}

/// Backdate `next_attempt_at` (le backoff 10 s du retry ne doit pas
/// obliger un test à dormir pour rejouer un échec).
async fn backdate_job(pool: &PgPool, id: &str) {
    sqlx::query("UPDATE jobs SET next_attempt_at = NOW() - interval '1 s' WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await
        .expect("backdate job");
}

/// Enregistre la « disponibilité du fichier source » pour une analyse
/// (simulation de ce que fera la route POST Task 8). Les tests de RETRY
/// ré-enregistrent entre les tentatives : l'entrée est consommée à CHAQUE
/// claim (ruling D-②), le mécanisme de retry se teste isolément de la
/// disponibilité du fichier.
fn register_source(state: &AppState, analysis_id: &str) {
    state
        .temp_paths
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(analysis_id.to_string(), "/tmp/source-stub.pdf".into());
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn happy_path_done_avec_resultat_et_entree_temp_consommee() {
    let Some(bench) = bench().await else { return };
    let (analysis_id, job_id) = ("a-happy", "j-happy");
    insert_analysis(&bench.pool, analysis_id).await;
    insert_job(&bench.pool, job_id, analysis_id).await;
    // Le fichier source « enregistré par l'API » (Task 8) : présent au claim.
    register_source(&bench.state, analysis_id);

    let traite = run_once(&bench.state, Arc::new(StubProcessor { mode: StubMode::Succes })).await;
    assert!(traite, "un job a été traité");

    // Job terminé, analyse done, résultat complet, finished_at posé.
    let (state, attempts, _) = job_row(&bench.pool, job_id).await;
    assert_eq!(state, "done");
    assert_eq!(attempts, 0);
    let (status, result, error, finished_at) = analysis_row(&bench.pool, analysis_id).await;
    assert_eq!(status, "done");
    assert_eq!(error, None);
    assert!(finished_at.is_some(), "finished_at posé au succès");
    let result = result.expect("result persisté");
    // Contrat ruling 5 : texte ET propositions fusionnés dans le même JSONB.
    assert_eq!(result["classification"][0]["code"], "contrat");
    assert_eq!(result["fields"]["titre"]["value"], "Contrat X");
    assert_eq!(result["warnings"], json!([]));
    assert!(
        result["text"].as_str().unwrap_or_default().contains("CONTRAT"),
        "texte extrait persisté dans result, obtenu : {result}"
    );
    // L'entrée temp_paths est consommée au claim (ruling D-②).
    assert!(
        bench
            .state
            .temp_paths
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty(),
        "entrée temp_paths retirée au claim"
    );
    teardown_db(&bench.db_name).await;
}

#[tokio::test]
async fn entree_temp_absente_erreur_fichier_source_introuvable() {
    let Some(bench) = bench().await else { return };
    let (analysis_id, job_id) = ("a-noentry", "j-noentry");
    insert_analysis(&bench.pool, analysis_id).await;
    insert_job(&bench.pool, job_id, analysis_id).await;
    // PAS d'entrée dans temp_paths (crash entre POST et write, purge
    // concurrente…) → abandon immédiat, PAS de retry (le fichier ne
    // réapparaîtra pas — ruling D-②).

    let traite =
        run_once(&bench.state, Arc::new(StubProcessor { mode: StubMode::Succes })).await;
    assert!(traite, "le job est bien réclamé puis abandonné");

    let (state, attempts, _) = job_row(&bench.pool, job_id).await;
    assert_eq!(state, "error", "abandon : pas de re-queue");
    assert_eq!(attempts, 0, "aucune tentative processeur consommée");
    let (status, _, error, finished_at) = analysis_row(&bench.pool, analysis_id).await;
    assert_eq!(status, "error");
    assert_eq!(error.as_deref(), Some("fichier_source_introuvable"));
    assert!(finished_at.is_some());
    teardown_db(&bench.db_name).await;
}

#[tokio::test]
async fn echec_processeur_retry_backoff_puis_erreur_definitive() {
    let Some(bench) = bench().await else { return };
    let (analysis_id, job_id) = ("a-retry", "j-retry");
    insert_analysis(&bench.pool, analysis_id).await;
    insert_job(&bench.pool, job_id, analysis_id).await;
    register_source(&bench.state, analysis_id);
    let stub = || Arc::new(StubProcessor { mode: StubMode::Echec }) as Arc<dyn Processor>;

    // 1er échec : attempts=1, re-queue, backoff futur, analysis running.
    assert!(run_once(&bench.state, stub()).await);
    let (state, attempts, next) = job_row(&bench.pool, job_id).await;
    assert_eq!(state, "pending", "re-queue après échec 1/3");
    assert_eq!(attempts, 1);
    assert!(
        next > chrono::Utc::now(),
        "backoff attempts × 10 s : next_attempt_at futur ({next})"
    );
    assert_eq!(analysis_row(&bench.pool, analysis_id).await.0, "running");

    // 2e échec (backdate pour rejouer sans dormir ; source ré-enregistrée —
    // l'entrée du 1er claim a été consommée).
    backdate_job(&bench.pool, job_id).await;
    register_source(&bench.state, analysis_id);
    assert!(run_once(&bench.state, stub()).await);
    let (state, attempts, _) = job_row(&bench.pool, job_id).await;
    assert_eq!(state, "pending");
    assert_eq!(attempts, 2);
    assert_eq!(analysis_row(&bench.pool, analysis_id).await.0, "running");

    // 3e échec : error définitif, analysis error + message + finished_at.
    backdate_job(&bench.pool, job_id).await;
    register_source(&bench.state, analysis_id);
    assert!(run_once(&bench.state, stub()).await);
    let (state, attempts, _) = job_row(&bench.pool, job_id).await;
    assert_eq!(state, "error", "3 échecs → job error");
    assert_eq!(attempts, 3);
    let (status, result, error, finished_at) = analysis_row(&bench.pool, analysis_id).await;
    assert_eq!(status, "error");
    assert_eq!(result, None, "aucun résultat persisté en échec");
    assert_eq!(
        error.as_deref(),
        Some("ollama injoignable (stub)"),
        "message du processeur renseigné"
    );
    assert!(finished_at.is_some());
    teardown_db(&bench.db_name).await;
}

#[tokio::test]
async fn panic_du_processeur_traitee_comme_echec_sans_crash() {
    let Some(bench) = bench().await else { return };
    let (analysis_id, job_id) = ("a-panic", "j-panic");
    insert_analysis(&bench.pool, analysis_id).await;
    insert_job(&bench.pool, job_id, analysis_id).await;
    register_source(&bench.state, analysis_id);

    // Silence du hook de panic : la panic EST attendue et absorbée par
    // catch_unwind (sortie de test propre), comme dans worker.rs ged-am.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let traite =
        run_once(&bench.state, Arc::new(StubProcessor { mode: StubMode::Panique })).await;
    std::panic::set_hook(default_hook);

    assert!(traite, "le worker survit à la panic du processeur");
    let (state, attempts, next) = job_row(&bench.pool, job_id).await;
    assert_eq!(state, "pending", "panic → retry standard (ruling 5)");
    assert_eq!(attempts, 1);
    assert!(next > chrono::Utc::now());
    assert_eq!(analysis_row(&bench.pool, analysis_id).await.0, "running");
    teardown_db(&bench.db_name).await;
}

#[tokio::test]
async fn echec_puis_reclaim_sans_fichier_converge_en_erreur() {
    // Interplay production des rulings D-② et D-⑤ : après un échec
    // processeur (retry standard), l'entrée temp_paths du 1er claim a été
    // consommée — le re-claim tombe sur « fichier_source_introuvable » et
    // l'analyse converge en `error` (jamais de blocage ni de perte
    // silencieuse ; message explicite côté app).
    let Some(bench) = bench().await else { return };
    let (analysis_id, job_id) = ("a-converge", "j-converge");
    insert_analysis(&bench.pool, analysis_id).await;
    insert_job(&bench.pool, job_id, analysis_id).await;
    register_source(&bench.state, analysis_id);

    // Échec processeur → retry standard.
    let stub = || Arc::new(StubProcessor { mode: StubMode::Echec }) as Arc<dyn Processor>;
    assert!(run_once(&bench.state, stub()).await);
    assert_eq!(job_row(&bench.pool, job_id).await.0, "pending");

    // Re-claim après backoff : entrée absente → abandon immédiat.
    backdate_job(&bench.pool, job_id).await;
    assert!(run_once(&bench.state, stub()).await);
    let (state, attempts, _) = job_row(&bench.pool, job_id).await;
    assert_eq!(state, "error");
    assert_eq!(attempts, 1, "l'abandon ne consomme pas de tentative");
    let (status, _, error, _) = analysis_row(&bench.pool, analysis_id).await;
    assert_eq!(status, "error");
    assert_eq!(error.as_deref(), Some("fichier_source_introuvable"));
    teardown_db(&bench.db_name).await;
}

#[tokio::test]
async fn orphelins_running_resetes_au_boot() {
    let Some(bench) = bench().await else { return };
    // Job resté 'running' par un crash précédent : sans reset, il ne serait
    // JAMAIS re-claimé (claim ne prend que 'pending').
    insert_analysis(&bench.pool, "a-orphan").await;
    sqlx::query("INSERT INTO jobs (id, analysis_id, state) VALUES ('j-orphan', 'a-orphan', 'running')")
        .execute(&bench.pool)
        .await
        .expect("INSERT job running");

    let reset = reset_orphans(&bench.pool).await.expect("reset orphelins");
    assert_eq!(reset, 1);
    let (state, _, _) = job_row(&bench.pool, "j-orphan").await;
    assert_eq!(state, "pending", "orphelin re-claimable après reset");

    // Et le reset est rejouable sans effet (boot suivant : rien à reseter).
    let reset = reset_orphans(&bench.pool).await.expect("reset idempotent");
    assert_eq!(reset, 0);
    teardown_db(&bench.db_name).await;
}

#[tokio::test]
async fn purge_retention_supprime_les_vieilles_analyses_et_leurs_jobs() {
    let Some(bench) = bench().await else { return };
    // Ancienne analyse done (91 j > rétention 90 j par défaut) + job lié
    // (FK sans CASCADE : le purge DOIT supprimer les jobs d'abord).
    sqlx::query(
        "INSERT INTO analyses (id, status, profile, finished_at) \
         VALUES ('a-old', 'done', $1::jsonb, NOW() - interval '91 days')",
    )
    .bind(profil_json())
    .execute(&bench.pool)
    .await
    .expect("INSERT ancienne analyse");
    sqlx::query("INSERT INTO jobs (id, analysis_id, state) VALUES ('j-old', 'a-old', 'done')")
        .execute(&bench.pool)
        .await
        .expect("INSERT job ancien");
    // Analyse récente done : conservée.
    sqlx::query(
        "INSERT INTO analyses (id, status, profile, finished_at) \
         VALUES ('a-recent', 'done', $1::jsonb, NOW())",
    )
    .bind(profil_json())
    .execute(&bench.pool)
    .await
    .expect("INSERT analyse récente");
    sqlx::query("INSERT INTO jobs (id, analysis_id, state) VALUES ('j-recent', 'a-recent', 'done')")
        .execute(&bench.pool)
        .await
        .expect("INSERT job récent");

    let purged = sweep_retention(&bench.state).await;
    assert_eq!(purged, 1, "seule l'analyse échue est purgée");

    let old: Option<(String,)> =
        sqlx::query_as("SELECT id FROM analyses WHERE id = 'a-old'")
            .fetch_optional(&bench.pool)
            .await
            .expect("lecture a-old");
    assert_eq!(old, None, "analyse au-delà de la rétention supprimée");
    let old_job: Option<(String,)> =
        sqlx::query_as("SELECT id FROM jobs WHERE id = 'j-old'")
            .fetch_optional(&bench.pool)
            .await
            .expect("lecture j-old");
    assert_eq!(old_job, None, "job de l'analyse purgée supprimé aussi");
    let recent: Option<(String,)> =
        sqlx::query_as("SELECT id FROM analyses WHERE id = 'a-recent'")
            .fetch_optional(&bench.pool)
            .await
            .expect("lecture a-recent");
    assert!(recent.is_some(), "analyse récente conservée");
    teardown_db(&bench.db_name).await;
}
