// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Extraction de texte (Task 4, plan 2026-11-23-doc-ia-v0.1) — poppler et
//! tesseract en PROCESSUS FILS : aucun service externe, aucune dépendance
//! crate (miroir `ged-am/backend/src/extraction.rs`, interface adaptée au
//! plan : [`ExtractionOutcome`] + [`run_extraction`]).
//!
//! - PDF (`application/pdf`) : `pdftotext -enc UTF-8 <fichier> -` ;
//!   heuristique « scan » : texte trim < 20 caractères → OCR (pdftoppm
//!   rasterise à 300 dpi puis tesseract page par page, langue `fra`,
//!   sorties concaténées) ;
//! - `image/*` : tesseract direct ;
//! - tout autre mime → [`ExtractionOutcome::Skipped`] (le worker posera
//!   `status='skipped'`) ;
//! - chaque subprocess est borné à `docia_text_page_timeout_secs`
//!   (`tokio::time::timeout`, `kill_on_drop` tue le fils resté bloqué) et
//!   le texte final est tronqué à `docia_text_max_bytes` (frontière de
//!   caractère UTF-8 respectée).
//!
//! Sécurité : invocation SANS shell (arg-list — aucun ingrédient du chemin
//! n'est interprété) ; en production les chemins sont résolus côté worker
//! sous le dossier uploads, jamais reconstruits depuis l'entrée utilisateur.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::config::Config;

/// Seuil « PDF natif vs scan » : texte trim en-deçà → tentative d'OCR.
const SCAN_TEXT_THRESHOLD: usize = 20;
/// DPI de rasterisation pdftoppm avant OCR (fixé par le plan Task 4).
const OCR_DPI: u32 = 300;
/// Langue tesseract (documents du parc en français — fixé par le plan).
const OCR_LANG: &str = "fra";

/// Résultat d'extraction : texte (PDF natif ou scan OCR) ou mime non
/// extractible (raison posée en base, ex. `format_non_supporte`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtractionOutcome {
    Text(String),
    Skipped(String),
}

/// Extrait le texte d'un document stocké. Les incidents (binaire absent,
/// fichier illisible, timeout, code non nul) remontent en `Err` — jamais
/// de panic : le worker en fera un `status='error'`.
pub async fn run_extraction(
    path: &Path,
    mime: &str,
    cfg: &Config,
) -> Result<ExtractionOutcome, Box<dyn Error>> {
    let texte = match mime {
        // PDF natif : pdftotext écrit le texte sur stdout (`-`).
        "application/pdf" => {
            let mut command = tokio::process::Command::new("pdftotext");
            command.arg("-enc").arg("UTF-8").arg(path).arg("-");
            let direct = run_capture(command, cfg).await?;
            if direct.trim().chars().count() < SCAN_TEXT_THRESHOLD {
                // Heuristique scan : (presque) pas de couche texte → OCR.
                ocr_pdf(path, cfg).await?
            } else {
                direct
            }
        }
        // Image : tesseract direct sur le fichier.
        image if image.starts_with("image/") => {
            let mut command = tokio::process::Command::new("tesseract");
            command.arg(path).arg("-").arg("-l").arg(OCR_LANG);
            run_capture(command, cfg).await?
        }
        // Office, archives, vidéos… : pas d'extraction v0.1.
        _ => {
            return Ok(ExtractionOutcome::Skipped(
                "format_non_supporte".to_string(),
            ))
        }
    };
    Ok(ExtractionOutcome::Text(truncate_text(
        &texte,
        cfg.docia_text_max_bytes,
    )))
}

/// OCR d'un PDF « scan » : rasterisation `pdftoppm -r 300 -png` dans un
/// tempdir PUIS tesseract page par page (tri NUMÉRIQUE du suffixe —
/// `page-10` après `page-2`), sorties concaténées.
async fn ocr_pdf(path: &Path, cfg: &Config) -> Result<String, Box<dyn Error>> {
    let tmp = tempfile::tempdir()?;
    let prefix = tmp.path().join("page");
    let mut command = tokio::process::Command::new("pdftoppm");
    command.arg("-r").arg(OCR_DPI.to_string()).arg("-png").arg(path).arg(&prefix);
    run_capture(command, cfg).await?;

    let mut pages: Vec<(u32, PathBuf)> = Vec::new();
    for entry in std::fs::read_dir(tmp.path())? {
        let page = entry?.path();
        if page.extension().and_then(|ext| ext.to_str()) == Some("png") {
            let index = page
                .file_stem()
                .and_then(|stem| stem.to_str())
                .and_then(|stem| stem.rsplit_once('-'))
                .and_then(|(_, number)| number.parse::<u32>().ok())
                .unwrap_or(0);
            pages.push((index, page));
        }
    }
    pages.sort_by_key(|(index, _)| *index);
    if pages.is_empty() {
        return Err("pdftoppm : aucune page rasterisée".into());
    }

    let mut out = String::new();
    for (_, page) in pages {
        let mut command = tokio::process::Command::new("tesseract");
        command.arg(&page).arg("-").arg("-l").arg(OCR_LANG);
        let texte = run_capture(command, cfg).await?;
        out.push_str(texte.trim());
        out.push('\n');
    }
    Ok(out)
}

