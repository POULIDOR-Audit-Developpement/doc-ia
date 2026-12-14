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
//! Task 11 (Lot G) — console :
//! - `GET /api/v1/admin/analyses?status=` : 200 liste (shape id/status/
//!   processor/created_at/finished_at, created_at DESC), filtre statut,
//!   plafond SELECT 100 ; rôle app admin STRICT — 403 socle byte-exact
//!   sans rôle, 401 sans token ;
//! - models/reprocess : ouverts au rôle app ADMIN de la console (composite
//!   service OU admin) — tokens service toujours admis (régression), rôle
//!   user simple → 403 socle byte-exact.
//!
//! NB : le wiremock Ollama est un serveur DÉDIÉ (le banc crée le sien pour
//! le Hub/JWKS — URI connue seulement après son montage, on la passe donc
//! en extras via un serveur externe).

mod common;

use std::sync::Arc;

use axum::http::StatusCode;
use common::{
    bench_api, file_part, multipart_request, request, service_token_for, serve, text_part,
    StubProcessor,
};
use doc_ia::worker::{run_once, Processor};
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
    // Port loopback sans service : connexion refusée immédiate. DOCIA_MODEL
    // posé explicitement : le test porte la LECTURE de la config, pas la
    // valeur du défaut (le swap Lot F2 a changé le défaut → l'assert
    // lfm2… codée en dur était devenue fragile, défaut pré-existant à Lot G).
    let Some(bench) = bench_api(
        &[
            ("DOCIA_MODEL", "lfm2-1.2b-thinking"),
            ("DOCIA_OLLAMA_URL", "http://127.0.0.1:1"),
        ],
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

// ---------------------------------------------------------------------------
// GET /api/v1/admin/analyses (Task 11, Lot G) — liste console admin
// ---------------------------------------------------------------------------

/// Soumet une analyse via l'API SANS la faire converger (reste `pending`).
async fn soumet(bench: &common::BenchApi) -> String {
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
    body["id"].as_str().expect("id présent").to_string()
}

#[tokio::test]
async fn admin_liste_les_analyses_recentes_avec_filtre_statut() {
    let Some(bench) = bench_api(&[], Arc::new(StubProcessor)).await else { return };
    let id_done = soumet_et_termine(&bench).await;
    let id_pending = soumet(&bench).await;

    // Console : token utilisateur rôle app admin (Route interne — PAS M2M).
    let admin = common::token_for(&bench.key, "admin-console", "admin");

    // Sans filtre : les deux analyses, created_at DESC (pending soumise en
    // dernier → première ligne). Shape paginé (Task 6, spec §5.4).
    let req = request("GET", "/api/v1/admin/analyses", Some(&admin), None);
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::OK, "body : {body}");
    assert_eq!(body["total"], 2, "total absolu : {body}");
    assert_eq!(body["limit"], 50, "limit par défaut 50");
    assert_eq!(body["offset"], 0);
    let rows = body["items"].as_array().expect("items est un tableau");
    assert_eq!(rows.len(), 2, "les deux analyses : {body}");
    for champ in [
        "id", "status", "processor", "requested_by", "created_at", "updated_at",
        "finished_at", "duration_secs", "error", "warning",
    ] {
        assert!(rows[0].get(champ).is_some(), "champ {champ} présent : {body}");
    }
    assert_eq!(rows[0]["id"], id_pending.as_str(), "created_at DESC : {body}");
    assert_eq!(rows[0]["status"], "pending");
    assert_eq!(rows[0]["finished_at"], Value::Null, "pending non terminée");
    assert_eq!(
        rows[0]["requested_by"], "ged-am",
        "appelant tracé par le POST (Task 5)"
    );
    assert_eq!(rows[1]["id"], id_done.as_str());
    assert_eq!(rows[1]["status"], "done");
    assert!(rows[1]["finished_at"].is_string(), "done horodatée : {body}");
    assert!(
        rows[1]["duration_secs"].is_number(),
        "durée calculée côté SQL : {body}"
    );

    // Filtre ?status=done : la ligne done seule, même shape.
    let req = request("GET", "/api/v1/admin/analyses?status=done", Some(&admin), None);
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::OK, "body : {body}");
    let rows = body["items"].as_array().expect("items est un tableau");
    assert_eq!(rows.len(), 1, "filtre statut : {body}");
    assert_eq!(rows[0]["id"], id_done.as_str());
    common::teardown_db(&bench.db_name).await;
}

/// Pagination (Task 6, spec §5.4) : défaut 50, cap 100, total absolu
/// indépendant de la page — le plafond dur « 100 dernières » de v0.1
/// disparaît (offset navigue tout l'historique).
#[tokio::test]
async fn admin_liste_paginee_defaut_50_cap_100_total() {
    let Some(bench) = bench_api(&[], Arc::new(StubProcessor)).await else { return };
    // 105 inserts directs (pas besoin de 105 POST multipart). `profile`
    // NOT NULL : JSON vide.
    for n in 0..105 {
        sqlx::query("INSERT INTO analyses (id, processor, profile) VALUES ($1, 'text-v1', '{}'::jsonb)")
            .bind(format!("analyse-{n:03}"))
            .execute(&bench.pool)
            .await
            .expect("insert d'amorce");
    }
    let admin = common::token_for(&bench.key, "admin-console", "admin");

    // Défaut : 50 items, total 105.
    let req = request("GET", "/api/v1/admin/analyses", Some(&admin), None);
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::OK, "body : {body}");
    assert_eq!(body["items"].as_array().unwrap().len(), 50, "défaut 50 : {body}");
    assert_eq!(body["total"], 105);

    // ?limit=100 : cap 100 (200 écrasé au cap), total 105.
    let req = request(
        "GET",
        "/api/v1/admin/analyses?limit=200",
        Some(&admin),
        None,
    );
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::OK, "body : {body}");
    assert_eq!(body["limit"], 100, "cap 100");
    assert_eq!(body["items"].as_array().unwrap().len(), 100);

    // offset navigue au-delà du plafond v0.1 : page 3 (offset 100) → 5.
    let req = request(
        "GET",
        "/api/v1/admin/analyses?limit=100&offset=100",
        Some(&admin),
        None,
    );
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::OK, "body : {body}");
    assert_eq!(body["items"].as_array().unwrap().len(), 5);
    assert_eq!(body["total"], 105);
    common::teardown_db(&bench.db_name).await;
}

