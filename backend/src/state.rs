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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use sqlx::PgPool;
use tokio::sync::Semaphore;

use crate::config::Config;
use crate::settings::RuntimeSettings;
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
    /// Ajusté à chaud par [`AppState::ajuster_concurrence`].
    pub semaphore: Arc<Semaphore>,
    /// Snapshot des réglages runtime (Task 3, plan 2026-12-01-console-admin,
    /// spec §5.2) — lecture : [`AppState::settings_snapshot`] (clone, JAMAIS
    /// de guard maintenu across `.await`) ; écriture : PUT settings (Task 8)
    /// et overrides DB ([`crate::settings::apply_db_overrides`]).
    pub settings: RwLock<RuntimeSettings>,
    /// Sérialisation des ÉCRITURES de réglages (M-2, revue mineurs) : deux
    /// PUT simultanés lisaient la même cible dans apply_db_overrides et
    /// ajustaient chacun leur diff de permis. Les GET ne le prennent pas.
    pub settings_write: tokio::sync::Mutex<()>,
    /// Mode dégradé réglages (spec §5.2) : levé au boot si la lecture des
    /// overrides DB a échoué (DB absente ou migration 110 pas encore
    /// appliquée) — baissé par la réconciliation paresseuse
    /// ([`crate::settings::reconcile_if_degraded`], tick du worker + GET
    /// settings) dès qu'une lecture réussit.
    pub settings_degraded: AtomicBool,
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
            cfg: cfg.clone(),
            temp_paths: Mutex::new(HashMap::new()),
            processor,
            semaphore: Arc::new(Semaphore::new(permits)),
            settings: RwLock::new(RuntimeSettings::from_config(&cfg)),
            settings_write: tokio::sync::Mutex::new(()),
            settings_degraded: AtomicBool::new(false),
        })
    }

    /// Pool PostgreSQL partagé (délégation au socle — le worker et les
    /// routes n'accèdent jamais au socle que pour ça et la config).
    pub fn pool(&self) -> &PgPool {
        &self.socle.pool
    }

    /// Clone du snapshot courant des réglages runtime — LA façon de lire :
    /// le guard n'est jamais maintenu across `.await` (règle de code,
    /// spec §5.2 ; chaque tick/handler travaille sur SA copie).
    pub fn settings_snapshot(&self) -> RuntimeSettings {
        self.settings
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Remplace le snapshot (PUT settings / overrides DB — source de
    /// vérité : la DB, cf. [`crate::settings::apply_db_overrides`]).
    pub fn store_settings(&self, settings: RuntimeSettings) {
        *self
            .settings
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = settings;
    }

    /// Ajuste le permis de concurrence à chaud (spec §5.3) : croissance =
    /// `add_permits(diff)` ; réduction = `forget_permits(diff)` (les permis
    /// EN VOL ne sont pas révoqués — effectif quand les analyses en cours
    /// finissent) ; plancher 1 (0 permis = worker bloqué pour toujours).
    /// Auto-portant : met à jour la cible `docia_max_concurrent_analyses`
    /// du snapshot (sinon le diff se recalcule toujours contre l'ancienne
    /// cible — bug détecté par `ajuster_concurrence_croit_et_decroit`).
    pub fn ajuster_concurrence(&self, nouvelle: usize) {
        let mut snapshot = self.settings_snapshot();
        let ancienne = snapshot.docia_max_concurrent_analyses.max(1);
        let nouvelle = nouvelle.max(1);
        if nouvelle > ancienne {
            self.semaphore.add_permits(nouvelle - ancienne);
        } else if nouvelle < ancienne {
            self.semaphore.forget_permits(ancienne - nouvelle);
        }
        snapshot.docia_max_concurrent_analyses = nouvelle;
        self.store_settings(snapshot);
    }

    /// Lève le flag « réglages dégradés » (appelé au boot avant la première
    /// réconciliation : la lecture des overrides reste à faire).
    pub fn marquer_settings_degrades(&self) {
        self.settings_degraded.store(true, Ordering::Relaxed);
    }
}
