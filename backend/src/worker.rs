// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Worker doc-ia (Task 6, plan 2026-11-23-doc-ia-v0.1) — file d'analyses
//! en PostgreSQL, entièrement en fond (miroir `worker.rs` ged-am,
//! référence du parc) :
//!
//! 1. boot : jobs `running` orphelins d'un crash → `pending`
//!    ([`reset_orphans`]) puis PREMIER passage du sweep rétention —
//!    stateless, rejoué toutes les 24 h ;
//! 2. claim d'UN job ([`claim_job`] : `FOR UPDATE SKIP LOCKED` — deux
//!    workers concurrents ne prennent JAMAIS le même job) : `state=
//!    'pending' AND next_attempt_at <= now()`, l'analyse passe `running`
//!    et le chemin source est LU dans [`AppState::temp_paths`] (clone —
//!    ruling D-③ du fix round 1 : l'entrée n'est retirée qu'à l'état
//!    terminal, où le fichier source est AUSSI supprimé — ruling E-①) ;
//! 3. traitement ([`run_once`]) : le [`Processor`] reçoit le chemin, le
//!    token d'annulation du registre (Task 3, plan 2026-12-14) et le
//!    SNAPSHOT runtime, retourne texte + propositions
//!    ([`ProcessorOutput`]) persistés TOUS LES DEUX dans le JSONB
//!    `analyses.result` (ruling 5), ou [`ProcessorError::Skipped`]
//!    (format non analysable → status `skipped`, état final normal) ;
//!    plan 2026-12-14 : [`ProcessorError::Fatal`] (échec systématique :
//!    Ollama down, 5xx, modèle absent, timeout sans modèle chargé) →
//!    `error` immédiat SANS retry + breaker ouvert ; [`ProcessorError::
//!    Cancelled`] → `cancelled` (token retiré) ; `Other`/panic → retry 3
//!    tentatives backoff `attempts × 10 s` puis `error` définitif. Le
//!    passage complet est enveloppé d'un BUDGET wall-clock
//!    (`docia_analysis_budget_secs`, défaut 450 s → `Fatal budget_depasse`) ;
//! 4. sleep 2 s, sweep rétention quotidien (analyses
//!    `done/error/skipped/cancelled` au-delà de
//!    `DOCIA_RESULT_RETENTION_DAYS` → DELETE, jobs liés d'abord).
//!
//! La boucle est panic-free par construction : chaque tick est isolé par
//! [`isolated`] (`catch_unwind`, pattern ged-am) ET la panic du processeur
//! est convertie en [`ProcessorError::Other`] — aucune panic ne traverse,
//! le worker ne crash jamais.

use std::fmt;
use std::panic::AssertUnwindSafe;
use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures_util::FutureExt;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info, warn};

use crate::extraction::truncate_text;
use crate::ollama::OllamaClient;
use crate::settings::RuntimeSettings;
use crate::state::AppState;
use crate::types::{AnalysisResult, Profile};

/// Tentatives maximum d'un job avant `state='error'` (spec §6.1 : retries).
const MAX_ATTEMPTS: i32 = 3;
/// Intervalle de poll de la file (plan Task 6 : 2 s).
const POLL_INTERVAL: Duration = Duration::from_secs(2);
/// Intervalle du sweep rétention (purge quotidienne — boot puis 24 h).
const SWEEP_INTERVAL: Duration = Duration::from_secs(24 * 3600);
/// Secondes de backoff par tentative (`attempts × 10 s`, plan Task 6).
const BACKOFF_SECS_PAR_TENTATIVE: i32 = 10;

// ---------------------------------------------------------------------------
// Contrat processeur (implémenté par processor.rs Task 7, injecté par Task 8)
// ---------------------------------------------------------------------------

/// Sortie d'un processeur : propositions structurées ET texte extrait —
/// le worker les fusionne dans le JSONB `analyses.result`
/// (`{"text": …, "classification": …, "fields": …, "warnings": […]}`,
/// simple à relire côté apps appelantes, ruling 5 du dispatch Lot D).
#[derive(Debug, Clone)]
pub struct ProcessorOutput {
    /// Propositions (déjà passées par la garde anti-hallucination côté
    /// processeur).
    pub result: AnalysisResult,
    /// Texte extrait du document (le worker le tronque à
    /// `DOCIA_TEXT_MAX_BYTES` avant persistance).
    pub text: String,
}

