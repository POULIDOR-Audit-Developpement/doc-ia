// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Construction des prompts LLM (Task 5, plan 2026-11-23-doc-ia-v0.1,
//! spec §6.2 étape 3) — prompt FERMÉ, façonné par le profil de l'app
//! appelante (taxonomie du parc, jamais de liste libre) :
//!
//! - système : rôle documentaire, liste FERMÉE des catégories (code +
//!   label + description), schéma des champs demandés, consigne
//!   d'abstention (incertain → confidence ≤ 0.3 ou `null`) — le modèle
//!   n'a le droit de citer QUE les codes du profil ;
//! - utilisateur : le texte du document, JSON-échappé, entre balises
//!   `<document>` (délimitation non ambiguë du contenu analysé).
//!
//! La sortie du modèle est ensuite doublement gardée : `format: "json"`
//! côté Ollama ([`crate::ollama::OllamaClient::chat_json`]) puis
//! [`crate::validation::sanitize_result`] (anti-hallucination).

use serde_json::json;

use crate::settings::{RuntimeSettings, PROMPT_SYSTEM_DEFAULT};
use crate::types::Profile;

/// Balises encadrant le texte documentaire dans le prompt utilisateur.
const OUVERTURE_DOCUMENT: &str = "<document>";
const FERMETURE_DOCUMENT: &str = "</document>";

/// Construit la paire (prompt système, prompt utilisateur) pour une
/// analyse (Task 4/plan 2026-12-01-console-admin, spec §5.3) : le SYSTÈME
/// vient du template éditable [`RuntimeSettings::docia_prompt_system`]
/// (défaut [`PROMPT_SYSTEM_DEFAULT`] = l'ancien texte statique), avec les
/// placeholders `{categories}` / `{fields}` remplacés par les listes rendues
/// de la taxonomie fermée du profil — la structure du prompt ne peut pas
/// perdre la liste fermée (validation au PUT, [`crate::settings`]). La
/// partie UTILISATEUR est inchangée : texte JSON-échappé entre balises.
pub fn build_prompt(profile: &Profile, text: &str, settings: &RuntimeSettings) -> (String, String) {
    // ── Blocs rendus : catégories (code, label, description) + champs ──
    let mut categories = String::new();
    for categorie in &profile.categories {
        let description = categorie
            .description
            .as_deref()
            .unwrap_or("sans description");
        categories.push_str(&format!(
            "- code \"{}\" ({} : {})\n",
            categorie.code, categorie.label, description
        ));
    }
    let mut champs = String::new();
    for champ in &profile.fields {
        let description = champ.description.as_deref().unwrap_or("sans description");
        champs.push_str(&format!(
            "- \"{}\" (type : {:?}) : {}\n",
            champ.name, champ.ftype, description
        ));
    }

    // ── Système : template éditable + injection des deux listes ──
    let systeme = settings
        .docia_prompt_system
        .replace("{categories}", &categories)
        .replace("{fields}", &champs);

    // ── Utilisateur : le texte, JSON-échappé, entre balises ──
    // json! échappe guillemets, retours ligne et tout caractère de
    // contrôle — le texte ne peut pas casser le prompt ni le schéma.
    let utilisateur = format!(
        "{OUVERTURE_DOCUMENT}\n{}\n{FERMETURE_DOCUMENT}",
        json!({"texte": text})
    );

    (systeme, utilisateur)
}
