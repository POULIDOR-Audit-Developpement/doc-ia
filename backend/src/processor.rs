// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Processeur `text-v1` (Task 7, plan 2026-11-23-doc-ia-v0.1, spec §6.2) —
//! pipeline complet d'analyse texte/CPU :
//!
//! 1. copie du fichier source dans un [`tempfile::TempDir`] DÉDIÉ (purgé
//!    automatiquement, y compris en erreur — le fichier source n'est JAMAIS
//!    persisté par le processeur, spec §6.2 étape 5) ; l'original n'est
//!    PAS supprimé ici (ruling D-③ du fix round 1 : la source SURVIT aux
//!    attempts intermédiaires — chaque retry re-copie le même fichier ;
//!    le retrait de l'entrée `temp_paths` à l'état terminal est le fait du
//!    worker, la purge du fichier lui-même relève du cycle de vie de la
//!    route POST Task 8) ;
//! 2. détection du mime PAR MAGIC BYTES (aucune extension cliente de
//!    confiance — le fichier est un upload) puis
//!    [`crate::extraction::run_extraction`] ; `Skipped` remonte tel quel
//!    (format non analysable → état final `skipped`) ;
//! 3. garde de lisibilité : texte < `DOCIA_MIN_TEXT_CHARS` → propositions
//!    VIDES + warning `texte_insuffisant`, SANS appel LLM (jamais
//!    d'invention sur un document illisible) ;
//! 4. structuration : [`crate::prompt::build_prompt`] →
//!    [`crate::ollama::OllamaClient::chat_json`] (JSON forcé) →
//!    [`crate::ollama::parse_llm_json`] (garde anti-hallucination) →
//!    `Ok(ProcessorOutput)` (le worker fusionne texte + propositions dans
//!    le JSONB `analyses.result`, ruling 5).
//!
//! Les incidents (tempdir, copie, sniff, extraction, LLM) remontent en
//! [`ProcessorError::Other`] — retryables — jamais de panic.

use std::path::Path;

use async_trait::async_trait;
use base64::Engine as _;

use crate::config::Config;
use crate::extraction::{first_page_image, run_extraction, ExtractionOutcome};
use crate::ollama::{parse_llm_json, LlmOptions, OllamaClient, OllamaError};
use crate::prompt::build_prompt;
use crate::settings::RuntimeSettings;
use crate::types::{AnalysisResult, Profile};
use crate::worker::{Processor, ProcessorError, ProcessorOutput};
use tokio_util::sync::CancellationToken;

/// Processeur texte v0.1 (extraction poppler/tesseract + LLM Ollama JSON).
/// Ne porte PLUS de config figée (Task 4, plan 2026-12-01-console-admin) :
/// seul l'URL Ollama (choix de déploiement compose, env-only) est retenu à
/// la construction — modèle, température, timeout, seuils et prompt sont
/// lus du SNAPSHOT runtime passé à chaque `process` (hot-reload, spec
/// §5.3). Le client HTTP reste construit par appel (déjà le cas v0.4.1,
/// `chat_json_v`) : l'esprit du ruling 4 (aucun client lourd muté en vol)
/// est préservé.
#[derive(Debug, Clone)]
pub struct TextV1 {
    /// Client construit UNE SEULE FOIS à la construction (ruling 4) — il
    /// porte l'URL Ollama (env-only) ; modèle/timeout/température lui sont
    /// passés PAR APPEL via [`LlmOptions`] (snapshot runtime).
    ollama: OllamaClient,
}

impl TextV1 {
    /// Construit le processeur + son client Ollama depuis la config
    /// (`DOCIA_OLLAMA_URL` — env-only, spec §5.2 ; tout le reste est lu
    /// du snapshot runtime à chaque `process`).
    pub fn new(cfg: Config) -> TextV1 {
        TextV1 {
            ollama: OllamaClient::from_cfg(&cfg),
        }
    }
}

