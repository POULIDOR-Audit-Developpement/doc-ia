# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""Tests du module config DOCIA — parité backend/src/config.rs (plan Annexe A6).

Chaque défaut doit être EXACTEMENT celui du Rust : toute divergence change le
comportement observable du service (limites d'upload, timeouts, rétention).
"""
import pytest

from config import Config

ALL_DOCIA_VARS = [
    "DOCIA_MAX_FILE_BYTES",
    "DOCIA_MIN_TEXT_CHARS",
    "DOCIA_TEXT_MAX_BYTES",
    "DOCIA_TEXT_PAGE_TIMEOUT_SECS",
    "DOCIA_LLM_TIMEOUT_SECS",
    "DOCIA_RESULT_RETENTION_DAYS",
    "DOCIA_MAX_CONCURRENT_ANALYSES",
    "DOCIA_PROCESSOR",
    "DOCIA_MODEL",
    "DOCIA_OLLAMA_URL",
    "DOCIA_WORKER_ENABLED",
]


@pytest.fixture(autouse=True)
def clean_docia_env(monkeypatch):
    """Env DOCIA_* vidé : les défauts testés sont ceux du CODE, pas du poste."""
    for var in ALL_DOCIA_VARS:
        monkeypatch.delenv(var, raising=False)


def test_config_defaults():
    cfg = Config.from_env()
    assert cfg.max_file_bytes == 52428800
    assert cfg.min_text_chars == 200
    assert cfg.text_max_bytes == 2097152
    assert cfg.text_page_timeout_secs == 30
    assert cfg.llm_timeout_secs == 180
    assert cfg.result_retention_days == 90
    assert cfg.max_concurrent_analyses == 1
    assert cfg.processor == "text-v1"
    assert cfg.model == "docia-llm"
    assert cfg.ollama_url == "http://ollama:11434"
    assert cfg.worker_enabled is True


def test_config_env_override(monkeypatch):
    monkeypatch.setenv("DOCIA_MAX_FILE_BYTES", "1000")
    monkeypatch.setenv("DOCIA_WORKER_ENABLED", "0")
    cfg = Config.from_env()
    assert cfg.max_file_bytes == 1000
    assert cfg.worker_enabled is False
