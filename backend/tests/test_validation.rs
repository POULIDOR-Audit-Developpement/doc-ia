// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Garde anti-hallucination (Task 2, plan 2026-11-23-doc-ia-v0.1, ruling
//! plan) — `validate_profile` (≥ 1 catégorie, codes non vides et uniques) et
//! `sanitize_result` :
//! - toute catégorie dont le code est absent de la liste du profil est
//!   RETIRÉE + 1 warning `categorie_hors_liste_rejetee: <code>` ;
//! - seuls les champs demandés par le profil sont gardés ;
//! - un champ `date` dont la valeur n'est pas `YYYY-MM-DD` est invalidé
//!   (`value=None`) + warning `champ_date_invalide: <name>`.
//!
//! Tests unitaires purs : ni DB ni harness (parité test_config ged-am).

use doc_ia::types::{
    AnalysisResult, Alternate, CategorySpec, FieldSuggestion, FieldType, FieldSpec, Profile,
    Suggestion,
};
use doc_ia::validation::{sanitize_result, validate_profile};

/// Profil de référence : 2 catégories + champs titre (text) / date_debut
/// (date) — cas « inchangé » du brief.
fn profil_ref() -> Profile {
    Profile {
        categories: vec![
            CategorySpec {
                code: "contrat".into(),
                label: "Contrat".into(),
                description: Some("Contrat de travail".into()),
            },
            CategorySpec {
                code: "avenant".into(),
                label: "Avenant".into(),
                description: None,
            },
        ],
        fields: vec![
            FieldSpec {
                name: "titre".into(),
                ftype: FieldType::Text,
                description: Some("Titre du document".into()),
            },
            FieldSpec {
                name: "date_debut".into(),
                ftype: FieldType::Date,
                description: None,
            },
        ],
        locale: Some("fra".into()),
    }
}

#[test]
fn profil_sans_categorie_est_rejete() {
    let mut profil = profil_ref();
    profil.categories.clear();
    let err = validate_profile(&profil).expect_err("≥ 1 catégorie exigée");
    assert!(!err.is_empty(), "message d'erreur non vide");
}

#[test]
fn codes_categorie_doubles_rejetes() {
    let mut profil = profil_ref();
    profil.categories.push(CategorySpec {
        code: "contrat".into(),
        label: "Doublon".into(),
        description: None,
    });
    assert!(
        validate_profile(&profil).is_err(),
        "codes catégories uniques exigés"
    );
}

#[test]
fn codes_champs_doubles_rejetes() {
    let mut profil = profil_ref();
    profil.fields.push(FieldSpec {
        name: "titre".into(),
        ftype: FieldType::Text,
        description: None,
    });
    assert!(
        validate_profile(&profil).is_err(),
        "codes champs uniques exigés"
    );
}

#[test]
fn code_vide_rejete() {
    // Catégorie au code vide.
    let mut profil = profil_ref();
    profil.categories[0].code = String::new();
    assert!(
        validate_profile(&profil).is_err(),
        "code catégorie vide rejeté"
    );
    // Champ au nom vide (profil sinon valide).
    let mut profil = profil_ref();
    profil.fields[0].name = String::new();
    assert!(validate_profile(&profil).is_err(), "nom de champ vide rejeté");
}

#[test]
fn profil_valide_accepte() {
    validate_profile(&profil_ref()).expect("profil 2 catégories + 2 champs valide");
}

#[test]
fn categorie_hors_liste_rejetee_avec_warning() {
    let resultat = AnalysisResult {
        classification: vec![
            Suggestion {
                code: "contrat".into(),
                confidence: 0.87,
                alternates: vec![],
            },
            // Hallucination du modèle : absent du profil.
            Suggestion {
                code: "facture".into(),
                confidence: 0.42,
                alternates: vec![],
            },
        ],
        fields: Default::default(),
        warnings: vec![],
    };
    let nettoye = sanitize_result(resultat, &profil_ref());
    let codes: Vec<&str> = nettoye
        .classification
        .iter()
        .map(|s| s.code.as_str())
        .collect();
    assert_eq!(codes, vec!["contrat"], "code hors liste retiré : {codes:?}");
    assert_eq!(
        nettoye.warnings,
        vec!["categorie_hors_liste_rejetee: facture".to_string()],
        "1 warning par code rejeté, wording exact du ruling"
    );
}

