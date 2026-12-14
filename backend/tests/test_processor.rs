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

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use common::{map, received_count};
use wiremock::matchers::{body_partial_json, method, path};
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

/// True si `pdftoppm` est résoluble sur le PATH (rasterisation vision v0.4).
fn pdftoppm_sur_path() -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|dir| dir.join("pdftoppm").is_file()))
        .unwrap_or(false)
}

/// Garde des tests de rasterisation : skip gracieux si pdftoppm absent.
fn skip_sans_pdftoppm(nom: &str) -> bool {
    if pdftoppm_sur_path() {
        return false;
    }
    eprintln!("⏭️ SKIP {nom} : pdftoppm absent du PATH");
    true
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
        .process("a-happy", &profil(), &source, &settings_defaut(), None)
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
        .process("a-docx", &profil(), &source, &settings_defaut(), None)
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
async fn tiny_pdf_analyse_par_vision_meme_sans_texte() {
    // v0.4 vision systématique (design §4.2) : tiny.pdf a (presque) pas de
    // texte (< DOCIA_MIN_TEXT_CHARS) MAIS la 1ʳᵉ page est rasterisable →
    // l'image fournit le signal : le LLM EST appelé et les propositions
    // du stub sont conservées (plus de propositions vides). L'extracte
    // OCR du texte exige tesseract ; le raster exige pdftoppm.
    if !tesseract_sur_path() {
        eprintln!("⏭️ SKIP tiny_pdf_analyse_par_vision_meme_sans_texte : tesseract absent du PATH");
        return;
    }
    if skip_sans_pdftoppm("tiny_pdf_analyse_par_vision_meme_sans_texte") {
        return;
    }
    let serveur = MockServer::start().await;
    monter_stub_llm(&serveur).await;
    let source = fichier_source(&fixtures_dir().join("tiny.pdf"), ".pdf");

    let out = processeur(&serveur.uri())
        .process("a-tiny", &profil(), &source, &settings_defaut(), None)
        .await
        .expect("image présente : le LLM est consulté, Ok attendu");

    assert!(
        !out.result.warnings.contains(&"texte_insuffisant".to_string()),
        "l'image fournit le signal : pas de filet, warnings = {:?}",
        out.result.warnings
    );
    assert_eq!(out.result.classification.len(), 1, "propositions du stub");
    assert_eq!(
        received_count(&serveur, "POST", "/api/chat").await,
        1,
        "le LLM a été consulté même sans texte exploitable"
    );
}

#[tokio::test]
async fn vision_systematique_meme_sous_seuil_eleve() {
    // v0.4 : le seuil ne court-circuite PLUS dès qu'une image est
    // disponible — sample_native sous un seuil artificiellement élevé
    // (poppler seul, pas de tesseract requis) → LLM appelé avec image.
    if skip_sans_pdftoppm("vision_systematique_meme_sous_seuil_eleve") {
        return;
    }
    let serveur = MockServer::start().await;
    monter_stub_llm(&serveur).await;
    let source = fichier_source(&fixtures_dir().join("sample_native.pdf"), ".pdf");
    let processeur = TextV1::new(Config::from_map(&map(&[
        ("DOCIA_OLLAMA_URL", &serveur.uri()),
        ("DOCIA_MIN_TEXT_CHARS", "500000"),
    ])));

    let out = processeur
        .process("a-seuil", &profil(), &source, &settings_defaut(), None)
        .await
        .expect("image présente : le LLM est consulté, Ok attendu");

    assert!(
        !out.result.warnings.contains(&"texte_insuffisant".to_string()),
        "l'image fournit le signal : pas de filet, warnings = {:?}",
        out.result.warnings
    );
    assert_eq!(out.result.classification.len(), 1);
    assert_eq!(
        received_count(&serveur, "POST", "/api/chat").await,
        1,
        "le LLM a été consulté (vision systématique)"
    );
}

#[tokio::test]
async fn stub_offline_erreur_fatal_source_survit() {
    // Connexion refusée DÉTERMINISTE : port loopback sans service
    // (`127.0.0.1:1`, miroir du test models de test_admin_api — un
    // MockServer droppé répond encore brièvement 404 pendant son shutdown
    // async, ce qui n'est PAS une connexion refusée).
    // Task 5 (plan 2026-12-14, design §A) : l'injoignabilité est un échec
    // SYSTÉMATIQUE → `Fatal` (1 tentative, breaker ouvert côté worker) —
    // plus `Other`/retryable depuis le plan 2026-12-14.
    let source = fichier_source(&fixtures_dir().join("sample_native.pdf"), ".pdf");

    let err = processeur("http://127.0.0.1:1")
        .process("a-offline", &profil(), &source, &settings_defaut(), None)
        .await
        .expect_err("LLM injoignable : Fatal attendu");

    match err {
        ProcessorError::Fatal(raison) => assert!(
            raison.starts_with("ollama_injoignable"),
            "raison stable attendue, obtenu : {raison}"
        ),
        autre => panic!("Fatal attendu, obtenu : {autre:?}"),
    }
    // Ruling D-③ : la source SURVIT à l'erreur — aucun retrait par le
    // processeur ; c'est le worker qui purge à l'état terminal. La purge
    // de la copie interne est garantie par le Drop du TempDir (scope de
    // la fonction, y compris sur ce chemin Err).
    assert!(source.exists(), "fichier source survit à l'appel en erreur");
}


// ---------------------------------------------------------------------------
// Vision systématique v0.4 (design 2026-11-30-docia-branchement-ged §4.2)
// ---------------------------------------------------------------------------

/// Contract-test du PAYLOAD : PDF natif RICHE en texte → l'appel LLM porte
/// quand même l'image 1ʳᵉ page (le layout est décisif facture vs bulletin
/// même sans OCR — miroir ged-am v2.1). AUCUN seuil requis ici.
#[tokio::test]
async fn chat_payload_carries_image_for_native_pdf() {
    if skip_sans_pdftoppm("chat_payload_carries_image_for_native_pdf") {
        return;
    }
    let serveur = MockServer::start().await;
    monter_stub_llm(&serveur).await;
    let source = fichier_source(&fixtures_dir().join("sample_native.pdf"), ".pdf");

    let out = processeur(&serveur.uri())
        .process("a-vision", &profil(), &source, &settings_defaut(), None)
        .await
        .expect("stub 200 : Ok attendu");
    assert_eq!(out.result.classification.len(), 1);

    let requetes = serveur.received_requests().await.expect("requêtes reçues");
    let corps: serde_json::Value = serde_json::from_slice(&requetes[0].body)
        .expect("corps JSON");
    let images = corps["messages"][1]["images"].as_array().cloned().unwrap_or_default();
    assert!(
        !images.is_empty(),
        "PDF natif : l'image 1ʳᵉ page DOIT être jointe (vision systématique)"
    );
    assert!(
        images[0].as_str().map(|b| !b.is_empty()).unwrap_or(false),
        "image base64 non vide attendue"
    );
}

/// Refus 4xx du modèle sur l'appel multimodal → retry UNE FOIS texte seul
/// (miroir ged-am vision_chat) : 2ᵉ requête SANS champ images.
#[tokio::test]
async fn vision_4xx_retries_text_only() {
    if skip_sans_pdftoppm("vision_4xx_retries_text_only") {
        return;
    }
    let serveur = MockServer::start().await;
    // Mock 400 NE MATCHANT QUE la requête multimodale (images présentes) :
    // le retry texte seul (sans champ images) échoue à matcher → tombe sur
    // le stub 200 monté après. C'est la 2ᵉ requête qui prouve le retry.
    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .and(body_partial_json(serde_json::json!({
            "messages": [{}, {"images": []}]
        })))
        .respond_with(ResponseTemplate::new(400).set_body_string("pas d'image pour moi"))
        .mount(&serveur)
        .await;
    monter_stub_llm(&serveur).await;
    let source = fichier_source(&fixtures_dir().join("sample_native.pdf"), ".pdf");

    let out = processeur(&serveur.uri())
        .process("a-4xx", &profil(), &source, &settings_defaut(), None)
        .await
        .expect("retry texte seul : Ok attendu");
    assert_eq!(out.result.classification.len(), 1, "propositions du 2ᵉ appel");

    let requetes = serveur.received_requests().await.expect("requêtes reçues");
    assert_eq!(requetes.len(), 2, "1 appel vision (400) + 1 retry texte");
    let premiere: serde_json::Value =
        serde_json::from_slice(&requetes[0].body).expect("corps JSON");
    assert!(
        !premiere["messages"][1]["images"].is_null(),
        "1ʳᵉ requête : multimodale"
    );
    let deuxieme: serde_json::Value =
        serde_json::from_slice(&requetes[1].body).expect("corps JSON");
    assert!(
        deuxieme["messages"][1].get("images").is_none(),
        "2ᵉ requête : texte seul, champ images absent"
    );
}

/// Snapshot runtime par défaut (Task 4, plan 2026-12-01-console-admin :
/// le trait `Processor::process` porte le snapshot — hot-reload spec §5.3).
fn settings_defaut() -> doc_ia::settings::RuntimeSettings {
    doc_ia::settings::RuntimeSettings::from_config(&Config::from_map(&BTreeMap::new()))
}

// ---------------------------------------------------------------------------
// Task 5 (plan 2026-12-14) — classification des échecs systématiques,
// retry conditionnel anti cold-start, annulation.
// ---------------------------------------------------------------------------

use tokio_util::sync::CancellationToken;

/// Snapshot runtime avec timeout LLM court (tests de timeout : wiremock
/// répond en 3 s, le client coupe à 1 s → `Delai` déterministe).
fn settings_timeout_court() -> doc_ia::settings::RuntimeSettings {
    let mut settings = settings_defaut();
    settings.docia_llm_timeout_secs = 1;
    settings
}

/// Stub `/api/ps` (sonde `list_loaded`) : modèles chargés Ollama.
async fn monter_sonde(serveur: &MockServer, corps: serde_json::Value) {
    Mock::given(method("GET"))
        .and(path("/api/ps"))
        .respond_with(ResponseTemplate::new(200).set_body_json(corps))
        .mount(serveur)
        .await;
}

/// 5xx du modèle : échec SYSTÉMATIQUE → `Fatal` SANS aucun retry
/// (exactement 1 appel, le design §A ne rejoue pas à l'identique).
#[tokio::test]
async fn ollama_5xx_converge_fatal_sans_retry() {
    let serveur = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .respond_with(ResponseTemplate::new(503).set_body_string("overloaded"))
        .mount(&serveur)
        .await;
    let source = fichier_source(&fixtures_dir().join("sample_native.pdf"), ".pdf");

    let err = processeur(&serveur.uri())
        .process("a-5xx", &profil(), &source, &settings_defaut(), None)
        .await
        .expect_err("503 : Fatal attendu");

    match err {
        ProcessorError::Fatal(raison) => {
            assert!(
                raison.starts_with("ollama_5xx"),
                "raison stable attendue, obtenu : {raison}"
            );
        }
        autre => panic!("Fatal attendu, obtenu : {autre:?}"),
    }
    assert_eq!(
        received_count(&serveur, "POST", "/api/chat").await,
        1,
        "5xx : AUCUN retry (1 tentative, design §A)"
    );
}

/// 4xx hors chemin vision (ex. 404 `model not found`) : échec systématique
/// → `Fatal` (le breaker « modele_absent » protégera la file côté worker).
/// Avec pdftoppm : le fallback texte-seul existant est gardé puis Fatal.
#[tokio::test]
async fn ollama_404_converge_fatal() {
    if skip_sans_pdftoppm("ollama_404_converge_fatal") {
        return;
    }
    let serveur = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .respond_with(ResponseTemplate::new(404).set_body_string("model not found"))
        .mount(&serveur)
        .await;
    let source = fichier_source(&fixtures_dir().join("sample_native.pdf"), ".pdf");

    let err = processeur(&serveur.uri())
        .process("a-404", &profil(), &source, &settings_defaut(), None)
        .await
        .expect_err("404 : Fatal attendu");

    match err {
        ProcessorError::Fatal(raison) => assert!(
            raison.starts_with("ollama_4xx"),
            "raison stable attendue, obtenu : {raison}"
        ),
        autre => panic!("Fatal attendu, obtenu : {autre:?}"),
    }
}

/// Timeout LLM + modèle DEVENU chargé (cold start, anti-goal du design) :
/// le retry conditionnel est accordé UNE fois et réussit → `Ok`, 2 appels
/// chat exactement + 1 sonde `/api/ps`.
#[tokio::test]
async fn timeout_avec_modele_devenu_charge_rete_once() {
    let serveur = MockServer::start().await;
    // 1ᵉʳ appel chat LENT (3 s > timeout 1 s → Delai) — une seule fois :
    // épuisé, le mock tombe sur le stub 200 du retry (ordre-indépendant).
    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(std::time::Duration::from_secs(3))
                .set_body_json(serde_json::json!({"message": {"content": CONTENU_LLM}})),
        )
        .up_to_n_times(1)
        .mount(&serveur)
        .await;
    monter_stub_llm(&serveur).await;
    monter_sonde(
        &serveur,
        serde_json::json!({"models": [{"name": "docia-llm:latest", "size_vram": 1}]}),
    )
    .await;
    let source = fichier_source(&fixtures_dir().join("sample_native.pdf"), ".pdf");

    let out = processeur(&serveur.uri())
        .process(
            "a-cold",
            &profil(),
            &source,
            &settings_timeout_court(),
            None,
        )
        .await
        .expect("modèle chargé pendant l'appel : retry accordé, Ok attendu");

    assert_eq!(out.result.classification.len(), 1, "propositions du retry");
    assert_eq!(
        received_count(&serveur, "POST", "/api/chat").await,
        2,
        "timeout + retry conditionnel : 2 appels exactement"
    );
    assert_eq!(
        received_count(&serveur, "GET", "/api/ps").await,
        1,
        "la sonde /api/ps décide du retry"
    );
}