/// Échec d'un processeur : `Skipped` = format non analysable (état final
/// normal `skipped`), `Fatal` = incident NON transitoire (échec
/// systématique : Ollama injoignable, 5xx, modèle absent, timeout sans
/// modèle chargé, budget dépassé → état final `error` immédiat, AUCUN
/// retry), `Cancelled` = annulation utilisateur → état final `cancelled`,
/// `Other` = incident potentiellement transitoire (retry ×3 puis `error`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessorError {
    /// Raison stable posée en base, ex. `format_non_supporte`.
    Skipped(String),
    /// Raison stable préfixée (consts `FATAL_*`) + diagnostic — plan
    /// 2026-12-14, design §A : 1 tentative au lieu de 3 sur les échecs
    /// systématiques.
    Fatal(String),
    /// Annulation utilisateur (route cancel → token) : convergence
    /// `cancelled`, ni erreur ni retry.
    Cancelled,
    /// Incident (extraction impossible, réponse LLM illisible…) → retry
    /// puis `error` (comportement historique, inchangé).
    Other(String),
}

/// Préfixes stables des raisons `Fatal` (posés en base, matchés par le
/// breaker — [`crate::state::OllamaBreaker`] et `raison_breaker`).
pub const FATAL_OLLAMA_INJOIGNABLE: &str = "ollama_injoignable";
pub const FATAL_OLLAMA_5XX: &str = "ollama_5xx";
pub const FATAL_OLLAMA_4XX: &str = "ollama_4xx";
pub const FATAL_TIMEOUT_SANS_MODELE: &str = "timeout_llm_sans_modele";
pub const FATAL_BUDGET: &str = "budget_depasse";

impl fmt::Display for ProcessorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProcessorError::Skipped(raison) => write!(f, "format non analysable : {raison}"),
            ProcessorError::Fatal(raison) => write!(f, "{raison}"),
            ProcessorError::Cancelled => write!(f, "analyse annulée par l'utilisateur"),
            ProcessorError::Other(raison) => write!(f, "{raison}"),
        }
    }
}

/// Contrat d'un processeur d'analyse (spec §6.1) — le registre est
/// sélectionné par `DOCIA_PROCESSOR` côté main (Task 8) ; le contrat API
/// n'en dépend jamais. `#[async_trait]` : le trait reste dyn-compatible
/// pour `Arc<dyn Processor>` (même pattern que les traits socle M2M/outbox).
#[async_trait]
pub trait Processor: Send + Sync {
    /// Traite une analyse. `settings` = SNAPSHOT runtime (clone possession
    /// du worker, Task 4 plan 2026-12-01-console-admin) — aucun réglage
    /// figé au boot ici : modèle, température, timeout, seuils OCR/vision
    /// et prompt sont lus à CHAQUE traitement (hot-reload, spec §5.3).
    /// `cancel` = token d'annulation (Task 3, plan 2026-12-14) : `None` en
    /// l'absence de demande — le processeur le teste aux checkpoints et
    /// interrompt l'appel LLM en vol (`select!`).
    async fn process(
        &self,
        analysis_id: &str,
        profile: &Profile,
        temp_path: &Path,
        settings: &RuntimeSettings,
        cancel: Option<&CancellationToken>,
    ) -> Result<ProcessorOutput, ProcessorError>;
}

// ---------------------------------------------------------------------------
// Boucle — spawn, isolation panic, reset orphelins, sweep rétention
// ---------------------------------------------------------------------------

/// Démarre la boucle du worker en tâche de fond — no-op si
/// `DOCIA_WORKER_ENABLED=0` (main.rs garde la main sur l'activation ;
/// parité `GED_WORKER_ENABLED` ged-am).
pub fn spawn(state: Arc<AppState>, processor: Arc<dyn Processor>) {
    if std::env::var("DOCIA_WORKER_ENABLED").unwrap_or_else(|_| "1".to_string()) == "0" {
        info!("worker doc-ia désactivé (DOCIA_WORKER_ENABLED=0)");
        return;
    }
    tokio::spawn(async move { worker_loop(state, processor).await });
}

/// Exécute un future en ISOLANT une éventuelle panic (pattern ged-am) :
/// log + `None`, jamais de propagation — la boucle et le sweep repartent
/// au tick suivant.
async fn isolated<T>(future: AssertUnwindSafe<impl Future<Output = T>>) -> Option<T> {
    match future.catch_unwind().await {
        Ok(value) => Some(value),
        Err(payload) => {
            let message = panic_message(&payload);
            error!("💥 Panic isolée dans le worker — boucle poursuivie : {message}");
            None
        }
    }
}

/// Message d'une panic (payload `&str` | `String` | autre, jamais de panic
/// en le lisant).
fn panic_message(payload: &Box<dyn std::any::Any + Send>) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|message| (*message).to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "panic sans message".to_string())
}

