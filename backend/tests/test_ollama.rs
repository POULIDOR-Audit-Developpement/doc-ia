// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Client Ollama + structuration LLM (Task 5, plan 2026-11-23-doc-ia-v0.1)
//! — Ollama mocké par wiremock (jamais de service réel en test) :
//! - `chat_json` : POST /api/chat en JSON FORCÉ (`format: "json"`,
//!   `stream: false`, température 0.1), timeout `DOCIA_LLM_TIMEOUT_SECS`,
//!   réponse 2xx illisible / hors 2xx / timeout → `OllamaError` ;
//! - `build_prompt` : rôle documentaire + liste FERMÉE des catégories du
//!   profil + schéma des champs + consigne d'abstention ; texte entre
//!   balises en JSON (échappé) ;
//! - `parse_llm_json` : la sortie du LLM est INDOUVIÉE — un JSON non
//!   conforme ne casse rien (`unwrap_or_default`) et tout passe dans la
//!   garde `sanitize_result` (Task 2) : `facture` hors liste est rejetée
//!   + warning, date non ISO invalidée + warning.

use std::time::Duration;

use serde_json::json;
use wiremock::matchers::{body_partial_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use std::collections::BTreeMap;

use doc_ia::config::Config;
use doc_ia::ollama::{parse_llm_json, LlmOptions, OllamaClient, OllamaError};
use doc_ia::prompt::build_prompt;
use doc_ia::settings::RuntimeSettings;
use doc_ia::types::{CategorySpec, FieldSpec, FieldType, Profile};

/// Profil de test (brief) : 1 catégorie + 2 champs (titre:text,
/// date_debut:date).
fn profil() -> Profile {
    Profile {
        categories: vec![CategorySpec {
            code: "contrat".into(),
            label: "Contrat".into(),
            description: Some("Contrat de travail".into()),
        }],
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

/// Texte documentaire de référence.
const TEXTE: &str = "CONTRAT DE TRAVAIL\nArticle 1 - Poste : ingenieur developpement.";

/// Contenu EXACT du stub (brief) : la sortie LLM contient une catégorie
/// hors liste (`facture`) et une date non ISO (`15/01/2026`) — la garde
/// doit les filtrer.
const CONTENU_LLM: &str = r#"{"classification":[{"code":"contrat","confidence":0.9,"alternates":[]},{"code":"facture","confidence":0.05,"alternates":[]}],"fields":{"titre":{"value":"Contrat X","confidence":0.8},"date_debut":{"value":"15/01/2026","confidence":0.7}}}"#;

fn client(url: &str, timeout: Duration) -> OllamaClient {
    OllamaClient::new(url.to_string(), "lfm2-1.2b-thinking".to_string(), timeout)
}

/// Config par défaut (défauts DOCIA — pour référence future worker ;
/// les tests pilotent le client directement).
fn cfg() -> Config {
    Config::from_map(&std::collections::BTreeMap::new())
}

#[tokio::test]
async fn chat_json_poste_le_format_force_et_parse_le_contenu() {
    let serveur = MockServer::start().await;
    let (systeme, utilisateur) = build_prompt(&profil(), TEXTE, &RuntimeSettings::from_config(&Config::from_map(&BTreeMap::new())));
    // Contract-test du REQUÊTE : JSON forcé + prompt aux bons rôles.
    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .and(body_partial_json(json!({
            "model": "lfm2-1.2b-thinking",
            "stream": false,
            "format": "json",
            "options": {"temperature": 0.1},
            "messages": [
                {"role": "system", "content": systeme},
                {"role": "user", "content": utilisateur},
            ],
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "message": {"content": CONTENU_LLM}
        })))
        .mount(&serveur)
        .await;

    let valeur = client(&serveur.uri(), Duration::from_secs(10))
        .chat_json(&systeme, &utilisateur)
        .await
        .expect("stub 200 : réponse attendue");

    let resultat = parse_llm_json(valeur, &profil());
    // Classification : seul `contrat` survit à la garde.
    assert_eq!(resultat.classification.len(), 1, "hors liste rejetée");
    assert_eq!(resultat.classification[0].code, "contrat");
    assert_eq!(resultat.classification[0].confidence, 0.9);
    assert!(
        resultat.classification.iter().all(|s| s.code != "facture"),
        "`facture` doit être absente"
    );
    assert!(
        resultat
            .warnings
            .iter()
            .any(|w| w == "categorie_hors_liste_rejetee: facture"),
        "warning de rejet attendu, warnings = {:?}",
        resultat.warnings
    );
    // Champs : titre conservé, date non ISO invalidée (value=None) + warning.
    assert_eq!(
        resultat.fields.get("titre").map(|f| f.value.as_deref()),
        Some(Some("Contrat X"))
    );
    assert_eq!(
        resultat.fields.get("date_debut").map(|f| f.value.clone()),
        Some(None),
        "date non YYYY-MM-DD → value=None"
    );
    assert!(
        resultat
            .warnings
            .iter()
            .any(|w| w == "champ_date_invalide: date_debut"),
        "warning de date invalide attendu, warnings = {:?}",
        resultat.warnings
    );
    // Aucun champ non demandé ne doit apparaître.
    assert_eq!(resultat.fields.len(), 2);
    let _ = cfg(); // défauts DOCIA (constructeur worker hors périmètre Task 5)
}

#[tokio::test]
async fn reponse_500_est_une_erreur() {
    let serveur = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .respond_with(ResponseTemplate::new(500).set_body_string("ollama down"))
        .mount(&serveur)
        .await;
    let err = client(&serveur.uri(), Duration::from_secs(5))
        .chat_json("s", "u")
        .await
        .expect_err("500 → Err");
    assert!(
        matches!(err, OllamaError::Statut(500, ref corps) if corps.contains("ollama down")),
        "OllamaError::Statut(500) attendu, obtenu : {err:?}"
    );
}

#[tokio::test]
async fn silence_depasse_le_timeout_du_client() {
    let serveur = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .respond_with(
            // Silence 200 s > timeout du client de test (1 s, brief).
            ResponseTemplate::new(200).set_delay(Duration::from_secs(200)),
        )
        .mount(&serveur)
        .await;
    let err = client(&serveur.uri(), Duration::from_secs(1))
        .chat_json("s", "u")
        .await
        .expect_err("timeout → Err");
    assert!(
        matches!(err, OllamaError::Delai),
        "OllamaError::Delai attendu, obtenu : {err:?}"
    );
}

#[tokio::test]
async fn contenu_non_json_est_une_erreur_gardee() {
    let serveur = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "message": {"content": "je ne suis pas du JSON"}
        })))
        .mount(&serveur)
        .await;
    let err = client(&serveur.uri(), Duration::from_secs(5))
        .chat_json("s", "u")
        .await
        .expect_err("content non JSON → Err");
    assert!(
        matches!(err, OllamaError::Reponse(_)),
        "OllamaError::Reponse attendu, obtenu : {err:?}"
    );
}

