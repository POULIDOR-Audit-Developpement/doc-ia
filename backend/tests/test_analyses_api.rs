// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! API M2M analyses (Task 8, plan 2026-11-23-doc-ia-v0.1) — POST/GET
//! `/api/v1/analyses` sur base PostgreSQL jetable + wiremock JWKS (harness
//! commun) :
//!
//! - POST multipart (`file` + `profile`) valide → 202 `{id, status:"pending"}`,
//!   INSERT analyses + jobs (une transaction), chemin du fichier source
//!   enregistré dans `temp_paths` (ruling E-① : fichier temporaire STABLE —
//!   présent et complet sur disque après la réponse) ;
//! - GET immédiat → 200 `pending`, `result:null` ; GET après `run_once`
//!   (StubProcessor) → 200 `done` avec `result {text, classification,
//!   fields, warnings}` fusionnés (ruling 5), `finished_at` posé ;
//! - ruling E-① : à l'état terminal le worker retire l'entrée `temp_paths`
//!   ET supprime le fichier source (vérifié sur disque) ;
//! - fichier > `DOCIA_MAX_FILE_BYTES` → 413 (test avec limite réduite :
//!   `max+1` octets, jamais un vrai 51 Mo) ;
//! - `profile` invalide (`"{}"`) → 422 `{error}`, AUCUNE écriture en base et
//!   AUCUN fichier résiduel ;
//! - GET inconnu → 404 ; POST sans token → 401 ; token utilisateur non
//!   service-account → 403 (ruling 3 : endpoints réservés M2M).

mod common;

use std::sync::Arc;

use axum::http::StatusCode;
use common::{
    bench_api, file_part, multipart_request, request, service_token_for, serve, text_part,
    StubProcessor,
};
use doc_ia::worker::run_once;
use serde_json::{json, Value};

/// Profil valide du test (taxonomie fermée de l'app appelante).
fn profil_json() -> Value {
    json!({
        "categories": [{"code": "contrat", "label": "Contrat", "description": null}],
        "fields": [{"name": "titre", "type": "text", "description": null}],
        "locale": "fra"
    })
}

const FICHIER_PDF: &str = "%PDF-1.4 contrat de travail - contenu du document de test";

#[tokio::test]
async fn post_valide_202_puis_get_pending_puis_done_apres_run_once() {
    let Some(bench) = bench_api(&[], Arc::new(StubProcessor)).await else { return };
    let token = service_token_for(&bench.key, "ged-am");

    // POST multipart valide → 202 {id, status:"pending"}.
    let req = multipart_request(
        "/api/v1/analyses",
        Some(&token),
        &[
            file_part("file", "contrat.pdf", "application/pdf", FICHIER_PDF.as_bytes().to_vec()),
            text_part("profile", &profil_json().to_string()),
        ],
    );
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::ACCEPTED, "body : {body}");
    assert_eq!(body["status"], "pending");
    let id = body["id"].as_str().expect("id présent dans le 202").to_string();

    // Ruling E-① : chemin source enregistré + fichier STABLE sur disque,
    // contenu intégral (streamé au fil des chunks).
    let source = bench
        .state
        .temp_paths
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&id)
        .cloned()
        .expect("chemin source enregistré par la route POST");
    assert!(source.exists(), "fichier temporaire stable présent");
    let contenu = tokio::fs::read(&source).await.expect("lecture fichier source");
    assert_eq!(contenu, FICHIER_PDF.as_bytes(), "fichier streamé complet");

    // GET immédiat : pending, result null, finished_at null, processor posé.
    let req = request("GET", &format!("/api/v1/analyses/{id}"), Some(&token), None);
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::OK, "body : {body}");
    assert_eq!(body["id"], id.as_str());
    assert_eq!(body["status"], "pending");
    assert_eq!(body["processor"], "text-v1");
    assert_eq!(body["result"], Value::Null);
    assert_eq!(body["error"], Value::Null);
    assert!(body["created_at"].as_str().is_some(), "created_at présent");
    assert_eq!(body["finished_at"], Value::Null);

    // Un cycle worker manuel (StubProcessor) → done + résultat complet.
    assert!(run_once(&bench.state, Arc::new(StubProcessor)).await);
    let req = request("GET", &format!("/api/v1/analyses/{id}"), Some(&token), None);
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::OK, "body : {body}");
    assert_eq!(body["status"], "done");
    let result = &body["result"];
    assert!(result.is_object(), "result objet après done : {body}");
    assert!(result["text"].as_str().unwrap_or_default().contains("CONTRAT"));
    assert_eq!(result["classification"][0]["code"], "contrat");
    assert_eq!(result["fields"]["titre"]["value"], "Contrat X");
    assert_eq!(result["warnings"], json!([]));
    assert_eq!(body["error"], Value::Null);
    assert!(body["finished_at"].as_str().is_some(), "finished_at posé");

    // Ruling E-① : état terminal → entrée retirée ET fichier supprimé.
    assert!(
        !bench
            .state
            .temp_paths
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&id),
        "entrée temp_paths retirée à l'état terminal"
    );
    assert!(!source.exists(), "fichier source supprimé à l'état terminal (E-①)");
    common::teardown_db(&bench.db_name).await;
}