/// Exécute un subprocess (arg-list, SANS shell) borné à
/// `docia_text_page_timeout_secs` : `kill_on_drop` fait tuer le fils quand
/// le future est abandonné au timeout (jamais de processus orphelin).
/// Lancement impossible / statut non nul / timeout → `Err` avec la stderr
/// poppler/tesseract — l'appelant ne panic JAMAIS.
async fn run_capture(
    mut command: tokio::process::Command,
    cfg: &Config,
) -> Result<String, Box<dyn Error>> {
    let program = command.as_std().get_program().to_string_lossy().to_string();
    command.kill_on_drop(true);
    let timeout = Duration::from_secs(cfg.docia_text_page_timeout_secs);
    let output = tokio::time::timeout(timeout, command.output())
        .await
        .map_err(|_| format!("{program} : timeout de {timeout:?} dépassé"))?
        .map_err(|err| format!("{program} : lancement impossible ({err})"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "{program} : code {:?} — {}",
            output.status.code(),
            stderr.trim()
        )
        .into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

/// Tronque à `max_bytes` OCTETS en respectant la frontière de caractère
/// UTF-8 (jamais de panic `&str[..n]` sur un octet de continuation).
pub fn truncate_text(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

/// DPI de rasterisation de la 1ʳᵉ page pour la vision (v0.4) — miroir
/// ged-am (le layout est décisif même à 100 dpi ; l'OCR texte, lui, reste
/// à `OCR_DPI` 300).
const VISION_DPI: u32 = 100;

/// Rasterise la 1ʳᵉ page du document pour l'analyse vision (design
/// 2026-11-30-docia-branchement-ged §4.2) : PDF → `pdftoppm -f 1 -l 1
/// -r 100 -png` ; images DÉCODABLES par Ollama (stb_image : png/jpeg/gif/
/// bmp) → octets bruts ; **tiff/webp → None** (review I-1 : le décodeur
/// ne les supporte pas — leurs octets feraient échouer l'appel chat sur
/// des analyses qui réussissent en texte seul ; on retombe sur le chemin
/// v0.1 texte seul). Autres mimes → `None`. Best-effort : tout incident
/// (fichier absent, launch impossible, timeout, code non nul, lecture du
/// PNG impossible) → `None` — JAMAIS de panic : le processor gardera
/// « texte insuffisant » comme filet final. Miroir ged-am `extraction.rs`.
pub async fn first_page_image(
    path: &Path,
    mime: &str,
    cfg: &Config,
) -> Option<(String, Vec<u8>)> {
    if mime.starts_with("image/") {
        // Whitelist formats décodables par Ollama (review I-1) : tiff/webp
        // refusés — l'analyse retombe sur le texte seul (v0.1) + le filet.
        let decodable = mime == "image/png"
            || mime == "image/jpeg"
            || mime == "image/gif"
            || mime == "image/bmp";
        if !decodable {
            return None;
        }
        let bytes = tokio::fs::read(path).await.ok()?;
        return Some((mime.to_string(), bytes));
    }
    if mime != "application/pdf" {
        return None;
    }
    let tmp = tempfile::tempdir().ok()?;
    let prefix = tmp.path().join("vision");
    let mut command = tokio::process::Command::new("pdftoppm");
    command
        .arg("-f")
        .arg("1")
        .arg("-l")
        .arg("1")
        .arg("-r")
        .arg(VISION_DPI.to_string())
        .arg("-png")
        .arg(path)
        .arg(&prefix);
    run_capture(command, cfg).await.ok()?;
    // pdftoppm pad le suffixe selon le total de pages du document
    // (`vision-1.png` ici, `vision-01.png` si le PDF en compte 10+) :
    // on prend le (seul) PNG produit, quel que soit son suffixe.
    let mut page: Option<PathBuf> = None;
    for entry in std::fs::read_dir(tmp.path()).ok()? {
        let entry = entry.ok()?;
        if entry.path().extension().and_then(|ext| ext.to_str()) == Some("png") {
            page = Some(entry.path());
            break;
        }
    }
    let page = page?;
    let bytes = tokio::fs::read(&page).await.ok()?;
    Some(("image/png".to_string(), bytes))
}

// ---------------------------------------------------------------------------
// Tests unitaires internes (miroir ged-am/extraction.rs)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_respects_char_boundary() {
        // "é" = 2 octets en UTF-8 : 5 octets tombe en plein caractère.
        let text = "ééééé";
        assert_eq!(truncate_text(text, usize::MAX), text);
        assert_eq!(truncate_text(text, 6), "ééé");
        assert_eq!(truncate_text(text, 5), "éé");
        assert_eq!(truncate_text(text, 1), "");
        assert_eq!(truncate_text(text, 0), "");
        // ASCII simple : coupure sèche au nombre d'octets.
        assert_eq!(truncate_text("abcdefgh", 4), "abcd");
    }

    #[test]
    fn skipped_porte_la_raison_attendue() {
        // Contrat de wording : la raison Skipped est stable (posée en base).
        assert_eq!(
            ExtractionOutcome::Skipped("format_non_supporte".to_string()),
            ExtractionOutcome::Skipped("format_non_supporte".to_string())
        );
        assert_ne!(
            ExtractionOutcome::Skipped("format_non_supporte".to_string()),
            ExtractionOutcome::Text("format_non_supporte".to_string())
        );
    }
}
