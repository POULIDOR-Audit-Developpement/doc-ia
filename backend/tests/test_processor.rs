// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Processeur `text-v1` (Task 7, plan 2026-11-23-doc-ia-v0.1) — pipeline
//! complet sur wiremock + fixtures Task 4 :
//!
//! - PDF natif + stub LLM → `Ok` avec classification (et le fichier source
//!   SURVIT : le processeur travaille sur copie, ruling D-③ du fix
//!   round 1 — le retry re-copiera le même fichier) ;
//! - docx (bytes ZIP) → `Err(Skipped("format_non_supporte"))` (détection
//!   mime par magic bytes, pas d'extension cliente de confiance) ;
//! - `tiny.pdf` (5 chars, sous `DOCIA_MIN_TEXT_CHARS`) → `Ok` warnings
//!   `["texte_insuffisant"]` et AUCUN appel au stub (compteur wiremock = 0) ;
//! - garde de lisibilité générale prouvée SANS OCR (texte riche + seuil
//!   élevé) : tourne sur tout hôte, poppler seul suffit ;
//! - stub offline → `Err(Other)` et le fichier source SURVIT à l'erreur
//!   (aucun retrait du source par le processeur — c'est le worker qui
//!   retire l'entrée `temp_paths` à l'état terminal, D-③).

mod common;

use std::path::{Path, PathBuf};

use common::{map, received_count};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use doc_ia::config::Config;
use doc_ia::processor::TextV1;
use doc_ia::types::{CategorySpec, FieldSpec, FieldType, Profile};
use doc_ia::worker::{Processor, ProcessorError};

/// Dossier des fixtures committées (chemin de compilation = backend/).
fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

/// Profil de test : 1 catégorie + 2 champs (même forme que test_ollama).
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

/// Contenu EXACT du stub LLM (brief Task 5) : la garde anti-hallucination
/// rejette `facture` (hors liste) et invalide la date non ISO.
const CONTENU_LLM: &str = r#"{"classification":[{"code":"contrat","confidence":0.9,"alternates":[]},{"code":"facture","confidence":0.05,"alternates":[]}],"fields":{"titre":{"value":"Contrat X","confidence":0.8},"date_debut":{"value":"15/01/2026","confidence":0.7}}}"#;

/// Montre le stub `/api/chat` du serveur simulé (réponse 200 du brief).
async fn monter_stub_llm(serveur: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "message": {"content": CONTENU_LLM}
        })))
        .mount(serveur)
        .await;
}

/// TextV1 branché sur le serveur simulé (timeout court : le test ne doit
/// jamais traîner si le stub est démonté).
fn processeur(uri: &str) -> TextV1 {
    TextV1::new(Config::from_map(&map(&[
        ("DOCIA_OLLAMA_URL", uri),
        ("DOCIA_LLM_TIMEOUT_SECS", "10"),
    ])))
}

/// Copie une fixture vers un fichier source à chemin CAPTURÉ (dans un
/// dossier temporaire du test) — simule le temporaire écrit par la route
/// POST Task 8 et passe au processeur.
fn fichier_source(source: &Path, suffixe: &str) -> PathBuf {
    let dir = tempfile::tempdir().expect("tmpdir source").keep();
    let chemin = dir.join(format!("source{suffixe}"));
    std::fs::copy(source, &chemin).expect("copie fixture → source");
    chemin
}

/// True si `tesseract` est résoluble sur le PATH du process de test
/// (garde identique à test_extraction.rs — l'OCR est une dépendance
/// d'ENVIRONNEMENT, pas du code testé).
fn tesseract_sur_path() -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|dir| dir.join("tesseract").is_file()))
        .unwrap_or(false)
}

#[tokio::test]
async fn pdf_natif_et_stub_llm_produisent_une_classification() {
    let serveur = MockServer::start().await;
    monter_stub_llm(&serveur).await;
    let source = fichier_source(
        &fixtures_dir().join("sample_native.pdf"),
        ".pdf",
    );

    let out = processeur(&serveur.uri())
        .process("a-happy", &profil(), &source)
        .await
        .expect("stub 200 : Ok attendu");

    // Classification : seul `contrat` survit à la garde anti-hallucination.
    assert_eq!(out.result.classification.len(), 1);
    assert_eq!(out.result.classification[0].code, "contrat");
    assert_eq!(out.result.classification[0].confidence, 0.9);
    // Champs : titre conservé (la garde invalide la date non ISO).
    assert_eq!(
        out.result.fields.get("titre").map(|f| f.value.as_deref()),
        Some(Some("Contrat X"))
    );
    assert!(out.text.contains("CONTRAT"), "texte extrait porté par la sortie");
    // Le stub a bien été appelé (le compteur distingue ce test de la garde).
    assert!(
        received_count(&serveur, "POST", "/api/chat").await >= 1,
        "le LLM a été consulté"
    );
    // Ruling D-③ : le processeur travaille sur copie — la source SURVIT.
    assert!(source.exists(), "fichier source intact après traitement");
}

