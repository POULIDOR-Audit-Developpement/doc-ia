// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Extraction de texte (Task 4, plan 2026-11-23-doc-ia-v0.1) — fixtures
//! committées (tests/fixtures/, cf. README de génération) :
//! - PDF natif → pdftotext, texte contenant « CONTRAT » ;
//! - PDF image sans couche texte (`scan_fallback.pdf`) → fallback OCR
//!   (pdftoppm + tesseract) qui retrouve un mot de la page ;
//! - PNG (`photo.png`) → tesseract direct, texte non vide ;
//! - mime non supporté (.docx) → `Skipped("format_non_supporte")`.
//!
//! poppler (`pdftotext`/`pdftoppm`) est requis partout ; tesseract ne sert
//! qu'aux chemins OCR — absent du PATH (hôte de dev sans OCR), les tests
//! OCR sont sautés avec un message (installé par le Dockerfile en réel,
//! bundle portable possible, cf. README fixtures).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use doc_ia::config::Config;
use doc_ia::extraction::{first_page_image, run_extraction, ExtractionOutcome};
use doc_ia::settings::RuntimeSettings;

/// Dossier des fixtures committées (chemin de compilation = backend/).
fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

/// Config DOCIA par défaut (from_map vide — même pattern que le harness).
fn cfg() -> Config {
    Config::from_map(&BTreeMap::new())
}

/// Snapshot runtime par défaut (Task 4 : les signatures extraction lisent
/// les réglages runtime, plus la Config boot).
fn settings() -> RuntimeSettings {
    RuntimeSettings::from_config(&cfg())
}

/// True si `tesseract` est résoluble sur le PATH du process de test
/// (Docker : installé par le Dockerfile ; hôte : bundle portable possible).
/// Aucun spawn : simple scan du PATH, déterministe.
fn tesseract_sur_path() -> bool {
    std::env::var_os("PATH")
        .map(|paths| {
            std::env::split_paths(&paths).any(|dir| dir.join("tesseract").is_file())
        })
        .unwrap_or(false)
}

/// Garde des tests OCR : skip gracieux si tesseract absent (l'outillage
/// d'OCR est une dépendance d'ENVIRONNEMENT, pas du code testé).
fn skip_sans_ocr(nom: &str) -> bool {
    if tesseract_sur_path() {
        return false;
    }
    eprintln!("⏭️ SKIP {nom} : tesseract absent du PATH (voir tests/fixtures/README.md)");
    true
}

#[tokio::test]
async fn pdf_natif_extrait_le_texte() {
    let pdf = fixtures_dir().join("sample_native.pdf");
    let out = run_extraction(&pdf, "application/pdf", &settings())
        .await
        .expect("extraction PDF natif");
    let ExtractionOutcome::Text(texte) = out else {
        panic!("PDF natif : Text attendu, obtenu {out:?}");
    };
    assert!(texte.contains("CONTRAT"), "« CONTRAT » attendu, obtenu : {texte:?}");
    assert!(texte.contains("ANNEXE"), "les 2 pages doivent être extraites");
}

#[tokio::test]
async fn pdf_scan_declenche_ocr_et_retrouve_un_mot() {
    if skip_sans_ocr("pdf_scan_declenche_ocr_et_retrouve_un_mot") {
        return;
    }
    let pdf = fixtures_dir().join("scan_fallback.pdf");
    // Propriété de la fixture : PAS de couche texte (< 20 chars) — sinon le
    // test ne prouverait pas le fallback.
    let direct = tokio::process::Command::new("pdftotext")
        .arg("-enc")
        .arg("UTF-8")
        .arg(&pdf)
        .arg("-")
        .output()
        .await
        .expect("pdftotext");
    let direct = String::from_utf8_lossy(&direct.stdout);
    assert!(
        direct.trim().chars().count() < 20,
        "fixture sans couche texte exigée, pdftotext a renvoyé : {direct:?}"
    );

    let out = run_extraction(&pdf, "application/pdf", &settings())
        .await
        .expect("extraction PDF scan");
    let ExtractionOutcome::Text(texte) = out else {
        panic!("PDF scan : Text attendu, obtenu {out:?}");
    };
    assert!(
        texte.contains("CONTRAT"),
        "l'OCR doit retrouver un mot de la page (« CONTRAT »), obtenu : {texte:?}"
    );
}

