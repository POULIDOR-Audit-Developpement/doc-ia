// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Harness commun des tests d'intégration doc-ia — PORTÉ de ged-am
//! (référence du parc, ruling C2 du plan 2026-11-23-doc-ia-v0.1 : le
//! générateur INITIALISE v2 n'a copié aucun test, le squelette ged-am
//! variante Rust porte le harness complet).
//!
//! Mécanisme identique à `ged-am/backend/tests/common/mod.rs` :
//! fixtures RSA + wiremock (JWKS) + oneshot tower + PostgreSQL réel jetable
//! (skip gracieux sans `DATABASE_URL`/`HUB_TEST_DATABASE_URL`).
//! Adaptations : noms de crate/imports (`doc-ia` au lieu de `ged-am`),
//! APP_SLUG/tokens sur `doc-ia`, bases jetables préfixées `doc_ia_test_`.
//! Les helpers spécifiques GED (multipart upload, mocks Meilisearch,
//! minimal_pdf, grant_domains) ne sont PAS portés — doc-ia reconstruira
//! les siens au fil des tasks (multipart `file`/`profile` ≠ multipart GED).
//!
//! Réutilisable par tous les tests suivants (config, validation, migrations,
//! routes analyses, worker) : tout est `pub`.
//!
//! `allow(dead_code)` : plusieurs helpers (DB jetable, mocks M2M, serve_raw)
//! sont adoptés task par task — ils portent le harness COMPLET dès maintenant
//! (ruling C2) mais ne deviennent utilisés qu'à l'arrivée des tests concernés.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::request::Request;
use axum::http::{header::AUTHORIZATION, StatusCode};
use axum::Router;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine;
use rsa::pkcs1::EncodeRsaPrivateKey;
use rsa::pkcs8::LineEnding;
use rsa::traits::PublicKeyParts;
use rsa::{RsaPrivateKey, RsaPublicKey};
use serde_json::{json, Value};
use sqlx::PgPool;
use tower::ServiceExt;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use doc_ia::items::items_router;
use doc_ia::types::{AnalysisResult, FieldSuggestion, Suggestion};
use doc_ia::worker::{Processor, ProcessorOutput};
use hub_client::app::create_router;
use hub_client::config::Config;
use hub_client::database::apply_migrations;
use hub_client::state::AppState;

// ---------------------------------------------------------------------------
// Harness — config, clés RSA/JWKS/tokens (patterns ged-am)
// ---------------------------------------------------------------------------

pub fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// Config déterministe : Hub simulé (wiremock), POSTGRES_HOST non résolvable
/// (pool paresseux) — le pool réel vient de `fresh_pool(db.url)`.
pub fn test_config(server: &MockServer) -> BTreeMap<String, String> {
    let uri = server.uri();
    let rest = uri.strip_prefix("http://").expect("uri http://");
    let (host, port) = rest.rsplit_once(':').expect("host:port");
    map(&[
        ("APP_SLUG", "doc-ia"),
        ("APP_NAME", "Doc IA"),
        ("APP_SOCLE_TARGET", "2.36.1"),
        ("HUB_INTERNAL_HOST", host),
        ("HUB_API_PORT", port),
        ("HUB_HOST", "10.0.0.1"),
        ("APP_HOST", "10.0.0.42"),
        ("POSTGRES_HOST", "postgres.invalid"),
        ("API_PORT", "9045"),
        ("FRONTEND_PORT", "4250"),
    ])
}

pub fn generate_key() -> RsaPrivateKey {
    let mut rng = rand::thread_rng();
    RsaPrivateKey::new(&mut rng, 2048).expect("clé RSA 2048 de test")
}

pub fn encode_token(key: &RsaPrivateKey, kid: &str, claims: Value) -> String {
    let pem = key.to_pkcs1_pem(LineEnding::LF).expect("PEM PKCS#1");
    let encoding =
        jsonwebtoken::EncodingKey::from_rsa_pem(pem.as_bytes()).expect("encoding key RSA");
    let mut header = jsonwebtoken::Header::new(jsonwebtoken::Algorithm::RS256);
    header.kid = Some(kid.to_string());
    jsonwebtoken::encode(&header, &claims, &encoding).expect("encodage JWT")
}

