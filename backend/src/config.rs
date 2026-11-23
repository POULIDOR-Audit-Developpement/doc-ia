// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Configuration métier DOCIA — extras de l'app (Task 2, plan
//! 2026-11-23-doc-ia-v0.1), pattern `get_or_parse` de ged-am (miroir des
//! extras GED_* du squelette). La config socle (Hub, PostgreSQL…) reste
//! dans `hub_client::config::Config` — ce module ne porte QUE les extras.
//!
//! Lecture : `.env` (best-effort via dotenvy, absent = ok) puis variables
//! d'environnement du process, mêmes règles que le socle (valeur non
//! parsable → défaut, dérogation assumée à la ValidationError pydantic).
//!
//! Pour les tests : [`Config::from_map`] injecte les valeurs sans toucher à
//! l'environnement du process (pattern `hub_client::config::Config::from_map`).

use std::collections::BTreeMap;

/// Configuration DOCIA de l'app (extras uniquement).
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// Taille maximale d'un fichier à analyser, octets — 413 au-delà
    /// (défaut 52 428 800 = 50 Mo, spec §5).
    pub docia_max_file_bytes: u64,
    /// Garde de lisibilité : texte extrait plus court que ce seuil →
    /// `done` + warning `texte_insuffisant`, propositions vides — jamais
    /// d'invention sur un document illisible (défaut 200, spec §6.2).
    pub docia_min_text_chars: usize,
    /// Taille maximale du texte extrait envoyé au LLM / stocké, octets
    /// (défaut 2 097 152 = 2 Mo, spec §6.2).
    pub docia_text_max_bytes: usize,
    /// Timeout d'extraction par page (pdftotext/tesseract), secondes
    /// (défaut 30, spec §4.2).
    pub docia_text_page_timeout_secs: u64,
    /// Timeout des appels Ollama, secondes — généreux : le premier appel
    /// charge le modèle à froid sur CPU jusqu'à ~60-120 s (défaut 180,
    /// spec §4.2).
    pub docia_llm_timeout_secs: u64,
    /// Jours de conservation des résultats en base, purge sweep quotidienne
    /// (défaut 90, spec §9).
    pub docia_result_retention_days: u64,
    /// Analyses simultanées du worker (défaut 1 en v1 CPU, spec §13).
    pub docia_max_concurrent_analyses: usize,
    /// Processeur actif, clé du registre [`crate::types`] (défaut
    /// `"text-v1"`, spec §6.1).
    pub docia_processor: String,
    /// Modèle Ollama actif, swappable sans changement de code (défaut
    /// `"docia-llm"`, alias du GGUF baké dans l'image — ruling F-③ :
    /// Qwen3-1.7B Q4_K_M Apache 2.0).
    pub docia_model: String,
    /// URL du service Ollama (réseau interne compose ; défaut
    /// `http://ollama:11434`, spec §4.1).
    pub docia_ollama_url: String,
}

impl Config {
    /// Lecture `.env` (best-effort, absent = ok) puis variables
    /// d'environnement avec défauts DOCIA. Parité : `Config::from_env`
    /// ged-am (l'env réel a priorité sur le `.env`, dotenvy n'écrase pas).
    pub fn from_env() -> Config {
        let _ = dotenvy::from_filename(".env");
        Config::from_lookup(|key| std::env::var(key).ok())
    }

    /// Variante injectable (tests) : mêmes règles de lecture, source = map.
    pub fn from_map(map: &BTreeMap<String, String>) -> Config {
        Config::from_lookup(|key| map.get(key).cloned())
    }

    fn from_lookup<F>(lookup: F) -> Config
    where
        F: Fn(&str) -> Option<String>,
    {
        Config {
            docia_max_file_bytes: get_or_parse(&lookup, "DOCIA_MAX_FILE_BYTES", 52_428_800),
            docia_min_text_chars: get_or_parse(&lookup, "DOCIA_MIN_TEXT_CHARS", 200),
            docia_text_max_bytes: get_or_parse(&lookup, "DOCIA_TEXT_MAX_BYTES", 2_097_152),
            docia_text_page_timeout_secs: get_or_parse(
                &lookup,
                "DOCIA_TEXT_PAGE_TIMEOUT_SECS",
                30,
            ),
            docia_llm_timeout_secs: get_or_parse(&lookup, "DOCIA_LLM_TIMEOUT_SECS", 180),
            docia_result_retention_days: get_or_parse(&lookup, "DOCIA_RESULT_RETENTION_DAYS", 90),
            docia_max_concurrent_analyses: get_or_parse(
                &lookup,
                "DOCIA_MAX_CONCURRENT_ANALYSES",
                1,
            ),
            docia_processor: get_or(&lookup, "DOCIA_PROCESSOR", "text-v1"),
            docia_model: get_or(&lookup, "DOCIA_MODEL", "docia-llm"),
            docia_ollama_url: get_or(&lookup, "DOCIA_OLLAMA_URL", "http://ollama:11434"),
        }
    }
}

/// String : valeur présente (même vide), sinon défaut — pattern ged-am.
fn get_or<F: Fn(&str) -> Option<String>>(lookup: &F, key: &str, default: &str) -> String {
    lookup(key).unwrap_or_else(|| default.to_string())
}

/// Entier : valeur parsée, vide/non parsable → défaut (pattern ged-am,
/// dérogation assumée : pydantic lèverait une ValidationError).
fn get_or_parse<F, T>(lookup: &F, key: &str, default: T) -> T
where
    F: Fn(&str) -> Option<String>,
    T: std::str::FromStr,
{
    lookup(key)
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(default)
}