#[tokio::test]
async fn image_png_ocr_directe() {
    if skip_sans_ocr("image_png_ocr_directe") {
        return;
    }
    let png = fixtures_dir().join("photo.png");
    let out = run_extraction(&png, "image/png", &settings())
        .await
        .expect("extraction PNG");
    let ExtractionOutcome::Text(texte) = out else {
        panic!("image/png : Text attendu, obtenu {out:?}");
    };
    assert!(!texte.trim().is_empty(), "OCR : texte non vide attendu");
}

#[tokio::test]
async fn mime_non_supporte_est_skipped() {
    let docx = fixtures_dir().join("sample_native.pdf"); // contenu sans importance
    let out = run_extraction(&docx, "application/vnd.openxmlformats-officedocument.wordprocessingml.document", &settings())
        .await
        .expect("mime non supporté : pas d'erreur");
    assert_eq!(
        out,
        ExtractionOutcome::Skipped("format_non_supporte".to_string()),
        "docx → Skipped(\"format_non_supporte\")"
    );
}

/// Le chemin `.jpg` (image/* générique) passe aussi par tesseract — même
/// garde OCR que le PNG.
#[tokio::test]
async fn image_jpeg_passe_par_ocr() {
    if skip_sans_ocr("image_jpeg_passe_par_ocr") {
        return;
    }
    let tmp = tempfile::tempdir().expect("tempdir");
    let jpg = tmp.path().join("photo.jpg");
    std::fs::copy(fixtures_dir().join("photo.png"), &jpg).expect("copie fixture");
    let out = run_extraction(&jpg, "image/jpeg", &settings())
        .await
        .expect("extraction JPEG");
    assert!(
        matches!(out, ExtractionOutcome::Text(ref t) if !t.trim().is_empty()),
        "image/jpeg : Text non vide attendu, obtenu {out:?}"
    );
}

/// La troncature `docia_text_max_bytes` ne doit jamais couper au milieu
/// d'un caractère UTF-8 (multi-octets) : config réduite + PDF natif
/// multi-pages → texte borné ET finissant sur une frontière valide.
#[tokio::test]
async fn troncature_respecte_frontiere_utf8() {
    let mut map = BTreeMap::new();
    // « é » = 2 octets : borne impaire → coupe en plein caractère si bug.
    map.insert("DOCIA_TEXT_MAX_BYTES".to_string(), "151".to_string());
    let cfg_tronc = Config::from_map(&map);
    let pdf = fixtures_dir().join("sample_native.pdf");
    let out = run_extraction(&pdf, "application/pdf", &RuntimeSettings::from_config(&cfg_tronc))
        .await
        .expect("extraction");
    let ExtractionOutcome::Text(texte) = out else {
        panic!("Text attendu, obtenu {out:?}");
    };
    assert!(texte.len() <= 151, "troncature à 151 octets dépassée : {}", texte.len());
    // Frontière UTF-8 valide : le texte re-tronqué à lui-même est identique
    // (aucun octet de continuation orphelin — sinon le slicing paniquerait).
    assert_eq!(texte.get(..texte.len()), Some(texte.as_str()));
}

/// Garde anti-régression : borne de sécurité de la fixture (le PDF natif
/// dépasse 151 octets, sinon le test précédent ne prouverait rien).
#[test]
fn fixture_pdf_natif_depasse_les_bornes_de_troncature() {
    let pdf: PathBuf = fixtures_dir().join("sample_native.pdf");
    let texte = run_extraction_blocking(&pdf);
    assert!(texte.len() > 151, "fixture trop courte : {}", texte.len());
}

/// Pont synchrone minimal pour le test unitaire ci-dessus (runtime dédié).
fn run_extraction_blocking(path: &Path) -> String {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(async {
            match run_extraction(path, "application/pdf", &settings()).await {
                Ok(ExtractionOutcome::Text(t)) => t,
                other => panic!("Text attendu, obtenu {other:?}"),
            }
        })
}

// === first_page_image (vision v0.4, plan 2026-11-30-docia-v04-vision) ===

/// True si `pdftoppm` est résoluble sur le PATH (miroir `tesseract_sur_path`).
fn pdftoppm_sur_path() -> bool {
    std::env::var_os("PATH")
        .map(|paths| {
            std::env::split_paths(&paths).any(|dir| dir.join("pdftoppm").is_file())
        })
        .unwrap_or(false)
}