/// JWT Hub de test : rôle de l'app porté par la claim `apps.{APP_SLUG}`
/// (lecture hub-client `RoleGuard` → `get_app_role_level(APP_SLUG)`).
/// Rôles : viewer | user | manager | admin (hiérarchie RoleLevel).
pub fn token_for(key: &RsaPrivateKey, sub: &str, role: &str) -> String {
    let now = chrono::Utc::now().timestamp();
    encode_token(
        key,
        "kid-test",
        json!({
            "sub": sub,
            "apps": {"doc-ia": role},
            "type": "user",
            "exp": now + 600,
            "iat": now,
            "jti": "t1",
            "roles": [],
        }),
    )
}

/// JWT service-account M2M (claim `type: "service"`) — reconnu par
/// `TokenPayload::is_service_account` (trois signaux socle : type de token,
/// claim `roles` portant `service_account`, rôle app `service`) ; c'est le
/// gate `require_service_account()` exigé sur les routes /api/v1 (Task 8,
/// ruling 3).
pub fn service_token_for(key: &RsaPrivateKey, sub: &str) -> String {
    let now = chrono::Utc::now().timestamp();
    encode_token(
        key,
        "kid-test",
        json!({
            "sub": sub,
            "apps": {"doc-ia": "service"},
            "type": "service",
            "exp": now + 600,
            "iat": now,
            "jti": "t1",
            "roles": [],
        }),
    )
}

// ---------------------------------------------------------------------------
// Multipart (Task 8) — construction minimale, boundary fixe en test
// ---------------------------------------------------------------------------

/// Boundary fixe (les tests n'ont aucun risque de collision de contenu).
pub const MULTIPART_BOUNDARY: &str = "dociatestboundary42";

/// Partie d'un corps multipart/FormData : fichier (`filename` + content-type)
/// ou champ texte.
pub struct MpPart {
    pub name: String,
    pub filename: Option<String>,
    pub content_type: Option<String>,
    pub bytes: Vec<u8>,
}

/// Partie fichier du champ `file` (contrat doc-ia : 1 fichier par POST).
pub fn file_part(
    name: &str,
    filename: &str,
    content_type: &str,
    bytes: impl Into<Vec<u8>>,
) -> MpPart {
    MpPart {
        name: name.to_string(),
        filename: Some(filename.to_string()),
        content_type: Some(content_type.to_string()),
        bytes: bytes.into(),
    }
}

/// Champ texte du formulaire (le champ `profile` = JSON string).
pub fn text_part(name: &str, value: &str) -> MpPart {
    MpPart {
        name: name.to_string(),
        filename: None,
        content_type: None,
        bytes: value.as_bytes().to_vec(),
    }
}

/// Requête POST multipart/FormData, corps construit à la main (style multer) —
/// même shape que ce que produirait un navigateur (`FormData` JS).
/// `token: None` → aucune entête Authorization (401 sans token).
pub fn multipart_request(uri: &str, token: Option<&str>, parts: &[MpPart]) -> Request<Body> {
    let mut body: Vec<u8> = Vec::new();
    for part in parts {
        body.extend_from_slice(format!("--{}\r\n", MULTIPART_BOUNDARY).as_bytes());
        match (&part.filename, &part.content_type) {
            (Some(filename), Some(ct)) => {
                body.extend_from_slice(
                    format!(
                        "Content-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\n",
                        part.name, filename
                    )
                    .as_bytes(),
                );
                body.extend_from_slice(format!("Content-Type: {ct}\r\n").as_bytes());
            }
            (Some(filename), None) => {
                body.extend_from_slice(
                    format!(
                        "Content-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\n",
                        part.name, filename
                    )
                    .as_bytes(),
                );
            }
            _ => {
                body.extend_from_slice(
                    format!(
                        "Content-Disposition: form-data; name=\"{}\"\r\n",
                        part.name
                    )
                    .as_bytes(),
                );
            }
        }
        body.extend_from_slice(b"\r\n");
        body.extend_from_slice(&part.bytes);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{}--\r\n", MULTIPART_BOUNDARY).as_bytes());

    let mut builder = Request::builder()
        .method("POST")
        .uri(uri)
        .header(
            "content-type",
            format!("multipart/form-data; boundary={MULTIPART_BOUNDARY}"),
        );
    if let Some(token) = token {
        builder = builder.header(AUTHORIZATION, format!("Bearer {token}"));
    }
    builder
        .body(Body::from(body))
        .expect("requête multipart")
}

pub async fn serve(router: Router, req: Request<Body>) -> (StatusCode, Value) {
    let response = router.oneshot(req).await.expect("réponse in-process");
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 1_048_576)
        .await
        .expect("corps lisible");
    let json = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&body).unwrap_or(Value::Null)
    };
    (status, json)
}