/// Timeout LLM SANS modèle chargé : pas de cold start en cours — retry
/// inutile → `Fatal timeout_llm_sans_modele`, 1 seul appel chat.
#[tokio::test]
async fn timeout_sans_modele_charge_converge_fatal() {
    let serveur = MockServer::start().await;
    // Chat LENT (3 s > timeout 1 s → Delai) — le mock 200 du stub est
    // volontairement ABSENT : un retry non accordé ne doit rien frapper.
    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(std::time::Duration::from_secs(3))
                .set_body_json(serde_json::json!({"message": {"content": CONTENU_LLM}})),
        )
        .up_to_n_times(1)
        .mount(&serveur)
        .await;
    monter_sonde(&serveur, serde_json::json!({"models": []})).await;
    let source = fichier_source(&fixtures_dir().join("sample_native.pdf"), ".pdf");

    let err = processeur(&serveur.uri())
        .process(
            "a-dead",
            &profil(),
            &source,
            &settings_timeout_court(),
            None,
        )
        .await
        .expect_err("timeout sans modèle : Fatal attendu");

    match err {
        ProcessorError::Fatal(raison) => assert!(
            raison.starts_with("timeout_llm_sans_modele"),
            "raison stable attendue, obtenu : {raison}"
        ),
        autre => panic!("Fatal attendu, obtenu : {autre:?}"),
    }
    assert_eq!(
        received_count(&serveur, "POST", "/api/chat").await,
        1,
        "modèle absent : PAS de retry (1 tentative)"
    );
}

