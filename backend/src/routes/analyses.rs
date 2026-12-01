// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! API M2M analyses (Task 8, plan 2026-11-23-doc-ia-v0.1, spec §5) —
//! `/api/v1/analyses` :
//!
//! - `POST` multipart champ `file` (binaire) + champ `profile` (JSON
//!   string) : le fichier est STREAMÉ vers un temporaire au fil des chunks
//!   (`field.chunk()` — jamais `bytes()` : les octets ne passent jamais par
//!   la RAM, pattern ged-am FIX I-1) ; dépassement de
//!   `DOCIA_MAX_FILE_BYTES` → 413 SANS lire la suite du flux. Profil
//!   absent/illisible/invalidé par [`crate::validation::validate_profile`]
//!   → 422 `{error}`. OK → INSERT analyses (`pending`, processor posé depuis
//!   la config) + INSERT jobs DANS LA MÊME TRANSACTION (jamais d'analyse
//!   orpheline sans job), puis chemin du fichier enregistré dans
//!   [`AppState::temp_paths`] → 202 `{id, status:"pending"}` ;
//! - `GET /{id}` → 200 `{id, status, processor, result, error, created_at,
//!   finished_at}` (`result` = JSONB fusionné texte + propositions, ruling 5)
//!   ; inconnu → 404 ;
//! - auth (ruling 3) : `require_service_account()` en `route_layer` + garde
//!   [`hub_client::auth::ServiceAccountGuard`] sur chaque handler — token
//!   service-account M2M exigé (401 sans/avec token invalide, 403 pour un
//!   token utilisateur). Le socle expose le gate exact : aucun test
//!   `sub`/rôle fait maison ;
//! - cycle de vie du fichier (ruling E-①) : temporaire STABLE
//!   ([`tempfile::Builder::keep`] — jamais supprimé par un Drop prématuré),
//!   chemin publié dans `temp_paths` APRÈS le commit ; la suppression est le
//!   fait du worker à l'état terminal. Toute erreur de validation/DB avant
//!   publication → purge immédiate par la route (`purger_fichier`) : le
//!   worker ne connaîtra jamais un fichier orphelin.
//!
//! Limitation v0.1 (ruling E-① assumé) : la carte `temp_paths` est en
//! mémoire — après restart, les jobs non-terminaux convergent
//! `fichier_source_introuvable` (reset orphelins → error propre).

