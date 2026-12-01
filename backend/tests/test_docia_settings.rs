// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Module `settings` (Task 2, plan 2026-12-01-console-admin, spec §5.2) :
//! - `RuntimeSettings::from_config` : les 15 défauts conformes à la spec
//!   (valeurs exactes — env actuelles + constantes codées en dur déplacées) ;
//! - `validate_value` : plages de validation + prompt à placeholders
//!   (`{categories}` ET `{fields}` requis) ;
//! - `get_json`/`set_json` : accès par clé (CATALOG), refus hors plage
//!   sans mutation ;
//! - `build_prompt` (prompt.rs, nouvelle signature) : le template éditable
//!   est rendu avec la taxonomie fermée, plus aucun placeholder.

mod common;

use std::collections::BTreeMap;

use doc_ia::config::Config;
use doc_ia::prompt::build_prompt;
use doc_ia::settings::{validate_value, RuntimeSettings, PROMPT_SYSTEM_DEFAULT};
use doc_ia::types::{CategorySpec, FieldSpec, FieldType, Profile};
use serde_json::json;

fn profils() -> Profile {
    Profile {
        categories: vec![
            CategorySpec {
                code: "facture".to_string(),
                label: "Facture".to_string(),
                description: Some("Facture fournisseur".to_string()),
            },
            CategorySpec {
                code: "devis".to_string(),
                label: "Devis".to_string(),
                description: None,
            },
        ],
        fields: vec![FieldSpec {
            name: "date_facture".to_string(),
            ftype: FieldType::Date,
            description: None,
        }],
        locale: Some("fra".to_string()),
    }
}

#[test]
fn defauts_conformes_a_la_spec() {
    let settings = RuntimeSettings::from_config(&Config::from_map(&BTreeMap::new()));
    assert_eq!(settings.docia_max_concurrent_analyses, 1);
    assert_eq!(settings.docia_result_retention_days, 90);
    assert_eq!(settings.docia_llm_timeout_secs, 180);
    assert_eq!(settings.docia_text_page_timeout_secs, 30);
    assert_eq!(settings.docia_min_text_chars, 200);
    assert_eq!(settings.docia_text_max_bytes, 2_097_152);
    assert_eq!(settings.docia_max_file_bytes, 52_428_800);
    assert_eq!(settings.docia_model, "docia-llm");
    assert!((settings.docia_temperature - 0.1).abs() < f64::EPSILON);
    assert_eq!(settings.docia_prompt_system, PROMPT_SYSTEM_DEFAULT);
    assert_eq!(settings.docia_ocr_lang, "fra");
    assert_eq!(settings.docia_ocr_dpi, 300);
    assert_eq!(settings.docia_vision_dpi, 100);
    assert_eq!(settings.docia_scan_threshold_chars, 20);
    assert!(settings.docia_worker_enabled);
}

#[test]
fn from_config_lit_les_extras_env() {
    // Les clés env existantes restent la source des défauts runtime.
    let mut map = BTreeMap::new();
    map.insert("DOCIA_MODEL".to_string(), "docia-llm-v2".to_string());
    map.insert("DOCIA_RESULT_RETENTION_DAYS".to_string(), "30".to_string());
    let settings = RuntimeSettings::from_config(&Config::from_map(&map));
    assert_eq!(settings.docia_model, "docia-llm-v2");
    assert_eq!(settings.docia_result_retention_days, 30);
    // Les clés nouvelles (sans env) gardent leur défaut codé.
    assert!((settings.docia_temperature - 0.1).abs() < f64::EPSILON);
}

#[test]
fn plages_acceptent_et_refusent() {
    // Bornes acceptées.
    assert_eq!(
        validate_value("docia_max_concurrent_analyses", &json!(4)).unwrap(),
        json!(4)
    );
    assert_eq!(
        validate_value("docia_max_concurrent_analyses", &json!(1)).unwrap(),
        json!(1)
    );
    assert_eq!(validate_value("docia_temperature", &json!(1.0)).unwrap(), json!(1.0));
    assert_eq!(
        validate_value("docia_worker_enabled", &json!(false)).unwrap(),
        json!(false)
    );
    // Hors plage → Err.
    assert!(validate_value("docia_max_concurrent_analyses", &json!(0)).is_err());
    assert!(validate_value("docia_max_concurrent_analyses", &json!(9)).is_err());
    assert!(validate_value("docia_temperature", &json!(1.5)).is_err());
    assert!(validate_value("docia_temperature", &json!("chaud")).is_err());
    // Bool strict : pas de coercion de chaîne.
    assert!(validate_value("docia_worker_enabled", &json!("oui")).is_err());
    // Clé inconnue → Err.
    assert!(validate_value("docia_temperature_x", &json!(0.1)).is_err());
}

