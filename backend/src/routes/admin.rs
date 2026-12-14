// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Admin doc-ia (Task 9, plan 2026-11-23-doc-ia-v0.1) — `/api/v1/models`
//! et `/api/v1/analyses/{id}/reprocess`, gated service-account OU rôle app
//! admin (Task 11 : la console frontend appelle ces endpoints avec le token
//! UTILISATEUR de l'admin — composite parité ged-am `domain.rs`, cf.
//! [`autorise_console`]) :
//!
//! - `GET /api/v1/models` : santé du modèle — GET `{ollama}/api/tags`
//!   ([`crate::ollama::OllamaClient::list_models`]) →
//!   `{active, installed, ollama_ok:true}` ; ollama injoignable → 200
//!   `ollama_ok:false` (STATUT, jamais une erreur HTTP : une sonde de
//!   santé qui casse l'endpoint serait contre-productive, spec §5) ;
//! - `POST /api/v1/analyses/{id}/reprocess` : 404 si inconnu, sinon reset
//!   `result=NULL, warnings='[]', error=NULL, status='pending',
//!   finished_at=NULL` + NOUVEAU job dans la MÊME TRANSACTION → 202
//!   `{id, status:"pending"}` (acte admin explicite : l'ancien résultat
//!   est écrasé, spec §10). INSERT + UPDATE atomiques : jamais d'analyse
//!   `pending` sans job frais (elle resterait en attente pour toujours).
//! - `GET /api/v1/admin/analyses?status=` (Task 11) : route INTERNE de la
//!   console (hors contrat M2M, absente de m2m_share.yaml) — rôle app
//!   admin STRICT (`require_role` socle), SELECT des 100 dernières
//!   `(id, status, processor, created_at, finished_at)`, filtre statut
//!   optionnel, ordre `created_at DESC`.
//!
//! Limitation v0.1 (conséquence assumée du ruling E-①) : à l'état
//! terminal le fichier source est supprimé — un reprocess d'une analyse
//! déjà terminale converge donc `fichier_source_introuvable` au prochain
//! claim (error propre) ; le reprocess d'une analyse non terminale
//! (fichier encore présent dans `temp_paths`) repart normalement.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Extension, Json, Router};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use tracing::{error, info, warn};

use hub_client::auth::{
    require_role, require_service_account, HubUser, RoleGuard, RoleLevel, TokenPayload,
};

use crate::ollama::OllamaClient;
use crate::worker::retirer_chemin_source;
use crate::state::AppState;

/// Routeur admin — DEUX gates par sous-routeur : M2M (service-account,
/// ruling 3) sur models/reprocess ; console (rôle app admin strict socle)
/// sur la liste analyses. Les `route_layer` ne se mélangent pas : chaque
/// sous-routeur pose le sien, le merge conserve les couches.
pub fn router(state: Arc<AppState>) -> Router {
    let m2m = Router::new()
        .route("/api/v1/models", get(models))
        .route("/api/v1/analyses/{id}/reprocess", post(reprocess))
        .route("/api/v1/analyses/{id}/cancel", post(cancel))
        // DÉCLARATIF : cette extension n'est jamais extraite par les handlers
        // (le gate effectif est le composite `autorise_console` en tête de
        // handler, 403 byte-exact socle) — ne pas s'y fier pour sécuriser.
        .route_layer(Extension(require_service_account()));
    let console = Router::new()
        .route("/api/v1/admin/analyses", get(admin_analyses))
        .route("/api/v1/admin/analyses/{id}", get(admin_analyse_detail))
        .route("/api/v1/admin/jobs", get(admin_jobs))
        .route("/api/v1/admin/stats", get(admin_stats))
        .route(
            "/api/v1/admin/settings",
            get(admin_settings_get).put(admin_settings_put),
        )
        .route("/api/v1/admin/settings/{key}", delete(admin_settings_delete))
        .route("/api/v1/admin/engine", get(admin_engine))
        .route_layer(Extension(require_role(RoleLevel::ADMIN)));
    m2m.merge(console).with_state(state)
}

/// Réponse d'erreur API v0.1 : `{ "error": <message> }` (shape Task 8).
/// Fix UI (revue Task 11/plan 2026-12-01-console-admin) : le hook socle
/// n'affiche que `body.detail` (convention FastAPI) — les réponses CONSOLE
/// portent donc AUSSI `detail` (additif, mêmes valeurs). Le contrat M2M
/// (`routes/analyses.rs`, son `{error}` pur + yaml) ne change PAS.
fn erreur(status: StatusCode, message: impl std::fmt::Display) -> Response {
    (
        status,
        Json(json!({ "error": message.to_string(), "detail": message.to_string() })),
    )
        .into_response()
}