/// Boucle infinie du worker : reset orphelins + premier sweep au boot,
/// puis claim/traitement/sleep, sweep re-déclenché toutes les 24 h.
async fn worker_loop(state: Arc<AppState>, processor: Arc<dyn Processor>) {
    info!("worker doc-ia démarré (poll {POLL_INTERVAL:?})");

    // Jobs `running` restés d'un crash précédent → `pending` : un job
    // interrompu en vol est rejoué au boot (le traitement est idempotent :
    // le résultat final écrase l'ancien).
    if let Err(err) = reset_orphans(state.pool()).await {
        error!("❌ Reset jobs orphelins : {err}");
    }

    // Premier passage immédiat, puis toutes les 24 h.
    let mut last_sweep = Instant::now();
    sweep_run(&state).await;

    loop {
        // Réglages : réconciliation paresseuse si mode dégradé (no-op si le
        // flag est bas — un simple AtomicBool check par tick, spec §5.2).
        // M-3 (revue mineurs) : isolée comme les autres ticks — un jour un
        // parsing ajouté dans apply_db_overrides ne doit pas tuer le worker
        // silencieusement.
        let _ = isolated(AssertUnwindSafe(crate::settings::reconcile_if_degraded(
            &state,
        )))
        .await;
        let _ = isolated(AssertUnwindSafe(run_once(
            &state,
            processor.clone(),
        )))
        .await;
        tokio::time::sleep(POLL_INTERVAL).await;
        if last_sweep.elapsed() >= SWEEP_INTERVAL {
            let _ = isolated(AssertUnwindSafe(sweep_run(&state))).await;
            last_sweep = Instant::now();
        }
    }
}

/// Sweep horodaté « maintenant » (wrapper de boucle ; les tests appellent
/// [`sweep_retention`] avec la base en config).
async fn sweep_run(state: &Arc<AppState>) {
    let purged = sweep_retention(state).await;
    if purged > 0 {
        info!("🧹 Sweep rétention : {purged} analyse(s) purgée(s)");
    }
}

/// Reset des jobs `running` orphelins d'un crash (→ `pending`, immédiatement
/// re-claimables). `pub` : appelé au boot ET directement par le harness.
pub async fn reset_orphans(pool: &sqlx::PgPool) -> Result<u64, sqlx::Error> {
    sqlx::query("UPDATE jobs SET state='pending', updated_at=NOW() WHERE state='running'")
        .execute(pool)
        .await
        .map(|result| result.rows_affected())
}

// ---------------------------------------------------------------------------
// Claim + cycle unitaire
// ---------------------------------------------------------------------------

/// UN cycle de la boucle : réglages snapshot → pause éventuelle → claim
/// d'UN job + traitement complet. Retourne true si un job a été traité.
/// `pub` : run « manuel de la boucle » des tests (production : [`spawn`]
/// seul).
pub async fn run_once(state: &Arc<AppState>, processor: Arc<dyn Processor>) -> bool {
    // Snapshot runtime en tête de tick (Task 4) — clone possédé, jamais de
    // guard across `.await` ; la pause (`docia_worker_enabled=false`,
    // pilotable en console) saute le claim : les jobs restent `pending`,
    // le POST M2M reste accepté et se traitera à la reprise.
    let settings = state.settings_snapshot();
    if !settings.docia_worker_enabled {
        return false;
    }
    // Circuit breaker (Task 6, plan 2026-12-14 — failure-driven : le
    // breaker ne s'ouvre QUE sur un échec IA observé, cf. raison_breaker).
    // Ouvert → sonde courte throttlée 10 s ; KO → ce tick ne claim PAS :
    // les jobs restent `pending`, tentatives intactes, reprise automatique.
    if state.ollama_breaker.est_ouvert() && !sonde_ollama(state, &settings).await {
        return false;
    }
    let Some((job_id, analysis_id, attempts)) = claim_job(state).await else {
        return false;
    };
    process_job(state, processor, &job_id, &analysis_id, attempts, &settings).await;
    true
}

/// Sonde Ollama du breaker (Task 6, plan 2026-12-14) : GET `/api/tags`
/// (5 s). KO → breaker maintenu ouvert (« panne ») ; modèle actif absent
/// → « modele_absent » (faute de frappe sur le réglage — les jobs
/// attendent la correction, aucune analyse erronée) ; OK + modèle présent
/// → breaker refermé, reprise immédiate. `false` = ne pas claim ce tick.
async fn sonde_ollama(state: &Arc<AppState>, settings: &RuntimeSettings) -> bool {
    if !state.ollama_breaker.sonde_autorisee() {
        return false;
    }
    state.ollama_breaker.noter_sonde();
    let client = OllamaClient::from_cfg(&state.cfg);
    match client.list_models().await {
        Err(err) => {
            warn!("🔌 Breaker Ollama : sonde KO (panne) : {err}");
            state.ollama_breaker.ouvrir("panne");
            false
        }
        Ok(installed) => {
            if crate::ollama::nom_present(&installed, &settings.docia_model) {
                info!(
                    "🔌 Breaker Ollama refermé : service de retour (modèle actif présent)"
                );
                state.ollama_breaker.fermer();
                true
            } else {
                warn!(
                    "🔌 Breaker Ollama : modèle actif « {} » absent d'Ollama — \
                     analyses en attente de correction du réglage",
                    settings.docia_model
                );
                state.ollama_breaker.ouvrir("modele_absent");
                false
            }
        }
    }
}

