// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Config extras DOCIA (Task 2, plan 2026-11-23-doc-ia-v0.1) — pattern
//! séquentiel de `tests/test_config.rs` ged-am : la env process est globale
//! au binaire de test, la séquence set/parse/remove reste dans UN `#[test]`
//! (pas de courses entre threads de test). Les vars DOCIA_* sont disjointes
//! de tout autre test → aucune interference inter-binaires.
//!
//! Défauts exacts (brief Task 2) : max_file 50 Mo, min_text 200, texte 2 Mo,
//! timeout page 30 s, timeout LLM 180 s, rétention 90 j, concurrency 1,
//! processor text-v1, modèle docia-llm (baked, ruling F-③), ollama réseau compose.

use doc_ia::config::Config;

#[test]
fn docia_config_from_env_and_defaults() {
    // 1. Env posée → valeurs lures lues telles quelles (get_or_parse/get_or).
    std::env::set_var("DOCIA_MAX_FILE_BYTES", "1024");
    std::env::set_var("DOCIA_MIN_TEXT_CHARS", "5");
    std::env::set_var("DOCIA_TEXT_MAX_BYTES", "100");
    std::env::set_var("DOCIA_TEXT_PAGE_TIMEOUT_SECS", "3");
    std::env::set_var("DOCIA_LLM_TIMEOUT_SECS", "9");
    std::env::set_var("DOCIA_RESULT_RETENTION_DAYS", "7");
    std::env::set_var("DOCIA_MAX_CONCURRENT_ANALYSES", "4");
    std::env::set_var("DOCIA_PROCESSOR", "vision-v1");
    std::env::set_var("DOCIA_MODEL", "qwen3:1.7b");
    std::env::set_var("DOCIA_OLLAMA_URL", "http://localhost:9999");
    let cfg = Config::from_env();
    assert_eq!(cfg.docia_max_file_bytes, 1024, "taille max lue de l'env");
    assert_eq!(cfg.docia_min_text_chars, 5, "seuil illisibilité lu de l'env");
    assert_eq!(cfg.docia_text_max_bytes, 100, "troncature texte lue de l'env");
    assert_eq!(
        cfg.docia_text_page_timeout_secs, 3,
        "timeout page lu de l'env"
    );
    assert_eq!(cfg.docia_llm_timeout_secs, 9, "timeout LLM lu de l'env");
    assert_eq!(
        cfg.docia_result_retention_days, 7,
        "rétention lue de l'env"
    );
    assert_eq!(
        cfg.docia_max_concurrent_analyses, 4,
        "concurrency lue de l'env"
    );
    assert_eq!(cfg.docia_processor, "vision-v1", "processor lu de l'env");
    assert_eq!(cfg.docia_model, "qwen3:1.7b", "modèle lu de l'env");
    assert_eq!(cfg.docia_ollama_url, "http://localhost:9999", "URL lue");

    // 2. Env retirée → défauts exacts du brief Task 2.
    std::env::remove_var("DOCIA_MAX_FILE_BYTES");
    std::env::remove_var("DOCIA_MIN_TEXT_CHARS");
    std::env::remove_var("DOCIA_TEXT_MAX_BYTES");
    std::env::remove_var("DOCIA_TEXT_PAGE_TIMEOUT_SECS");
    std::env::remove_var("DOCIA_LLM_TIMEOUT_SECS");
    std::env::remove_var("DOCIA_RESULT_RETENTION_DAYS");
    std::env::remove_var("DOCIA_MAX_CONCURRENT_ANALYSES");
    std::env::remove_var("DOCIA_PROCESSOR");
    std::env::remove_var("DOCIA_MODEL");
    std::env::remove_var("DOCIA_OLLAMA_URL");
    let cfg = Config::from_env();
    assert_eq!(
        cfg.docia_max_file_bytes, 52_428_800,
        "défaut 50 Mo (spec §5)"
    );
    assert_eq!(cfg.docia_min_text_chars, 200, "défaut seuil 200 caractères");
    assert_eq!(
        cfg.docia_text_max_bytes, 2_097_152,
        "défaut texte 2 Mo (spec §6.2)"
    );
    assert_eq!(
        cfg.docia_text_page_timeout_secs, 30,
        "défaut timeout 30 s/page (spec §6.2)"
    );
    assert_eq!(
        cfg.docia_llm_timeout_secs, 180,
        "défaut timeout LLM 180 s (Ollama à froid)"
    );
    assert_eq!(
        cfg.docia_result_retention_days, 90,
        "défaut rétention 90 j (spec §9)"
    );
    assert_eq!(
        cfg.docia_max_concurrent_analyses, 1,
        "défaut 1 analyse simultanée (spec §13)"
    );
    assert_eq!(
        cfg.docia_processor, "text-v1",
        "défaut processeur texte (spec §6.2)"
    );
    assert_eq!(
        cfg.docia_model, "docia-llm",
        "défaut modèle baké docia-llm (ruling F-③ : Qwen3-1.7B)"
    );
    assert_eq!(
        cfg.docia_ollama_url, "http://ollama:11434",
        "défaut Ollama réseau interne compose (spec §4.1)"
    );
}
