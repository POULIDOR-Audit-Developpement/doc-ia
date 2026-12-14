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
use crate::ollama::{
    modele_present, parse_llm_json, LlmOptions, OllamaClient, OllamaError,
};
use crate::prompt::build_prompt;
use crate::settings::RuntimeSettings;
use crate::types::{AnalysisResult, Profile};
use crate::worker::{
    Processor, ProcessorError, ProcessorOutput, FATAL_OLLAMA_4XX, FATAL_OLLAMA_5XX,
    FATAL_OLLAMA_INJOIGNABLE, FATAL_TIMEOUT_SANS_MODELE,
};
use tokio_util::sync::CancellationToken;

/// Issue d'UN appel LLM annulable : le flux de classification (Task 5,
/// plan 2026-12-14) distingue l'annulation (→ `Cancelled`) de l'erreur
/// Ollama brute (→ classification `Fatal`/`Other`).
enum FluxLlm {
    Annule,
    Erreur(OllamaError),
}

/// Classification d'une erreur Ollama (Task 5, design §A) :
/// - `Reseau` / 5xx / 4xx hors vision / `Delai` = échecs SYSTÉMATIQUES
///   → `Fatal` (préfixes stables, raison_breaker côté worker ouvre le
///   breaker) : retenter à l'identique ne sert à rien ;
/// - `Reponse` (2xx illisible) = incident potentiellement transitoire
///   → reste `Other` (retryable, comportement historique).
fn fatal_depuis_ollama(err: OllamaError) -> ProcessorError {
    match err {
        OllamaError::Reseau(detail) => ProcessorError::Fatal(format!(
            "{FATAL_OLLAMA_INJOIGNABLE} : {detail}"
        )),
        OllamaError::Statut(code, corps) if code >= 500 => ProcessorError::Fatal(
            format!("{FATAL_OLLAMA_5XX} : HTTP {code} — {}", corps.trim()),
        ),
        OllamaError::Statut(code, corps) => ProcessorError::Fatal(format!(
            "{FATAL_OLLAMA_4XX} : HTTP {code} — {}",
            corps.trim()
        )),
        OllamaError::Delai => ProcessorError::Fatal(format!(
            "{FATAL_TIMEOUT_SANS_MODELE} : timeout LLM"
        )),
        OllamaError::Reponse(detail) => ProcessorError::Other(format!(
            "appel LLM impossible : réponse illisible ({detail})"
        )),
    }
}