#[tokio::test]
async fn docx_est_skipped_format_non_supporte() {
    let serveur = MockServer::start().await;
    monter_stub_llm(&serveur).await;
    // docx = archive ZIP (bytes PK) : magic bytes ≠ PDF/image → skipped.
    let dir = tempfile::tempdir().expect("tmpdir source").keep();
    let source = dir.join("source.docx");
    std::fs::write(&source, b"PK\x03\x04 archive office factice").expect("écriture docx");

    let err = processeur(&serveur.uri())
        .process("a-docx", &profil(), &source)
        .await
        .expect_err("docx : Skipped attendu");

    assert_eq!(
        err,
        ProcessorError::Skipped("format_non_supporte".to_string()),
        "raison stable posée en base"
    );
    assert!(
        received_count(&serveur, "POST", "/api/chat").await == 0,
        "aucun appel LLM sur un format non analysable"
    );
}

#[tokio::test]
async fn texte_insuffisant_sans_appel_llm_tiny_pdf() {
    if !tesseract_sur_path() {
        // tiny.pdf (5 chars < 20) déclenche le fallback OCR : tesseract est
        // requis pour CE test (garde identique à test_extraction.rs).
        eprintln!("⏭️ SKIP texte_insuffisant_sans_appel_llm_tiny_pdf : tesseract absent du PATH");
        return;
    }
    let serveur = MockServer::start().await;
    monter_stub_llm(&serveur).await;
    let source = fichier_source(&fixtures_dir().join("tiny.pdf"), ".pdf");

    let out = processeur(&serveur.uri())
        .process("a-tiny", &profil(), &source)
        .await
        .expect("document trop court : Ok + warning attendu");

    assert_eq!(out.result.warnings, vec!["texte_insuffisant".to_string()]);
    assert!(out.result.classification.is_empty(), "rien n'est inventé");
    assert!(out.result.fields.is_empty(), "rien n'est inventé");
    assert_eq!(
        received_count(&serveur, "POST", "/api/chat").await,
        0,
        "AUCUN appel au stub (compteur wiremock = 0)"
    );
}

#[tokio::test]
async fn garde_lisibilite_prouvee_sans_ocr() {
    // Même garde que tiny.pdf, prouvée sur un texte RICHE (sample_native,
    // poppler seul — pas de tesseract requis) : seuil élevé via config.
    let serveur = MockServer::start().await;
    monter_stub_llm(&serveur).await;
    let source = fichier_source(&fixtures_dir().join("sample_native.pdf"), ".pdf");
    let processeur = TextV1::new(Config::from_map(&map(&[
        ("DOCIA_OLLAMA_URL", &serveur.uri()),
        ("DOCIA_MIN_TEXT_CHARS", "500000"),
    ])));

    let out = processeur
        .process("a-seuil", &profil(), &source)
        .await
        .expect("document sous le seuil : Ok + warning attendu");

    assert_eq!(out.result.warnings, vec!["texte_insuffisant".to_string()]);
    assert!(out.result.classification.is_empty());
    assert_eq!(
        received_count(&serveur, "POST", "/api/chat").await,
        0,
        "AUCUN appel LLM sous le seuil de lisibilité"
    );
}

#[tokio::test]
async fn stub_offline_erreur_other_source_survit() {
    // Serveur ARRÊTÉ : uri capturée puis serveur droppé → connexion
    // refusée déterministe (aucun port réel à deviner).
    let uri = {
        let serveur = MockServer::start().await;
        serveur.uri()
    };
    let source = fichier_source(&fixtures_dir().join("sample_native.pdf"), ".pdf");

    let err = processeur(&uri)
        .process("a-offline", &profil(), &source)
        .await
        .expect_err("LLM injoignable : Other attendu");

    assert!(
        matches!(err, ProcessorError::Other(_)),
        "erreur réseau → Other (retryable), obtenu : {err:?}"
    );
    // Ruling D-③ : la source SURVIT à l'erreur (retryable) — aucun retrait
    // par le processeur ; le retry re-copiera le même fichier. La purge de
    // la copie interne est garantie par le Drop du TempDir (scope de la
    // fonction, y compris sur ce chemin Err).
    assert!(source.exists(), "fichier source survit à l'appel en erreur");
}