/// Console doc-ia (Task 11) : service account M2M (contrat m2m_share.yaml,
/// ruling 3 — ged-am reste consommateur) OU utilisateur avec rôle app
/// ≥ admin (la console frontend appelle avec le token Hub de l'admin
/// connecté). Composite parité `ged-am/domain.rs::allowed_domains` —
/// les niveaux socle SERVICE (3) < ADMIN (4) interdisent de l'exprimer
/// avec un seul gate `require_role`.
fn autorise_console(payload: &TokenPayload, app_slug: &str) -> bool {
    payload.is_service_account()
        || payload.get_app_role_level(app_slug) >= RoleLevel::ADMIN.level()
}

/// 403 byte-exact socle pour un utilisateur non autorisé (miroir
/// `RoleGuard` : « Rôle insuffisant. Requis: admin, Actuel: <rôle> »).
fn refus_console(payload: &TokenPayload, app_slug: &str) -> Response {
    let role = payload.get_app_role(app_slug).unwrap_or("aucun");
    warn!(
        "⛔ Console refusée pour {} sur {app_slug} : rôle actuel: {role}",
        payload.sub
    );
    (
        StatusCode::FORBIDDEN,
        Json(json!({
            "detail": format!("Rôle insuffisant. Requis: admin, Actuel: {role}")
        })),
    )
        .into_response()
}

/// GET /api/v1/models — modèle actif (config) + modèles installés Ollama.
/// Le client est construit à la volée : la route est une sonde sans
/// analyse (le ruling 4 « client construit une seule fois » vise le
/// processeur d'analyse, pas un GET de santé sans état).
async fn models(State(state): State<Arc<AppState>>, user: HubUser) -> Response {
    // Console OU M2M : gate composite en tête de handler (Task 11).
    let app_slug = &state.socle.cfg.app_slug;
    if !autorise_console(&user.user, app_slug) {
        return refus_console(&user.user, app_slug);
    }
    // `active` lu du SNAPSHOT runtime (Task 8, plan 2026-12-01-console-
    // admin) : après un switch de modèle à chaud, ged-am lit la valeur
    // réelle — jamais l'env boot devenue mensongère. Shape inchangé.
    let active = state.settings_snapshot().docia_model;
    let client = OllamaClient::from_cfg(&state.cfg);
    match client.list_models().await {
        Ok(installed) => Json(json!({
            "active": active,
            "installed": installed,
            "ollama_ok": true,
        }))
        .into_response(),
        Err(err) => {
            warn!("⚠️ /api/v1/models : Ollama injoignable : {err}");
            Json(json!({
                "active": active,
                "installed": [],
                "ollama_ok": false,
            }))
            .into_response()
        }
    }
}