/// Checkpoint coopératif (Task 3/5) : token déjà signalé → `Cancelled`
/// immédiat, sans consommer la suite du pipeline.
fn verifier_annulation(cancel: Option<&CancellationToken>) -> Result<(), ProcessorError> {
    match cancel {
        Some(token) if token.is_cancelled() => Err(ProcessorError::Cancelled),
        _ => Ok(()),
    }
}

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
        // Checkpoint 1 (Task 5) : annulé pendant la file → sortie gratuite,
        // AUCUNE extraction ni appel LLM consommé.
        verifier_annulation(cancel)?;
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
        // Checkpoint 2 (Task 5) : l'extraction (OCR page par page, jusqu'à
        // 30 s/page) vient de finir — ne pas rasteriser/appeler pour rien.
        verifier_annulation(cancel)?;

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
        //    texte seul (miroir ged-am `vision_chat`). Plan 2026-12-14 :
        //    annulation en vol (`select!` dans appel_annulable — l'abandon
        //    du future coupe la requête reqwest), classification des échecs
        //    systématiques (`fatal_depuis_ollama`) et retry conditionnel
        //    anti cold-start sur timeout (sonde `/api/ps`). Fix 0.8.1 : le
        //    texte PROMPTÉ est capé (tronquer_pour_prompt — sinon le modèle
        //    rogne son JSON sur les gros documents) ; le texte persisté
        //    reste complet, et num_ctx est calé au-dessus du cap.
        let (systeme, utilisateur) = build_prompt(
            profile,
            &tronquer_pour_prompt(&texte, settings.docia_prompt_max_chars),
            settings,
        );
        let images_b64: Vec<String> = image
            .as_ref()
            .map(|(_, bytes)| base64::engine::general_purpose::STANDARD.encode(bytes))
            .into_iter()
            .collect();
        let options = LlmOptions {
            model: settings.docia_model.clone(),
            timeout_secs: settings.docia_llm_timeout_secs,
            temperature: settings.docia_temperature,
            num_ctx: settings.docia_llm_num_ctx,
        };
        // Checkpoint 3 : annulé entre extraction et LLM → sortie gratuite.
        verifier_annulation(cancel)?;
        let valeur = match appel_annulable(
            &self.ollama,
            &systeme,
            &utilisateur,
            &images_b64,
            &options,
            cancel,
        )
        .await
        {
            Ok(valeur) => valeur,
            Err(FluxLlm::Annule) => return Err(ProcessorError::Cancelled),
            Err(FluxLlm::Erreur(OllamaError::Statut(code, _)))
                if (400..500).contains(&code) && image.is_some() =>
            {
                tracing::warn!(
                    "vision refusée par le modèle (HTTP {code}) — retry texte seul"
                );
                verifier_annulation(cancel)?;
                self.ollama
                    .chat_json(&systeme, &utilisateur)
                    .await
                    .map_err(fatal_depuis_ollama)?
            }
            Err(FluxLlm::Erreur(OllamaError::Delai)) => {
                // Timeout : cold start OU service muet ? La sonde courte
                // tranche — un retry n'est accordé que s'il peut réussir.
                match self.ollama.list_loaded().await {
                    Ok(loaded) if modele_present(&loaded, &options.model) => {
                        tracing::warn!(
                            "timeout LLM mais modèle désormais chargé — retry accordé (1 fois)"
                        );
                        verifier_annulation(cancel)?;
                        match appel_annulable(
                            &self.ollama,
                            &systeme,
                            &utilisateur,
                            &images_b64,
                            &options,
                            cancel,
                        )
                        .await
                        {
                            Ok(valeur) => valeur,
                            Err(FluxLlm::Annule) => return Err(ProcessorError::Cancelled),
                            Err(FluxLlm::Erreur(second)) => {
                                return Err(fatal_depuis_ollama(second));
                            }
                        }
                    }
                    Ok(_) => {
                        return Err(ProcessorError::Fatal(format!(
                            "{FATAL_TIMEOUT_SANS_MODELE} : timeout LLM et modèle non \
                             chargé — échec systématique probable"
                        )));
                    }
                    Err(sonde) => {
                        return Err(ProcessorError::Fatal(format!(
                            "{FATAL_OLLAMA_INJOIGNABLE} : timeout LLM puis sonde KO \
                             ({sonde})"
                        )));
                    }
                }
            }
            Err(FluxLlm::Erreur(err)) => return Err(fatal_depuis_ollama(err)),
        };
        let result = parse_llm_json(valeur, profile);
        Ok(ProcessorOutput {
            result,
            text: texte,
        })
    }
}

/// UN appel `chat_json_v` interrompable (Task 5, plan 2026-12-14) : le
/// token gagne la course (`select!`, `biased` — l'annulation est prioritaire)
/// → [`FluxLlm::Annule`] ; l'abandon du future coupe la requête reqwest
/// (client reconstruit par appel — ruling 4).
async fn appel_annulable(
    client: &OllamaClient,
    systeme: &str,
    utilisateur: &str,
    images: &[String],
    options: &LlmOptions,
    cancel: Option<&CancellationToken>,
) -> Result<serde_json::Value, FluxLlm> {
    let appel = client.chat_json_v(systeme, utilisateur, images, options);
    match cancel {
        Some(token) => tokio::select! {
            biased;
            _ = token.cancelled() => Err(FluxLlm::Annule),
            res = appel => res.map_err(FluxLlm::Erreur),
        },
        None => appel.await.map_err(FluxLlm::Erreur),
    }
}

/// Filet de lisibilité v0.4 (design §4.2) : le LLM est appelé dès qu'un
/// signal existe — texte suffisant OU image 1ʳᵉ page (vision systématique).
/// Sous le seuil ET sans image (rasterisation KO) → propositions vides +
/// warning, aucun appel (jamais d'invention sur un document illisible).
fn doit_appeler_llm(texte_ok: bool, image_presente: bool) -> bool {
    texte_ok || image_presente
}

/// Cap du texte PROMPTÉ (fix 0.8.1 — troncature JSON sur gros documents) :
/// au-delà de `max` caractères, le texte est coupé aux frontières de char
/// avec un marqueur portant le compte omis (le modèle ne doit pas croire
/// qu'il a tout vu). Le texte PERSISTÉ (audit) n'est jamais capé — c'est
/// le travail de l'appelant. `pub` : testé unitairement.
pub fn tronquer_pour_prompt(texte: &str, max: usize) -> String {
    let total = texte.chars().count();
    if total <= max {
        return texte.to_string();
    }
    let coupe: String = texte.chars().take(max).collect();
    format!(
        "{coupe}\n\n[… document tronqué — {} caractères omis …]",
        total - max
    )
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