// ---------------------------------------------------------------------------
// build_prompt : prompt fermé (unitaire pur — pas de réseau)
// ---------------------------------------------------------------------------

#[test]
fn prompt_systeme_liste_fermee_champs_et_abstention() {
    let (systeme, _) = build_prompt(&profil(), TEXTE, &RuntimeSettings::from_config(&Config::from_map(&BTreeMap::new())));
    // Rôle documentaire.
    assert!(systeme.contains("documentaire"), "rôle attendu : {systeme}");
    // Liste FERMÉE : code + label + description de chaque catégorie.
    assert!(systeme.contains("contrat"));
    assert!(systeme.contains("Contrat de travail"));
    assert!(
        systeme.to_lowercase().contains("ferm"),
        "consigne de liste fermée attendue : {systeme}"
    );
    // Interdiction explicite des codes hors liste.
    assert!(
        systeme.contains("facture") || systeme.contains("hors"),
        "consigne anti-hallucination attendue : {systeme}"
    );
    // Schéma des champs (nom + type).
    assert!(systeme.contains("titre"));
    assert!(systeme.contains("date_debut"));
    assert!(systeme.to_lowercase().contains("date"));
    // Consigne d'abstention (incertain → confidence ≤ 0.3 ou null).
    assert!(systeme.contains("0.3"), "abstention confidence ≤ 0.3 : {systeme}");
    assert!(systeme.to_lowercase().contains("null"));
}

