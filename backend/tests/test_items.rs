// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Smoke tests du harness porté (ruling C2, plan 2026-11-23-doc-ia-v0.1) —
//! adaptés de `HUBsocle/rust/app-skeleton/tests/test_items.rs`.
//!
//! Seuls les tests SANS table `app_items` sont portés (health + gates auth
//! 401/403) : ils prouvent le mécanisme complet (config map, wiremock JWKS,
//! tokens RSA, oneshot tower, RoleGuard) sans dépendre du module démo
//! `items`, remplacé par les routes analyses dans les tasks suivantes —
//! même logique que ged-am (commit « retrait démo items »). Les tests DB du
//! squelette (CRUD app_items) ne sont PAS portés pour la même raison ; les
//! helpers DB du harness (`setup_test_db`, `apply_app_migrations`, …) sont
//! éprouvés par `test_migrations.rs` (Task 3).
//!
//! Skip gracieux sans `DATABASE_URL` : aucun de ces tests n'y touche (pool
//! paresseux, le gate répond avant tout accès SQL).

mod common;

use std::sync::Arc;

use common::{app_router, generate_key, request, serve, state_with_jwks, test_config, token_for};
use hub_client::config::Config;
use serde_json::json;

// ---------------------------------------------------------------------------
// Test 1 — health expose la version du socle (littéral APP_SOCLE_TARGET)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_health_exposes_socle_version() {
    let server = wiremock::MockServer::start().await;
    let cfg = Arc::new(Config::from_map(&test_config(&server)));
    let state = hub_client::state::AppState::build(cfg).await.expect("assemblage AppState");
    let router = app_router(state);

    let (status, body) = serve(router, request("GET", "/api/health", None, None)).await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(body["status"], "healthy");
    assert_eq!(
        body["socle_version"], "2.36.1",
        "socle_version = APP_SOCLE_TARGET (littéral déclaré)"
    );
}

// ---------------------------------------------------------------------------
// Gates auth — 401 sans token sur les endpoints démo + 403 viewer
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_requires_auth_401_on_all_endpoints() {
    let server = wiremock::MockServer::start().await;
    let key = generate_key();
    let pool = hub_client::database::connect_lazy(&Arc::new(Config::from_map(&test_config(
        &server,
    ))));
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    let router = app_router(state.clone());

    // Aucun DB requis : le gate require_role répond AVANT tout accès SQL.
    let cases = [
        ("GET", "/api/items"),
        ("POST", "/api/items"),
        ("GET", "/api/items/00000000-0000-0000-0000-000000000000"),
        ("DELETE", "/api/items/00000000-0000-0000-0000-000000000000"),
    ];
    for (method, uri) in cases {
        let (status, body) = serve(
            router.clone(),
            request(
                method,
                uri,
                None,
                if method == "POST" {
                    Some(json!({"name": "x"}))
                } else {
                    None
                },
            ),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::UNAUTHORIZED, "{method} {uri}");
        assert_eq!(
            body["detail"], "Token d'authentification requis",
            "{method} {uri} — message hub-client réaligné G7"
        );
    }

    state.pool.close().await;
}

#[tokio::test]
async fn test_viewer_role_403() {
    let server = wiremock::MockServer::start().await;
    let key = generate_key();
    let pool = hub_client::database::connect_lazy(&Arc::new(Config::from_map(&test_config(
        &server,
    ))));
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    let router = app_router(state.clone());

    // Rôle viewer < user requis : 403 « Rôle insuffisant. Requis: user,
    // Actuel: viewer » (format exact auth.py:848-853, réaligné G7).
    let viewer = token_for(&key, "viewer1", "viewer");
    let (status, body) = serve(
        router.clone(),
        request("GET", "/api/items", Some(&viewer), None),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::FORBIDDEN);
    assert_eq!(
        body,
        json!({"detail": "Rôle insuffisant. Requis: user, Actuel: viewer"}),
    );

    // POST même gate.
    let (status, body) = serve(
        router,
        request(
            "POST",
            "/api/items",
            Some(&viewer),
            Some(json!({"name": "x"})),
        ),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::FORBIDDEN);
    assert_eq!(
        body["detail"],
        "Rôle insuffisant. Requis: user, Actuel: viewer"
    );

    state.pool.close().await;
}