#[tokio::test]
async fn admin_analyses_refuse_sans_role_admin() {
    let Some(bench) = bench_api(&[], Arc::new(StubProcessor)).await else { return };

    // Token utilisateur SANS rôle admin → 403 socle byte-exact (RoleGuard).
    let user = common::token_for(&bench.key, "alice", "user");
    let req = request("GET", "/api/v1/admin/analyses", Some(&user), None);
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body : {body}");
    assert_eq!(
        body["detail"],
        "Rôle insuffisant. Requis: admin, Actuel: user",
        "message socle : {body}"
    );

    // Sans token → 401 (HubUser : bearer absent).
    let req = request("GET", "/api/v1/admin/analyses", None, None);
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "body : {body}");
    assert!(body["detail"].as_str().is_some(), "401 auth socle : {body}");
    common::teardown_db(&bench.db_name).await;
}

// ---------------------------------------------------------------------------
// Console : models/reprocess ouverts au rôle admin (Task 11 — la console
// frontend appelle ces endpoints avec le token UTILISATEUR, pas un token
// service M2M). Le composite socle-parité : service OU rôle app ≥ admin
// (pattern ged-am domain.rs). Les tokens service restent admis (tests
// ci-dessus = régression).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn models_accessible_au_role_admin_refuse_au_user_simple() {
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
            "models": [{"name": "lfm2-1.2b-thinking"}]
        })))
        .mount(&ollama)
        .await;

    // Rôle app admin → 200 (console).
    let admin = common::token_for(&bench.key, "admin-console", "admin");
    let req = request("GET", "/api/v1/models", Some(&admin), None);
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::OK, "body : {body}");
    assert_eq!(body["ollama_ok"], true);

    // Rôle user (pas admin) → 403 socle byte-exact.
    let user = common::token_for(&bench.key, "alice", "user");
    let req = request("GET", "/api/v1/models", Some(&user), None);
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body : {body}");
    assert_eq!(
        body["detail"],
        "Rôle insuffisant. Requis: admin, Actuel: user",
        "message socle : {body}"
    );
    common::teardown_db(&bench.db_name).await;
}

#[tokio::test]
async fn reprocess_accessible_au_role_admin() {
    let Some(bench) = bench_api(&[], Arc::new(StubProcessor)).await else { return };
    let id = soumet_et_termine(&bench).await;

    // Reprocess DEPUIS LA CONSOLE (token utilisateur admin) → 202.
    let admin = common::token_for(&bench.key, "admin-console", "admin");
    let req = request(
        "POST",
        &format!("/api/v1/analyses/{id}/reprocess"),
        Some(&admin),
        None,
    );
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::ACCEPTED, "body : {body}");
    assert_eq!(body["status"], "pending");
    common::teardown_db(&bench.db_name).await;
}

// ---------------------------------------------------------------------------
// Task 5 (plan 2026-12-01-console-admin, spec §5.4) — reprocess corrigé :
// les jobs `pending` antérieurs sont REMPLACÉS (v0.1 les empilait : à
// concurrence 1, le job d'origine purgeait la source et le second
// convergait `fichier_source_introuvable`) ; un travail EN VOL (`running`)
// est refusé 409 sans aucune écriture (pas d'annulation propre possible).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn reprocess_remplace_les_jobs_pending() {
    let Some(bench) = bench_api(&[], Arc::new(StubProcessor)).await else { return };
    let id = soumet(&bench).await; // reste `pending` (aucun worker réel)

    let token = service_token_for(&bench.key, "ged-am");
    let req = request(
        "POST",
        &format!("/api/v1/analyses/{id}/reprocess"),
        Some(&token),
        None,
    );
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::ACCEPTED, "body : {body}");

    let (jobs,): (i64,) = sqlx::query_as("SELECT count(*) FROM jobs WHERE analysis_id = $1")
        .bind(&id)
        .fetch_one(&bench.pool)
        .await
        .expect("count jobs");
    assert_eq!(jobs, 1, "les jobs `pending` antérieurs sont remplacés, pas empilés");
    let (state,): (String,) = sqlx::query_as("SELECT state FROM jobs WHERE analysis_id = $1")
        .bind(&id)
        .fetch_one(&bench.pool)
        .await
        .expect("state job");
    assert_eq!(state, "pending", "le job de remplacement est claimable");
    common::teardown_db(&bench.db_name).await;
}

