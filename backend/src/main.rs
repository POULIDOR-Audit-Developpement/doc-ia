// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Point d'entrée du squelette d'app fine Rust — usage piné (ruling G4) :
//!
//! 1. `AppState::build` du socle (pool best-effort, mode dégradé si Hub
//!    down), état métier doc-ia par-dessus (`AppState::new` + processor
//!    `text-v1` injecté) ;
//! 2. `worker::spawn` — boucle d'analyses en fond (no-op si
//!    `DOCIA_WORKER_ENABLED=0`) ;
//! 3. `run_lifespan(state.socle, shutdown_rx)` — register en TÂCHE DE FOND,
//!    le serveur démarre toujours (fix I2) ;
//! 4. **serve IMMÉDIAT** `axum::serve(listener, create_router(socle,
//!    routes::router(state)))` — l'app répond dès le bind ;
//! 5. à SIGTERM/SIGINT : `shutdown_tx.send(true)` (aborte le register en
//!    cours) → axum termine les requêtes en vol → `stop_lifespan` (join des
//!    handles, stop worker outbox, purge, fermeture du pool).
//!
//! Écoute : `0.0.0.0:8000` (healthcheck compose `curl
//! http://localhost:8000/api/health`, mapping compose `${API_PORT}:8000`).

use std::sync::Arc;

use tokio::net::TcpListener;
use tokio::sync::watch;
use tracing::{error, info, warn};

use doc_ia::config::Config as DociaConfig;
use doc_ia::processor::TextV1;
use doc_ia::routes;
use doc_ia::state::AppState;
use doc_ia::worker::{self, Processor};
use hub_client::app::{create_router, run_lifespan, stop_lifespan};
use hub_client::config::Config;
use hub_client::logging::init_logging;

/// Port d'écoute du conteneur (défaut 8000 — convention socle/API_PORT).
const BIND_ADDR: &str = "0.0.0.0:8000";

fn main() {
    // Workers du runtime : APP_WORKERS (défaut num_cpus, parité
    // Config.app_workers / uvicorn workers). Équivalent `#[tokio::main]`
    // mais compte de workers DYNAMIQUE (l'attribut n'accepte qu'un
    // littéral) — séquence de démarrage identique.
    let workers = std::env::var("APP_WORKERS")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|workers| *workers > 0)
        .unwrap_or_else(num_cpus::get);
    init_logging("");
    info!("🦀 Runtime tokio démarré ({workers} worker(s))");
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .enable_all()
        .build()
        .expect("runtime tokio")
        .block_on(run());
}

async fn run() {
    // 1. Configs (socle + extras DOCIA) + états : socle d'abord (pool
    //    best-effort — DB absente au boot = mode dégradé, les routes DB
    //    répondront 500 jusqu'à ce qu'elle revienne), puis état métier
    //    doc-ia par-dessus (processor injecté — ruling E-②).
    let cfg = Arc::new(Config::from_env());
    let socle = match hub_client::state::AppState::build(cfg).await {
        Ok(socle) => socle,
        Err(err) => {
            error!("❌ Assemblage AppState socle impossible : {err}");
            std::process::exit(1);
        }
    };
    let docia_cfg = Arc::new(DociaConfig::from_env());
    // Processeur actif (registre `DOCIA_PROCESSOR`, v0.1 = text-v1) : client
    // Ollama construit UNE SEULE FOIS ici (ruling 4) et partagé par le
    // worker et l'état métier.
    let processor: Arc<dyn Processor> = Arc::new(TextV1::new((*docia_cfg).clone()));
    let state = AppState::new(socle, docia_cfg, processor.clone());
    // 2. Worker doc-ia en tâche de fond — no-op si DOCIA_WORKER_ENABLED=0
    //    (contrat `spawn`, parité GED_WORKER_ENABLED ged-am).
    worker::spawn(state.clone(), processor);

    // 2 bis. Réglages runtime (Task 3, plan 2026-12-01-console-admin) :
    //    overrides DB appliqués best-effort — la DB peut être absente au
    //    boot (mode dégradé socle) ou la migration 110 pas encore passée
    //    (elle court dans `run_lifespan`, APRÈS ce point) : on part du
    //    principe dégradé et la réconciliation paresseuse (tick du worker +
    //    GET console) converge dès qu'une lecture réussit.
    state.marquer_settings_degrades();
    doc_ia::settings::reconcile_if_degraded(&state).await;

    // 3. Lifespan (register en fond, migrations, outbox, time-sync).
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let handles = run_lifespan(state.socle.clone(), shutdown_rx).await;

    // 4. Serve IMMÉDIAT (usage piné G4) : le bind précède tout endpoint
    //    bloquant — l'app sert même Hub injoignable.
    let listener = match TcpListener::bind(BIND_ADDR).await {
        Ok(listener) => listener,
        Err(err) => {
            error!("❌ Bind {BIND_ADDR} impossible : {err}");
            std::process::exit(1);
        }
    };
    let router = create_router(state.socle.clone(), routes::router(state.clone()));
    info!("🌐 API en écoute sur http://{BIND_ADDR} (serve immédiat)");

    if let Err(err) = axum::serve(listener, router)
        .with_graceful_shutdown(shutdown_signal(shutdown_tx))
        .await
    {
        error!("❌ Serveur : {err}");
    }

    // 5. Arrêt propre : join des handles (register/time-sync), stop worker
    //    outbox, purge best-effort, fermeture du pool (parité shutdown
    //    create_app Python).
    stop_lifespan(&state.socle, handles).await;
}

/// SIGTERM (docker stop) / SIGINT (Ctrl-C) → `shutdown_tx.send(true)` : le
/// watch channel aborte le register en cours et arrête la boucle time-sync,
/// puis axum::serve termine les requêtes en vol avant son retour.
async fn shutdown_signal(shutdown_tx: watch::Sender<bool>) {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(err) => warn!("⚠️ SIGTERM handler indisponible : {err}"),
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
    info!("🛑 Signal d'arrêt reçu — arrêt gracieux");
    let _ = shutdown_tx.send(true);
}