#[async_trait]
impl Processor for TextV1 {
    async fn process(
        &self,
        _analysis_id: &str,
        profile: &Profile,
        temp_path: &Path,
        settings: &RuntimeSettings,
        cancel: Option<&CancellationToken>,
    ) -> Result<ProcessorOutput, ProcessorError> {
        // Plomberie T3 : les checkpoints d'annulation vivent en Task 5 —
        // conservé ici pour l'épinglage de signature, aucune logique encore.
        let _ = cancel;
        // 1. Copie dans un TempDir dédié (purge automatique en fin de
        //    scope, y compris en erreur — spec §6.2 : le fichier source
        //    n'est jamais persisté).
        let tmp = tempfile::tempdir()
            .map_err(|err| ProcessorError::Other(format!("tempdir impossible : {err}")))?;
        let travail = tmp.path().join("source");
        tokio::fs::copy(temp_path, &travail)
            .await
            .map_err(|err| {
                ProcessorError::Other(format!("copie du fichier source impossible : {err}"))
            })?;
        // Ruling D-③ : l'original n'est PAS touché — la source survit aux
        // attempts intermédiaires (le retry re-copiera le même fichier).

        // 2. Mime par magic bytes (upload sans extension de confiance) puis
        //    extraction ; Skipped remonte tel quel (état final normal).
        let magique = lire_magic_bytes(&travail).await?;
        let mime = sniff_mime(&magique);
        let texte = match run_extraction(&travail, mime, settings).await {
            Err(err) => {
                return Err(ProcessorError::Other(format!("extraction impossible : {err}")));
            }
            Ok(ExtractionOutcome::Skipped(raison)) => {
                return Err(ProcessorError::Skipped(raison));
            }
            Ok(ExtractionOutcome::Text(texte)) => texte,
        };

        // 3. Vision systématique (v0.4, design 2026-11-30-docia-branchement-
        //    ged §4.2) : 1ʳᵉ page rasterisée pour TOUT format analysable
        //    (PDF natif compris — le layout est décisif facture vs bulletin
        //    même avec du texte, miroir ged-am v2.1). Best-effort : None si
        //    la rasterisation échoue (le filet ci-dessous s'applique).
        let image = first_page_image(&travail, mime, settings).await;

        // 4. Garde de lisibilité = FILET FINAL : sous le seuil ET aucune
        //    image disponible → propositions vides + warning, AUCUN appel
        //    LLM (jamais d'invention sur un document illisible). Une image
        //    présente donne le signal même sans texte (scans).
        let texte_ok = texte.trim().chars().count() >= settings.docia_min_text_chars;
        if !doit_appeler_llm(texte_ok, image.is_some()) {
            return Ok(ProcessorOutput {
                result: AnalysisResult {
                    warnings: vec!["texte_insuffisant".to_string()],
                    ..AnalysisResult::default()
                },
                text: texte,
            });
        }

        // 5. Structuration LLM (JSON forcé + garde anti-hallucination).
        //    Image jointe en base64 sur le message user (chat_json_v) ;
        //    refus 4xx du modèle sur l'appel multimodal → retry UNE FOIS
        //    texte seul (miroir ged-am `vision_chat`) ; 5xx/timeout → pas
        //    de retry (Other, retryable côté worker).
        let (systeme, utilisateur) = build_prompt(profile, &texte, settings);
        let images_b64: Vec<String> = image
            .as_ref()
            .map(|(_, bytes)| base64::engine::general_purpose::STANDARD.encode(bytes))
            .into_iter()
            .collect();
        let options = LlmOptions {
            model: settings.docia_model.clone(),
            timeout_secs: settings.docia_llm_timeout_secs,
            temperature: settings.docia_temperature,
        };
        let valeur = match self
            .ollama
            .chat_json_v(&systeme, &utilisateur, &images_b64, &options)
            .await
        {
            Ok(valeur) => valeur,
            Err(OllamaError::Statut(code, _))
                if (400..500).contains(&code) && image.is_some() =>
            {
                tracing::warn!(
                    "vision refusée par le modèle (HTTP {code}) — retry texte seul"
                );
                self.ollama
                    .chat_json(&systeme, &utilisateur)
                    .await
                    .map_err(|err| {
                        ProcessorError::Other(format!("appel LLM impossible : {err}"))
                    })?
            }
            Err(err) => {
                return Err(ProcessorError::Other(format!(
                    "appel LLM impossible : {err}"
                )));
            }
        };
        let result = parse_llm_json(valeur, profile);
        Ok(ProcessorOutput {
            result,
            text: texte,
        })
    }
}

