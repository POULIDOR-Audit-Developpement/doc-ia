// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Admin doc-ia (Task 9, plan 2026-11-23-doc-ia-v0.1) — `GET
//! /api/v1/models` et `POST /api/v1/analyses/{id}/reprocess` sur base
//! PostgreSQL jetable + wiremock (harness commun) :
//!
//! - models : GET `{ollama}/api/tags` → 200 `{active, installed,
//!   ollama_ok:true}` avec le modèle actif (`DOCIA_MODEL`) présent dans la
//!   liste ; ollama injoignable → 200 `ollama_ok:false` (statut, PAS
//!   d'erreur HTTP) ;
//! - reprocess d'une analyse `done` → 202 puis GET : `pending`,
//!   `result:null`, `error:null`, `finished_at:null` ; nouvelle ligne job
//!   (2 jobs au total) ; colonne `warnings` resetée `'[]'` ;
//! - reprocess d'un id inconnu → 404.
//!
//! Les deux endpoints sont gated service-account (même route_layer que les
//! routes analyses — ruling 3). NB : le wiremock Ollama est un serveur
//! DÉDIÉ (le banc crée le sien pour le Hub/JWKS — URI connue seulement
//! après son montage, on la passe donc en extras via un serveur externe).

mod common;

use std::sync::Arc;

use axum::http::StatusCode;
use common::{
    bench_api, file_part, multipart_request, request, service_token_for, serve, text_part,
    StubProcessor,
};
use doc_ia::worker::run_once;
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Profil valide minimal (POST de l'analyse d'amorce du test reprocess).
fn profil_json() -> Value {
    json!({
        "categories": [{"code": "contrat", "label": "Contrat", "description": null}],
        "fields": [],
        "locale": "fra"
    })
}

/// Soumet une analyse via l'API et la fait converger `done` (run_once +
/// StubProcessor). Retourne l'id.
async fn soumet_et_termine(bench: &common::BenchApi) -> String {
    let token = service_token_for(&bench.key, "ged-am");
    let req = multipart_request(
        "/api/v1/analyses",
        Some(&token),
        &[
            file_part("file", "contrat.pdf", "application/pdf", b"%PDF-1.4 test".to_vec()),
            text_part("profile", &profil_json().to_string()),
        ],
    );
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::ACCEPTED, "POST d'amorce : {body}");
    let id = body["id"].as_str().expect("id présent").to_string();
    assert!(
        run_once(&bench.state, Arc::new(StubProcessor)).await,
        "le job d'amorce a été traité"
    );
    id
}

#[tokio::test]
async fn models_liste_les_modeles_installes_avec_le_modele_actif() {
    // Ollama simulé : serveur wiremock DÉDIÉ (URI connue avant le banc).
    let ollama = MockServer::start().await;
    let Some(bench) = bench_api(
        &[
            ("DOCIA_MODEL", "lfm2-1.2b-thinking"),
            ("DOCIA_OLLAMA_URL", &ollama.uri()),
        ],
        Arc::new(StubProcessor),
    )
    .await
    else {
        return;
    };
    Mock::given(method("GET"))
        .and(path("/api/tags"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "models": [
                {"name": "lfm2-1.2b-thinking"},
                {"name": "llama3.2:1b"},
            ]
        })))
        .mount(&ollama)
        .await;

    let token = service_token_for(&bench.key, "ged-am");
    let req = request("GET", "/api/v1/models", Some(&token), None);
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::OK, "body : {body}");
    assert_eq!(body["active"], "lfm2-1.2b-thinking");
    assert_eq!(body["ollama_ok"], true);
    let installed = body["installed"].as_array().expect("installed est un tableau");
    assert!(
        installed.iter().any(|m| m == "lfm2-1.2b-thinking"),
        "le modèle actif est installé : {body}"
    );
    assert_eq!(installed.len(), 2, "noms extraits de /api/tags : {body}");
    common::teardown_db(&bench.db_name).await;
}

#[tokio::test]
async fn models_ollama_injoignable_repond_200_ollama_ok_false() {
    // Port loopback sans service : connexion refusée immédiate.
    let Some(bench) = bench_api(
        &[("DOCIA_OLLAMA_URL", "http://127.0.0.1:1")],
        Arc::new(StubProcessor),
    )
    .await
    else {
        return;
    };
    let token = service_token_for(&bench.key, "ged-am");
    let req = request("GET", "/api/v1/models", Some(&token), None);
    let (status, body) = serve(bench.router.clone(), req).await;
    // STATUT, pas d'erreur : la santé du modèle ne casse jamais l'endpoint.
    assert_eq!(status, StatusCode::OK, "body : {body}");
    assert_eq!(body["ollama_ok"], false);
    assert_eq!(body["installed"], json!([]));
    assert_eq!(body["active"], "lfm2-1.2b-thinking", "modèle actif de la config");
    common::teardown_db(&bench.db_name).await;
}

#[tokio::test]
async fn reprocess_done_vers_pending_result_null_et_nouveau_job() {
    let Some(bench) = bench_api(&[], Arc::new(StubProcessor)).await else { return };
    let id = soumet_et_termine(&bench).await;

    // Avant reprocess : done + résultat + finished_at posé + 1 seul job.
    let token = service_token_for(&bench.key, "ged-am");
    let req = request("GET", &format!("/api/v1/analyses/{id}"), Some(&token), None);
    let (_, body) = serve(bench.router.clone(), req).await;
    assert_eq!(body["status"], "done", "amorce convergée done : {body}");

    // Reprocess → 202 {id, status:"pending"}.
    let req = request(
        "POST",
        &format!("/api/v1/analyses/{id}/reprocess"),
        Some(&token),
        None,
    );
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::ACCEPTED, "body : {body}");
    assert_eq!(body["id"], id.as_str());
    assert_eq!(body["status"], "pending");

    // GET après reprocess : reset complet (ruling 4 + brief Task 9).
    let req = request("GET", &format!("/api/v1/analyses/{id}"), Some(&token), None);
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "pending");
    assert_eq!(body["result"], Value::Null, "ancien résultat écrasé");
    assert_eq!(body["error"], Value::Null);
    assert_eq!(body["finished_at"], Value::Null);

    // En base : warnings resetée '[]' + NOUVEAU job (2 jobs pour l'analyse).
    let (warnings,): (Value,) = sqlx::query_as("SELECT warnings FROM analyses WHERE id = $1")
        .bind(&id)
        .fetch_one(&bench.pool)
        .await
        .expect("lecture warnings");
    let (jobs,): (i64,) = sqlx::query_as("SELECT count(*) FROM jobs WHERE analysis_id = $1")
        .bind(&id)
        .fetch_one(&bench.pool)
        .await
        .expect("count jobs");
    assert_eq!(warnings, json!([]), "warnings resetée '[]'");
    assert_eq!(jobs, 2, "un NOUVEAU job a été créé (ancien job done conservé)");
    common::teardown_db(&bench.db_name).await;
}

#[tokio::test]
async fn reprocess_inconnu_404() {
    let Some(bench) = bench_api(&[], Arc::new(StubProcessor)).await else { return };
    let token = service_token_for(&bench.key, "ged-am");
    let req = request(
        "POST",
        "/api/v1/analyses/id-inconnu/reprocess",
        Some(&token),
        None,
    );
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "body : {body}");
    common::teardown_db(&bench.db_name).await;
}