/// Variante de [`serve`] pour les réponses binaires : statut + headers +
/// octets bruts (pas de parse JSON).
pub async fn serve_raw(
    router: Router,
    req: Request<Body>,
) -> (StatusCode, axum::http::HeaderMap, axum::body::Bytes) {
    let response = router.oneshot(req).await.expect("réponse in-process");
    let status = response.status();
    let headers = response.headers().clone();
    let body = axum::body::to_bytes(response.into_body(), 8_388_608)
        .await
        .expect("corps lisible");
    (status, headers, body)
}

pub fn request(method: &str, uri: &str, token: Option<&str>, body: Option<Value>) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        builder = builder.header(AUTHORIZATION, format!("Bearer {token}"));
    }
    match body {
        Some(value) => builder
            .header("content-type", "application/json")
            .body(Body::from(value.to_string()))
            .expect("requête JSON"),
        None => builder.body(Body::empty()).expect("requête"),
    }
}

/// State de test : JWKS servis par le serveur simulé, cache JWKS en tmpdir
/// (convention G3 : initialize peut écrire son cache — jamais dans le repo).
pub async fn state_with_jwks(
    server: &MockServer,
    pool: PgPool,
    key: &RsaPrivateKey,
    cfg_map: BTreeMap<String, String>,
) -> Arc<AppState> {
    let registry_storage = tempfile::tempdir().expect("tmpdir registry").keep();
    state_with_jwks_isolated(server, pool, key, cfg_map, registry_storage).await
}

/// State de test avec storage du registry redirigé (le register M2M écrit
/// `.hub_credentials` + lock — en tempdir, aucun état résiduel partagé
/// entre runs, parité `AppState::with_pool_isolated`).
pub async fn state_with_jwks_isolated(
    server: &MockServer,
    pool: PgPool,
    key: &RsaPrivateKey,
    cfg_map: BTreeMap<String, String>,
    registry_storage: PathBuf,
) -> Arc<AppState> {
    let public = RsaPublicKey::from(key);
    let jwks = json!({
        "keys": [{
            "kty": "RSA",
            "use": "sig",
            "alg": "RS256",
            "kid": "kid-test",
            "n": B64.encode(public.n().to_bytes_be()),
            "e": B64.encode(public.e().to_bytes_be()),
        }]
    });
    Mock::given(method("GET"))
        .and(path("/api/auth/.well-known/jwks.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(jwks))
        .mount(server)
        .await;
    let cfg = Arc::new(Config::from_map(&cfg_map));
    let cache = tempfile::tempdir().expect("tmpdir").keep();
    let state = AppState::with_pool_isolated(cfg, pool, registry_storage, cache.join("jwks.json"));
    state.auth.initialize().await.ok();
    state
}

/// Routes HUB simulées pour le M2M sortant : register (200 + credentials),
/// mint `client_credentials` (200 + access_token — sans `expires_at` le
/// fallback socle 28 min s'applique) et discovery listant les services
/// demandés (l'entrée n'est ajoutée à la réponse discover QUE si `Some`).
/// 2e wiremock = faux service. Clé `services` acceptée par le discover
/// hub-client (parité : shared_services | services | apps).
pub async fn mount_hub_m2m(server: &MockServer, service_slug_uri: Option<(&str, &str)>) {
    Mock::given(method("POST"))
        .and(path("/api/apps/register"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "is_new": true,
            "credentials": {"client_id": "cid-test", "client_secret": "secret-test"},
        })))
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/auth/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "m2m-test-token",
        })))
        .mount(server)
        .await;
    let services: Vec<Value> = match service_slug_uri {
        Some((slug, uri)) => vec![json!({
            "slug": slug,
            "name": slug,
            "api_url": uri,
            "is_shared": true,
            "is_healthy": true,
        })],
        None => Vec::new(),
    };
    Mock::given(method("GET"))
        .and(path("/api/apps/discover"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "services": services,
        })))
        .mount(server)
        .await;
}