/// Claim EXCLUSIF d'UN job claimable — SQL canonique du plan :
/// `FOR UPDATE SKIP LOCKED` sur `state='pending' AND next_attempt_at <=
/// now()` (exclusif entre workers concurrents ; un job re-queué n'est pas
/// re-claimable avant la fin de son backoff). L'analyse liée passe
/// `running`. Retourne `(job_id, analysis_id, attempts)` — `attempts` est
/// la valeur AU MOMENT du claim (incrémentée par le traitement des échecs,
/// pas le claim).
async fn claim_job(
    state: &Arc<AppState>,
) -> Option<(String, String, i32)> {
    let row = sqlx::query_as::<_, (String, String, i32)>(
        "UPDATE jobs SET state='running', updated_at=NOW() WHERE id = (\
             SELECT id FROM jobs \
             WHERE state='pending' AND next_attempt_at <= NOW() \
             ORDER BY next_attempt_at, id LIMIT 1 FOR UPDATE SKIP LOCKED\
         ) RETURNING id, analysis_id, attempts",
    )
    .fetch_optional(state.pool())
    .await;
    let (job_id, analysis_id, attempts) = match row {
        Ok(Some(row)) => row,
        Ok(None) => return None,
        Err(err) => {
            error!("❌ Claim job : {err}");
            return None;
        }
    };
    debug!("job {job_id} réclamé (analyse {analysis_id}, tentative {})", attempts + 1);
    if let Err(err) =
        sqlx::query("UPDATE analyses SET status='running', updated_at=NOW() WHERE id = $1")
            .bind(&analysis_id)
            .execute(state.pool())
            .await
    {
        error!("❌ Analyse {analysis_id} : passage 'running' impossible : {err}");
    }
    Some((job_id, analysis_id, attempts))
}

/// Traitement complet d'un job réclamé — la séquence temp_paths → analyse
/// → permis → processeur → persistance. Aucune panic n'en sort (celle du
/// processeur est convertie en [`ProcessorError::Other`]).
async fn process_job(
    state: &Arc<AppState>,
    processor: Arc<dyn Processor>,
    job_id: &str,
    analysis_id: &str,
    attempts: i32,
    settings: &RuntimeSettings,
) {
    // 1. Lecture du chemin source — ruling D-③ : le claim CLONE l'entrée
    //    (PAS de retrait) ; la source survit ainsi aux attempts
    //    intermédiaires et chaque retry re-copie le fichier (échecs
    //    transitoires, ex. Ollama à froid — spec §10). Le retrait n'a lieu
    //    qu'à l'état terminal ([`retirer_chemin_source`] : done / skipped /
    //    error après épuisement des retries). Entrée absente = fichier
    //    jamais écrit (crash entre POST et écriture…) → abandon SANS
    //    retry : le fichier ne réapparaîtra pas.
    let temp_path = state
        .temp_paths
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(analysis_id)
        .cloned();
    let Some(temp_path) = temp_path else {
        abandon_job(state, job_id, analysis_id, "fichier_source_introuvable").await;
        return;
    };

    // 2. Profil de l'analyse (validé côté API à l'INSERT, Task 8). Analyse
    //    disparue (purge concurrente) → job terminé sans rien toucher.
    let row = sqlx::query_as::<_, (Value,)>(
        "SELECT profile FROM analyses WHERE id = $1",
    )
    .bind(analysis_id)
    .fetch_optional(state.pool())
    .await;
    let profile = match row {
        Ok(Some((valeur,))) => valeur,
        Ok(None) => {
            warn!("⚠️ Job {job_id} : analyse {analysis_id} introuvable — job terminé");
            let _ = complete_job(state, job_id).await;
            return;
        }
        Err(err) => {
            fail_job(state, job_id, analysis_id, attempts, &format!("lecture analyse : {err}"))
                .await;
            return;
        }
    };
    let profile: Profile = match serde_json::from_value(profile) {
        Ok(profile) => profile,
        Err(err) => {
            fail_job(state, job_id, analysis_id, attempts, &format!("profil illisible : {err}"))
                .await;
            return;
        }
    };

    // 3. Permis de concurrence (`DOCIA_MAX_CONCURRENT_ANALYSES`, ruling 3).
    let _permit = match state.semaphore.clone().acquire_owned().await {
        Ok(permit) => permit,
        Err(err) => {
            fail_job(state, job_id, analysis_id, attempts, &format!("permis de concurrence : {err}"))
                .await;
            return;
        }
    };

    // 4. Processeur — panic convertie en Other (jamais de traversée). Le
    //    snapshot runtime est passé tel quel (hot-reload, spec §5.3) ; le
    //    token d'annulation du registre, s'il existe (Task 3, plan
    //    2026-12-14), est transmis au processeur (checkpoints + select!).
    //    BUDGET (plan 2026-12-14, design §C) : le passage complet est
    //    enveloppé d'un timeout wall-clock — extraction OCR interminable
    //    comme appel LLM suspendu convergent `Fatal budget_depasse`.
    let cancel = state.token_de(analysis_id);
    let budget = Duration::from_secs(settings.docia_analysis_budget_secs);
    let outcome = tokio::time::timeout(
        budget,
        AssertUnwindSafe(processor.process(
            analysis_id,
            &profile,
            &temp_path,
            settings,
            cancel.as_deref(),
        ))
        .catch_unwind(),
    )
    .await;
    let resultat = match outcome {
        Err(_elapsed) => Err(ProcessorError::Fatal(format!(
            "{FATAL_BUDGET} : budget d'analyse dépassé ({} s — réglage \
             docia_analysis_budget_secs)",
            budget.as_secs()
        ))),
        Ok(Ok(resultat)) => resultat,
        Ok(Err(payload)) => Err(ProcessorError::Other(format!(
            "panic du processeur : {}",
            panic_message(&payload)
        ))),
    };

    // 5. Persistance selon l'issue du processeur (ruling 5 + plan
    //    2026-12-14) : chaque finalisation TERMINALE re-vérifie le token
    //    FRAÎCHEMENT (annulation_tardive — revue finale #2 : le token peut
    //    avoir été créé après le claim ET après le dernier checkpoint ;
    //    une analyse annulée en vol ne converge JAMAIS done/error).
    match resultat {
        Ok(output) => {
            persist_success(state, job_id, analysis_id, attempts, &output, settings).await
        }
        Err(ProcessorError::Skipped(raison)) => {
            persist_skipped(state, job_id, analysis_id, &raison).await;
        }
        Err(ProcessorError::Fatal(err)) => {
            if let Some(raison) = raison_breaker(&err) {
                state.ollama_breaker.ouvrir(raison);
                warn!("🔌 Breaker Ollama ouvert ({raison}) : analyse {analysis_id}");
            }
            fail_job_fatal(state, job_id, analysis_id, attempts, &err).await;
        }
        Err(ProcessorError::Cancelled) => {
            persist_cancelled(state, job_id, analysis_id).await;
        }
        Err(ProcessorError::Other(err)) => fail_job(state, job_id, analysis_id, attempts, &err).await,
    }
}