/// POST /api/v1/analyses/{id}/reprocess — reset + nouveau job (acte admin
/// explicite, spec §10), 202 async comme le POST d'analyse.
async fn reprocess(
    State(state): State<Arc<AppState>>,
    Path(analysis_id): Path<String>,
    user: HubUser,
) -> Response {
    // Console OU M2M : gate composite en tête de handler (Task 11).
    let app_slug = &state.socle.cfg.app_slug;
    if !autorise_console(&user.user, app_slug) {
        return refus_console(&user.user, app_slug);
    }
    // 1. 404 AVANT toute écriture (id inconnu).
    let existe = sqlx::query_as::<_, (String,)>("SELECT id FROM analyses WHERE id = $1")
        .bind(&analysis_id)
        .fetch_optional(state.pool())
        .await;
    match existe {
        Err(err) => {
            error!("❌ Reprocess {analysis_id} : lecture analyse : {err}");
            return erreur(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Opération impossible : {err}"),
            );
        }
        Ok(None) => return erreur(StatusCode::NOT_FOUND, "Analyse introuvable"),
        Ok(Some(_)) => {}
    }

    // 2. Reprocess CORRIGÉ (Task 5, plan 2026-12-01-console-admin, spec
    //    §5.4) — tout dans la MÊME TRANSACTION :
    //    a) un travail EN VOL (`running`) → 409 SANS aucune écriture :
    //       un job en vol n'est pas annulable proprement (pas de token
    //       d'annulation) ; reset + nouveau job créeraient une course
    //       perdue d'avance (le job en vol purgerait la source au
    //       terminal, le nouveau convergerait `fichier_source_introuvable`) ;
    //    b) les jobs `pending` jamais claimés sont REMPLACÉS (DELETE) :
    //       v0.1 les empilait — à concurrence 1, le job d'origine était
    //       claimé le premier, purgait la source, et le job empilé
    //       convergeait en erreur. Un seul job frais reste, claimable ;
    //    c) reset analyse + NOUVEAU job (jamais d'analyse `pending`
    //       orpheline sans job — elle ne serait jamais réclamée).
    let job_id = uuid::Uuid::new_v4().to_string();
    let mut tx = match state.pool().begin().await {
        Ok(tx) => tx,
        Err(err) => {
            error!("❌ Reprocess {analysis_id} : transaction : {err}");
            return erreur(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Opération impossible : {err}"),
            );
        }
    };
    let (running,): (i64,) = match sqlx::query_as(
        "SELECT COUNT(*) FROM jobs WHERE analysis_id = $1 AND state = 'running'",
    )
    .bind(&analysis_id)
    .fetch_one(&mut *tx)
    .await
    {
        Ok(row) => row,
        Err(err) => {
            error!("❌ Reprocess {analysis_id} : lecture jobs en vol : {err}");
            return erreur(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Opération impossible : {err}"),
            );
        }
    };
    if running > 0 {
        warn!("⛔ Reprocess {analysis_id} refusé : un travail est en vol (running)");
        return erreur(StatusCode::CONFLICT, "analyse_en_cours");
    }
    if let Err(err) = sqlx::query("DELETE FROM jobs WHERE analysis_id = $1 AND state = 'pending'")
        .bind(&analysis_id)
        .execute(&mut *tx)
        .await
    {
        error!("❌ Reprocess {analysis_id} : suppression jobs pending : {err}");
        return erreur(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Opération impossible : {err}"),
        );
    }
    if let Err(err) = sqlx::query(
        "UPDATE analyses SET result=NULL, warnings='[]'::jsonb, error=NULL, \
         status='pending', finished_at=NULL, updated_at=NOW() WHERE id = $1",
    )
    .bind(&analysis_id)
    .execute(&mut *tx)
    .await
    {
        error!("❌ Reprocess {analysis_id} : reset analyse : {err}");
        return erreur(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Opération impossible : {err}"),
        );
    }
    if let Err(err) = sqlx::query("INSERT INTO jobs (id, analysis_id) VALUES ($1, $2)")
        .bind(&job_id)
        .bind(&analysis_id)
        .execute(&mut *tx)
        .await
    {
        error!("❌ Reprocess {analysis_id} : insertion job : {err}");
        return erreur(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Opération impossible : {err}"),
        );
    }
    if let Err(err) = tx.commit().await {
        error!("❌ Reprocess {analysis_id} : commit : {err}");
        return erreur(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Opération impossible : {err}"),
        );
    }
    info!("♻️ Analyse {analysis_id} re-soumise (job {job_id}) — reset résultat");
    (StatusCode::ACCEPTED, Json(json!({ "id": analysis_id, "status": "pending" }))).into_response()
}