/// Garde des tests de rasterisation : skip gracieux si pdftoppm absent.
fn skip_sans_pdftoppm(nom: &str) -> bool {
    if pdftoppm_sur_path() {
        return false;
    }
    eprintln!("⏭️ SKIP {nom} : pdftoppm absent du PATH (voir tests/fixtures/README.md)");
    true
}

#[tokio::test]
async fn first_page_image_reads_image_files_directly() {
    // Image : pas de rasterisation — les octets du fichier sont renvoyés
    // tels quels (miroir ged-am : tesseract n'est pas requis ici).
    let path = fixtures_dir().join("photo.png");
    let attendu = std::fs::read(&path).expect("fixture photo.png");
    let got = first_page_image(&path, "image/png", &settings()).await;
    assert_eq!(
        got,
        Some(("image/png".to_string(), attendu)),
        "les octets bruts de l'image doivent transmettre tels quels"
    );
}

#[tokio::test]
async fn first_page_image_absent_file_is_none() {
    // Best-effort : fichier absent → None (jamais de panic — le processor
    // gardera « texte insuffisant » comme filet final).
    let path = fixtures_dir().join("inexistant.pdf");
    assert_eq!(
        first_page_image(&path, "application/pdf", &settings()).await,
        None,
        "un fichier absent doit donner None, pas une erreur"
    );
}

#[tokio::test]
async fn first_page_image_rasterizes_pdf() {
    // PDF : rasterisation pdftoppm de la 1ʳᵉ page UNIQUEMENT (-f 1 -l 1),
    // résultat PNG (header magic vérifié).
    if skip_sans_pdftoppm("first_page_image_rasterizes_pdf") {
        return;
    }
    let path = fixtures_dir().join("sample_native.pdf");
    let got = first_page_image(&path, "application/pdf", &settings()).await;
    let (mime, bytes) = got.expect("rasterisation attendue pour un PDF valide");
    assert_eq!(mime, "image/png", "le raster doit être servi en image/png");
    assert!(bytes.starts_with(b"\x89PNG"), "le raster doit être un PNG valide");
}

#[tokio::test]
async fn first_page_image_refuses_formats_non_decodables_par_ollama() {
    // Review I-1 : le décodeur image d'Ollama (stb_image) ne supporte pas
    // TIFF (webp incertain) — leurs octets bruts feraient échouer l'appel
    // chat (5xx) sur des analyses qui réussissaient en texte seul en
    // v0.1. Whitelist : png/jpeg/gif/bmp seulement ; tiff/webp → None
    // (retour au chemin texte seul v0.1, filet si le texte est court).
    let dir = tempfile::tempdir().expect("tmpdir");

    // TIFF big-endian valide par magic bytes (le contenu n'importe pas :
    // la fn refuse le mime AVANT toute lecture).
    let tiff = dir.path().join("page.tiff");
    std::fs::write(&tiff, [0x49, 0x49, 0x2A, 0x00, 1, 2, 3]).expect("écriture tiff");
    assert_eq!(
        first_page_image(&tiff, "image/tiff", &settings()).await,
        None,
        "image/tiff : octets bruts refusés (non décodable par Ollama)"
    );

    let webp = dir.path().join("page.webp");
    std::fs::write(&webp, b"RIFF\x00\x00\x00\x00WEBPVP8 ").expect("écriture webp");
    assert_eq!(
        first_page_image(&webp, "image/webp", &settings()).await,
        None,
        "image/webp : octets bruts refusés (support incertain)"
    );

    // PNG/JPEG restent passés tels quels (comportement Task 3).
    let png = dir.path().join("page.png");
    std::fs::write(&png, [0x89, 0x50, 0x4E, 0x47]).expect("écriture png");
    assert!(
        first_page_image(&png, "image/png", &settings()).await.is_some(),
        "image/png : toujours passé"
    );
    let jpg = dir.path().join("page.jpg");
    std::fs::write(&jpg, [0xFF, 0xD8, 0xFF, 0xE0]).expect("écriture jpg");
    assert!(
        first_page_image(&jpg, "image/jpeg", &settings()).await.is_some(),
        "image/jpeg : toujours passé"
    );
}