#[tokio::test]
async fn reprocess_409_si_running_sans_ecriture() {
    let Some(bench) = bench_api(&[], Arc::new(StubProcessor)).await else { return };
    let id = soumet(&bench).await;
    // Travail en vol simulé : job + analyse passés `running`.
    sqlx::query("UPDATE jobs SET state='running' WHERE analysis_id = $1")
        .bind(&id)
        .execute(&bench.pool)
        .await
        .expect("job running");
    sqlx::query("UPDATE analyses SET status='running' WHERE id = $1")
        .bind(&id)
        .execute(&bench.pool)
        .await
        .expect("analyse running");

    let token = service_token_for(&bench.key, "ged-am");
    let req = request(
        "POST",
        &format!("/api/v1/analyses/{id}/reprocess"),
        Some(&token),
        None,
    );
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::CONFLICT, "body : {body}");
    assert_eq!(body["error"], "analyse_en_cours");

    // AUCUNE écriture : 1 job, toujours `running` ; analyse toujours running.
    let (jobs,): (i64,) = sqlx::query_as("SELECT count(*) FROM jobs WHERE analysis_id = $1")
        .bind(&id)
        .fetch_one(&bench.pool)
        .await
        .expect("count jobs");
    assert_eq!(jobs, 1);
    let (jstate,): (String,) = sqlx::query_as("SELECT state FROM jobs WHERE analysis_id = $1")
        .bind(&id)
        .fetch_one(&bench.pool)
        .await
        .expect("state job");
    assert_eq!(jstate, "running", "job en vol intact");
    let (astatus,): (String,) = sqlx::query_as("SELECT status FROM analyses WHERE id = $1")
        .bind(&id)
        .fetch_one(&bench.pool)
        .await
        .expect("status analyse");
    assert_eq!(astatus, "running", "analyse intacte (pas de reset)");
    common::teardown_db(&bench.db_name).await;
}

/// POST M2M : le `sub` du token service-account est tracé en
/// `analyses.requested_by` (console : colonne Appelant, spec §5.1) —
/// shape de réponse POST inchangé (anti-objectif : contrat M2M intact).
#[tokio::test]
async fn post_persiste_requested_by() {
    let Some(bench) = bench_api(&[], Arc::new(StubProcessor)).await else { return };
    let id = soumet(&bench).await; // sub "ged-am"
    let (requested_by,): (Option<String>,) =
        sqlx::query_as("SELECT requested_by FROM analyses WHERE id = $1")
            .bind(&id)
            .fetch_one(&bench.pool)
            .await
            .expect("lecture requested_by");
    assert_eq!(requested_by.as_deref(), Some("ged-am"), "sub du token tracé");
    common::teardown_db(&bench.db_name).await;
}

// ---------------------------------------------------------------------------
// Task 6 (spec §5.4) — diagnostics en liste (error/warning) + filtres
// q/requested_by + DÉTAIL admin (lève le 403 console de v0.1).
// ---------------------------------------------------------------------------

/// Amorce trois analyses : done (résultat complet), error (cause),
/// skipped (warning `texte_insuffisant`). Retourne les ids.
async fn amorce_diagnostics(bench: &common::BenchApi) -> (String, String, String) {
    let id_done = soumet_et_termine(bench).await;
    // M-8 : durée CONTRÔLÉE sur l'analyse done (créée il y a 2 h, terminée
    // il y a 1 h 58 min → 120 s pile) — l'avg des stats est épinglé au
    // lieu d'un simple is_number (une régression de l'EXTRACT passerait
    // sinon inaperçue).
    sqlx::query(
        "UPDATE analyses SET created_at = NOW() - interval '2 hours', \
         finished_at = NOW() - interval '118 minutes' WHERE id = $1",
    )
    .bind(&id_done)
    .execute(&bench.pool)
    .await
    .expect("backdate durée contrôlée");
    let id_err = soumet(bench).await;
    sqlx::query(
        "UPDATE analyses SET status='error', error='fichier_source_introuvable', \
         finished_at=NOW() WHERE id = $1",
    )
    .bind(&id_err)
    .execute(&bench.pool)
    .await
    .expect("analyse en erreur");
    let id_skip = soumet(bench).await;
    sqlx::query(
        "UPDATE analyses SET status='skipped', \
         result='{\"classification\":[],\"fields\":{},\"warnings\":[\"texte_insuffisant\"]}'::jsonb, \
         finished_at=NOW() WHERE id = $1",
    )
    .bind(&id_skip)
    .execute(&bench.pool)
    .await
    .expect("analyse skipped avec warning");
    (id_done, id_err, id_skip)
}

#[tokio::test]
async fn liste_enrichie_diagnostics_et_filtres() {
    let Some(bench) = bench_api(&[], Arc::new(StubProcessor)).await else { return };
    let (id_done, id_err, id_skip) = amorce_diagnostics(&bench).await;
    let admin = common::token_for(&bench.key, "admin-console", "admin");

    // Toutes : les diagnostics remontent (error, warning, durée).
    let req = request("GET", "/api/v1/admin/analyses", Some(&admin), None);
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::OK, "body : {body}");
    let rows = body["items"].as_array().expect("items");
    assert_eq!(body["total"], 3);
    let ligne = |id: &str| -> Value {
        rows.iter()
            .find(|r| r["id"] == id)
            .unwrap_or_else(|| panic!("ligne {id} absente : {body}"))
            .clone()
    };
    assert_eq!(
        ligne(&id_err)["error"],
        "fichier_source_introuvable",
        "cause d'échec en colonne"
    );
    assert_eq!(
        ligne(&id_skip)["warning"],
        "texte_insuffisant",
        "premier warning en colonne"
    );
    assert_eq!(ligne(&id_done)["error"], Value::Null);
    assert!(
        ligne(&id_done)["duration_secs"].is_number(),
        "durée SQL calculée"
    );

    // ?q= : préfixe d'id (console : recherche).
    let prefixe = &id_err[..8];
    let req = request(
        "GET",
        &format!("/api/v1/admin/analyses?q={prefixe}"),
        Some(&admin),
        None,
    );
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::OK, "body : {body}");
    let rows = body["items"].as_array().expect("items");
    assert_eq!(rows.len(), 1, "recherche par préfixe : {body}");
    assert_eq!(rows[0]["id"], id_err.as_str());

    // ?requested_by= : filtre appelant (une seule app pour l'instant,
    // le filtre ne doit rien casser et bien filtrer).
    let req = request(
        "GET",
        "/api/v1/admin/analyses?requested_by=ged-am",
        Some(&admin),
        None,
    );
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 3);
    let req = request(
        "GET",
        "/api/v1/admin/analyses?requested_by=autre-app",
        Some(&admin),
        None,
    );
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 0, "appelant inconnu → vide");

    common::teardown_db(&bench.db_name).await;
}