/// POST /api/v1/analyses/{id}/cancel — annulation utilisateur (Task 7,
/// plan 2026-12-14) : console (`require_role` via le composite) ET M2M
/// (service-account, miroir reprocess — amendement d'approbation).
/// - `pending` → 200 : job DELETE + analyse `cancelled` + purge (tx) ;
/// - `running` → 202 : token d'annulation créé/signalé, le worker
///   converge `cancelled` (interruption en vol par le processeur) ;
/// - terminal → 409 `deja_terminee`, AUCUNE écriture.
async fn cancel(
    State(state): State<Arc<AppState>>,
    Path(analysis_id): Path<String>,
    user: HubUser,
) -> Response {
    // Console OU M2M : gate composite en tête de handler (miroir reprocess).
    let app_slug = &state.socle.cfg.app_slug;
    if !autorise_console(&user.user, app_slug) {
        return refus_console(&user.user, app_slug);
    }
    // 1. 404 AVANT toute écriture (id inconnu).
    let existe = sqlx::query_as::<_, (String,)>("SELECT id FROM analyses WHERE id = $1")
        .bind(&analysis_id)
        .fetch_optional(state.pool())
        .await;
    match existe {
        Err(err) => {
            error!("❌ Cancel {analysis_id} : lecture analyse : {err}");
            return erreur(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Opération impossible : {err}"),
            );
        }
        Ok(None) => return erreur(StatusCode::NOT_FOUND, "Analyse introuvable"),
        Ok(Some(_)) => {}
    }

    // 2. Lecture du statut : terminal → 409 sans écriture.
    let (statut,): (String,) =
        match sqlx::query_as("SELECT status FROM analyses WHERE id = $1")
            .bind(&analysis_id)
            .fetch_one(state.pool())
            .await
        {
            Ok(row) => row,
            Err(err) => {
                error!("❌ Cancel {analysis_id} : lecture statut : {err}");
                return erreur(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Opération impossible : {err}"),
                );
            }
        };
    if matches!(statut.as_str(), "done" | "error" | "skipped" | "cancelled") {
        warn!("⛔ Cancel {analysis_id} refusé : déjà terminée ({statut})");
        return erreur(StatusCode::CONFLICT, "deja_terminee");
    }

    // 3. `pending` : job DELETE + analyse `cancelled` DANS UNE tx, avec
    //    guards anti-course (le claim concurrent fait basculer vers le
    //    chemin running : 0 ligne supprimée = le job vient d'être claimé).
    if statut == "pending" {
        let mut tx = match state.pool().begin().await {
            Ok(tx) => tx,
            Err(err) => {
                error!("❌ Cancel {analysis_id} : transaction : {err}");
                return erreur(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Opération impossible : {err}"),
                );
            }
        };
        let supprimes = sqlx::query("DELETE FROM jobs WHERE analysis_id = $1 AND state = 'pending'")
            .bind(&analysis_id)
            .execute(&mut *tx)
            .await;
        let supprimes = match supprimes {
            Ok(res) => res.rows_affected(),
            Err(err) => {
                error!("❌ Cancel {analysis_id} : suppression job pending : {err}");
                return erreur(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Opération impossible : {err}"),
                );
            }
        };
        if supprimes == 0 {
            // Course claim/cancel : l'analyse vient de passer `running` —
            // la tx est abandonnée (DROP = rollback) et on bascule sur le
            // chemin token ci-dessous (statut relu à la volée : le guard
            // `running` a été vu à l'étape 2, le claim est imminent).
            info!("↩️ Cancel {analysis_id} : job claimé entre-temps — annulation en vol");
        } else {
            let ecrit = sqlx::query(
                "UPDATE analyses SET status='cancelled', finished_at=NOW(), updated_at=NOW() \
                 WHERE id = $1 AND status = 'pending'",
            )
            .bind(&analysis_id)
            .execute(&mut *tx)
            .await;
            match ecrit {
                Ok(res) if res.rows_affected() == 1 => match tx.commit().await {
                    Ok(_) => {
                        retirer_chemin_source(&state, &analysis_id).await;
                        state.retire_token(&analysis_id);
                        info!(
                            "🚫 Analyse {analysis_id} annulée (pending) — job supprimé, source purgée"
                        );
                        return (
                            StatusCode::OK,
                            Json(json!({ "id": analysis_id, "status": "cancelled" })),
                        )
                            .into_response();
                    }
                    Err(err) => {
                        error!("❌ Cancel {analysis_id} : commit : {err}");
                        return erreur(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            format!("Opération impossible : {err}"),
                        );
                    }
                },
                Ok(_) => {
                    // Guard status violé (convergence concurrente) — 409.
                    return erreur(StatusCode::CONFLICT, "deja_terminee");
                }
                Err(err) => {
                    error!("❌ Cancel {analysis_id} : update analyse : {err}");
                    return erreur(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("Opération impossible : {err}"),
                    );
                }
            }
        }
    }

    // 4. `running` (ou course pending→running) : token créé/signalé — le
    //    worker finalisera (`persist_cancelled`, interruption en vol par
    //    le processeur). 202 async comme le POST d'analyse.
    let token = state.cree_token(&analysis_id);
    token.cancel();
    info!(
        "🚫 Annulation demandée pour {analysis_id} (running) — convergence par le worker"
    );
    (
        StatusCode::ACCEPTED,
        Json(json!({
            "id": analysis_id,
            "status": "running",
            "cancel_requested": true
        })),
    )
        .into_response()
}

// ---------------------------------------------------------------------------
// GET /api/v1/admin/analyses (Task 11) — liste console admin
// ---------------------------------------------------------------------------

/// Filtres de requête de la liste console (Task 6, plan 2026-12-01-
/// console-admin, spec §5.4) : statut, recherche par préfixe d'id,
/// appelant, pagination (`limit` défaut 50 cap 100, `offset`).
#[derive(Debug, Deserialize)]
struct FiltreListe {
    status: Option<String>,
    q: Option<String>,
    requested_by: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
}