#[test]
fn prompt_utilisateur_encadre_le_texte_en_json() {
    let texte = "TEXTE avec \"guillemets\" et\nretour à la ligne";
    let (_, utilisateur) = build_prompt(&profil(), texte, &RuntimeSettings::from_config(&Config::from_map(&BTreeMap::new())));
    assert!(
        utilisateur.starts_with("<document>") && utilisateur.trim_end().ends_with("</document>"),
        "texte entre balises attendu : {utilisateur:?}"
    );
    // Le texte est passé en JSON : guillemets/newlines DOIVENT être échappés.
    assert!(
        utilisateur.contains(r#"\"guillemets\""#) && utilisateur.contains(r#"\n"#),
        "échappement JSON attendu : {utilisateur:?}"
    );
    // Round-trip : le JSON interne redonne exactement le texte source.
    let corps = utilisateur
        .strip_prefix("<document>")
        .and_then(|s| s.strip_suffix("</document>"))
        .map(str::trim)
        .expect("corps entre balises <document>…</document>");
    let objet: serde_json::Value =
        serde_json::from_str(corps).expect("corps <document> : JSON valide");
    assert_eq!(objet["texte"], texte);
}

#[test]
fn prompt_exemple_few_shot_est_un_json_conforme_au_schema() {
    // Ruling F-③ (Lot F2) : le schéma donné au modèle comportait un `]`
    // manquant (tableau `classification` jamais fermé avant `,"fields"`)
    // — les deux modèles testés (LFM2.5, puis Qwen3) recopiaient cette
    // structure cassée et la garde rejetait tout. L'exemple few-shot DOIT
    // être un JSON VALIDE, conforme au schéma attendu par `parse_llm_json`.
    let (systeme, _) = build_prompt(&profil(), TEXTE, &RuntimeSettings::from_config(&Config::from_map(&BTreeMap::new())));
    const MARQUEUR: &str = "Exemple de réponse attendue";
    let exemple = systeme
        .split(MARQUEUR)
        .nth(1)
        .expect("exemple few-shot présent dans le prompt système");
    let debut = exemple.find('{').expect("objet JSON dans l'exemple");
    let fin = exemple.rfind('}').expect("fin de l'objet JSON");
    let exemple_json: serde_json::Value = serde_json::from_str(exemple[debut..=fin].trim())
        .expect("l'exemple few-shot doit être un JSON VALIDE");
    // Conforme au schéma : objet racine à 2 clés, items classification
    // objets {code, confidence, alternates}, champs objets {value, confidence}.
    assert_eq!(
        exemple_json["classification"][0]["code"], "contrat",
        "code du profil dans l'exemple"
    );
    assert!(
        exemple_json["classification"][0]["confidence"].is_number(),
        "confidence numérique attendue"
    );
    assert!(
        exemple_json["classification"][0]["alternates"].is_array(),
        "alternates tableau attendu"
    );
    assert!(
        exemple_json["fields"]["titre"]["value"].is_string(),
        "fields en objet (PAS dans le tableau classification) attendu"
    );
    // La structure schéma (placeholders) ferme bien le tableau avant fields.
    assert!(
        systeme.contains("}]}],\"fields\""),
        "schéma : tableau classification fermé (]) avant la clé fields : {systeme}"
    );
}

// ---------------------------------------------------------------------------
// chat_json_v : chat multimodal vision (v0.4, plan 2026-11-30-docia-v04-vision)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn chat_json_v_porte_les_images_dans_le_message_user() {
    let serveur = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "message": {"content": CONTENU_LLM}
        })))
        .mount(&serveur)
        .await;
    const B64: &str = "aVJhdmVycG9pcg=="; // base64 arbitraire (PNG fictif)

    client(&serveur.uri(), Duration::from_secs(10))
        .chat_json_v("systeme", "utilisateur", &[B64.to_string()], &opts())
        .await
        .expect("stub 200 : réponse attendue");

    let requetes = serveur
        .received_requests()
        .await
        .expect("requêtes reçues");
    assert_eq!(requetes.len(), 1, "un seul appel /api/chat");
    let corps: serde_json::Value = serde_json::from_slice(&requetes[0].body)
        .expect("corps JSON");
    let user = &corps["messages"][1];
    assert_eq!(user["role"], "user", "message user attendu en [1]");
    assert_eq!(user["content"], "utilisateur");
    assert_eq!(
        user["images"],
        json!([B64]),
        "les images base64 DOIVENT être portées par le message user"
    );
    // Les invariants du contrat chat restent intacts.
    assert_eq!(corps["format"], "json", "JSON forcé inchangé");
    assert_eq!(corps["stream"], false, "stream inchangé");
    assert_eq!(corps["options"]["temperature"], 0.1);
    assert_eq!(
        corps["options"]["num_ctx"], 16384,
        "num_ctx porté par le payload (fix 0.8.1 — troncature JSON)"
    );
}