/// Filet de lisibilité v0.4 (design §4.2) : le LLM est appelé dès qu'un
/// signal existe — texte suffisant OU image 1ʳᵉ page (vision systématique).
/// Sous le seuil ET sans image (rasterisation KO) → propositions vides +
/// warning, aucun appel (jamais d'invention sur un document illisible).
fn doit_appeler_llm(texte_ok: bool, image_presente: bool) -> bool {
    texte_ok || image_presente
}

/// Lit les 16 premiers octets du fichier (signature mime). Fichier
/// illisible → `Other` (retryable).
async fn lire_magic_bytes(path: &Path) -> Result<[u8; 16], ProcessorError> {
    use tokio::io::AsyncReadExt as _;
    let mut fichier = tokio::fs::File::open(path)
        .await
        .map_err(|err| ProcessorError::Other(format!("lecture du fichier impossible : {err}")))?;
    let mut magique = [0u8; 16];
    // Un fichier plus court que 16 octets laisse un padding de zéros —
    // jamais un faux positif de [`sniff_mime`] (les signatures réelles
    // n'ont aucun octet nul en tête).
    fichier
        .read(&mut magique)
        .await
        .map_err(|err| ProcessorError::Other(format!("lecture du fichier impossible : {err}")))?;
    Ok(magique)
}

/// Mime d'après les magic bytes des formats v0.1 (PDF natif, images OCR) —
/// tout le reste (Office, archives, vidéos…) est routé en
/// `application/octet-stream`, que l'extraction répond
/// `Skipped("format_non_supporte")`.
fn sniff_mime(magique: &[u8; 16]) -> &'static str {
    if magique.starts_with(b"%PDF-") {
        "application/pdf"
    } else if magique.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if magique.starts_with(b"\xff\xd8\xff") {
        "image/jpeg"
    } else if magique.starts_with(b"II*\x00") || magique.starts_with(b"MM\x00*") {
        "image/tiff"
    } else if magique.starts_with(b"RIFF") && magique[8..12] == *b"WEBP" {
        "image/webp"
    } else {
        "application/octet-stream"
    }
}

// ---------------------------------------------------------------------------
// Tests unitaires internes — sniff_mime (pure, sans IO)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filet_lisibilite_ni_texte_ni_image() {
        // Filet v0.4 (design §4.2) : propositions vides + warning
        // UNIQUEMENT quand le texte est insuffisant ET qu'aucune image
        // n'est disponible (rasterisation KO). Dès qu'un signal existe,
        // le LLM est appelé.
        assert!(
            !doit_appeler_llm(false, None::<&(String, Vec<u8>)>.is_some()),
            "ni texte ni image → filet (aucun appel)"
        );
        assert!(
            doit_appeler_llm(false, true),
            "texte insuffisant + image → vision (l'image est le signal)"
        );
        assert!(
            doit_appeler_llm(true, false),
            "texte suffisant sans image → texte seul"
        );
        assert!(doit_appeler_llm(true, true), "les deux → trivial");
    }

    #[test]
    fn sniff_mime_reconnait_les_formats_v01() {
        let mut pdf = [0u8; 16];
        pdf[..5].copy_from_slice(b"%PDF-");
        assert_eq!(sniff_mime(&pdf), "application/pdf");

        let mut png = [0u8; 16];
        png[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        assert_eq!(sniff_mime(&png), "image/png");

        let mut jpg = [0u8; 16];
        jpg[..3].copy_from_slice(b"\xff\xd8\xff");
        assert_eq!(sniff_mime(&jpg), "image/jpeg");

        let mut tiff_le = [0u8; 16];
        tiff_le[..4].copy_from_slice(b"II*\x00");
        assert_eq!(sniff_mime(&tiff_le), "image/tiff");
        let mut tiff_be = [0u8; 16];
        tiff_be[..4].copy_from_slice(b"MM\x00*");
        assert_eq!(sniff_mime(&tiff_be), "image/tiff");

        let mut webp = [0u8; 16];
        webp[..4].copy_from_slice(b"RIFF");
        webp[8..12].copy_from_slice(b"WEBP");
        assert_eq!(sniff_mime(&webp), "image/webp");

        // Office (docx = ZIP), texte, vide → octet-stream (→ skipped).
        let mut zip = [0u8; 16];
        zip[..4].copy_from_slice(b"PK\x03\x04");
        assert_eq!(sniff_mime(&zip), "application/octet-stream");
        assert_eq!(sniff_mime(&[0u8; 16]), "application/octet-stream");
    }
}
