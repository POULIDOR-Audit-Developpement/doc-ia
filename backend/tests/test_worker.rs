// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Worker interne (Task 6, plan 2026-11-23-doc-ia-v0.1) — file `jobs`
//! claim `FOR UPDATE SKIP LOCKED`, miroir du worker ged-am, sur base
//! PostgreSQL jetable du harness :
//!
//! - happy path : `run_once` + StubProcessor Ok → analysis `done`,
//!   `result` JSONB persisté (texte + classification + champs), job `done`,
//!   entrée `temp_paths` retirée à l'état terminal ;
//! - ruling D-③ (fix round 1) : le claim CLONE l'entrée `temp_paths` —
//!   la source SURVIT aux attempts intermédiaires ; un échec transitoire
//!   (attempt 1) suivi d'un succès (attempt 2) converge `done` sur le
//!   MÊME fichier (et NON `fichier_source_introuvable`) ;
//! - 3 échecs → job `error` + analysis `error` (backoff `attempts × 10 s`)
//!   ET entrée `temp_paths` retirée (état terminal) ;
//! - entrée `temp_paths` absente au claim → job `error` + analysis `error`
//!   `fichier_source_introuvable` (ruling D-② conservé) ;
//! - panic du processeur → traitée comme `Err` (pas de crash du worker,
//!   entrée intacte pour le retry) ;
//! - jobs `running` orphelins d'un crash → resetés `pending` au boot
//!   (`reset_orphans`, entrées `temp_paths` conservées — D-③) ;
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
    /// Task 4 (plan 2026-12-14) : incident NON transitoire → Fatal.
    Fatal(String),
    /// Task 4 : annulation utilisateur → Cancelled.
    Annule,
    /// Task 4 : passe interminable (budget wall-clock).
    Lent(u64),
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
        _settings: &doc_ia::settings::RuntimeSettings,
        _cancel: Option<&tokio_util::sync::CancellationToken>,
    ) -> Result<ProcessorOutput, ProcessorError> {
        match &self.mode {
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
            StubMode::Fatal(raison) => Err(ProcessorError::Fatal(raison.clone())),
            StubMode::Annule => Err(ProcessorError::Cancelled),
            StubMode::Lent(secs) => {
                tokio::time::sleep(std::time::Duration::from_secs(*secs)).await;
                Ok(ProcessorOutput {
                    result: AnalysisResult::default(),
                    text: String::new(),
                })
            }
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
/// aucune initialisation Hub nécessaire pour le worker ; le processor de
/// l'état est un stub, `run_once` reçoit le sien explicitement). `None` →
/// skip.
async fn bench() -> Option<Bench> {
    bench_with(&[]).await
}

/// Variante avec env DOCIA additionnelles (Task 6 : DOCIA_OLLAMA_URL
/// pointé sur un port fermé pour les tests de breaker).
async fn bench_with(extras: &[(&str, &str)]) -> Option<Bench> {
    let Some(db) = setup_test_db().await else { return None };
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let socle = hub_client::state::AppState::with_pool(
        Arc::new(hub_client::config::Config::from_map(&map(&[]))),
        pool.clone(),
    );
    let stub = Arc::new(StubProcessor { mode: StubMode::Succes }) as Arc<dyn Processor>;
    let state = AppState::new(socle, Arc::new(Config::from_map(&map(extras))), stub);
    Some(Bench {
        pool,
        state,
        db_name: db.name,
    })
}

/// Bench avec Ollama injoignable déterministe (Task 6).
async fn bench_ollama(url: &str) -> Option<Bench> {
    bench_with(&[("DOCIA_OLLAMA_URL", url)]).await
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

/// Enregistre le chemin du fichier source pour une analyse (simulation de
/// ce que fera la route POST Task 8). Ruling D-③ : le claim CLONE l'entrée
/// — elle survit aux attempts intermédiaires, le retrait n'a lieu qu'à
/// l'état terminal ; aucun ré-enregistrement entre les tentatives.
fn register_source(state: &AppState, analysis_id: &str) {
    state
        .temp_paths
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(analysis_id.to_string(), "/tmp/source-stub.pdf".into());
}

/// True si l'entrée `temp_paths` existe encore pour l'analyse.
fn entree_presente(state: &AppState, analysis_id: &str) -> bool {
    state
        .temp_paths
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(analysis_id)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn happy_path_done_avec_resultat_et_entree_retiree_au_terminal() {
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
    // L'entrée temp_paths est retirée à l'état terminal done (D-③).
    assert!(
        !entree_presente(&bench.state, analysis_id),
        "entrée temp_paths retirée à l'état terminal"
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
async fn trois_echecs_erreur_definitive_et_entree_temp_paths_retiree() {
    let Some(bench) = bench().await else { return };
    let (analysis_id, job_id) = ("a-retry", "j-retry");
    insert_analysis(&bench.pool, analysis_id).await;
    insert_job(&bench.pool, job_id, analysis_id).await;
    register_source(&bench.state, analysis_id);
    let stub = || Arc::new(StubProcessor { mode: StubMode::Echec }) as Arc<dyn Processor>;

    // 1er échec : attempts=1, re-queue, backoff futur, analysis running,
    // entrée temp_paths INTACTE (D-③ : le retry re-copiera la même source).
    assert!(run_once(&bench.state, stub()).await);
    let (state, attempts, next) = job_row(&bench.pool, job_id).await;
    assert_eq!(state, "pending", "re-queue après échec 1/3");
    assert_eq!(attempts, 1);
    assert!(
        next > chrono::Utc::now(),
        "backoff attempts × 10 s : next_attempt_at futur ({next})"
    );
    assert_eq!(analysis_row(&bench.pool, analysis_id).await.0, "running");
    assert!(
        entree_presente(&bench.state, analysis_id),
        "entrée intacte après l'échec 1 (retry possible)"
    );

    // 2e échec (backdate pour rejouer sans dormir) : entrée toujours intacte.
    backdate_job(&bench.pool, job_id).await;
    assert!(run_once(&bench.state, stub()).await);
    let (state, attempts, _) = job_row(&bench.pool, job_id).await;
    assert_eq!(state, "pending");
    assert_eq!(attempts, 2);
    assert_eq!(analysis_row(&bench.pool, analysis_id).await.0, "running");
    assert!(entree_presente(&bench.state, analysis_id));

    // 3e échec : error définitif, analysis error + message + finished_at,
    // ET entrée temp_paths retirée (état terminal — D-③).
    backdate_job(&bench.pool, job_id).await;
    assert!(run_once(&bench.state, stub()).await);
    let (state, attempts, _) = job_row(&bench.pool, job_id).await;
    assert_eq!(state, "error", "3 échecs → job error");
    assert_eq!(attempts, 3);
    assert!(
        !entree_presente(&bench.state, analysis_id),
        "entrée retirée à l'état terminal error"
    );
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
    // D-③ : l'entrée survit à l'attempt intermédiaire — le retry re-copiera.
    assert!(entree_presente(&bench.state, analysis_id));
    teardown_db(&bench.db_name).await;
}

#[tokio::test]
async fn echec_transitoire_puis_succes_converge_done_meme_fichier() {
    // Sémantique pinée par le ruling D-③ (fix round 1) : l'entrée
    // temp_paths SURVIT aux attempts intermédiaires — un échec transitoire
    // (Ollama à froid, spec §10) au attempt 1 suivi d'un succès au attempt 2
    // converge `done` sur le MÊME fichier (et NON `fichier_source_
    // introuvable`, qui ne concerne qu'une entrée réellement absente).
    let Some(bench) = bench().await else { return };
    let (analysis_id, job_id) = ("a-transitoire", "j-transitoire");
    insert_analysis(&bench.pool, analysis_id).await;
    insert_job(&bench.pool, job_id, analysis_id).await;
    register_source(&bench.state, analysis_id);

    // Attempt 1 : échec transitoire → re-queue, entrée INTACTE.
    let echec = Arc::new(StubProcessor { mode: StubMode::Echec }) as Arc<dyn Processor>;
    assert!(run_once(&bench.state, echec).await);
    let (state, attempts, _) = job_row(&bench.pool, job_id).await;
    assert_eq!(state, "pending");
    assert_eq!(attempts, 1);
    assert!(
        entree_presente(&bench.state, analysis_id),
        "entrée intacte après l'échec (le retry re-copiera)"
    );

    // Attempt 2 (backoff backdaté) : succès sur le MÊME fichier → done.
    backdate_job(&bench.pool, job_id).await;
    let succes = Arc::new(StubProcessor { mode: StubMode::Succes }) as Arc<dyn Processor>;
    assert!(run_once(&bench.state, succes).await);
    let (status, result, error, finished_at) = analysis_row(&bench.pool, analysis_id).await;
    assert_eq!(
        status, "done",
        "retry converge done, jamais fichier_source_introuvable"
    );
    assert_eq!(error, None);
    assert!(finished_at.is_some());
    assert_eq!(result.expect("result persisté")["classification"][0]["code"], "contrat");
    let (state, _, _) = job_row(&bench.pool, job_id).await;
    assert_eq!(state, "done");
    assert!(
        !entree_presente(&bench.state, analysis_id),
        "entrée retirée à l'état terminal done"
    );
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
    register_source(&bench.state, "a-orphan");

    let reset = reset_orphans(&bench.pool).await.expect("reset orphelins");
    assert_eq!(reset, 1);
    let (state, _, _) = job_row(&bench.pool, "j-orphan").await;
    assert_eq!(state, "pending", "orphelin re-claimable après reset");
    // D-③ : le reset ne purge PAS les entrées temp_paths — le retry au
    // prochain claim re-copiera le même fichier.
    assert!(
        entree_presente(&bench.state, "a-orphan"),
        "entrée temp_paths conservée au reset des orphelins"
    );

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

/// Task 1 (plan 2026-12-14) — `cancelled` est un état terminal à part
/// entière : le sweep le purge au-delà de la rétention (pas d'accumulation
/// permanente en base), une annulée récente est conservée.
#[tokio::test]
async fn sweep_purge_les_analyses_cancellees_echues() {
    let Some(bench) = bench().await else { return };

    // Analyse annulée échue : purgée (jobs liés d'abord — FK sans CASCADE).
    sqlx::query(
        "INSERT INTO analyses (id, status, profile, finished_at) \
         VALUES ('a-c-old', 'cancelled', $1::jsonb, NOW() - interval '999 days')",
    )
    .bind(profil_json())
    .execute(&bench.pool)
    .await
    .expect("INSERT annulée échue");
    sqlx::query("INSERT INTO jobs (id, analysis_id, state) VALUES ('j-c-old', 'a-c-old', 'cancelled')")
        .execute(&bench.pool)
        .await
        .expect("INSERT job annulé échue");

    // Analyse annulée récente : conservée.
    sqlx::query(
        "INSERT INTO analyses (id, status, profile, finished_at) \
         VALUES ('a-c-new', 'cancelled', $1::jsonb, NOW())",
    )
    .bind(profil_json())
    .execute(&bench.pool)
    .await
    .expect("INSERT annulée récente");

    let purged = sweep_retention(&bench.state).await;
    assert_eq!(purged, 1, "seule l'annulée échue est purgée");
    let vieille: Option<(String,)> =
        sqlx::query_as("SELECT id FROM analyses WHERE id = 'a-c-old'")
            .fetch_optional(&bench.pool)
            .await
            .expect("lecture a-c-old");
    assert_eq!(vieille, None, "annulée échue supprimée");
    let job: Option<(String,)> =
        sqlx::query_as("SELECT id FROM jobs WHERE id = 'j-c-old'")
            .fetch_optional(&bench.pool)
            .await
            .expect("lecture j-c-old");
    assert_eq!(job, None, "job de l'annulée purgée supprimé aussi");
    let recente: Option<(String,)> =
        sqlx::query_as("SELECT id FROM analyses WHERE id = 'a-c-new'")
            .fetch_optional(&bench.pool)
            .await
            .expect("lecture a-c-new");
    assert!(recente.is_some(), "annulée récente conservée");
    teardown_db(&bench.db_name).await;
}

// ---------------------------------------------------------------------------
/// Task 3 (plan 2026-12-14) — plomberie annulation : le worker passe au
/// processeur le token du registre (`AppState.cancel_tokens`). Analyse
/// enregistrée → `Some(token)` ; jamais enregistrée → `None` (comportement
/// historique).
#[tokio::test]
async fn worker_transmet_le_token_d_annulation_au_processeur() {
    let Some(bench) = bench().await else { return };
    insert_analysis(&bench.pool, "a-token").await;
    insert_job(&bench.pool, "j-token", "a-token").await;
    backdate_job(&bench.pool, "j-token").await;
    register_source(&bench.state, "a-token");
    let token = bench.state.cree_token("a-token");

    let vu = Arc::new(std::sync::Mutex::new(None::<Option<tokio_util::sync::CancellationToken>>));
    let vu_stub = vu.clone();
    let stub = TokenRecorder { vu: vu_stub };
    assert!(run_once(&bench.state, Arc::new(stub)).await);

    let recu = vu.lock().unwrap().clone();
    assert!(
        recu.is_some(),
        "token du registre transmis au processeur"
    );
    assert_eq!(
        recu.unwrap().as_ref().unwrap().clone(),
        *token,
        "le MÊME token que le registre"
    );

    // Analyse SANS token enregistré → None.
    insert_analysis(&bench.pool, "a-sans").await;
    insert_job(&bench.pool, "j-sans", "a-sans").await;
    backdate_job(&bench.pool, "j-sans").await;
    register_source(&bench.state, "a-sans");
    let vu2 = Arc::new(std::sync::Mutex::new(None::<Option<tokio_util::sync::CancellationToken>>));
    let vu2_stub = vu2.clone();
    assert!(run_once(&bench.state, Arc::new(TokenRecorder { vu: vu2_stub })).await);
    assert!(
        vu2.lock().unwrap().clone().unwrap().is_none(),
        "aucun token : None transmis (comportement historique)"
    );
    teardown_db(&bench.db_name).await;
}

/// Stub qui capture le token reçu (Task 3) — il termine tout de suite en
/// succès (la logique d'annulation vit dans le processeur réel, Task 5).
struct TokenRecorder {
    vu: Arc<std::sync::Mutex<Option<Option<tokio_util::sync::CancellationToken>>>>,
}

#[async_trait]
impl Processor for TokenRecorder {
    async fn process(
        &self,
        _analysis_id: &str,
        _profile: &Profile,
        _temp_path: &std::path::Path,
        _settings: &doc_ia::settings::RuntimeSettings,
        cancel: Option<&tokio_util::sync::CancellationToken>,
    ) -> Result<ProcessorOutput, ProcessorError> {
        *self.vu.lock().unwrap() = Some(cancel.cloned());
        Ok(ProcessorOutput {
            result: AnalysisResult::default(),
            text: String::new(),
        })
    }
}

// Task 4 (plan 2026-12-01-console-admin, spec §5.3) — le worker lit le
// snapshot runtime : `docia_worker_enabled=false` = pause RUNTIME, aucun
// claim (le job reste `pending`, source en place) ; reprise = convergence
// normale. L'env DOCIA_WORKER_ENABLED reste l'interrupteur maître au boot.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn worker_lit_le_snapshot_courant() {
    let Some(bench) = bench().await else { return };
    insert_analysis(&bench.pool, "a-pause").await;
    insert_job(&bench.pool, "j-pause", "a-pause").await;
    backdate_job(&bench.pool, "j-pause").await;
    register_source(&bench.state, "a-pause");

    // PAUSE : le tick saute le claim — la source est pourtant en place,
    // c'est bien la pause runtime qui décide, pas un fichier absent.
    let mut pause = bench.state.settings_snapshot();
    pause.docia_worker_enabled = false;
    bench.state.store_settings(pause);
    let traite = run_once(&bench.state, Arc::new(StubProcessor { mode: StubMode::Succes })).await;
    assert!(!traite, "pause : aucun job traité");
    let (state, _, _) = job_row(&bench.pool, "j-pause").await;
    assert_eq!(state, "pending", "pause : le job n'est jamais claimé");

    // REPRISE : le même job converge normalement.
    let mut reprise = bench.state.settings_snapshot();
    reprise.docia_worker_enabled = true;
    bench.state.store_settings(reprise);
    let traite = run_once(&bench.state, Arc::new(StubProcessor { mode: StubMode::Succes })).await;
    assert!(traite, "reprise : le job est traité");
    let (state, _, _) = job_row(&bench.pool, "j-pause").await;
    assert_eq!(state, "done", "reprise : convergence normale");

    bench.pool.close().await;
    teardown_db(&bench.db_name).await;
}

// ---------------------------------------------------------------------------
// Task 4 (plan 2026-12-14) — Fatal (non-retryable), Cancelled, budget.
// ---------------------------------------------------------------------------

/// Échec systématique (classe Fatal) : PAS de re-queue — job `error`
/// attempts=1, analyse `error` + message, source purgée, breaker OUVERT
/// (« panne »). L'inverse du cas transitoire (`Other` → retry ×3).
#[tokio::test]
async fn fatal_converge_error_immediatement_sans_retry() {
    let Some(bench) = bench().await else { return };
    insert_analysis(&bench.pool, "a-fatal").await;
    insert_job(&bench.pool, "j-fatal", "a-fatal").await;
    backdate_job(&bench.pool, "j-fatal").await;
    register_source(&bench.state, "a-fatal");

    let traite = run_once(
        &bench.state,
        Arc::new(StubProcessor {
            mode: StubMode::Fatal("ollama_injoignable : connexion refusée (stub)".into()),
        }),
    )
    .await;
    assert!(traite, "le job est claimé puis abandonné");

    let (state, attempts, _) = job_row(&bench.pool, "j-fatal").await;
    assert_eq!(state, "error", "Fatal = PAS de re-queue (vs Other → pending)");
    assert_eq!(attempts, 1, "une seule tentative brûlée");
    let (status, _, error, finished_at) = analysis_row(&bench.pool, "a-fatal").await;
    assert_eq!(status, "error");
    let raison = error.unwrap_or_default();
    assert!(
        raison.starts_with("ollama_injoignable"),
        "raison stable posée en base : {raison}"
    );
    assert!(finished_at.is_some(), "état final horodaté");
    assert!(
        !entree_presente(&bench.state, "a-fatal"),
        "état terminal : entrée temp_paths retirée + fichier supprimé"
    );
    assert!(
        bench.state.ollama_breaker.est_ouvert(),
        "Fatal réseau → breaker ouvert"
    );
    assert_eq!(bench.state.ollama_breaker.raison(), Some("panne"));
    teardown_db(&bench.db_name).await;
}

/// Annulation (route cancel → token) : convergence `cancelled`, PAS une
/// erreur ni un retry — job `cancelled`, source purgée, token retiré.
#[tokio::test]
async fn annule_converge_cancelled_avec_purge() {
    let Some(bench) = bench().await else { return };
    insert_analysis(&bench.pool, "a-cancel").await;
    insert_job(&bench.pool, "j-cancel", "a-cancel").await;
    backdate_job(&bench.pool, "j-cancel").await;
    register_source(&bench.state, "a-cancel");
    let _token = bench.state.cree_token("a-cancel");

    let traite = run_once(
        &bench.state,
        Arc::new(StubProcessor {
            mode: StubMode::Annule,
        }),
    )
    .await;
    assert!(traite);

    let (state, _, _) = job_row(&bench.pool, "j-cancel").await;
    assert_eq!(state, "cancelled", "job annulé ≠ error");
    let (status, _, error, finished_at) = analysis_row(&bench.pool, "a-cancel").await;
    assert_eq!(status, "cancelled");
    assert!(error.is_none(), "une annulation n'est pas une erreur");
    assert!(finished_at.is_some(), "état final horodaté");
    assert!(
        !entree_presente(&bench.state, "a-cancel"),
        "état terminal : source purgée"
    );
    assert!(
        bench.state.token_de("a-cancel").is_none(),
        "token retiré du registre en finalisation"
    );
    assert!(
        !bench.state.ollama_breaker.est_ouvert(),
        "une annulation n'ouvre PAS le breaker"
    );
    teardown_db(&bench.db_name).await;
}

/// Budget wall-clock (Task 2 réglage + Task 4 wrapper) : un passage qui
/// dépasse `docia_analysis_budget_secs` → Fatal `budget_depasse` — et le
/// breaker reste FERMÉ (une extraction trop lente n'est pas une panne IA).
/// Horloge pausee : le timeout de 1 s avance automatiquement, le stub
/// dort 10 000 s.
#[tokio::test(start_paused = true)]
async fn budget_depasse_converge_error_sans_breaker() {
    let Some(bench) = bench().await else { return };
    insert_analysis(&bench.pool, "a-budget").await;
    insert_job(&bench.pool, "j-budget", "a-budget").await;
    // Pas de backdate nécessaire (claimable immédiatement) — mais sous
    // horloge pausee, NOW() SQL est réel : backdate reste inoffensif.
    backdate_job(&bench.pool, "j-budget").await;
    register_source(&bench.state, "a-budget");
    let mut snapshot = bench.state.settings_snapshot();
    snapshot.docia_analysis_budget_secs = 1;
    bench.state.store_settings(snapshot);

    let traite = run_once(
        &bench.state,
        Arc::new(StubProcessor {
            mode: StubMode::Lent(10_000),
        }),
    )
    .await;
    assert!(traite, "le job est claimé, le budget coupe le passage");

    let (state, _, _) = job_row(&bench.pool, "j-budget").await;
    assert_eq!(state, "error");
    let (status, _, error, _) = analysis_row(&bench.pool, "a-budget").await;
    assert_eq!(status, "error");
    assert!(
        error.unwrap_or_default().starts_with("budget_depasse"),
        "raison stable budget : message explicite avec le réglage en cause"
    );
    assert!(
        !bench.state.ollama_breaker.est_ouvert(),
        "budget dépassé ≠ panne IA : breaker fermé"
    );
    teardown_db(&bench.db_name).await;
}

// ---------------------------------------------------------------------------
// Task 6 (plan 2026-12-14) — circuit breaker failure-driven dans run_once.
// ---------------------------------------------------------------------------

/// Breaker ouvert + Ollama injoignable : AUCUN claim (le job reste
/// `pending`, tentatives intactes) ; sonde throttlée qui échoue maintient
/// l'ouverture ; breaker refermé → reprise normale immédiate.
#[tokio::test]
async fn breaker_ouvert_bloque_le_claim_puis_sonde_ferme() {
    let Some(bench) = bench_ollama("http://127.0.0.1:1").await else { return };
    insert_analysis(&bench.pool, "a-brk").await;
    insert_job(&bench.pool, "j-brk", "a-brk").await;
    backdate_job(&bench.pool, "j-brk").await;
    register_source(&bench.state, "a-brk");

    // Ouverture manuelle (simule un Fatal réseau précédent).
    bench.state.ollama_breaker.ouvrir("panne");
    let traite = run_once(
        &bench.state,
        Arc::new(StubProcessor {
            mode: StubMode::Succes,
        }),
    )
    .await;
    assert!(!traite, "breaker ouvert + sonde KO : aucun claim");
    let (state, attempts, _) = job_row(&bench.pool, "j-brk").await;
    assert_eq!(state, "pending", "le job ATTEND, il n'est pas brûlé");
    assert_eq!(attempts, 0, "tentatives intactes pendant la panne");
    assert_eq!(bench.state.ollama_breaker.raison(), Some("panne"));

    // Sonde throttlée : un tick immédiat ne re-sonde pas (dernière sonde
    // à l'instant) — toujours false, toujours pas de claim.
    let re = run_once(
        &bench.state,
        Arc::new(StubProcessor {
            mode: StubMode::Succes,
        }),
    )
    .await;
    assert!(!re, "throttle : pas de 2ᵉ sonde avant 10 s");

    // Sonde qui réussit → breaker refermé → reprise normale.
    bench.state.ollama_breaker.fermer();
    let traite = run_once(
        &bench.state,
        Arc::new(StubProcessor {
            mode: StubMode::Succes,
        }),
    )
    .await;
    assert!(traite, "breaker fermé : le job est traité normalement");
    let (state, _, _) = job_row(&bench.pool, "j-brk").await;
    assert_eq!(state, "done");
    teardown_db(&bench.db_name).await;
}

/// Le Fatal RÉSEAU observé ouvre le breaker : la 1ʳᵉ analyse d'une panne
/// converge `error` vite (design §A), la FILE reste protégée (2ᵉ analyse
/// jamais claimée tant que la sonde échoue).
#[tokio::test]
async fn fatal_reseau_ouvre_le_breaker_et_protege_la_file() {
    let Some(bench) = bench_ollama("http://127.0.0.1:1").await else { return };
    insert_analysis(&bench.pool, "a-p1").await;
    insert_job(&bench.pool, "j-p1", "a-p1").await;
    backdate_job(&bench.pool, "j-p1").await;
    register_source(&bench.state, "a-p1");
    insert_analysis(&bench.pool, "a-p2").await;
    insert_job(&bench.pool, "j-p2", "a-p2").await;
    backdate_job(&bench.pool, "j-p2").await;
    register_source(&bench.state, "a-p2");

    // 1ʳᵉ analyse : Fatal réseau → error immédiat + breaker ouvert.
    let traite = run_once(
        &bench.state,
        Arc::new(StubProcessor {
            mode: StubMode::Fatal("ollama_injoignable : connexion refusée (stub)".into()),
        }),
    )
    .await;
    assert!(traite);
    let (status, _, _, _) = analysis_row(&bench.pool, "a-p1").await;
    assert_eq!(status, "error", "la 1ʳᵉ analyse converge error vite");
    assert!(bench.state.ollama_breaker.est_ouvert(), "Fatal réseau → breaker");

    // 2ᵉ tick : breaker ouvert + sonde KO → la file n'est PAS brûlée.
    let traite = run_once(
        &bench.state,
        Arc::new(StubProcessor {
            mode: StubMode::Succes,
        }),
    )
    .await;
    assert!(!traite, "breaker ouvert : aucun claim tant que la sonde échoue");
    let (state, attempts, _) = job_row(&bench.pool, "j-p2").await;
    assert_eq!(state, "pending", "la file attend la reprise du service");
    assert_eq!(attempts, 0);
    teardown_db(&bench.db_name).await;
}