#[tokio::test]
async fn chat_json_sans_images_n_envoie_pas_de_champ_images() {
    // Zéro breakage : l'ancien chemin (texte seul) ne doit PAS introduire
    // un champ images vide (Ollama tolère, mais le contrat reste minimal).
    let serveur = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "message": {"content": CONTENU_LLM}
        })))
        .mount(&serveur)
        .await;

    client(&serveur.uri(), Duration::from_secs(10))
        .chat_json_v("s", "u", &[], &opts())
        .await
        .expect("stub 200");

    let requetes = serveur.received_requests().await.expect("requêtes reçues");
    let corps: serde_json::Value = serde_json::from_slice(&requetes[0].body)
        .expect("corps JSON");
    assert!(
        corps["messages"][1].get("images").is_none(),
        "aucune image → champ images absent, obtenu : {:?}",
        corps["messages"][1].get("images")
    );
}

#[tokio::test]
async fn parse_llm_json_tolere_alternates_et_confidence_absents() {
    // v0.4.1 (bug prod 30/11 : toute classification SANS la clé
    // `alternates` faisait échouer from_value en bloc → AnalysisResult
    // vide silencieux — 0 catégorie, 0 champ, 0 warning). Réponse
    // OBSERVÉE en production sur une vraie facture (le modèle omet
    // fréquemment alternates et la confidence des champs) :
    // (code "contrat" : celui du profil de test — une entrée hors liste
    // serait rejetée par la garde, et ce n'est PAS ce que ce test épingle)
    let valeur = json!({
        "classification": [{"code": "contrat", "confidence": 0.9}],
        "fields": {
            "titre": {"value": "Facture Freebox"},
            "date_debut": {"value": "02 Octobre 2026"},
            "montant_total": {"value": "23,99€"}
        }
    });
    let resultat = parse_llm_json(valeur, &profil());
    assert_eq!(resultat.classification.len(), 1, "suggestion préservée");
    assert_eq!(resultat.classification[0].code, "contrat");
    assert!(resultat.classification[0].alternates.is_empty(), "alternates par défaut : vide");
    assert_eq!(resultat.classification[0].confidence, 0.9);
    // Champs : tous dans le profil → préservés (dates non ISO invalidées
    // par la garde, mais les clés EXISTENT avec value=None).
    assert_eq!(resultat.fields.len(), 2, "champs du profil uniquement");
    assert_eq!(
        resultat.fields.get("titre").map(|f| f.value.as_deref()),
        Some(Some("Facture Freebox"))
    );
    assert_eq!(
        resultat.fields.get("date_debut").map(|f| f.value.as_deref()),
        Some(None),
        "date non ISO → value=None + warning (garde)"
    );
    assert!(
        resultat
            .warnings
            .iter()
            .any(|w| w == "champ_date_invalide: date_debut"),
        "warnings = {:?}",
        resultat.warnings
    );
}

/// Options LLM dérivées du client (température 0.1 — contrat historique
/// des tests chat ; le hot-reload réel passe le snapshot runtime).
fn opts() -> LlmOptions {
    LlmOptions {
        model: "docia-llm".to_string(),
        timeout_secs: 10,
        temperature: 0.1,
        num_ctx: 16384,
    }
}

/// Task 8 — parse_loaded : payload /api/ps → modèles chargés (name +
/// size_vram), entrées illisibles sautées, payload vide → Vec vide
/// (jamais de panic).
#[test]
fn parse_loaded_lit_ps() {
    use doc_ia::ollama::parse_loaded;
    let enveloppe = json!({
        "models": [
            {"name": "docia-llm:latest", "size": 6442450944u64, "size_vram": 5368709120u64},
            {"name": "sans-vram"},
            {"name": 42, "size_vram": 1u64},
        ]
    });
    let loaded = parse_loaded(&enveloppe);
    assert_eq!(loaded.len(), 1, "seules les entrées complètes passent");
    assert_eq!(loaded[0].name, "docia-llm:latest");
    assert_eq!(loaded[0].size_vram, 5368709120);
    assert!(parse_loaded(&json!({})).is_empty(), "payload sans models");
    assert!(parse_loaded(&json!({"models": []})).is_empty());
}
