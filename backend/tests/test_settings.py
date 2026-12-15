# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""Tests settings/state — parité backend/src/settings.rs + state.rs (Rust).

Messages de validation, plages, défauts : valeurs EXACTES du Rust (annexe A2
du plan + lecture directe settings.rs l.436-480). Toute divergence change
les réponses de PUT /api/v1/admin/settings (consommées par la console).
"""
import asyncio
from pathlib import Path

import pytest

import settings as settings_mod
from config import Config
from state import AdjustableSemaphore, CancellationToken, TokenCancelled

FIXTURES = Path(__file__).parent / "fixtures"

# (type, min, max_ou_maxlen, défaut env-less, label) — annexe A2 du plan.
EXPECTED_CATALOG = {
    "docia_max_concurrent_analyses": ("int", 1, 8, "Analyses simultanées max"),
    "docia_worker_enabled": ("bool", None, None, "Worker activé"),
    "docia_analysis_budget_secs": ("int", 60, 1800, "Budget d'analyse (s)"),
    "docia_prompt_max_chars": ("int", 1000, 200000, "Texte max envoyé au LLM (caractères)"),
    "docia_llm_num_ctx": ("int", 512, 32768, "Fenêtre de contexte LLM (num_ctx)"),
    "docia_model": ("str", None, 128, "Modèle Ollama actif"),
    "docia_temperature": ("float", 0.0, 1.0, "Température LLM"),
    "docia_llm_timeout_secs": ("int", 10, 900, "Timeout LLM (s)"),
    "docia_prompt_system": ("str", None, 10000, "Prompt système (template)"),
    "docia_ocr_lang": ("str", None, 16, "Langue OCR"),
    "docia_ocr_dpi": ("int", 72, 600, "DPI OCR"),
    "docia_vision_dpi": ("int", 72, 300, "DPI vision (1re page)"),
    "docia_scan_threshold_chars": ("int", 0, 2000, "Seuil scan OCR (caractères)"),
    "docia_text_page_timeout_secs": ("int", 5, 120, "Timeout extraction par page (s)"),
    "docia_min_text_chars": ("int", 0, 10000, "Texte minimal utile (caractères)"),
    "docia_text_max_bytes": ("int", 100000, 10485760, "Texte max stocké (octets)"),
    "docia_max_file_bytes": ("int", 1048576, 524288000, "Taille max fichier (octets)"),
    "docia_result_retention_days": ("int", 1, 3650, "Rétention résultats (jours)"),
}


def test_catalog_complet():
    assert len(settings_mod.CATALOG) == 18
    for key, (kind, lo, hi, label) in EXPECTED_CATALOG.items():
        spec = settings_mod.CATALOG[key]
        assert spec["kind"] == kind, key
        assert spec["min"] == lo, key
        assert spec["max"] == hi, key
        assert spec["label"] == label, key


def test_defaults_env_less(monkeypatch):
    for var in (
        "DOCIA_MAX_FILE_BYTES", "DOCIA_MIN_TEXT_CHARS", "DOCIA_TEXT_MAX_BYTES",
        "DOCIA_TEXT_PAGE_TIMEOUT_SECS", "DOCIA_LLM_TIMEOUT_SECS",
        "DOCIA_RESULT_RETENTION_DAYS", "DOCIA_MAX_CONCURRENT_ANALYSES",
        "DOCIA_PROCESSOR", "DOCIA_MODEL", "DOCIA_OLLAMA_URL",
    ):
        monkeypatch.delenv(var, raising=False)
    cfg = Config.from_env()
    d = settings_mod.build_defaults(cfg)
    assert d["docia_max_concurrent_analyses"] == 1
    assert d["docia_worker_enabled"] is True
    assert d["docia_analysis_budget_secs"] == 450
    assert d["docia_prompt_max_chars"] == 24000
    assert d["docia_llm_num_ctx"] == 16384
    assert d["docia_model"] == "docia-llm"
    assert d["docia_temperature"] == 0.1
    assert d["docia_llm_timeout_secs"] == 180
    assert d["docia_ocr_lang"] == "fra"
    assert d["docia_ocr_dpi"] == 300
    assert d["docia_vision_dpi"] == 100
    assert d["docia_scan_threshold_chars"] == 20
    assert d["docia_text_page_timeout_secs"] == 30
    assert d["docia_min_text_chars"] == 200
    assert d["docia_text_max_bytes"] == 2097152
    assert d["docia_max_file_bytes"] == 52428800
    assert d["docia_result_retention_days"] == 90


def test_prompt_default_identique_au_rust():
    """Byte-identique au PROMPT_SYSTEM_DEFAULT du Rust (settings.rs l.36-56)."""
    attendu = (FIXTURES / "prompt_system_default.txt").read_text(encoding="utf-8")
    assert settings_mod.PROMPT_SYSTEM_DEFAULT == attendu


class TestValidateValue:
    def test_cle_inconnue(self):
        assert settings_mod.validate_value("docia_inconnue", 1) == "clé inconnue : docia_inconnue"

    def test_int_hors_plage(self):
        err = settings_mod.validate_value("docia_ocr_dpi", 999)
        assert err == "docia_ocr_dpi : hors plage [72, 600]"

    def test_int_non_entier(self):
        assert settings_mod.validate_value("docia_ocr_dpi", 1.5) == "docia_ocr_dpi : entier attendu"
        assert settings_mod.validate_value("docia_ocr_dpi", "300") == "docia_ocr_dpi : entier attendu"
        # bool strict : pas de coercion int
        assert settings_mod.validate_value("docia_ocr_dpi", True) == "docia_ocr_dpi : entier attendu"

    def test_float(self):
        assert settings_mod.validate_value("docia_temperature", 0.5) is None
        assert settings_mod.validate_value("docia_temperature", 1) is None  # int accepté en float
        assert settings_mod.validate_value("docia_temperature", "x") == "docia_temperature : nombre attendu"
        assert settings_mod.validate_value("docia_temperature", 2.0) == "docia_temperature : hors plage [0.0, 1.0]"

    def test_str(self):
        assert settings_mod.validate_value("docia_ocr_lang", "fra") is None
        assert settings_mod.validate_value("docia_ocr_lang", 3) == "docia_ocr_lang : chaîne attendue"
        assert settings_mod.validate_value("docia_ocr_lang", "") == "docia_ocr_lang : chaîne vide refusée"
        assert settings_mod.validate_value("docia_ocr_lang", "x" * 17) == "docia_ocr_lang : 16 caractères max"

    def test_str_placeholders_obligatoires(self):
        assert settings_mod.validate_value("docia_prompt_system", "pas de placeholder") == (
            "docia_prompt_system : le template doit contenir {categories} et {fields}"
        )
        ok = "A {categories} B {fields}"
        assert settings_mod.validate_value("docia_prompt_system", ok) is None

    def test_bool_strict(self):
        assert settings_mod.validate_value("docia_worker_enabled", True) is None
        assert settings_mod.validate_value("docia_worker_enabled", False) is None
        assert settings_mod.validate_value("docia_worker_enabled", "true") == "docia_worker_enabled : booléen attendu"
        assert settings_mod.validate_value("docia_worker_enabled", 1) == "docia_worker_enabled : booléen attendu"


def test_apply_db_overrides_rebuild():
    cfg = Config.from_env()
    rows = [
        ("docia_ocr_dpi", 150),                     # int valide
        ("docia_model", "autre-modele"),            # str valide
        ("docia_max_file_bytes", 1048576),          # borne basse
    ]
    rs, skipped = settings_mod.apply_db_overrides(cfg, rows)
    assert skipped == []
    assert rs.ocr_dpi == 150
    assert rs.model == "autre-modele"
    assert rs.max_file_bytes == 1048576
    assert rs.analysis_budget_secs == 450           # non couvert → défaut

    rows_bad = [
        ("docia_ocr_dpi", 99999),                   # hors plage → sautée
        ("docia_inconnue", 1),                      # inconnue → sautée
        ("docia_worker_enabled", "yes"),            # bool non strict → sautée
    ]
    rs2, skipped2 = settings_mod.apply_db_overrides(cfg, rows_bad)
    assert sorted(skipped2) == ["docia_inconnue", "docia_ocr_dpi", "docia_worker_enabled"]
    assert rs2.ocr_dpi == 300                       # défaut intact
    assert rs2.worker_enabled is True


def test_runtime_snapshot_immuable():
    cfg = Config.from_env()
    rs, _ = settings_mod.apply_db_overrides(cfg, [])
    import dataclasses
    assert dataclasses.is_dataclass(rs)


class TestAdjustableSemaphore:
    """Style pytest-asyncio (async def + await) — JAMAIS asyncio.run() dans un
    test : asyncio.run fait set_event_loop(None) en finalisation et casse le
    setup des tests async suivants (pytest-asyncio 0.26 + Python 3.11)."""

    async def test_hausse_permets_concurrence(self):
        sem = AdjustableSemaphore(1)
        await sem.set_target(3)
        await asyncio.wait_for(
            asyncio.gather(sem.acquire(), sem.acquire(), sem.acquire()), timeout=2
        )

    async def test_baisse_throttle(self):
        sem = AdjustableSemaphore(3)
        await sem.set_target(1)
        await sem.acquire()
        # 2e acquire : plus de permis → bloque
        with pytest.raises(asyncio.TimeoutError):
            await asyncio.wait_for(sem.acquire(), timeout=0.2)

    async def test_plancher_1(self):
        sem = AdjustableSemaphore(3)
        await sem.set_target(0)   # plancher 1
        await sem.acquire()


class TestCancellationToken:
    async def test_checkpoint_leve_si_annule(self):
        token = CancellationToken()
        token.checkpoint()          # non annulé → rien
        token.cancel()
        with pytest.raises(TokenCancelled):
            token.checkpoint()

    async def test_is_cancelled(self):
        token = CancellationToken()
        assert token.is_cancelled() is False
        token.cancel()
        assert token.is_cancelled() is True
