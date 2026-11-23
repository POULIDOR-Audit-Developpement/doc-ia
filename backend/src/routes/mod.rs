// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Routeurs métier doc-ia — montés en `extra` par
//! [`hub_client::app::create_router`] (main.rs : `create_router(socle,
//! routes::router(state))`, à la place du démo items). Chaque sous-routeur
//! pose lui-même ses gates auth (`route_layer`) : le socle ne connaît que
//! l'`Extension(Arc<HubAuth>)` globale.

pub mod analyses;

use std::sync::Arc;

/// Routeur métier complet (Task 9 ajoutera le sous-routeur admin).
pub fn router(state: Arc<crate::state::AppState>) -> axum::Router {
    analyses::router(state)
}
