// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Garde anti-hallucination (Task 2, ruling plan ; spec §5/§6.2 étape 4) :
//! le LLM est INDOUVIÉ — toute sortie est filtrée contre la liste fermée du
//! profil avant persistance :
//! - [`validate_profile`] : le profil appelant est lui-même validé (≥ 1
//!   catégorie, codes non vides et uniques) — un profil invalide est
//!   rejeté 422 avant toute analyse ;
//! - [`sanitize_result`] : retire toute catégorie dont le code est absent
//!   de la liste du profil — code principal ET `alternates` des
//!   suggestions conservées (+ warning `categorie_hors_liste_rejetee` par
//!   occurrence rejetée), ne garde que les champs demandés (les autres
//!   sont ignorés), invalide les dates non `YYYY-MM-DD` (`value=None` +
//!   warning `champ_date_invalide`).
//!
//! Wording EXACT des warnings fixé par le ruling (tests test_validation.rs).

use std::collections::{HashMap, HashSet};

use crate::types::{AnalysisResult, FieldType, Profile};

/// Valide un profil d'appel : au moins une catégorie ; codes de catégories
/// ET noms de champs non vides et uniques (les codes deviennent les clés du
/// résultat — un doublon rendrait la classification ambiguë).
pub fn validate_profile(profile: &Profile) -> Result<(), String> {
    if profile.categories.is_empty() {
        return Err("Le profil doit définir au moins une catégorie".to_string());
    }
    let mut codes_vus: HashSet<&str> = HashSet::new();
    for categorie in &profile.categories {
        if categorie.code.is_empty() {
            return Err("Code de catégorie vide dans le profil".to_string());
        }
        if !codes_vus.insert(categorie.code.as_str()) {
            return Err(format!("Code de catégorie dupliqué : {}", categorie.code));
        }
    }
    let mut noms_vus: HashSet<&str> = HashSet::new();
    for champ in &profile.fields {
        if champ.name.is_empty() {
            return Err("Nom de champ vide dans le profil".to_string());
        }
        if !noms_vus.insert(champ.name.as_str()) {
            return Err(format!("Nom de champ dupliqué : {}", champ.name));
        }
    }
    Ok(())
}

/// Filtre un résultat de processeur contre le profil (garde anti-
/// hallucination). Le résultat retourné ne contient QUE des catégories et
/// champs listés dans le profil ; les warnings du résultat original sont
/// préservés et complétés par les warnings de la garde (ordres
/// déterministes : catégories dans l'ordre du résultat, dates dans l'ordre
/// du profil).
pub fn sanitize_result(mut result: AnalysisResult, profile: &Profile) -> AnalysisResult {
    // 1. Catégories : code absent de la liste du profil → retiré + warning.
    let codes_profil: HashSet<&str> = profile
        .categories
        .iter()
        .map(|categorie| categorie.code.as_str())
        .collect();
    let mut classification = std::mem::take(&mut result.classification);
    classification.retain(|suggestion| {
        if codes_profil.contains(suggestion.code.as_str()) {
            true
        } else {
            result
                .warnings
                .push(format!("categorie_hors_liste_rejetee: {}", suggestion.code));
            false
        }
    });
    // 1bis. Alternates des suggestions CONSERVÉES : même garde, même
    //       warning par occurrence (ruling) — un code halluciné logé dans
    //       `alternates` traverserait sinon la garde jusqu'à
    //       `analyses.result` puis l'app appelante. Ordre préservé
    //       (même approche `retain` que la classification).
    for suggestion in &mut classification {
        let alternates = std::mem::take(&mut suggestion.alternates);
        suggestion.alternates = alternates
            .into_iter()
            .filter(|alternate| {
                if codes_profil.contains(alternate.code.as_str()) {
                    true
                } else {
                    result.warnings.push(format!(
                        "categorie_hors_liste_rejetee: {}",
                        alternate.code
                    ));
                    false
                }
            })
            .collect();
    }
    result.classification = classification;

    // 2. Champs : seuls les champs DEMANDÉS sont gardés (les champs non
    //    demandés sont ignorés, spec §5). Parcours dans l'ordre du profil →
    //    ordre des warnings déterministe.
    let mut champs = HashMap::with_capacity(profile.fields.len());
    for spec in &profile.fields {
        let Some(mut suggestion) = result.fields.remove(spec.name.as_str()) else {
            continue; // champ demandé absent du résultat : abstention, rien à faire
        };
        // 3. Champ date : valeur non YYYY-MM-DD → invalidée (value=None) +
        //    warning. Une abstention (None) n'est PAS une hallucination :
        //    aucun warning.
        if spec.ftype == FieldType::Date {
            if let Some(valeur) = suggestion.value.as_ref() {
                if !est_date_iso(valeur) {
                    result
                        .warnings
                        .push(format!("champ_date_invalide: {}", spec.name));
                    suggestion.value = None;
                }
            }
        }
        champs.insert(spec.name.clone(), suggestion);
    }
    result.fields = champs;
    result
}

/// True si `valeur` est une date YYYY-MM-DD réelle : forme stricte (10
/// caractères, chiffres aux bonnes positions, tirets fixes) ET validité
/// calendrier (chrono — `2026-02-30` n'existe pas : une telle sortie du
/// modèle est une hallucination au même titre que `15/01/2026`).
fn est_date_iso(valeur: &str) -> bool {
    let octets = valeur.as_bytes();
    let forme_ok = octets.len() == 10
        && octets[0..4].iter().all(u8::is_ascii_digit)
        && octets[4] == b'-'
        && octets[5..7].iter().all(u8::is_ascii_digit)
        && octets[7] == b'-'
        && octets[8..10].iter().all(u8::is_ascii_digit);
    forme_ok && chrono::NaiveDate::parse_from_str(valeur, "%Y-%m-%d").is_ok()
}