#[test]
fn alternates_mixtes_filtrees_avec_warning() {
    // Fix review Important 1 : un code halluciné logé dans `alternates`
    // d'une suggestion CONSERVÉE traverse la garde intact — la sémantique
    // impose « retire TOUTE catégorie hors de la liste du profil ». Ici
    // `contrat` est gardée mais son alternate `facture` (hors liste) doit
    // partir + warning ; l'alternate `avenant` (dans la liste) reste,
    // ordre préservé.
    let resultat = AnalysisResult {
        classification: vec![Suggestion {
            code: "contrat".into(),
            confidence: 0.87,
            alternates: vec![
                Alternate {
                    code: "avenant".into(),
                    confidence: 0.09,
                },
                Alternate {
                    code: "facture".into(),
                    confidence: 0.05,
                },
            ],
        }],
        fields: Default::default(),
        warnings: vec![],
    };
    let nettoye = sanitize_result(resultat, &profil_ref());
    assert_eq!(
        nettoye.classification[0].alternates,
        vec![Alternate {
            code: "avenant".into(),
            confidence: 0.09,
        }],
        "alternate dans la liste conservée, hors liste retirée : {:?}",
        nettoye.classification[0].alternates
    );
    assert_eq!(
        nettoye.warnings,
        vec!["categorie_hors_liste_rejetee: facture".to_string()],
        "1 warning par occurrence rejetée (y compris alternates), wording exact"
    );
}

#[test]
fn alternates_toutes_hors_liste_vides_avec_warnings() {
    // Cas extrême : suggestion conservée dont TOUTES les alternates sont
    // hors liste → alternates: [] + un warning par occurrence (ruling :
    // même warning, même string, par occurrence rejetée).
    let resultat = AnalysisResult {
        classification: vec![Suggestion {
            code: "avenant".into(),
            confidence: 0.11,
            alternates: vec![
                Alternate {
                    code: "facture".into(),
                    confidence: 0.03,
                },
                Alternate {
                    code: "devis".into(),
                    confidence: 0.02,
                },
            ],
        }],
        fields: Default::default(),
        warnings: vec![],
    };
    let nettoye = sanitize_result(resultat, &profil_ref());
    assert!(
        nettoye.classification[0].alternates.is_empty(),
        "toutes hors liste → alternates vide : {:?}",
        nettoye.classification[0].alternates
    );
    assert_eq!(
        nettoye.warnings,
        vec![
            "categorie_hors_liste_rejetee: facture".to_string(),
            "categorie_hors_liste_rejetee: devis".to_string(),
        ],
        "un warning par alternate rejetée, ordre du résultat : {:?}",
        nettoye.warnings
    );
}

#[test]
fn champs_non_demandes_ignores_et_date_invalide_annulee() {
    let resultat = AnalysisResult {
        classification: vec![],
        fields: [
            // Demandé (text) : gardé tel quel.
            (
                "titre".to_string(),
                FieldSuggestion {
                    value: Some("Contrat DUPONT".into()),
                    confidence: 0.81,
                },
            ),
            // Demandé (date) : format FR halluciné → invalidé (value=None).
            (
                "date_debut".to_string(),
                FieldSuggestion {
                    value: Some("15/01/2026".into()),
                    confidence: 0.9,
                },
            ),
            // NON demandé : ignoré, quelle que soit sa valeur.
            (
                "montant".to_string(),
                FieldSuggestion {
                    value: Some("1234".into()),
                    confidence: 0.5,
                },
            ),
        ]
        .into_iter()
        .collect(),
        warnings: vec![],
    };
    let nettoye = sanitize_result(resultat, &profil_ref());
    assert_eq!(
        nettoye.fields.len(),
        2,
        "seuls les champs demandés restent : {:?}",
        nettoye.fields.keys().collect::<Vec<_>>()
    );
    assert_eq!(
        nettoye.fields["titre"].value.as_deref(),
        Some("Contrat DUPONT"),
        "champ texte demandé intact"
    );
    assert_eq!(
        nettoye.fields["date_debut"].value, None,
        "date non YYYY-MM-DD → value=None"
    );
    assert!(
        nettoye
            .warnings
            .contains(&"champ_date_invalide: date_debut".to_string()),
        "warning wording exact du ruling : {:?}",
        nettoye.warnings
    );
    assert_eq!(
        nettoye.warnings.len(),
        1,
        "un seul warning (la date) : {:?}",
        nettoye.warnings
    );
}

#[test]
fn date_valide_et_resultat_conforme_inchanges() {
    let resultat = AnalysisResult {
        classification: vec![
            Suggestion {
                code: "contrat".into(),
                confidence: 0.87,
                alternates: vec![],
            },
            Suggestion {
                code: "avenant".into(),
                confidence: 0.09,
                alternates: vec![],
            },
        ],
        fields: [
            (
                "titre".to_string(),
                FieldSuggestion {
                    value: Some("Avenant 2026-01".into()),
                    confidence: 0.75,
                },
            ),
            (
                "date_debut".to_string(),
                FieldSuggestion {
                    value: Some("2026-01-15".into()),
                    confidence: 0.9,
                },
            ),
        ]
        .into_iter()
        .collect(),
        warnings: vec!["texte_insuffisant".to_string()],
    };
    let original = resultat.clone();
    let nettoye = sanitize_result(resultat, &profil_ref());
    assert_eq!(
        nettoye, original,
        "résultat conforme au profil : inchangé (warnings préservés)"
    );
    assert_eq!(nettoye.warnings, vec!["texte_insuffisant".to_string()]);
}