/// Annulation TARDIVE détectée à la persistance (revue finale #2, plan
/// 2026-12-14) : relecture FRAÎCHE du registre — la route cancel peut
/// avoir créé/signalé le token APRÈS le claim et après le dernier
/// checkpoint (course route/worker de quelques lignes). `true` = la
/// finalisation appelante doit diverger vers [`persist_cancelled`].
async fn annulation_tardive(state: &Arc<AppState>, analysis_id: &str) -> bool {
    match state.token_de(analysis_id) {
        Some(token) if token.is_cancelled() => {
            info!("🚫 Analyse {analysis_id} : annulation tardive détectée à la persistance");
            true
        }
        _ => false,
    }
}

/// Succès : `result` JSONB = texte tronqué + propositions fusionnées
/// (ruling 5), status `done`, `finished_at` posé, job `done`. Échec
/// d'écriture → retry standard (le traitement est rejouable : idempotent).
async fn persist_success(
    state: &Arc<AppState>,
    job_id: &str,
    analysis_id: &str,
    attempts: i32,
    output: &ProcessorOutput,
    settings: &RuntimeSettings,
) {
    // Annulation tardive (revue #2) : diverger AVANT le UPDATE done —
    // jamais `done` après un 202 de cancel.
    if annulation_tardive(state, analysis_id).await {
        persist_cancelled(state, job_id, analysis_id).await;
        return;
    }
    let mut result = serde_json::to_value(&output.result).unwrap_or_default();
    result["text"] = json!(truncate_text(&output.text, settings.docia_text_max_bytes));
    let ecrit = sqlx::query(
        "UPDATE analyses SET status='done', result=$2, finished_at=NOW(), updated_at=NOW() \
         WHERE id = $1",
    )
    .bind(analysis_id)
    .bind(&result)
    .execute(state.pool())
    .await;
    if let Err(err) = ecrit {
        fail_job(state, job_id, analysis_id, attempts, &format!("écriture résultat : {err}")).await;
        return;
    }
    // État terminal atteint (done) : retrait de l'entrée temp_paths (D-③)
    // et du token (une annulation perdue n'a plus de portée — revue #2).
    retirer_chemin_source(state, analysis_id).await;
    state.retire_token(analysis_id);
    let _ = complete_job(state, job_id).await;
    info!(
        "📄 Analyse {analysis_id} : {} catégorie(s), {} champ(s) suggéré(s), {} octets de texte",
        output.result.classification.len(),
        output.result.fields.len(),
        output.text.len()
    );
}