/// Corps JSON des requêtes reçues par le serveur simulé pour (méthode,
/// chemin exact) — filtre le bruit (JWKS, health…) et parse les bodies.
pub async fn received_json(server: &MockServer, verb: &str, route: &str) -> Vec<Value> {
    let requests = server.received_requests().await.unwrap_or_default();
    requests
        .iter()
        .filter(|req| req.method.as_str() == verb && req.url.path() == route)
        .filter_map(|req| serde_json::from_slice(&req.body).ok())
        .collect()
}

/// Nombre de requêtes reçues pour (méthode, chemin exact) — SANS parse du
/// corps (une requête sans body — DELETE — n'est pas du JSON).
pub async fn received_count(server: &MockServer, verb: &str, route: &str) -> usize {
    let requests = server.received_requests().await.unwrap_or_default();
    requests
        .iter()
        .filter(|req| req.method.as_str() == verb && req.url.path() == route)
        .count()
}

/// Router complet de l'app (socle core/backup + métier) — même assemblage
/// que main.rs (`create_router(state, items_router(state))`, jusqu'au
/// remplacement du démo items par les routes analyses).
pub fn app_router(state: Arc<AppState>) -> Router {
    create_router(state.clone(), items_router(state))
}

// ---------------------------------------------------------------------------
// Banc d'essai API (Task 8+) — socle JWKS + état doc-ia + routeur métier
// ---------------------------------------------------------------------------

/// Processeur STUB des tests API : succès fixe (la logique métier réelle est
/// la Task 7, testée par test_processor.rs — ici seul le contrat route ↔
/// worker est en jeu). Porte le même résultat que le stub de test_worker.rs.
pub struct StubProcessor;

#[async_trait]
impl Processor for StubProcessor {
    async fn process(
        &self,
        _analysis_id: &str,
        _profile: &doc_ia::types::Profile,
        _temp_path: &std::path::Path,
        _settings: &doc_ia::settings::RuntimeSettings,
        _cancel: Option<&tokio_util::sync::CancellationToken>,
    ) -> Result<ProcessorOutput, doc_ia::worker::ProcessorError> {
        Ok(ProcessorOutput {
            result: AnalysisResult {
                classification: vec![Suggestion {
                    code: "contrat".into(),
                    confidence: 0.9,
                    alternates: vec![],
                }],
                fields: std::collections::HashMap::from([(
                    "titre".to_string(),
                    FieldSuggestion {
                        value: Some("Contrat X".into()),
                        confidence: 0.8,
                    },
                )]),
                warnings: vec![],
            },
            text: "CONTRAT DE TRAVAIL — texte extrait du document.".into(),
        })
    }
}

/// Banc d'essai des tests API : base jetable + migrations + socle JWKS
/// (wiremock) + état doc-ia (processor injecté) + routeur complet — même
/// assemblage que main.rs (`create_router(socle, routes::router(state))`).
pub struct BenchApi {
    pub pool: PgPool,
    /// État doc-ia (extras : temp_paths, cfg, processor).
    pub state: Arc<doc_ia::state::AppState>,
    pub router: Router,
    pub server: MockServer,
    pub key: RsaPrivateKey,
    pub db_name: String,
}

