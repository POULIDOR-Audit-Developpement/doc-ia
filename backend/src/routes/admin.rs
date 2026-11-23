// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Admin doc-ia (Task 9, plan 2026-11-23-doc-ia-v0.1) — `/api/v1/models`
//! et `/api/v1/analyses/{id}/reprocess`, gated service-account comme les
//! routes analyses (même gate socle [`hub_client::auth::
//! require_service_account`], ruling 3) :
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
//!
//! Limitation v0.1 (conséquence assumée du ruling E-①) : à l'état
//! terminal le fichier source est supprimé — un reprocess d'une analyse
//! déjà terminale converge donc `fichier_source_introuvable` au prochain
//! claim (error propre) ; le reprocess d'une analyse non terminale
//! (fichier encore présent dans `temp_paths`) repart normalement.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use serde_json::json;
use tracing::{error, info, warn};

use hub_client::auth::{require_service_account, ServiceAccountGuard};

use crate::ollama::OllamaClient;
use crate::state::AppState;

/// Routeur admin — gating service-account sur les deux endpoints.
pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/api/v1/models", get(models))
        .route("/api/v1/analyses/{id}/reprocess", post(reprocess))
        .route_layer(Extension(require_service_account()))
        .with_state(state)
}

/// Réponse d'erreur API v0.1 : `{ "error": <message> }` (shape Task 8).
fn erreur(status: StatusCode, message: impl std::fmt::Display) -> Response {
    (status, Json(json!({ "error": message.to_string() }))).into_response()
}

/// GET /api/v1/models — modèle actif (config) + modèles installés Ollama.
/// Le client est construit à la volée : la route est une sonde sans
/// analyse (le ruling 4 « client construit une seule fois » vise le
/// processeur d'analyse, pas un GET de santé sans état).
async fn models(State(state): State<Arc<AppState>>, _guard: ServiceAccountGuard) -> Response {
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
    _guard: ServiceAccountGuard,
) -> Response {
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

    // 2. Reset + NOUVEAU job DANS LA MÊME TRANSACTION (jamais d'analyse
    //    `pending` orpheline sans job — elle ne serait jamais réclamée).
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