/// Format non analysable : `skipped` est un état FINAL normal (jamais un
/// retry) — warning de la raison posé dans `result` JSONB, `finished_at`
/// posé, job `done`.
async fn persist_skipped(state: &Arc<AppState>, job_id: &str, analysis_id: &str, raison: &str) {
    // Annulation tardive (revue #2) : diverger AVANT le UPDATE skipped.
    if annulation_tardive(state, analysis_id).await {
        persist_cancelled(state, job_id, analysis_id).await;
        return;
    }
    let result: AnalysisResult = AnalysisResult {
        warnings: vec![raison.to_string()],
        ..AnalysisResult::default()
    };
    let result = serde_json::to_value(&result).unwrap_or_default();
    if let Err(err) = sqlx::query(
        "UPDATE analyses SET status='skipped', result=$2, finished_at=NOW(), updated_at=NOW() \
         WHERE id = $1",
    )
    .bind(analysis_id)
    .bind(&result)
    .execute(state.pool())
    .await
    {
        error!("❌ Analyse {analysis_id} : écriture 'skipped' impossible : {err}");
    } else {
        // État terminal atteint (skipped) : retrait de l'entrée (D-③) et
        // du token (revue #2).
        retirer_chemin_source(state, analysis_id).await;
        state.retire_token(analysis_id);
    }
    let _ = complete_job(state, job_id).await;
    info!("📄 Analyse {analysis_id} ignorée ({raison}) — état final skipped");
}

/// Retrait de l'entrée `temp_paths` (ruling D-③) : appelé quand l'analyse
/// atteint un état terminal (done / skipped / error après épuisement ou
/// `Fatal` / `cancelled`) — le fichier source ne servira plus. `pub` :
/// aussi appelé par la route cancel sur le chemin `pending` (Task 7, plan
/// 2026-12-14). Le claim, lui, CLONE l'entrée : les attempts
/// intermédiaires la conservent. Ruling E-① : le fichier lui-même est
/// SUPPRIMÉ EN PLUS (`remove_file` best-effort — erreur loggée, non
/// fatale : l'entrée carte est déjà retirée, un échec de purge ne doit pas
/// casser la fin du traitement ; absent = déjà parti, rien à logguer).
pub async fn retirer_chemin_source(state: &Arc<AppState>, analysis_id: &str) {
    let path = state
        .temp_paths
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(analysis_id);
    let Some(path) = path else { return };
    match tokio::fs::remove_file(&path).await {
        Ok(()) => {
            debug!(
                "🗑️ Analyse {analysis_id} : fichier source {} supprimé (état terminal)",
                path.display()
            );
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => warn!(
            "⚠️ Analyse {analysis_id} : suppression du fichier source {} impossible (non fatale) : {err}",
            path.display()
        ),
    }
}

/// Abandon immédiat (fichier source introuvable — ruling D-② conservé) :
/// PAS de retry (le fichier ne réapparaîtra pas), job `error` + analysis
/// `error` avec la raison, `finished_at` posé. Ne survient que si l'entrée
/// est réellement absente au claim (elle n'a jamais été retirée en vol
/// depuis D-③).
async fn abandon_job(state: &Arc<AppState>, job_id: &str, analysis_id: &str, raison: &str) {
    if let Err(err) =
        sqlx::query("UPDATE jobs SET state='error', updated_at=NOW() WHERE id = $1")
            .bind(job_id)
            .execute(state.pool())
            .await
    {
        error!("❌ Job {job_id} : écriture état 'error' impossible : {err}");
    }
    set_analysis_error(state, analysis_id, raison).await;
    error!("❌ Job {job_id} (analyse {analysis_id}) : abandon définitif — {raison}");
}

/// Échec SYSTÉMATIQUE (Task 4, plan 2026-12-14 — `ProcessorError::Fatal`) :
/// PAS de re-queue (retenter à l'identique ne sert à rien — design §A) :
/// job `error` attempts+1 (honnêteté de l'onglet File), analyse `error`
/// + raison, `finished_at` posé, source purgée (état terminal).
async fn fail_job_fatal(
    state: &Arc<AppState>,
    job_id: &str,
    analysis_id: &str,
    attempts: i32,
    err: &str,
) {
    // Annulation tardive (revue #2) : diverger AVANT le UPDATE error —
    // une analyse annulée en vol ne converge JAMAIS `error`.
    if annulation_tardive(state, analysis_id).await {
        persist_cancelled(state, job_id, analysis_id).await;
        return;
    }
    if let Err(db_err) =
        sqlx::query("UPDATE jobs SET state='error', attempts=$2, updated_at=NOW() WHERE id = $1")
            .bind(job_id)
            .bind(attempts + 1)
            .execute(state.pool())
            .await
    {
        error!("❌ Job {job_id} : écriture état 'error' (fatal) impossible : {db_err}");
    }
    set_analysis_error(state, analysis_id, err).await;
    retirer_chemin_source(state, analysis_id).await;
    state.retire_token(analysis_id);
    error!("❌ Job {job_id} (analyse {analysis_id}) : échec systématique (sans retry) : {err}");
}

/// Annulation utilisateur (Task 4, plan 2026-12-14 —
/// `ProcessorError::Cancelled`) : analyse `cancelled` + `finished_at`
/// (result/warnings intacts — une annulation n'est ni une erreur ni un
/// format non analysable), job `cancelled`, source purgée (état terminal
/// cohérent : pas de reprocess d'une annulée), token retiré du registre.
/// Jamais de panic : DB injoignable loggée.
async fn persist_cancelled(state: &Arc<AppState>, job_id: &str, analysis_id: &str) {
    if let Err(err) = sqlx::query(
        "UPDATE analyses SET status='cancelled', finished_at=NOW(), updated_at=NOW() \
         WHERE id = $1",
    )
    .bind(analysis_id)
    .execute(state.pool())
    .await
    {
        error!("❌ Analyse {analysis_id} : écriture état 'cancelled' impossible : {err}");
    } else {
        retirer_chemin_source(state, analysis_id).await;
    }
    if let Err(err) =
        sqlx::query("UPDATE jobs SET state='cancelled', updated_at=NOW() WHERE id = $1")
            .bind(job_id)
            .execute(state.pool())
            .await
    {
        error!("❌ Job {job_id} : écriture état 'cancelled' impossible : {err}");
    }
    state.retire_token(analysis_id);
    info!("🚫 Analyse {analysis_id} annulée par l'utilisateur — état final cancelled");
}

/// Classe d'un échec `Fatal` → ouverture du breaker (Task 4, plan
/// 2026-12-14) : tout prefix IA (`ollama_*`, `timeout_llm_*`) ouvre
/// (« panne », ou « modele_absent » pour le 4xx — ex. `docia_model`
/// erroné) ; `budget_depasse` n'ouvre RIEN (une extraction trop lente ou
/// un document géant n'est pas une panne Ollama) ; prefix inconnu → None
/// (prudence : on n'ouvre pas sur ce qu'on ne reconnaît pas).
fn raison_breaker(err: &str) -> Option<&'static str> {
    if err.starts_with(FATAL_BUDGET) {
        None
    } else if err.starts_with(FATAL_OLLAMA_4XX) {
        Some("modele_absent")
    } else if err.starts_with(FATAL_OLLAMA_INJOIGNABLE)
        || err.starts_with(FATAL_OLLAMA_5XX)
        || err.starts_with(FATAL_TIMEOUT_SANS_MODELE)
    {
        Some("panne")
    } else {
        None
    }
}