/// Token DÉJÀ annulé avant l'appel : sortie `Cancelled` au 1ᵉʳ checkpoint,
/// AUCUN appel LLM (l'annulation est gratuite).
#[tokio::test]
async fn annulation_avant_appel_llm_sans_hit() {
    let serveur = MockServer::start().await;
    monter_stub_llm(&serveur).await;
    let source = fichier_source(&fixtures_dir().join("sample_native.pdf"), ".pdf");
    let token = CancellationToken::new();
    token.cancel();

    let err = processeur(&serveur.uri())
        .process(
            "a-annule",
            &profil(),
            &source,
            &settings_defaut(),
            Some(&token),
        )
        .await
        .expect_err("token annulé : Cancelled attendu");

    assert_eq!(err, ProcessorError::Cancelled, "variant dédié (≠ Fatal)");
    assert_eq!(
        received_count(&serveur, "POST", "/api/chat").await,
        0,
        "annulé avant l'appel : le LLM n'est JAMAIS consulté"
    );
}

/// Réponse 2xx ILLISIBLE (JSON invalide) : incident potentiellement
/// transitoire → reste `Other` (retryable) — régression guard.
#[tokio::test]
async fn reponse_illisible_reste_retryable() {
    let serveur = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .respond_with(ResponseTemplate::new(200).set_body_string("pas du JSON"))
        .mount(&serveur)
        .await;
    let source = fichier_source(&fixtures_dir().join("sample_native.pdf"), ".pdf");

    let err = processeur(&serveur.uri())
        .process("a-bidon", &profil(), &source, &settings_defaut(), None)
        .await
        .expect_err("réponse illisible : Other attendu");

    assert!(
        matches!(err, ProcessorError::Other(_)),
        "réponse illisible reste retryable, obtenu : {err:?}"
    );
}

