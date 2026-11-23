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

use crate::types::Profile;

/// Balises encadrant le texte documentaire dans le prompt utilisateur.
const OUVERTURE_DOCUMENT: &str = "<document>";
const FERMETURE_DOCUMENT: &str = "</document>";

/// Construit la paire (prompt système, prompt utilisateur) pour une
/// analyse : la liste fermée du profil est injectée verbatim (code,
/// label, description, type de champ) — aucune catégorie de libre.
pub fn build_prompt(profile: &Profile, text: &str) -> (String, String) {
    // ── Système : rôle + taxonomie fermée + schéma + abstention ──
    let mut systeme = String::from(
        "Tu es un assistant documentaire pour la GED du parc POULIDOR : \
         tu classes des documents et tu extrait les champs demandés.\n\n",
    );
    systeme.push_str("Catégories possibles (liste FERMÉE — n'utilise JAMAIS un code hors de cette liste, même s'il te semble pertinent) :\n");
    for categorie in &profile.categories {
        let description = categorie
            .description
            .as_deref()
            .unwrap_or("sans description");
        systeme.push_str(&format!(
            "- code \"{}\" ({} : {})\n",
            categorie.code, categorie.label, description
        ));
    }
    systeme.push_str("\nChamps à extraire :\n");
    for champ in &profile.fields {
        let description = champ.description.as_deref().unwrap_or("sans description");
        systeme.push_str(&format!(
            "- \"{}\" (type : {:?}) : {}\n",
            champ.name, champ.ftype, description
        ));
    }
    systeme.push_str(
        "\nConsignes :\n\
         - Réponds UNIQUEMENT en JSON valide : UN SEUL objet racine avec DEUX clés \
         \"classification\" et \"fields\", exactement ce schéma : \
         {\"classification\":[{\"code\":\"<code>\"|null,\"confidence\":<0.0-1.0>,\
         \"alternates\":[{\"code\":\"<code>\",\"confidence\":<0.0-1.0>}]}],\
         \"fields\":{\"<nom>\":{\"value\":\"<valeur>\"|null,\"confidence\":<0.0-1.0>}}} ;\n\
         - les codes (principal, alternates) viennent EXCLUSIVEMENT de la liste fermée ci-dessus ;\n\
         - si tu n'es pas certain d'une catégorie, réponds \"code\": null avec confidence ≤ 0.3 ;\n\
         - si un champ est introuvable dans le texte, réponds \"value\": null ;\n\
         - les champs de type Date sont au format YYYY-MM-DD (sinon null) ;\n\
         - n'invente jamais de contenu absent du document.\n\
         \n\
         Exemple de réponse attendue (FORMAT SEUL — ne recopie JAMAIS les \
         valeurs de l'exemple, uniquement la structure) :\n\
         {\"classification\":[{\"code\":\"contrat\",\"confidence\":0.9,\
         \"alternates\":[{\"code\":\"contrat\",\"confidence\":0.5}]}],\
         \"fields\":{\"titre\":{\"value\":\"Contrat de travail\",\"confidence\":0.8}}}\n",
    );

    // ── Utilisateur : le texte, JSON-échappé, entre balises ──
    // json! échappe guillemets, retours ligne et tout caractère de
    // contrôle — le texte ne peut pas casser le prompt ni le schéma.
    let utilisateur = format!(
        "{OUVERTURE_DOCUMENT}\n{}\n{FERMETURE_DOCUMENT}",
        json!({"texte": text})
    );

    (systeme, utilisateur)
}