/// Le détail console lève le 403 de v0.1 : un ADMIN HUMAIN lit enfin le
/// résultat complet (profil + result), sans token service-account.
#[tokio::test]
async fn detail_complet_sans_403() {
    let Some(bench) = bench_api(&[], Arc::new(StubProcessor)).await else { return };
    let id = soumet_et_termine(&bench).await;
    let admin = common::token_for(&bench.key, "admin-console", "admin");

    let req = request(
        "GET",
        &format!("/api/v1/admin/analyses/{id}"),
        Some(&admin),
        None,
    );
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::OK, "body : {body}");
    assert_eq!(body["id"], id.as_str());
    assert_eq!(body["status"], "done");
    assert_eq!(body["requested_by"], "ged-am");
    assert!(
        body["profile"].is_object(),
        "profil de l'app appelante exposé : {body}"
    );
    assert!(
        body["result"]["classification"][0]["code"] == "contrat",
        "résultat complet (classification) : {body}"
    );
    assert!(
        body["result"]["text"].as_str().unwrap_or_default().contains("CONTRAT"),
        "texte extrait exposé : {body}"
    );
    assert!(body["duration_secs"].is_number());

    // Un viewer reste refusé (route console admin strict).
    let viewer = common::token_for(&bench.key, "bob", "viewer");
    let req = request(
        "GET",
        &format!("/api/v1/admin/analyses/{id}"),
        Some(&viewer),
        None,
    );
    let (status, _) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Inconnu → 404.
    let req = request(
        "GET",
        "/api/v1/admin/analyses/id-inconnu",
        Some(&admin),
        None,
    );
    let (status, _) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    common::teardown_db(&bench.db_name).await;
}

// ---------------------------------------------------------------------------
// Task 7 (spec §5.4) — file de jobs (états, tentatives, backoff) + stats
// agrégées : le cœur asynchrone devient visible (aucun endpoint ne lisait
// `jobs` en v0.1).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn jobs_shape_et_compteurs() {
    let Some(bench) = bench_api(&[], Arc::new(StubProcessor)).await else { return };
    let id_done = soumet_et_termine(&bench).await; // job `done`
    let id_pending = soumet(&bench).await; // job `pending`
    let admin = common::token_for(&bench.key, "admin-console", "admin");

    let req = request("GET", "/api/v1/admin/jobs", Some(&admin), None);
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::OK, "body : {body}");
    assert_eq!(body["counts"]["pending"], 1);
    assert_eq!(body["counts"]["done"], 1);
    assert_eq!(body["counts"]["running"], 0);
    assert_eq!(body["counts"]["error"], 0);
    eprintln!("DEBUG jobs body = {body}");
    assert_eq!(body["limit"], 100, "plafond SELECT annoncé dans la réponse (M-5)");
    let items = body["items"].as_array().expect("items");
    assert_eq!(items.len(), 2, "les deux jobs : {body}");
    for champ in ["id", "analysis_id", "state", "attempts", "next_attempt_at", "updated_at"] {
        assert!(items[0].get(champ).is_some(), "champ {champ} : {body}");
    }
    assert!(
        items.iter().any(|j| j["analysis_id"] == id_done.as_str() && j["state"] == "done"),
        "job done rattaché à son analyse : {body}"
    );
    assert!(
        items.iter().any(|j| j["analysis_id"] == id_pending.as_str() && j["state"] == "pending"),
        "job pending : {body}"
    );

    // Viewer refusé (route console admin strict).
    let viewer = common::token_for(&bench.key, "bob", "viewer");
    let req = request("GET", "/api/v1/admin/jobs", Some(&viewer), None);
    let (status, _) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    common::teardown_db(&bench.db_name).await;
}

#[tokio::test]
async fn stats_agregats() {
    let Some(bench) = bench_api(&[], Arc::new(StubProcessor)).await else { return };
    let (_, _, _) = amorce_diagnostics(&bench).await; // 1 done + 1 error + 1 skipped
    let _ = soumet(&bench).await; // + 1 pending
    let admin = common::token_for(&bench.key, "admin-console", "admin");

    let req = request("GET", "/api/v1/admin/stats", Some(&admin), None);
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::OK, "body : {body}");
    assert_eq!(body["counts"]["done"], 1);
    assert_eq!(body["counts"]["error"], 1);
    assert_eq!(body["counts"]["skipped"], 1);
    assert_eq!(body["counts"]["pending"], 1);
    assert_eq!(body["counts"]["running"], 0);
    assert_eq!(body["last_24h"]["total"], 4, "toutes créées à l'instant");
    assert_eq!(body["last_24h"]["done"], 1);
    assert_eq!(body["last_24h"]["error"], 1);
    let avg = body["avg_duration_secs"].as_f64().expect("avg numérique");
    assert!(
        (avg - 120.0).abs() < 1.0,
        "avg = la seule durée done, contrôlée à 120 s : {avg}"
    );
    let rate = body["error_rate"].as_f64().expect("error_rate numérique");
    assert!(
        (rate - 1.0 / 3.0).abs() < 1e-9,
        "1 erreur / 3 terminales : {rate}"
    );
    assert_eq!(body["queue_depth"], 3, "3 jobs pending (les analyses en erreur/skipped
    // laissent leur job `pending` — seul le worker réel les converge)");
    assert_eq!(body["retention_days"], 90, "défaut snapshot");

    // Viewer refusé.
    let viewer = common::token_for(&bench.key, "bob", "viewer");
    let req = request("GET", "/api/v1/admin/stats", Some(&viewer), None);
    let (status, _) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    common::teardown_db(&bench.db_name).await;
}