/// Job terminé avec succès (`state='done'`).
async fn complete_job(state: &Arc<AppState>, job_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE jobs SET state='done', updated_at=NOW() WHERE id = $1")
        .bind(job_id)
        .execute(state.pool())
        .await
        .map(|_| ())
}

/// Analyse en `error` définitif : message + `finished_at` (jamais de panic :
/// DB injoignable loggée).
async fn set_analysis_error(state: &Arc<AppState>, analysis_id: &str, message: &str) {
    if let Err(err) = sqlx::query(
        "UPDATE analyses SET status='error', error=$2, finished_at=NOW(), updated_at=NOW() \
         WHERE id = $1",
    )
    .bind(analysis_id)
    .bind(message)
    .execute(state.pool())
    .await
    {
        error!("❌ Analyse {analysis_id} : écriture état 'error' impossible : {err}");
    }
}

/// Échec de traitement : `attempts+1` ; en-deçà de [`MAX_ATTEMPTS`] →
/// re-queue `pending` avec backoff `attempts × 10 s` (`next_attempt_at`),
/// analysis laissée `running`, entrée temp_paths INTACTE (D-③ : le retry
/// re-copiera la même source) ; sinon `state='error'` + analysis `error`
/// (message + `finished_at`) + retrait de l'entrée (état terminal). Jamais
/// de panic : DB injoignable loggée, la boucle continue.
async fn fail_job(state: &Arc<AppState>, job_id: &str, analysis_id: &str, attempts: i32, err: &str) {
    let new_attempts = attempts + 1;
    if new_attempts >= MAX_ATTEMPTS {
        // Annulation tardive (revue #2) : diverger AVANT le UPDATE error.
        if annulation_tardive(state, analysis_id).await {
            persist_cancelled(state, job_id, analysis_id).await;
            return;
        }
        if let Err(db_err) =
            sqlx::query("UPDATE jobs SET state='error', attempts=$2, updated_at=NOW() WHERE id = $1")
                .bind(job_id)
                .bind(new_attempts)
                .execute(state.pool())
                .await
        {
            error!("❌ Job {job_id} : écriture état 'error' impossible : {db_err}");
        }
        set_analysis_error(state, analysis_id, err).await;
        // État terminal atteint (error après épuisement) : retrait (D-③)
        // et du token (revue #2).
        retirer_chemin_source(state, analysis_id).await;
        state.retire_token(analysis_id);
        error!(
            "❌ Job {job_id} (analyse {analysis_id}) : échec définitif après \
             {new_attempts} tentatives : {err}"
        );
    } else {
        if let Err(db_err) = sqlx::query(
            "UPDATE jobs SET state='pending', attempts=$2, \
             next_attempt_at = NOW() + make_interval(secs => ($2::int * \
              $3::int)::double precision), updated_at=NOW() WHERE id = $1",
        )
        .bind(job_id)
        .bind(new_attempts)
        .bind(BACKOFF_SECS_PAR_TENTATIVE)
        .execute(state.pool())
        .await
        {
            error!("❌ Job {job_id} : re-queue impossible : {db_err}");
        }
        warn!(
            "⚠️ Job {job_id} : tentative {new_attempts}/{MAX_ATTEMPTS} échouée, \
             re-queue (backoff {}×{BACKOFF_SECS_PAR_TENTATIVE} s) : {err}",
            new_attempts
        );
    }
}