/// Interruption RÉELLE en vol (revue finale #1, plan 2026-12-14) : le
/// mock chat répond en 3 s, le token est cancelé à ~1 s par une tâche
/// externe — le `select!` de `appel_annulable` doit rendre `Cancelled`
/// AVANT la réponse du mock (≪ 3 s ; timeout LLM 180 s ici), et la
/// requête est coupée en vol (abandon du future = client reqwest par
/// appel). Exercé avec cancel=Some au claim (pas le chemin relecture
/// fraîche du worker — celui-là est couvert par cancel_running_202).
#[tokio::test]
async fn annulation_en_vol_coupe_l_appel_llm() {
    let serveur = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(std::time::Duration::from_secs(3))
                .set_body_json(serde_json::json!({"message": {"content": CONTENU_LLM}})),
        )
        .mount(&serveur)
        .await;
    let source = fichier_source(&fixtures_dir().join("sample_native.pdf"), ".pdf");
    let token = CancellationToken::new();
    let token_ext = token.clone();
    let cancelleur = tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
        token_ext.cancel();
    });

    let debut = std::time::Instant::now();
    let err = processeur(&serveur.uri())
        .process(
            "a-inflight",
            &profil(),
            &source,
            &settings_defaut(),
            Some(&token),
        )
        .await
        .expect_err("annulation en vol : Cancelled attendu");

    assert_eq!(err, ProcessorError::Cancelled, "variant dédié (≠ Fatal)");
    let ecoule = debut.elapsed();
    assert!(
        ecoule >= std::time::Duration::from_millis(900),
        "le cancel à ~1 s doit être respecté (pas de sortie anticipée) : {ecoule:?}"
    );
    assert!(
        ecoule < std::time::Duration::from_secs(3),
        "le select! doit couper la requête AVANT la réponse mock (3 s) — \
         sinon l'utilisateur d'un cancel `running` attend le timeout LLM : {ecoule:?}"
    );
    cancelleur.await.expect("tâche cancelleur");
    // 1 requête émise puis coupée en vol : PAS de retry ni de 2ᵉ appel.
    assert_eq!(
        received_count(&serveur, "POST", "/api/chat").await,
        1,
        "l'appel coupé n'est jamais rejoué"
    );
    assert!(source.exists(), "la source survit à l'interruption");
}

