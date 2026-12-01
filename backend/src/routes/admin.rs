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
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::json;
use tracing::{error, info, warn};

use hub_client::auth::{
    require_role, require_service_account, HubUser, RoleGuard, RoleLevel, TokenPayload,
};

use crate::ollama::OllamaClient;
use crate::state::AppState;

/// Routeur admin — DEUX gates par sous-routeur : M2M (service-account,
/// ruling 3) sur models/reprocess ; console (rôle app admin strict socle)
/// sur la liste analyses. Les `route_layer` ne se mélangent pas : chaque
/// sous-routeur pose le sien, le merge conserve les couches.
pub fn router(state: Arc<AppState>) -> Router {
    let m2m = Router::new()
        .route("/api/v1/models", get(models))
        .route("/api/v1/analyses/{id}/reprocess", post(reprocess))
        // DÉCLARATIF : cette extension n'est jamais extraite par les handlers
        // (le gate effectif est le composite `autorise_console` en tête de
        // handler, 403 byte-exact socle) — ne pas s'y fier pour sécuriser.
        .route_layer(Extension(require_service_account()));
    let console = Router::new()
        .route("/api/v1/admin/analyses", get(admin_analyses))
        .route_layer(Extension(require_role(RoleLevel::ADMIN)));
    m2m.merge(console).with_state(state)
}

/// Réponse d'erreur API v0.1 : `{ "error": <message> }` (shape Task 8).
fn erreur(status: StatusCode, message: impl std::fmt::Display) -> Response {
    (status, Json(json!({ "error": message.to_string() }))).into_response()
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
    let client = OllamaClient::from_cfg(&state.cfg);
    match client.list_models().await {
        Ok(installed) => Json(json!({
            "active": state.cfg.docia_model,
            "installed": installed,
            "ollama_ok": true,
        }))
        .into_response(),
        Err(err) => {
            warn!("⚠️ /api/v1/models : Ollama injoignable : {err}");
            Json(json!({
                "active": state.cfg.docia_model,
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

// ---------------------------------------------------------------------------
// GET /api/v1/admin/analyses (Task 11) — liste console admin
// ---------------------------------------------------------------------------

/// Filtre de requête `?status=` (optionnel) — les valeurs hors enum CHECK
/// ne matchent aucune ligne (WHERE strict), la console liste les 5 états
/// connus dans son sélecteur.
#[derive(Debug, Deserialize)]
struct FiltreStatut {
    status: Option<String>,
}

/// GET /api/v1/admin/analyses?status= — SELECT des 100 dernières analyses
/// (id, status, processor, created_at, finished_at), ordre `created_at
/// DESC`, filtre statut optionnel. Route INTERNE de la console (hors
/// contrat M2M) : le shape minimal suffit — le détail d'une analyse reste
/// l'affaire du POST/GET M2M (`/api/v1/analyses/{id}`).
async fn admin_analyses(
    State(state): State<Arc<AppState>>,
    Query(filtre): Query<FiltreStatut>,
    guard: RoleGuard,
) -> Response {
    let _ = guard; // rôle app admin déjà validé par le gate socle (route_layer)
    let ligne = sqlx::query_as::<
        _,
        (
            String,
            String,
            Option<String>,
            DateTime<Utc>,
            Option<DateTime<Utc>>,
        ),
    >;
    let rows = match filtre.status.as_deref() {
        Some(statut) => {
            ligne(
                "SELECT id, status, processor, created_at, finished_at \
                 FROM analyses WHERE status = $1 \
                 ORDER BY created_at DESC LIMIT 100",
            )
            .bind(statut)
            .fetch_all(state.pool())
            .await
        }
        None => {
            ligne(
                "SELECT id, status, processor, created_at, finished_at \
                 FROM analyses ORDER BY created_at DESC LIMIT 100",
            )
            .fetch_all(state.pool())
            .await
        }
    };
    match rows {
        Err(err) => {
            error!("❌ Liste admin analyses : {err}");
            erreur(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Opération impossible : {err}"),
            )
        }
        Ok(rows) => {
            let analyses: Vec<_> = rows
                .into_iter()
                .map(|(id, status, processor, created_at, finished_at)| {
                    json!({
                        "id": id,
                        "status": status,
                        "processor": processor,
                        "created_at": created_at.to_rfc3339(),
                        "finished_at": finished_at.map(|t| t.to_rfc3339()),
                    })
                })
                .collect();
            Json(analyses).into_response()
        }
    }
}