/// GET /api/v1/admin/analyses — liste console ENRICHIE + paginée (Task 6,
/// spec §5.4) : diagnostics (`error`, premier warning), durée SQL,
/// appelant (`requested_by`), `total` absolu (COUNT OVER) indépendant de
/// la page — le plafond dur « 100 dernières » de v0.1 disparaît.
async fn admin_analyses(
    State(state): State<Arc<AppState>>,
    Query(filtre): Query<FiltreListe>,
    guard: RoleGuard,
) -> Response {
    let _ = guard; // rôle app admin déjà validé par le gate socle (route_layer)
    let limit = filtre.limit.unwrap_or(50).clamp(1, 100);
    let offset = filtre.offset.unwrap_or(0).max(0);
    let rows = sqlx::query_as::<
        _,
        (
            String,
            String,
            Option<String>,
            Option<String>,
            DateTime<Utc>,
            DateTime<Utc>,
            Option<DateTime<Utc>>,
            Option<f64>,
            Option<String>,
            Option<String>,
            i64,
        ),
    >(
        "SELECT id, status, processor, requested_by, created_at, updated_at, finished_at, \
         EXTRACT(EPOCH FROM (finished_at - created_at))::float8 AS duration_secs, \
         error, result->'warnings'->>0 AS warning, \
         COUNT(*) OVER() AS total \
         FROM analyses \
         WHERE ($1::text IS NULL OR status = $1) \
           AND ($2::text IS NULL OR id LIKE $2 || '%') \
           AND ($3::text IS NULL OR requested_by = $3) \
         ORDER BY created_at DESC \
         LIMIT $4 OFFSET $5",
    )
    .bind(filtre.status.as_deref())
    .bind(filtre.q.as_deref())
    .bind(filtre.requested_by.as_deref())
    .bind(limit)
    .bind(offset)
    .fetch_all(state.pool())
    .await;
    match rows {
        Err(err) => {
            error!("❌ Liste admin analyses : {err}");
            erreur(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Opération impossible : {err}"),
            )
        }
        Ok(rows) => {
            // Total = COUNT OVER de la première ligne (toutes identiques) ;
            // liste vide → 0.
            let total = rows.first().map(|(_, _, _, _, _, _, _, _, _, _, t)| *t).unwrap_or(0);
            let analyses: Vec<_> = rows
                .into_iter()
                .map(
                    |(id, status, processor, requested_by, created_at, updated_at, finished_at, duration, error, warning, _)| {
                        json!({
                            "id": id,
                            "status": status,
                            "processor": processor,
                            "requested_by": requested_by,
                            "created_at": created_at.to_rfc3339(),
                            "updated_at": updated_at.to_rfc3339(),
                            "finished_at": finished_at.map(|t| t.to_rfc3339()),
                            "duration_secs": duration,
                            "error": error,
                            "warning": warning,
                        })
                    },
                )
                .collect();
            Json(json!({
                "items": analyses,
                "total": total,
                "limit": limit,
                "offset": offset,
            }))
            .into_response()
        }
    }
}

// ---------------------------------------------------------------------------
// GET /api/v1/admin/jobs + /api/v1/admin/stats (Task 7, spec §5.4) — la
// file asynchrone devient visible : aucun endpoint ne lisait `jobs` en
// v0.1 (états, tentatives, backoff). Lecture seule : la resoumission passe
// par reprocess (acte admin explicite, écrase le résultat).
// ---------------------------------------------------------------------------

/// GET /api/v1/admin/jobs — 100 derniers jobs (JOIN analyse implicite par
/// `analysis_id`) + comptes par état.
async fn admin_jobs(State(state): State<Arc<AppState>>, guard: RoleGuard) -> Response {
    let _ = guard;
    let items = sqlx::query_as::<
        _,
        (String, String, String, i32, DateTime<Utc>, DateTime<Utc>),
    >(
        "SELECT id, analysis_id, state, attempts, next_attempt_at, updated_at \
         FROM jobs ORDER BY updated_at DESC LIMIT 100",
    )
    .fetch_all(state.pool())
    .await;
    let items = match items {
        Ok(items) => items,
        Err(err) => {
            error!("❌ Liste admin jobs : {err}");
            return erreur(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Opération impossible : {err}"),
            );
        }
    };
    let counts_rows: Vec<(String, i64)> =
        sqlx::query_as("SELECT state, COUNT(*) FROM jobs GROUP BY state")
            .fetch_all(state.pool())
            .await
            .unwrap_or_default();
    let mut counts = serde_json::Map::new();
    for etat in ["pending", "running", "done", "error"] {
        let n = counts_rows
            .iter()
            .find(|(s, _)| s == etat)
            .map(|(_, n)| *n)
            .unwrap_or(0);
        counts.insert(etat.to_string(), json!(n));
    }
    Json(json!({
        "items": items.into_iter().map(|(id, analysis_id, state_, attempts, next, updated)| json!({
            "id": id,
            "analysis_id": analysis_id,
            "state": state_,
            "attempts": attempts,
            "next_attempt_at": next.to_rfc3339(),
            "updated_at": updated.to_rfc3339(),
        })).collect::<Vec<_>>(),
        "counts": Value::Object(counts),
        // M-5 (revue mineurs) : le plafond SELECT annoncé dans la réponse
        // (le front ne le consomme pas encore, la spec §5.4 l'annonce).
        "limit": 100,
    }))
    .into_response()
}