/// Purge rétention (plan Task 6) : analyses `done/error/skipped/cancelled`
/// terminées depuis plus de `DOCIA_RESULT_RETENTION_DAYS` → DELETE. Les
/// jobs liés sont supprimés DANS LA MÊME TRANSACTION, avant les analyses
/// (FK sans CASCADE, migration 100). Stateless — boot puis toutes les 24 h.
/// `finished_at IS NOT NULL` : une analyse finale jamais horodatée n'est
/// JAMAIS purgée (conservatrice). Retourne le nombre d'analyses purgées.
pub async fn sweep_retention(state: &Arc<AppState>) -> usize {
    // Snapshot runtime : la rétention est pilotable à chaud (spec §5.2) —
    // le sweep du jour applique la valeur du jour.
    let retention_days = state
        .settings_snapshot()
        .docia_result_retention_days
        .min(i32::MAX as u64) as i32;
    // `cancelled` inclus (Task 1, plan 2026-12-14) : une analyse annulée
    // est un état terminal à part entière — pas d'accumulation permanente.
    let critere =
        "status IN ('done','error','skipped','cancelled') AND finished_at IS NOT NULL \
         AND finished_at < NOW() - make_interval(days => $1)";
    let mut tx = match state.pool().begin().await {
        Ok(tx) => tx,
        Err(err) => {
            error!("❌ Sweep rétention : transaction impossible : {err}");
            return 0;
        }
    };
    let jobs = sqlx::query(&format!(
        "DELETE FROM jobs WHERE analysis_id IN (SELECT id FROM analyses WHERE {critere})"
    ))
    .bind(retention_days)
    .execute(&mut *tx)
    .await;
    let analyses = sqlx::query(&format!("DELETE FROM analyses WHERE {critere}"))
        .bind(retention_days)
        .execute(&mut *tx)
        .await;
    match (jobs, analyses) {
        (Ok(_), Ok(result)) => {
            if let Err(err) = tx.commit().await {
                error!("❌ Sweep rétention : commit impossible : {err}");
                return 0;
            }
            result.rows_affected() as usize
        }
        (jobs_err, analyses_err) => {
            // Drop du tx = rollback : aucune purge partielle.
            error!(
                "❌ Sweep rétention : suppression impossible (jobs : {:?}, analyses : {:?})",
                jobs_err.map(|_| ()).err(),
                analyses_err.map(|_| ()).err()
            );
            0
        }
    }
}

// ---------------------------------------------------------------------------
// Tests unitaires internes — isolation panic (miroir worker.rs ged-am)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// Une panic dans un tick est ABSORBÉE (pas propagée à la boucle) et
    /// loggée ; un tick sain passe tel quel. Pin structurel de l'isolation
    /// « par tick » exigée par le plan (miroir ged-am).
    #[tokio::test]
    async fn isolated_absorbe_les_panics_et_transmet_les_valeurs() {
        // Silence du hook de panic pour un output de test propre (la panic
        // EST attendue et capturée par catch_unwind).
        let default_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));

        let panicked = isolated(AssertUnwindSafe(async { panic!("boom tick"); })).await;
        let healthy = isolated(AssertUnwindSafe(async { 42u8 })).await;

        // Restaure le hook AVANT tout assert (les asserts peuvent paniquer).
        std::panic::set_hook(default_hook);

        assert!(panicked.is_none(), "panic absorbée : None, jamais propagée");
        assert_eq!(healthy, Some(42), "tick sain transmis intact");
    }
}