/// Montage du banc : `extras` complète la config test (DOCIA_* — ex.
/// `DOCIA_MAX_FILE_BYTES` réduit pour tester le 413 sans vrai gros fichier,
/// `DOCIA_OLLAMA_URL` pointé sur le wiremock pour /api/tags). `None` → skip
/// gracieux (DB absente).
pub async fn bench_api(
    extras: &[(&str, &str)],
    processor: Arc<dyn Processor>,
) -> Option<BenchApi> {
    let Some(db) = setup_test_db().await else { return None };
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let server = MockServer::start().await;
    let mut cfg_map = test_config(&server);
    for (key, value) in extras {
        cfg_map.insert(key.to_string(), value.to_string());
    }
    let key = generate_key();
    let socle = state_with_jwks(&server, pool.clone(), &key, cfg_map.clone()).await;
    let docia_cfg = Arc::new(doc_ia::config::Config::from_map(&cfg_map));
    let state = doc_ia::state::AppState::new(socle.clone(), docia_cfg, processor);
    let router = create_router(socle, doc_ia::routes::router(state.clone()));
    Some(BenchApi {
        pool,
        state,
        router,
        server,
        key,
        db_name: db.name,
    })
}

// ---------------------------------------------------------------------------
// Harness DB — même base jetable que ged-am
// ---------------------------------------------------------------------------

pub struct TestDb {
    pub url: String,
    pub name: String,
}

pub fn swap_dbname(url: &str, dbname: &str) -> String {
    let (core, query) = match url.split_once('?') {
        Some((c, q)) => (c, Some(q)),
        None => (url, None),
    };
    let base = core.rsplit_once('/').map(|(b, _)| b).unwrap_or(core);
    match query {
        Some(q) => format!("{base}/{dbname}?{q}"),
        None => format!("{base}/{dbname}"),
    }
}

pub fn base_url() -> String {
    std::env::var("DATABASE_URL")
        .or_else(|_| std::env::var("HUB_TEST_DATABASE_URL"))
        .unwrap_or_default()
}

/// Base PostgreSQL jetable ; `None` → skip gracieux (DB absente/injoignable).
pub async fn setup_test_db() -> Option<TestDb> {
    let base = base_url();
    if base.is_empty() {
        eprintln!("⏭️ SKIP test doc-ia : DATABASE_URL absent");
        return None;
    }
    let admin = match PgPool::connect(&base).await {
        Ok(pool) => pool,
        Err(err) => {
            eprintln!("⏭️ SKIP test doc-ia : DATABASE_URL injoignable ({err})");
            return None;
        }
    };
    let name = format!(
        "doc_ia_test_{}",
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
    );
    if let Err(err) = sqlx::query(&format!("CREATE DATABASE {name}"))
        .execute(&admin)
        .await
    {
        eprintln!("⏭️ SKIP test doc-ia : CREATE DATABASE impossible ({err})");
        admin.close().await;
        return None;
    }
    admin.close().await;
    Some(TestDb {
        url: swap_dbname(&base, &name),
        name,
    })
}

pub async fn fresh_pool(url: &str) -> PgPool {
    PgPool::connect(url).await.expect("pool de test")
}

/// Migrations de l'app (001+) + crate socle embarquée (090+ outbox) —
/// dossiers FUSIONNÉS, hub-client embarqué dans backend/ (≠ squelette).
pub async fn apply_app_migrations(pool: &PgPool) {
    let crate_migrations =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("hub-client/migrations");
    let app_migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    apply_migrations(pool, vec![crate_migrations, app_migrations])
        .await
        .expect("migrations app + crate");
}

pub async fn teardown_db(name: &str) {
    let admin = PgPool::connect(&swap_dbname(&base_url(), "postgres"))
        .await
        .expect("admin reconnect");
    let _ = sqlx::query(&format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"))
        .execute(&admin)
        .await;
    admin.close().await;
}