/// GET /api/v1/admin/stats — agrégats console (Task 7, spec §5.4) :
/// comptes par statut, fenêtre 24 h, durée moyenne, taux d'erreur
/// (erreur / terminales), profondeur de file, rétention active (snapshot).
async fn admin_stats(State(state): State<Arc<AppState>>, guard: RoleGuard) -> Response {
    let _ = guard;
    let row = sqlx::query_as::<_, (i64, i64, i64, i64, i64, i64, i64, i64, i64, Option<f64>)>(
        "SELECT \
         COUNT(*) FILTER (WHERE status = 'pending'), \
         COUNT(*) FILTER (WHERE status = 'running'), \
         COUNT(*) FILTER (WHERE status = 'done'), \
         COUNT(*) FILTER (WHERE status = 'skipped'), \
         COUNT(*) FILTER (WHERE status = 'error'), \
         COUNT(*) FILTER (WHERE status = 'cancelled'), \
         COUNT(*) FILTER (WHERE created_at >= NOW() - interval '24 hours'), \
         COUNT(*) FILTER (WHERE created_at >= NOW() - interval '24 hours' AND status = 'done'), \
         COUNT(*) FILTER (WHERE created_at >= NOW() - interval '24 hours' AND status = 'error'), \
         AVG(EXTRACT(EPOCH FROM (finished_at - created_at))) \
           FILTER (WHERE status = 'done' AND finished_at IS NOT NULL)::float8 \
         FROM analyses",
    )
    .fetch_one(state.pool())
    .await;
    let (p, r, d, s, e, c, h24_total, h24_done, h24_error, avg) = match row {
        Ok(row) => row,
        Err(err) => {
            error!("❌ Stats admin : {err}");
            return erreur(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Opération impossible : {err}"),
            );
        }
    };
    let (queue,): (i64,) = match sqlx::query_as(
        "SELECT COUNT(*) FROM jobs WHERE state IN ('pending', 'running')",
    )
    .fetch_one(state.pool())
    .await
    {
        Ok(row) => row,
        Err(err) => {
            error!("❌ Stats admin (file) : {err}");
            return erreur(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Opération impossible : {err}"),
            );
        }
    };
    // Task 6 (plan 2026-12-14) : `cancelled` = terminal NON-erreur —
    // au dénominateur, jamais au numérateur (une annulation ne dégrade
    // pas le taux d'erreur).
    let terminales = d + s + e + c;
    let error_rate = if terminales > 0 {
        e as f64 / terminales as f64
    } else {
        0.0
    };
    Json(json!({
        "counts": {"pending": p, "running": r, "done": d, "skipped": s, "error": e, "cancelled": c},
        "last_24h": {"total": h24_total, "done": h24_done, "error": h24_error},
        "avg_duration_secs": avg.unwrap_or(0.0),
        "error_rate": error_rate,
        "queue_depth": queue,
        "retention_days": state.settings_snapshot().docia_result_retention_days,
    }))
    .into_response()
}