#[test]
fn template_sans_placeholder_refuse() {
    // Le prompt éditable DOIT porter les deux placeholders (la taxonomie
    // fermée et les champs demandés sont injectés à leur emplacement) —
    // sans eux, le moteur perdrait la liste fermée (garde anti-hallucination
    // silencieusement à vide).
    let sans_categories = json!("Tu classes des documents. Réponds en JSON.");
    assert!(validate_value("docia_prompt_system", &sans_categories).is_err());
    let avec = json!("Rôle. Catégories :\n{categories}\nChamps :\n{fields}\nJSON strict.");
    assert!(validate_value("docia_prompt_system", &avec).is_ok());
    // Le défaut lui-même est valide.
    assert!(validate_value("docia_prompt_system", &json!(PROMPT_SYSTEM_DEFAULT)).is_ok());
    // Trop long → Err (plage spec §5.2 : ≤ 10 000 car.).
    let long = json!("x".repeat(10_001) + "{categories}{fields}");
    assert!(validate_value("docia_prompt_system", &long).is_err());
}

#[test]
fn set_json_valide_et_ne_mute_pas_sur_refus() {
    let mut settings = RuntimeSettings::from_config(&Config::from_map(&BTreeMap::new()));
    settings
        .set_json("docia_temperature", &json!(0.3))
        .expect("0.3 dans la plage");
    assert_eq!(settings.get_json("docia_temperature"), Some(json!(0.3)));
    assert!(settings.set_json("docia_temperature", &json!(5.0)).is_err());
    assert_eq!(
        settings.get_json("docia_temperature"),
        Some(json!(0.3)),
        "refus = aucune mutation"
    );
    assert_eq!(settings.get_json("docia_model"), Some(json!("docia-llm")));
    assert!(settings.get_json("cle_inconnue").is_none());
}

#[test]
fn build_prompt_rend_le_template_et_la_taxonomie() {
    let settings = RuntimeSettings::from_config(&Config::from_map(&BTreeMap::new()));
    let (systeme, utilisateur) = build_prompt(&profils(), "Contenu du document", &settings);

    // Défaut : le template est rendu — taxonomie fermée présente, champs,
    // consignes d'abstention, plus AUCUN placeholder résiduel.
    assert!(systeme.contains("facture"), "code de catégorie injecté");
    assert!(systeme.contains("Facture fournisseur"), "description injectée");
    assert!(systeme.contains("date_facture"), "champ demandé injecté");
    assert!(systeme.contains("n'invente jamais"), "consignes d'abstention");
    assert!(!systeme.contains("{categories}"), "placeholder résiduel");
    assert!(!systeme.contains("{fields}"), "placeholder résiduel");

    // Utilisateur : inchangé — texte JSON-échappé entre balises <document>.
    assert!(utilisateur.starts_with("<document>"));
    assert!(utilisateur.contains("Contenu du document"));
    assert!(utilisateur.ends_with("</document>"));
}

#[test]
fn build_prompt_utilise_le_template_editable() {
    let mut settings = RuntimeSettings::from_config(&Config::from_map(&BTreeMap::new()));
    settings
        .set_json(
            "docia_prompt_system",
            &json!("TRI:\n{categories}\nCHAMPS:\n{fields}"),
        )
        .expect("template valide");
    let (systeme, _) = build_prompt(&profils(), "x", &settings);
    assert!(systeme.starts_with("TRI:"), "le template édité est utilisé");
    assert!(systeme.contains("CHAMPS:"));
    assert!(systeme.contains("facture"));
    assert!(!systeme.contains("{categories}") && !systeme.contains("{fields}"));
}