#[tokio::test]
async fn post_fichier_trop_gros_413() {
    // Limite réduite en test (brief : « body tronqué à max+1 octets via cfg
    // test » — jamais un vrai 51 Mo en RAM de test).
    let max = 1_048_576u64;
    let Some(bench) =
        bench_api(&[("DOCIA_MAX_FILE_BYTES", &max.to_string())], Arc::new(StubProcessor)).await
    else {
        return;
    };
    let token = service_token_for(&bench.key, "ged-am");
    let gros = vec![0u8; (max + 1) as usize];
    let req = multipart_request(
        "/api/v1/analyses",
        Some(&token),
        &[
            file_part("file", "gros.pdf", "application/pdf", gros),
            text_part("profile", &profil_json().to_string()),
        ],
    );
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "body : {body}");
    assert!(body["error"].as_str().is_some(), "413 porte un champ error : {body}");
    // Abort early : rien en base, aucun chemin publié.
    assert!(
        bench
            .state
            .temp_paths
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty(),
        "aucun chemin source publié pour un upload refusé"
    );
    common::teardown_db(&bench.db_name).await;
}

#[tokio::test]
async fn post_profile_invalide_422_sans_ecriture_ni_fichier_residuel() {
    let Some(bench) = bench_api(&[], Arc::new(StubProcessor)).await else { return };
    let token = service_token_for(&bench.key, "ged-am");
    let req = multipart_request(
        "/api/v1/analyses",
        Some(&token),
        &[
            file_part("file", "contrat.pdf", "application/pdf", FICHIER_PDF.as_bytes().to_vec()),
            text_part("profile", "{}"),
        ],
    );
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "body : {body}");
    assert!(body["error"].as_str().is_some(), "422 porte un champ error : {body}");
    // Aucune analyse créée, aucun chemin publié, aucun fichier résiduel
    // (le temporaire streamé est purgé par la route — jamais au worker).
    let analyses: (i64,) = sqlx::query_as("SELECT count(*) FROM analyses")
        .fetch_one(&bench.pool)
        .await
        .expect("count analyses");
    assert_eq!(analyses.0, 0, "aucune écriture en base pour un profil invalide");
    assert!(
        bench
            .state
            .temp_paths
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty(),
        "aucun chemin source publié"
    );
    common::teardown_db(&bench.db_name).await;
}

#[tokio::test]
async fn get_inconnu_404() {
    let Some(bench) = bench_api(&[], Arc::new(StubProcessor)).await else { return };
    let token = service_token_for(&bench.key, "ged-am");
    let req = request("GET", "/api/v1/analyses/id-inconnu", Some(&token), None);
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "body : {body}");
    common::teardown_db(&bench.db_name).await;
}

#[tokio::test]
async fn post_sans_token_401() {
    let Some(bench) = bench_api(&[], Arc::new(StubProcessor)).await else { return };
    let req = multipart_request(
        "/api/v1/analyses",
        None,
        &[
            file_part("file", "contrat.pdf", "application/pdf", FICHIER_PDF.as_bytes().to_vec()),
            text_part("profile", &profil_json().to_string()),
        ],
    );
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "body : {body}");
    common::teardown_db(&bench.db_name).await;
}

#[tokio::test]
async fn post_token_utilisateur_non_service_403() {
    // Ruling 3 : les endpoints /api/v1 sont réservés aux service accounts
    // M2M — un token utilisateur valide (rôle user) est refusé 403.
    let Some(bench) = bench_api(&[], Arc::new(StubProcessor)).await else { return };
    let token = common::token_for(&bench.key, "alice", "user");
    let req = multipart_request(
        "/api/v1/analyses",
        Some(&token),
        &[
            file_part("file", "contrat.pdf", "application/pdf", FICHIER_PDF.as_bytes().to_vec()),
            text_part("profile", &profil_json().to_string()),
        ],
    );
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body : {body}");
    assert!(body["detail"].as_str().is_some(), "403 auth socle : {body}");
    common::teardown_db(&bench.db_name).await;
}