// ---------------------------------------------------------------------------
// Task 8 (spec §5.4) — Réglages vivants : GET (sources + labels), PUT
// (validation EN BLOC — une clé invalide = tout refusé, aucune écriture),
// DELETE (remise au défaut), engine (tags + sonde /api/ps), models M2M
// lit le snapshot (jamais un modèle mensonger après switch à chaud).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn settings_get_shape_sources() {
    let Some(bench) = bench_api(&[], Arc::new(StubProcessor)).await else { return };
    let admin = common::token_for(&bench.key, "admin-console", "admin");
    let req = request("GET", "/api/v1/admin/settings", Some(&admin), None);
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::OK, "body : {body}");
    let temperature = &body["settings"]["docia_temperature"];
    assert_eq!(temperature["value"], 0.1, "défaut code : {body}");
    assert_eq!(temperature["source"], "default");
    assert!(
        temperature["label"].as_str().unwrap_or_default().contains("Température"),
        "label du CATALOG exposé (UI Réglages) : {body}"
    );
    assert_eq!(body["defaults"]["docia_temperature"], 0.1);
    // Une clé env explicite ≠ défaut code → source "env".
    // (bench test_config ne surcharge pas les réglages runtime : ici on
    // prouve juste "default" + la structure complète des 16 clés — 15
    // historiques + docia_analysis_budget_secs, plan 2026-12-14.)
    assert_eq!(body["settings"].as_object().unwrap().len(), 16);
    common::teardown_db(&bench.db_name).await;
}

#[tokio::test]
async fn settings_put_refuse_en_bloc() {
    let Some(bench) = bench_api(&[], Arc::new(StubProcessor)).await else { return };
    let admin = common::token_for(&bench.key, "admin-console", "admin");
    // Une clé valide + une hors plage : TOUT le PUT est refusé (422),
    // aucune écriture, snapshot inchangé.
    let req = request(
        "PUT",
        "/api/v1/admin/settings",
        Some(&admin),
        Some(json!({
            "docia_temperature": 0.5,
            "docia_max_concurrent_analyses": 99
        })),
    );
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "body : {body}");
    let details = body["details"]["docia_max_concurrent_analyses"]
        .as_str()
        .unwrap_or_default();
    assert!(details.contains("hors plage"), "détail par clé : {body}");
    let (rows,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM app_settings")
        .fetch_one(&bench.pool)
        .await
        .expect("count rows");
    assert_eq!(rows, 0, "aucune écriture sur refus");
    assert!(
        (bench.state.settings_snapshot().docia_temperature - 0.1).abs() < 1e-9,
        "snapshot inchangé sur refus"
    );
    common::teardown_db(&bench.db_name).await;
}

#[tokio::test]
async fn settings_put_applique_a_chaud() {
    let Some(bench) = bench_api(&[], Arc::new(StubProcessor)).await else { return };
    let admin = common::token_for(&bench.key, "admin-console", "admin");
    let req = request(
        "PUT",
        "/api/v1/admin/settings",
        Some(&admin),
        Some(json!({"docia_temperature": 0.4})),
    );
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::OK, "body : {body}");
    assert_eq!(body["updated"], json!(["docia_temperature"]));
    // DB tracée + snapshot à chaud.
    let (row, updated_by): (Value, String) =
        sqlx::query_as("SELECT value, updated_by FROM app_settings WHERE key = 'docia_temperature'")
            .fetch_one(&bench.pool)
            .await
            .expect("row DB");
    assert_eq!(row, json!(0.4));
    assert_eq!(updated_by, "admin-console");
    assert_eq!(
        bench.state.settings_snapshot().docia_temperature, 0.4,
        "snapshot rechargé à chaud"
    );
    // GET : source passe à "db" avec la traçabilité.
    let req = request("GET", "/api/v1/admin/settings", Some(&admin), None);
    let (_, body) = serve(bench.router.clone(), req).await;
    assert_eq!(body["settings"]["docia_temperature"]["source"], "db");
    assert_eq!(body["settings"]["docia_temperature"]["updated_by"], "admin-console");
    common::teardown_db(&bench.db_name).await;
}

#[tokio::test]
async fn settings_delete_retourne_au_defaut() {
    let Some(bench) = bench_api(&[], Arc::new(StubProcessor)).await else { return };
    let admin = common::token_for(&bench.key, "admin-console", "admin");
    let req = request(
        "PUT",
        "/api/v1/admin/settings",
        Some(&admin),
        Some(json!({"docia_temperature": 0.7})),
    );
    assert_eq!(serve(bench.router.clone(), req).await.0, StatusCode::OK);

    let req = request(
        "DELETE",
        "/api/v1/admin/settings/docia_temperature",
        Some(&admin),
        None,
    );
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::OK, "body : {body}");
    assert_eq!(body["reset"], json!(["docia_temperature"]));
    assert!(
        (bench.state.settings_snapshot().docia_temperature - 0.1).abs() < 1e-9,
        "défaut rétabli à chaud"
    );
    // Clé inconnue → 422.
    let req = request(
        "DELETE",
        "/api/v1/admin/settings/cle_inconnue",
        Some(&admin),
        None,
    );
    let (status, _) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    common::teardown_db(&bench.db_name).await;
}