/// GET /api/v1/admin/analyses/{id} — détail COMPLET console (Task 6, spec
/// §5.4) : profil de l'app appelante, résultat (classification + champs +
/// texte), warnings, cause d'erreur, durées. Lève le 403 de v0.1 : un
/// admin HUMAIN peut enfin vérifier ce que le service a répondu à une app
/// (le GET M2M `/api/v1/analyses/{id}` reste gated service-account,
/// inchangé). 404 si inconnu.
async fn admin_analyse_detail(
    State(state): State<Arc<AppState>>,
    Path(analysis_id): Path<String>,
    guard: RoleGuard,
) -> Response {
    let _ = guard;
    let row = sqlx::query_as::<
        _,
        (
            String,
            String,
            Option<String>,
            Option<String>,
            Value,
            Option<Value>,
            Value,
            Option<String>,
            DateTime<Utc>,
            DateTime<Utc>,
            Option<DateTime<Utc>>,
            Option<f64>,
        ),
    >(
        "SELECT id, status, processor, requested_by, profile, result, warnings, error, \
         created_at, updated_at, finished_at, \
         EXTRACT(EPOCH FROM (finished_at - created_at))::float8 AS duration_secs \
         FROM analyses WHERE id = $1",
    )
    .bind(&analysis_id)
    .fetch_optional(state.pool())
    .await;
    match row {
        Err(err) => {
            error!("❌ Détail admin analyse {analysis_id} : {err}");
            erreur(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Opération impossible : {err}"),
            )
        }
        Ok(None) => erreur(StatusCode::NOT_FOUND, "Analyse introuvable"),
        Ok(Some((
            id,
            status,
            processor,
            requested_by,
            profile,
            result,
            warnings,
            error,
            created_at,
            updated_at,
            finished_at,
            duration,
        ))) => Json(json!({
            "id": id,
            "status": status,
            "processor": processor,
            "requested_by": requested_by,
            "profile": profile,
            "result": result,
            "warnings": warnings,
            "error": error,
            "created_at": created_at.to_rfc3339(),
            "updated_at": updated_at.to_rfc3339(),
            "finished_at": finished_at.map(|t| t.to_rfc3339()),
            "duration_secs": duration,
        }))
        .into_response(),
    }
}

// ---------------------------------------------------------------------------
// Réglages vivants + moteur (Task 8, plan 2026-12-01-console-admin,
// spec §5.4) — GET/PUT/DELETE settings (validation EN BLOC, traçabilité),
// engine (tags + sonde /api/ps + état worker).
// ---------------------------------------------------------------------------

/// GET /api/v1/admin/settings — valeurs effectives + source
/// (`default`/`env`/`db`), libellés du CATALOG (UI Réglages), traçabilité
/// `updated_by`/`updated_at` des overrides.
async fn admin_settings_get(State(state): State<Arc<AppState>>, guard: RoleGuard) -> Response {
    let _ = guard;
    match crate::settings::read_settings_state(state.pool(), &state.cfg).await {
        Ok(body) => Json(body).into_response(),
        Err(err) => {
            error!("❌ GET settings : {err}");
            erreur(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Opération impossible : {err}"),
            )
        }
    }
}

/// PUT /api/v1/admin/settings — modification EN BLOC ATOMIQUE : TOUTES les
/// clés sont validées d'abord (une seule invalide → 422 `{error, details}`,
/// aucune écriture, snapshot inchangé) ; sinon upserts tracés
/// (`updated_by` = sub du token admin) + rebuild/swap du snapshot
/// ([`crate::settings::apply_db_overrides`], qui ajuste aussi le permis de
/// concurrence) + log `avant → après` par clé.
async fn admin_settings_put(
    State(state): State<Arc<AppState>>,
    guard: RoleGuard,
    user: HubUser,
    Json(body): Json<Value>,
) -> Response {
    let _ = guard;
    // M-2 (revue mineurs) : sérialisation des écritures de réglages — deux
    // PUT simultanés lisaient le même `ancien` dans apply_db_overrides et
    // appliquaient chacun leur diff de permis (désynchronisation). La
    // console est mono-admin : un simple Mutex d'écriture suffit.
    let _ecriture = state.settings_write.lock().await;
    let Some(demandes) = body.as_object() else {
        return erreur(StatusCode::UNPROCESSABLE_ENTITY, "objet {clé: valeur} attendu");
    };
    // 1. Validation EN BLOC (aucune écriture tant qu'une clé est invalide).
    let mut details = serde_json::Map::new();
    for (key, value) in demandes {
        if let Err(err) = crate::settings::validate_value(key, value) {
            details.insert(key.clone(), json!(err));
        }
    }
    if !details.is_empty() {
        // Détail aplati pour le socle (`detail` lisible en hub-alert) + la
        // carte par clé pour les consommateurs programmatiques.
        let aplati = details
            .iter()
            .map(|(key, raison)| format!("{key} : {raison}"))
            .collect::<Vec<_>>()
            .join(" ; ");
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({
                "error": "réglages invalides",
                "detail": format!("réglages invalides — {aplati}"),
                "details": Value::Object(details),
            })),
        )
            .into_response();
    }
    // 2. Upserts tracés (M-1 : dans UNE transaction — échec DB = aucune
    // écriture partielle) + logs avant → après.
    let avant = state.settings_snapshot();
    let updated_by = user.user.sub.clone();
    let mut updated: Vec<String> = Vec::new();
    let mut tx = match state.pool().begin().await {
        Ok(tx) => tx,
        Err(err) => {
            error!("❌ PUT settings : transaction : {err}");
            return erreur(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Opération impossible : {err}"),
            );
        }
    };
    for (key, value) in demandes {
        if let Err(err) =
            crate::settings::upsert_setting(&mut *tx, key, value, &updated_by).await
        {
            error!("❌ PUT settings ({key}) : upsert : {err}");
            return erreur(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Opération impossible : {err}"),
            );
        }
        if let (Some(ancienne), Some(nouvelle)) = (avant.get_json(key), Some(value.clone())) {
            tracing::info!("⚙️ Réglage {key} : {ancienne} → {nouvelle} (par {updated_by})");
        } else {
            tracing::info!("⚙️ Réglage {key} modifié (par {updated_by})");
        }
        updated.push(key.clone());
    }
    if let Err(err) = tx.commit().await {
        error!("❌ PUT settings : commit : {err}");
        return erreur(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Opération impossible : {err}"),
        );
    }
    // 3. Rebuild + swap du snapshot (ajuste le permis de concurrence).
    if let Err(err) = crate::settings::apply_db_overrides(&state).await {
        error!("❌ PUT settings : rebuild snapshot : {err}");
        return erreur(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Opération impossible : {err}"),
        );
    }
    Json(json!({ "updated": updated })).into_response()
}

