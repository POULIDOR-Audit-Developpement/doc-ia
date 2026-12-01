// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! `doc-ia` — service d'intelligence documentaire du parc POULIDOR
//! (classification + suggestions de rangement, 100 % auto-hébergé).
//!
//! Lib exposant config métier ([`config`]), types ([`types`]), garde
//! anti-hallucination ([`validation`]) et les routeurs métier ([`routes`],
//! montés en `extra` par main.rs — le démo items reste disponible mais
//! démonté) ; le binaire `main.rs` assemble socle + métier (usage piné
//! ruling G4 : register en fond, serve immédiat). App fine générée par
//! INITIALISE v2 `--backend rust`, tests portés du squelette ged-am
//! (ruling C2).

pub mod config;
pub mod extraction;
pub mod items;
pub mod ollama;
pub mod processor;
pub mod prompt;
pub mod routes;
pub mod settings;
pub mod state;
pub mod types;
pub mod validation;
pub mod worker;