/// Engine : tags installés + sonde /api/ps (modèles chargés + VRAM) +
/// état worker — le wiremock du bench sert déjà JWKS/M2M ; on y monte
/// /api/tags et /api/ps (DOCIA_OLLAMA_URL pointe dessus).
#[tokio::test]
async fn engine_tags_et_ps_avec_worker() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};

    // Serveur OLLAMA dédié (pattern du test /api/v1/models : DOCIA_OLLAMA_URL
    // pointe dessus via les extras du bench).
    let ollama = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/tags"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "models": [{"name": "docia-llm:latest"}, {"name": "qwen3:1.7b"}]
        })))
        .mount(&ollama)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/ps"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "models": [{"name": "docia-llm:latest", "size": 6442450944u64, "size_vram": 5368709120u64}]
        })))
        .mount(&ollama)
        .await;
    let Some(bench) = bench_api(
        &[("DOCIA_OLLAMA_URL", &ollama.uri())],
        Arc::new(StubProcessor),
    )
    .await
    else {
        return;
    };

    let admin = common::token_for(&bench.key, "admin-console", "admin");
    let req = request("GET", "/api/v1/admin/engine", Some(&admin), None);
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::OK, "body : {body}");
    assert_eq!(body["active"], "docia-llm");
    assert_eq!(body["ollama_ok"], true);
    assert_eq!(body["installed"].as_array().unwrap().len(), 2);
    let loaded = body["loaded"].as_array().expect("loaded");
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0]["name"], "docia-llm:latest");
    assert_eq!(loaded[0]["size_vram"], 5368709120u64);
    assert_eq!(body["worker_enabled"], true);
    common::teardown_db(&bench.db_name).await;
}

/// La route M2M `/api/v1/models` reflète le SNAPSHOT après un switch à
/// chaud (sinon ged-am lirait un modèle mensonger) — shape inchangé.
#[tokio::test]
async fn models_reflete_le_snapshot() {
    let Some(bench) = bench_api(&[], Arc::new(StubProcessor)).await else { return };
    let admin = common::token_for(&bench.key, "admin-console", "admin");
    let req = request(
        "PUT",
        "/api/v1/admin/settings",
        Some(&admin),
        Some(json!({"docia_model": "docia-llm-v2"})),
    );
    assert_eq!(serve(bench.router.clone(), req).await.0, StatusCode::OK);

    let service = service_token_for(&bench.key, "ged-am");
    let req = request("GET", "/api/v1/models", Some(&service), None);
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::OK, "body : {body}");
    assert_eq!(body["active"], "docia-llm-v2", "snapshot, pas l'env boot");
    common::teardown_db(&bench.db_name).await;
}

/// Fix UI (revue Task 11) : le hook socle `useApiMutation/useApiQuery`
/// n'affiche que `body.detail` (convention FastAPI) — les réponses d'erreur
/// CONSOLE portent donc `detail` à côté de `error` (additif ; le contrat
/// M2M, lui, reste `{error}` pur). Le 422 PUT aplatit ses `details` par clé.
#[tokio::test]
async fn erreurs_console_portent_detail_pour_le_socle() {
    let Some(bench) = bench_api(&[], Arc::new(StubProcessor)).await else { return };
    let admin = common::token_for(&bench.key, "admin-console", "admin");

    // 409 reprocess : le motif "analyse_en_cours" doit être affichable.
    let id = soumet(&bench).await;
    sqlx::query("UPDATE jobs SET state='running' WHERE analysis_id = $1")
        .bind(&id)
        .execute(&bench.pool)
        .await
        .expect("job running");
    let token = service_token_for(&bench.key, "ged-am");
    let req = request(
        "POST",
        &format!("/api/v1/analyses/{id}/reprocess"),
        Some(&token),
        None,
    );
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["detail"], "analyse_en_cours", "motif affichable par le socle");

    // 422 PUT settings : détail aplati (motif par clé lisible en hub-alert).
    let req = request(
        "PUT",
        "/api/v1/admin/settings",
        Some(&admin),
        Some(json!({"docia_temperature": 5.0})),
    );
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let detail = body["detail"].as_str().unwrap_or_default();
    assert!(detail.contains("docia_temperature") && detail.contains("hors plage"), "{detail}");
    common::teardown_db(&bench.db_name).await;
}

// ---------------------------------------------------------------------------
// Task 6 (plan 2026-12-14) — `cancelled` dans les agrégats + breaker moteur.
// ---------------------------------------------------------------------------

