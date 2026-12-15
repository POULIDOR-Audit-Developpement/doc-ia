# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""Configuration env du backend doc-ia — parité backend/src/config.rs (Rust 0.8.1).

Chaque défaut est copié tel quel du Rust (plan Annexe A6) : toute divergence
change le comportement observable du service. Les settings pilotables à chaud
vivent dans backend/settings.py (CATALOG), pas ici : ce module ne lit que les
variables d'environnement de boot (env-only, jamais pilotables).
"""
import os
from dataclasses import dataclass


@dataclass(frozen=True)
class Config:
    max_file_bytes: int
    min_text_chars: int
    text_max_bytes: int
    text_page_timeout_secs: int
    llm_timeout_secs: int
    result_retention_days: int
    max_concurrent_analyses: int
    processor: str
    model: str
    ollama_url: str
    worker_enabled: bool

    @classmethod
    def from_env(cls) -> "Config":
        return cls(
            max_file_bytes=int(os.getenv("DOCIA_MAX_FILE_BYTES", "52428800")),
            min_text_chars=int(os.getenv("DOCIA_MIN_TEXT_CHARS", "200")),
            text_max_bytes=int(os.getenv("DOCIA_TEXT_MAX_BYTES", "2097152")),
            text_page_timeout_secs=int(os.getenv("DOCIA_TEXT_PAGE_TIMEOUT_SECS", "30")),
            llm_timeout_secs=int(os.getenv("DOCIA_LLM_TIMEOUT_SECS", "180")),
            result_retention_days=int(os.getenv("DOCIA_RESULT_RETENTION_DAYS", "90")),
            max_concurrent_analyses=int(os.getenv("DOCIA_MAX_CONCURRENT_ANALYSES", "1")),
            processor=os.getenv("DOCIA_PROCESSOR", "text-v1"),
            model=os.getenv("DOCIA_MODEL", "docia-llm"),
            ollama_url=os.getenv("DOCIA_OLLAMA_URL", "http://ollama:11434"),
            # Parité worker.rs l.157 : interrupteur maître, "0" = worker désactivé.
            worker_enabled=os.getenv("DOCIA_WORKER_ENABLED", "1") != "0",
        )