// ---------------------------------------------------------------------------
// Fix 0.8.1 — cap du texte prompté (troncature JSON sur gros documents).
// ---------------------------------------------------------------------------

/// Helper pur : sous le cap → texte intact SANS marqueur ; au-dessus →
/// `max` premiers caractères + marqueur avec le compte omis (coupure aux
/// frontières de char, jamais d'octetcoupé UTF-8).
#[test]
fn tronquer_pour_prompt_cap_et_marqueur() {
    let court = "CONTRAT DE TRAVAIL";
    assert_eq!(
        doc_ia::processor::tronquer_pour_prompt(court, 500),
        court,
        "sous le cap : texte intact, aucun marqueur"
    );
    let long = "x".repeat(600);
    let coupe = doc_ia::processor::tronquer_pour_prompt(&long, 500);
    assert!(
        coupe.starts_with(&"x".repeat(500)),
        "les 500 premiers caractères sont conservés"
    );
    assert!(
        coupe.contains("[… document tronqué — 100 caractères omis …]"),
        "marqueur avec le compte omis : {coupe}"
    );
    assert!(coupe.chars().count() > 500, "le marqueur s'ajoute au cap");
    // Frontières UTF-8 : texte multibyte, coupure SANS panic.
    let accents = "éàçù€".repeat(300); // 1500 chars multibytes
    let coupe2 = doc_ia::processor::tronquer_pour_prompt(&accents, 999);
    assert!(coupe2.starts_with(&"éàçù€".repeat(199)), "coupure aux chars");
}

/// Wiring processeur : cap dépassé → le message user reçu par Ollama
/// porte le marqueur (le texte STOCKÉ dans result reste complet).
#[tokio::test]
async fn prompt_cappe_le_texte_avant_l_appel_llm() {
    let serveur = MockServer::start().await;
    monter_stub_llm(&serveur).await;
    let source = fichier_source(&fixtures_dir().join("sample_native.pdf"), ".pdf");
    let mut settings = settings_defaut();
    settings.docia_prompt_max_chars = 50; // cap volontairement minuscule

    let out = processeur(&serveur.uri())
        .process("a-cap", &profil(), &source, &settings, None)
        .await
        .expect("stub 200 : Ok attendu");

    let requetes = serveur.received_requests().await.expect("requêtes reçues");
    let corps: serde_json::Value = serde_json::from_slice(&requetes[0].body).expect("corps JSON");
    let message = corps["messages"][1]["content"].as_str().expect("content");
    assert!(
        message.contains("[… document tronqué"),
        "le prompt EST capé (marqueur présent) : {message}"
    );
    // Le texte STOCKÉ reste complet (audit) : pas de marqueur dans result.
    assert!(
        !out.text.contains("[… document tronqué"),
        "le texte persisté n'est jamais capé"
    );
}
