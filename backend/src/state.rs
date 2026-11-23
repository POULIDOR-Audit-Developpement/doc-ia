// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! État applicatif DOCIA (Task 6, plan 2026-11-23-doc-ia-v0.1) — coquille
//! d'app fine autour de l'état SOCLE [`hub_client::state::AppState`] :
//! le socle garde son contrat (pool, auth, M2M, registry, outbox — jamais
//! de type métier doc-ia dedans), l'app ajoute ses extras :
//!
//! - [`AppState::cfg`] : config métier DOCIA ([`crate::config::Config`],
//!   extras uniquement — la config socle reste dans le socle) ;
//! - [`AppState::temp_paths`] : chemins des fichiers sources en attente
//!   (analysis_id → path, rempli par la route POST Task 8 ; LU au claim du
//!   worker, retiré à l'état terminal — ruling D-③ du fix round 1) ;
//! - [`AppState::processor`] : processeur actif (`DOCIA_PROCESSOR`, Task 8 —
//!   le worker et la route POST partagent la même instance, ruling 4 : le
//!   client Ollama est construit UNE seule fois) ;
//! - [`AppState::semaphore`] : borne de concurrence des analyses
//!   (`DOCIA_MAX_CONCURRENT_ANALYSES`, défaut 1 — ruling 3).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use sqlx::PgPool;
use tokio::sync::Semaphore;

use crate::config::Config;
use crate::worker::Processor;

/// État complet partagé par le worker et les routes métier (Task 8+).
pub struct AppState {
    /// État socle hub-client (pool PostgreSQL, auth, M2M, registry, outbox).
    pub socle: Arc<hub_client::state::AppState>,
    /// Config métier DOCIA (extras uniquement).
    pub cfg: Arc<Config>,
    /// analysis_id → chemin du fichier source temporaire en attente de
    /// traitement. Le claim CLONE l'entrée (le processeur travaille sur sa
    /// propre copie : la source survit aux attempts intermédiaires et le
    /// retry re-copie — ruling D-③) ; l'entrée est retirée quand l'analyse
    /// atteint un état terminal (done / skipped / error après épuisement
    /// des retries), ET le fichier est supprimé (ruling E-①). Remplie par la
    /// route POST (Task 8).
    pub temp_paths: Mutex<HashMap<String, PathBuf>>,
    /// Processeur actif (Task 7 implémenté, Task 8 injecté) — la même
    /// instance sert au worker (claim → process) et resterait disponible aux
    /// routes futures ; `Arc<dyn Processor>` : le contrat API ne dépend jamais
    /// du registre concret (`DOCIA_PROCESSOR`, spec §6.1).
    pub processor: Arc<dyn Processor>,
    /// Analyses simultanées autorisées (défaut 1 en v1 CPU, spec §13) —
    /// un permis acquis par traitement, côté [`crate::worker::run_once`].
    pub semaphore: Arc<Semaphore>,
}

impl AppState {
    /// Assemble l'état doc-ia par-dessus un état socle déjà construit
    /// (production : [`hub_client::state::AppState::build`] ; tests :
    /// `with_pool`). Le sémaphore est dimensionné une fois pour toutes
    /// depuis `DOCIA_MAX_CONCURRENT_ANALYSES` (plancher 1 : 0 permis
    /// signifierait un worker bloqué pour toujours).
    pub fn new(
        socle: Arc<hub_client::state::AppState>,
        cfg: Arc<Config>,
        processor: Arc<dyn Processor>,
    ) -> Arc<AppState> {
        let permits = cfg.docia_max_concurrent_analyses.max(1);
        Arc::new(AppState {
            socle,
            cfg,
            temp_paths: Mutex::new(HashMap::new()),
            processor,
            semaphore: Arc::new(Semaphore::new(permits)),
        })
    }

    /// Pool PostgreSQL partagé (délégation au socle — le worker et les
    /// routes n'accèdent jamais au socle que pour ça et la config).
    pub fn pool(&self) -> &PgPool {
        &self.socle.pool
    }
}