use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::multipart::Field;
use axum::extract::{DefaultBodyLimit, Multipart, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use tracing::{debug, error, info, warn};

use hub_client::auth::{require_service_account, ServiceAccountGuard};

use crate::state::AppState;
use crate::types::Profile;
use crate::validation::validate_profile;

/// Marge au-dessus de la limite MÉTIER pour le CORPS total (boundaries
/// multipart, en-têtes, champ profile). Task 5 (plan 2026-12-01-console-
/// admin, spec §5.3) : cette couche axum est posée au PLAFOND DUR (borne
/// haute de la plage de validation) — elle ne fait qu'empêcher la limite
/// axum par défaut de tronquer un upload légitime ; la limite MÉTIER
/// effective (413) est appliquée au fil des chunks depuis le SNAPSHOT
/// runtime : hausse comme baisse efficaces à chaud, dans les limites du
/// plafond (au-delà : redéploiement, documenté dans l'UI Réglages).
const MARGE_MULTIPART_BYTES: u64 = 1_048_576;
/// Plafond dur de `DOCIA_MAX_FILE_BYTES` (500 Mo, borne haute du CATALOG).
const PLAFOND_MAX_FILE_BYTES: u64 = 524_288_000;

/// Routeur analyses — gating service-account sur les deux endpoints.
pub fn router(state: Arc<AppState>) -> Router {
    let limite_corps = PLAFOND_MAX_FILE_BYTES.saturating_add(MARGE_MULTIPART_BYTES);
    Router::new()
        .route("/api/v1/analyses", post(create_analysis))
        .route("/api/v1/analyses/{id}", get(get_analysis))
        // Ruling 3 : endpoints M2M — token service-account exigé (le gate
        // répond AVANT tout accès au body : extracteurs dans l'ordre).
        .route_layer(Extension(require_service_account()))
        .layer(DefaultBodyLimit::max(
            usize::try_from(limite_corps).unwrap_or(usize::MAX),
        ))
        .with_state(state)
}

// ---------------------------------------------------------------------------
// Helpers — erreurs {error} + purge best-effort
// ---------------------------------------------------------------------------

/// Réponse d'erreur API v0.1 : `{ "error": <message> }` (shape ruling 4).
fn erreur(status: StatusCode, message: impl std::fmt::Display) -> Response {
    (status, Json(json!({ "error": message.to_string() }))).into_response()
}

fn db_error(context: &str, err: sqlx::Error) -> Response {
    error!("❌ {context} : {err}");
    erreur(
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("Opération impossible : {err}"),
    )
}

/// Suppression best-effort d'un fichier temporaire jamais publié au worker
/// (validation refusée, échec DB…) — erreur loggée, non fatale ; absent =
/// déjà parti, rien à logguer.
async fn purger_fichier(path: &std::path::Path) {
    match tokio::fs::remove_file(path).await {
        Ok(()) => debug!("🗑️ Fichier source {} purgé (upload non publié)", path.display()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => warn!(
            "⚠️ Purge du fichier source {} impossible (non fatale) : {err}",
            path.display()
        ),
    }
}

// ---------------------------------------------------------------------------
// POST /api/v1/analyses — upload multipart STREAMÉ
// ---------------------------------------------------------------------------

/// Stream UNE part `file` vers un temporaire STABLE (ruling E-①) : chunk par
/// chunk (`field.chunk()`), compteur d'octets incrémental, 413 dès le
/// dépassement (abort early : la suite du flux n'est PAS lue). Cleanup
/// désactivé : le fichier SURVIT au drop du handle — aucun Drop prématuré ne
/// peut le supprimer ; sa purge est le fait explicite du worker (état
/// terminal) ou de la route (erreur avant publication). Retourne le chemin
/// publié.
async fn streamer_fichier(mut field: Field<'_>, max_size: u64) -> Result<PathBuf, Response> {
    let temp = match tempfile::Builder::new()
        .prefix(".docia-upload-")
        // Ruling E-① : fichier STABLE — jamais supprimé par un Drop
        // prématuré (`disable_cleanup` = `keep`, API non dépréciée). La
        // suppression est le fait EXPLICITE du worker (état terminal) ou
        // de la route (erreur avant publication).
        .disable_cleanup(true)
        .tempfile()
    {
        Ok(temp) => temp,
        Err(err) => {
            error!("❌ Fichier temporaire impossible : {err}");
            return Err(erreur(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Écriture du fichier source impossible",
            ));
        }
    };
    // Purge locale des branches d'erreur : le handle droppé ne supprime RIEN
    // (keep true) — la purge doit être explicite sur chaque sortie en erreur.
    macro_rules! purger_et_erreur {
        ($status:expr, $message:expr) => {{
            let path = temp.path().to_path_buf();
            drop(temp);
            purger_fichier(&path).await;
            return Err(erreur($status, $message));
        }};
    }

    let mut size_bytes: u64 = 0;
    loop {
        match field.chunk().await {
            Ok(Some(chunk)) => {
                size_bytes = size_bytes.saturating_add(chunk.len() as u64);
                if size_bytes > max_size {
                    let nom = field.file_name().unwrap_or_default();
                    let mo = size_bytes as f64 / 1_048_576.0;
                    let max_mo = max_size as f64 / 1_048_576.0;
                    purger_et_erreur!(
                        StatusCode::PAYLOAD_TOO_LARGE,
                        format!("Fichier trop volumineux : {nom} ({mo:.1} Mo, maximum {max_mo:.0} Mo)")
                    );
                }
                if let Err(err) = temp.as_file().write_all(&chunk) {
                    error!("❌ Écriture chunk temporaire : {err}");
                    purger_et_erreur!(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Écriture du fichier source impossible"
                    );
                }
            }
            Ok(None) => break,
            Err(err) => {
                error!("❌ Lecture fichier multipart : {err}");
                purger_et_erreur!(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "Requête multipart invalide"
                );
            }
        }
    }
    debug!(
        "📎 Part 'file' streamée : {size_bytes} octets → {}",
        temp.path().display()
    );
    Ok(temp.path().to_path_buf())
}

/// Parse le champ `profile` (JSON string) → (Value pour le bind SQL,
/// [`Profile`] pour la validation) — 422 `{error}` sur JSON illisible.
/// NB : `Profile` n'est pas `Serialize` (Task 2, entrée only) — on bind la
/// Value parsée telle quelle, pas une re-sérialisation.
fn parser_profil(raw: &str) -> Result<(Value, Profile), Response> {
    let valeur: Value = serde_json::from_str(raw).map_err(|err| {
        erreur(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("Profil invalide : {err}"),
        )
    })?;
    let profile: Profile = serde_json::from_value(valeur.clone()).map_err(|err| {
        erreur(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("Profil invalide : {err}"),
        )
    })?;
    Ok((valeur, profile))
}

/// POST /api/v1/analyses — multipart `file` + `profile`, 202 async (le
/// traitement est asynchrone par design : le résultat arrive via GET).
/// Task 5 (plan 2026-12-01-console-admin) : la limite de taille est lue du
/// SNAPSHOT runtime (hot-reload) et le `sub` du token service-account est
/// tracé en `analyses.requested_by` (console : colonne Appelant).
async fn create_analysis(
    State(state): State<Arc<AppState>>,
    guard: ServiceAccountGuard,
    mut multipart: Multipart,
) -> Response {
    let max = state.settings_snapshot().docia_max_file_bytes;
    let requested_by = guard.payload().sub.clone();
    let mut fichier: Option<PathBuf> = None;
    let mut profile_raw: Option<String> = None;

    // 1. Lecture des parties (ordre libre — champ `file` streamé sur disque,
    //    champ `profile` lu en mémoire : JSON borné par la limite du corps).
    loop {
        let field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(err) => {
                error!("❌ Multipart invalide : {err}");
                if let Some(path) = &fichier {
                    purger_fichier(path).await;
                }
                return erreur(StatusCode::UNPROCESSABLE_ENTITY, "Requête multipart invalide");
            }
        };
        match field.name().unwrap_or_default() {
            "file" => match streamer_fichier(field, max).await {
                Ok(path) => {
                    // Part `file` dupliquée (hors contrat v0.1) : dernier
                    // gagnant, le fichier précédent est purgé — jamais de
                    // temporaire orphelin sur disque.
                    if let Some(ancien) = fichier.replace(path) {
                        purger_fichier(&ancien).await;
                    }
                }
                Err(response) => {
                    if let Some(path) = &fichier {
                        purger_fichier(path).await;
                    }
                    return response;
                }
            },
            "profile" => match field.text().await {
                Ok(texte) => profile_raw = Some(texte),
                Err(err) => {
                    error!("❌ Lecture champ profile : {err}");
                    if let Some(path) = &fichier {
                        purger_fichier(path).await;
                    }
                    return erreur(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "Requête multipart invalide",
                    );
                }
            },
            // Champ inconnu : ignoré (contrat v0.1 = file + profile).
            _ => {}
        }
    }

    // 2. Complétude (422 `{error}` — jamais d'INSERT partiel).
    let Some(path) = fichier else {
        return erreur(StatusCode::UNPROCESSABLE_ENTITY, "Champ 'file' requis");
    };
    let Some(profile_raw) = profile_raw else {
        purger_fichier(&path).await;
        return erreur(StatusCode::UNPROCESSABLE_ENTITY, "Champ 'profile' requis");
    };
    let (profile_value, profile) = match parser_profil(&profile_raw) {
        Ok(paire) => paire,
        Err(response) => {
            purger_fichier(&path).await;
            return response;
        }
    };
    if let Err(message) = validate_profile(&profile) {
        purger_fichier(&path).await;
        return erreur(StatusCode::UNPROCESSABLE_ENTITY, message);
    }

    // 3. INSERT analyses + jobs DANS LA MÊME TRANSACTION : jamais d'analyse
    //    orpheline sans job (elle resterait `pending` pour toujours).
    let analysis_id = uuid::Uuid::new_v4().to_string();
    let job_id = uuid::Uuid::new_v4().to_string();
    let mut tx = match state.pool().begin().await {
        Ok(tx) => tx,
        Err(err) => {
            purger_fichier(&path).await;
            return db_error("Ouverture transaction analyses", err);
        }
    };
    if let Err(err) =
        sqlx::query("INSERT INTO analyses (id, processor, profile, requested_by) VALUES ($1, $2, $3::jsonb, $4)")
            .bind(&analysis_id)
            .bind(&state.cfg.docia_processor)
            .bind(&profile_value)
            .bind(&requested_by)
            .execute(&mut *tx)
            .await
    {
        purger_fichier(&path).await;
        return db_error("Insertion analyse", err);
    }
    if let Err(err) = sqlx::query("INSERT INTO jobs (id, analysis_id) VALUES ($1, $2)")
        .bind(&job_id)
        .bind(&analysis_id)
        .execute(&mut *tx)
        .await
    {
        purger_fichier(&path).await;
        return db_error("Insertion job", err);
    }
    if let Err(err) = tx.commit().await {
        purger_fichier(&path).await;
        return db_error("Commit analyses", err);
    }

    // 4. Publication du chemin APRÈS le commit (le worker ne peut réclamer
    //    un fichier que pour une analyse réellement en file). Ruling E-① :
    //    le fichier reste en place — sa suppression est le fait du worker
    //    à l'état terminal.
    state
        .temp_paths
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(analysis_id.clone(), path);
    info!("📥 Analyse {analysis_id} soumise ({job_id}) — processor {}", state.cfg.docia_processor);
    (StatusCode::ACCEPTED, Json(json!({ "id": analysis_id, "status": "pending" }))).into_response()
}

// ---------------------------------------------------------------------------
// GET /api/v1/analyses/{id}
// ---------------------------------------------------------------------------

/// GET /api/v1/analyses/{id} — 200 `{id, status, processor, result, error,
/// created_at, finished_at}` (`result` = JSONB stocké : texte + propositions
/// fusionnés, ruling 5) | 404 inconnu.
async fn get_analysis(
    State(state): State<Arc<AppState>>,
    Path(analysis_id): Path<String>,
    _guard: ServiceAccountGuard,
) -> Response {
    let row = sqlx::query_as::<
        _,
        (
            String,
            Option<String>,
            Option<Value>,
            Option<String>,
            DateTime<Utc>,
            Option<DateTime<Utc>>,
        ),
    >(
        "SELECT status, processor, result, error, created_at, finished_at \
         FROM analyses WHERE id = $1",
    )
    .bind(&analysis_id)
    .fetch_optional(state.pool())
    .await;
    match row {
        Err(err) => db_error("Lecture analyse", err),
        Ok(None) => erreur(StatusCode::NOT_FOUND, "Analyse introuvable"),
        Ok(Some((status, processor, result, erreur_msg, created_at, finished_at))) => {
            Json(json!({
                "id": analysis_id,
                "status": status,
                "processor": processor,
                "result": result,
                "error": erreur_msg,
                "created_at": created_at.to_rfc3339(),
                "finished_at": finished_at.map(|t| t.to_rfc3339()),
            }))
            .into_response()
        }
    }
}