/// `cancelled` est un état TERMINAL non-erreur : il apparaît dans counts,
/// il compte dans les terminales (dénominateur error_rate) mais PAS dans
/// le numérateur d'erreur — une annulation ne dégrade pas le taux.
#[tokio::test]
async fn stats_compte_cancelled_hors_erreur() {
    let Some(bench) = bench_api(&[], Arc::new(StubProcessor)).await else { return };
    let (_, _, _) = amorce_diagnostics(&bench).await; // 1 done + 1 error + 1 skipped
    // Annulée échue : insérée telle quelle (le worker la pose, Task 4).
    sqlx::query(
        "INSERT INTO analyses (id, status, profile, finished_at) \
         VALUES ('a-cnl', 'cancelled', $1::jsonb, NOW())",
    )
    .bind(json!({"categories": [], "fields": []}))
    .execute(&bench.pool)
    .await
    .expect("INSERT annulée");
    let admin = common::token_for(&bench.key, "admin-console", "admin");

    let req = request("GET", "/api/v1/admin/stats", Some(&admin), None);
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::OK, "body : {body}");
    assert_eq!(body["counts"]["cancelled"], 1, "l'annulée est comptée");
    let d = body["counts"]["done"].as_i64().unwrap();
    let s = body["counts"]["skipped"].as_i64().unwrap();
    let e = body["counts"]["error"].as_i64().unwrap();
    let c = body["counts"]["cancelled"].as_i64().unwrap();
    let taux = body["error_rate"].as_f64().unwrap();
    assert!(
        (taux - (e as f64) / ((d + s + e + c) as f64)).abs() < 1e-9,
        "error_rate = erreur / terminales INCLuant les annulées : {taux}"
    );
    // Annulée ≠ erreur : 1 error / 4 terminales, pas 1/3.
    assert!((taux - 0.25).abs() < 1e-9, "taux attendu 0.25 : {taux}");
    common::teardown_db(&bench.db_name).await;
}

/// L'état du breaker est exposé au Moteur (console) : ouvert + raison —
/// l'admin voit POURQUOI les analyses attendent sans consulter les logs.
#[tokio::test]
async fn engine_expose_le_breaker_ouvert() {
    let Some(bench) = bench_api(&[("DOCIA_OLLAMA_URL", "http://127.0.0.1:1")], Arc::new(StubProcessor))
        .await
    else {
        return;
    };
    // Ouverture manuelle (le worker la fait sur Fatal, Task 4).
    bench.state.ollama_breaker.ouvrir("panne");

    let admin = common::token_for(&bench.key, "admin-console", "admin");
    let req = request("GET", "/api/v1/admin/engine", Some(&admin), None);
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::OK, "body : {body}");
    assert_eq!(body["ollama_breaker_open"], true);
    assert_eq!(body["ollama_breaker_reason"], "panne");

    // Raison « modele_absent » traversée telle quelle.
    bench.state.ollama_breaker.ouvrir("modele_absent");
    let req = request("GET", "/api/v1/admin/engine", Some(&admin), None);
    let (_, body) = serve(bench.router.clone(), req).await;
    assert_eq!(body["ollama_breaker_reason"], "modele_absent");

    // Fermé → false + raison nulle.
    bench.state.ollama_breaker.fermer();
    let req = request("GET", "/api/v1/admin/engine", Some(&admin), None);
    let (_, body) = serve(bench.router.clone(), req).await;
    assert_eq!(body["ollama_breaker_open"], false);
    assert!(body["ollama_breaker_reason"].is_null());
    common::teardown_db(&bench.db_name).await;
}

// ---------------------------------------------------------------------------
// Task 7 (plan 2026-12-14) — POST /api/v1/analyses/{id}/cancel.
// ---------------------------------------------------------------------------

use tokio_util::sync::CancellationToken;
use std::time::Duration;

/// Stub qui ATTEND l'annulation (test cancel running) : sélectionne le
/// token ; garde-fou 5 s → Ok (le test échouera alors sur le statut).
struct AttendsToken;

#[async_trait::async_trait]
impl Processor for AttendsToken {
    async fn process(
        &self,
        _analysis_id: &str,
        _profile: &doc_ia::types::Profile,
        _temp_path: &std::path::Path,
        _settings: &doc_ia::settings::RuntimeSettings,
        cancel: Option<&CancellationToken>,
    ) -> Result<doc_ia::worker::ProcessorOutput, doc_ia::worker::ProcessorError> {
        match cancel {
            Some(token) => tokio::select! {
                _ = token.cancelled() => Err(doc_ia::worker::ProcessorError::Cancelled),
                _ = tokio::time::sleep(Duration::from_secs(5)) => Ok(
                    doc_ia::worker::ProcessorOutput {
                        result: doc_ia::types::AnalysisResult::default(),
                        text: String::new(),
                    },
                ),
            },
            None => {
                // Pas de token au claim (course cancel/claim — la route
                // créera le token PENDANT ce sommeil) : le stub reste en
                // vol 700 ms pour que le test observe le job `running`,
                // puis Ok — le worker tranchera à la persistance fraîche.
                tokio::time::sleep(Duration::from_millis(700)).await;
                Ok(doc_ia::worker::ProcessorOutput {
                    result: doc_ia::types::AnalysisResult::default(),
                    text: String::new(),
                })
            }
        }
    }
}

/// Cancel d'une analyse `pending` (job jamais claimé) : 200, job
/// supprimé, analyse `cancelled` + finished_at, source purgée (entrée
/// temp_paths retirée, fichier supprimé).
#[tokio::test]
async fn cancel_pending_200_purge_et_supprime_job() {
    let Some(bench) = bench_api(&[], Arc::new(StubProcessor)).await else { return };
    let id = soumet_pending(&bench).await;
    assert!(
        bench.state.temp_paths.lock().unwrap().contains_key(&id),
        "pré-requis : la source est enregistrée par le POST"
    );

    let token = service_token_for(&bench.key, "ged-am");
    let req = request(
        "POST",
        &format!("/api/v1/analyses/{id}/cancel"),
        Some(&token),
        None,
    );
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::OK, "body : {body}");
    assert_eq!(body["status"], "cancelled");

    let (jobs,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM jobs WHERE analysis_id = $1")
            .bind(&id)
            .fetch_one(&bench.pool)
            .await
            .expect("lecture jobs");
    assert_eq!(jobs, 0, "job pending supprimé");
    let (status_bdd, finished): (String, Option<chrono::DateTime<chrono::Utc>>) =
        sqlx::query_as("SELECT status, finished_at FROM analyses WHERE id = $1")
            .bind(&id)
            .fetch_one(&bench.pool)
            .await
            .expect("lecture analyse");
    assert_eq!(status_bdd, "cancelled");
    assert!(finished.is_some(), "état final horodaté");
    assert!(
        !bench.state.temp_paths.lock().unwrap().contains_key(&id),
        "source purgée (entrée retirée + fichier supprimé)"
    );
    common::teardown_db(&bench.db_name).await;
}