/// DELETE /api/v1/admin/settings/{key} — remise au défaut env (override
/// supprimé, snapshot rebuild/swappé). Clé inconnue du CATALOG → 422.
async fn admin_settings_delete(
    State(state): State<Arc<AppState>>,
    Path(key): Path<String>,
    guard: RoleGuard,
) -> Response {
    let _ = guard;
    // Seules les clés pilotables du CATALOG sont resetables — une inconnue
    // (ou une clé socle/m2m) → 422.
    let connue = crate::settings::CATALOG.iter().any(|d| d.key == key);
    if !connue {
        return erreur(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("clé non pilotable : {key}"),
        );
    }
    if let Err(err) = crate::settings::delete_setting(state.pool(), &key).await {
        error!("❌ DELETE settings ({key}) : {err}");
        return erreur(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Opération impossible : {err}"),
        );
    }
    if let Err(err) = crate::settings::apply_db_overrides(&state).await {
        error!("❌ DELETE settings ({key}) : rebuild snapshot : {err}");
        return erreur(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Opération impossible : {err}"),
        );
    }
    tracing::info!("⚙️ Réglage {key} remis au défaut (override supprimé)");
    Json(json!({ "reset": [key] })).into_response()
}

/// GET /api/v1/admin/engine — vue moteur de l'onglet Moteur (Task 8) :
/// modèle actif (snapshot), installés (tags), CHARGÉS + VRAM (sonde
/// /api/ps), joignabilité, état worker. Toute erreur Ollama →
/// `installed:[]`/`loaded:[]` + `ollama_ok:false` (STATUT, jamais une
/// erreur HTTP — même philosophie que la sonde v0.1).
async fn admin_engine(State(state): State<Arc<AppState>>, guard: RoleGuard) -> Response {
    let _ = guard;
    let snapshot = state.settings_snapshot();
    let client = OllamaClient::from_cfg(&state.cfg);
    let (installed, loaded, ollama_ok) = match client.list_models().await {
        Ok(installed) => match client.list_loaded().await {
            Ok(loaded) => (installed, loaded.iter().map(|m| json!({
                "name": m.name, "size_vram": m.size_vram,
            })).collect::<Vec<_>>(), true),
            Err(err) => {
                warn!("⚠️ engine : /api/ps injoignable : {err}");
                (installed, Vec::new(), true)
            }
        },
        Err(err) => {
            warn!("⚠️ engine : Ollama injoignable : {err}");
            (Vec::new(), Vec::new(), false)
        }
    };
    Json(json!({
        "active": snapshot.docia_model,
        "installed": installed,
        "loaded": loaded,
        "ollama_ok": ollama_ok,
        "worker_enabled": snapshot.docia_worker_enabled,
        // Task 6 (plan 2026-12-14) : état du circuit breaker Ollama —
        // l'admin voit POURQUOI les analyses attendent (panne ou modèle
        // absent), sans consulter les logs.
        "ollama_breaker_open": state.ollama_breaker.est_ouvert(),
        "ollama_breaker_reason": state.ollama_breaker.raison(),
    }))
    .into_response()
}