/// Amorce : POST analyse SANS traitement (job pending). Retourne l'id.
async fn soumet_pending(bench: &common::BenchApi) -> String {
    let token = service_token_for(&bench.key, "ged-am");
    let req = multipart_request(
        "/api/v1/analyses",
        Some(&token),
        &[
            file_part("file", "contrat.pdf", "application/pdf", b"%PDF-1.4 test".to_vec()),
            text_part("profile", &json!({
                "categories": [{"code": "contrat", "label": "Contrat"}],
                "fields": []
            }).to_string()),
        ],
    );
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::ACCEPTED, "POST : {body}");
    body["id"].as_str().expect("id présent").to_string()
}

/// Cancel d'une analyse `running` (job en vol) : 202 + token signalé ;
/// le worker converge `cancelled` (le stub attend le token).
#[tokio::test]
async fn cancel_running_202_puis_worker_converge_cancelled() {
    let Some(bench) = bench_api(&[], Arc::new(AttendsToken)).await else { return };
    let id = soumet_pending(&bench).await;

    // Traitement EN VOL : le stub attend le token (spawné, pas awaited).
    let state_vol = bench.state.clone();
    let handle = tokio::spawn(async move { run_once(&state_vol, Arc::new(AttendsToken)).await });
    tokio::time::sleep(Duration::from_millis(300)).await; // claim + attente stub
    let (running,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM jobs WHERE analysis_id = $1 AND state = 'running'")
            .bind(&id)
            .fetch_one(&bench.pool)
            .await
            .expect("lecture job en vol");
    assert_eq!(running, 1, "pré-requis : job en vol (claimé)");

    let token = service_token_for(&bench.key, "ged-am");
    let req = request(
        "POST",
        &format!("/api/v1/analyses/{id}/cancel"),
        Some(&token),
        None,
    );
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::ACCEPTED, "body : {body}");
    assert_eq!(body["cancel_requested"], true);

    // Le stub se réveille → Cancelled → worker converge `cancelled`.
    let traite = tokio::join!(handle).0.expect("run_once ne panique pas");
    assert!(traite, "le job en vol a été finalisé annulé");
    let (status_bdd,): (String,) =
        sqlx::query_as("SELECT status FROM analyses WHERE id = $1")
            .bind(&id)
            .fetch_one(&bench.pool)
            .await
            .expect("lecture analyse");
    assert_eq!(status_bdd, "cancelled", "convergence par le worker");
    let (state_job,): (String,) =
        sqlx::query_as("SELECT state FROM jobs WHERE analysis_id = $1")
            .bind(&id)
            .fetch_one(&bench.pool)
            .await
            .expect("lecture job");
    assert_eq!(state_job, "cancelled");
    assert!(
        bench.state.token_de(&id).is_none(),
        "token retiré du registre en finalisation"
    );
    common::teardown_db(&bench.db_name).await;
}

/// Cancel d'une analyse terminale : 409 `deja_terminee`, AUCUNE écriture.
#[tokio::test]
async fn cancel_terminal_409() {
    let Some(bench) = bench_api(&[], Arc::new(StubProcessor)).await else { return };
    let id = soumet_et_termine(&bench).await;

    let token = service_token_for(&bench.key, "ged-am");
    let req = request(
        "POST",
        &format!("/api/v1/analyses/{id}/cancel"),
        Some(&token),
        None,
    );
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::CONFLICT, "body : {body}");
    assert_eq!(body["error"], "deja_terminee");
    let (status_bdd,): (String,) =
        sqlx::query_as("SELECT status FROM analyses WHERE id = $1")
            .bind(&id)
            .fetch_one(&bench.pool)
            .await
            .expect("lecture analyse");
    assert_eq!(status_bdd, "done", "aucune écriture sur terminal");
    common::teardown_db(&bench.db_name).await;
}

/// Cancel d'un id inconnu → 404. Sans token → 401. Rôle user → 403
/// socle byte-exact (composite console+M2M, miroir reprocess).
#[tokio::test]
async fn cancel_404_401_403() {
    let Some(bench) = bench_api(&[], Arc::new(StubProcessor)).await else { return };
    // 404.
    let token = service_token_for(&bench.key, "ged-am");
    let req = request("POST", "/api/v1/analyses/inconnu/cancel", Some(&token), None);
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "body : {body}");
    // 401.
    let req = request("POST", "/api/v1/analyses/inconnu/cancel", None, None);
    let (status, _) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // 403 (rôle user, composite : ni service ni admin).
    let user = common::token_for(&bench.key, "alice", "user");
    let req = request("POST", "/api/v1/analyses/inconnu/cancel", Some(&user), None);
    let (status, body) = serve(bench.router.clone(), req).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body : {body}");
    assert_eq!(
        body["detail"],
        "Rôle insuffisant. Requis: admin, Actuel: user"
    );
    common::teardown_db(&bench.db_name).await;
}
