# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""Catalogue des réglages pilotables + snapshot runtime — parité settings.rs (Rust).

Le prompt système canonique vit dans ``prompt_system_default.txt`` (donnée de
production, byte-identique au ``PROMPT_SYSTEM_DEFAULT`` Rust — le test le
compare à un extrait indépendant du source Rust).

Env-only (jamais pilotables) : ``DOCIA_OLLAMA_URL``, ``DOCIA_PROCESSOR``
(lus par backend/config.py).
"""
import dataclasses
import logging
import math
from pathlib import Path
from typing import Any

from sqlalchemy import select

from config import Config

PROMPT_SYSTEM_DEFAULT: str = (
    Path(__file__).parent / "prompt_system_default.txt"
).read_text(encoding="utf-8")

#: 18 clés pilotables — kind/min/max (int, float) ou max_len (str) + label UI.
CATALOG: dict[str, dict[str, Any]] = {
    "docia_max_concurrent_analyses": {"kind": "int", "min": 1, "max": 8,
                                      "label": "Analyses simultanées max"},
    "docia_worker_enabled": {"kind": "bool", "min": None, "max": None,
                             "label": "Worker activé"},
    "docia_analysis_budget_secs": {"kind": "int", "min": 60, "max": 1800,
                                   "label": "Budget d'analyse (s)"},
    "docia_prompt_max_chars": {"kind": "int", "min": 1000, "max": 200000,
                               "label": "Texte max envoyé au LLM (caractères)"},
    "docia_llm_num_ctx": {"kind": "int", "min": 512, "max": 32768,
                          "label": "Fenêtre de contexte LLM (num_ctx)"},
    "docia_model": {"kind": "str", "min": None, "max": 128,
                    "label": "Modèle Ollama actif"},
    "docia_temperature": {"kind": "float", "min": 0.0, "max": 1.0,
                          "label": "Température LLM"},
    "docia_llm_timeout_secs": {"kind": "int", "min": 10, "max": 900,
                               "label": "Timeout LLM (s)"},
    "docia_prompt_system": {"kind": "str", "min": None, "max": 10000,
                            "label": "Prompt système (template)"},
    "docia_ocr_lang": {"kind": "str", "min": None, "max": 16,
                       "label": "Langue OCR"},
    "docia_ocr_dpi": {"kind": "int", "min": 72, "max": 600, "label": "DPI OCR"},
    "docia_vision_dpi": {"kind": "int", "min": 72, "max": 300,
                         "label": "DPI vision (1re page)"},
    "docia_scan_threshold_chars": {"kind": "int", "min": 0, "max": 2000,
                                   "label": "Seuil scan OCR (caractères)"},
    "docia_text_page_timeout_secs": {"kind": "int", "min": 5, "max": 120,
                                     "label": "Timeout extraction par page (s)"},
    "docia_min_text_chars": {"kind": "int", "min": 0, "max": 10000,
                             "label": "Texte minimal utile (caractères)"},
    "docia_text_max_bytes": {"kind": "int", "min": 100000, "max": 10485760,
                             "label": "Texte max stocké (octets)"},
    "docia_max_file_bytes": {"kind": "int", "min": 1048576, "max": 524288000,
                             "label": "Taille max fichier (octets)"},
    "docia_result_retention_days": {"kind": "int", "min": 1, "max": 3650,
                                    "label": "Rétention résultats (jours)"},
}


def build_defaults(cfg: Config | None = None) -> dict[str, Any]:
    """Défauts du snapshot. cfg=None → défauts CODE (env vide) : référence du
    GET settings pour distinguer ``default`` de ``env`` (parité settings.rs
    l.379 : Config::from_map(&BTreeMap::new()))."""
    if cfg is None:
        return {
            "docia_max_concurrent_analyses": 1,
            "docia_worker_enabled": True,
            "docia_analysis_budget_secs": 450,
            "docia_prompt_max_chars": 24000,
            "docia_llm_num_ctx": 16384,
            "docia_model": "docia-llm",
            "docia_temperature": 0.1,
            "docia_llm_timeout_secs": 180,
            "docia_prompt_system": PROMPT_SYSTEM_DEFAULT,
            "docia_ocr_lang": "fra",
            "docia_ocr_dpi": 300,
            "docia_vision_dpi": 100,
            "docia_scan_threshold_chars": 20,
            "docia_text_page_timeout_secs": 30,
            "docia_min_text_chars": 200,
            "docia_text_max_bytes": 2097152,
            "docia_max_file_bytes": 52428800,
            "docia_result_retention_days": 90,
        }
    return {
        "docia_max_concurrent_analyses": cfg.max_concurrent_analyses,
        "docia_worker_enabled": True,
        "docia_analysis_budget_secs": 450,
        "docia_prompt_max_chars": 24000,
        "docia_llm_num_ctx": 16384,
        "docia_model": cfg.model,
        "docia_temperature": 0.1,
        "docia_llm_timeout_secs": cfg.llm_timeout_secs,
        "docia_prompt_system": PROMPT_SYSTEM_DEFAULT,
        "docia_ocr_lang": "fra",
        "docia_ocr_dpi": 300,
        "docia_vision_dpi": 100,
        "docia_scan_threshold_chars": 20,
        "docia_text_page_timeout_secs": cfg.text_page_timeout_secs,
        "docia_min_text_chars": cfg.min_text_chars,
        "docia_text_max_bytes": cfg.text_max_bytes,
        "docia_max_file_bytes": cfg.max_file_bytes,
        "docia_result_retention_days": cfg.result_retention_days,
    }


def validate_value(key: str, value: Any) -> str | None:
    """Parité validate_value Rust (settings.rs l.436-480) : message d'erreur
    exact, ou None si la valeur est valide."""
    spec = CATALOG.get(key)
    if spec is None:
        return f"clé inconnue : {key}"
    kind = spec["kind"]
    if kind == "int":
        if isinstance(value, bool) or not isinstance(value, int):
            return f"{key} : entier attendu"
        if value < spec["min"] or value > spec["max"]:
            return f"{key} : hors plage [{spec['min']}, {spec['max']}]"
        return None
    if kind == "float":
        if isinstance(value, bool) or not isinstance(value, (int, float)):
            return f"{key} : nombre attendu"
        v = float(value)
        if not math.isfinite(v) or v < spec["min"] or v > spec["max"]:
            return f"{key} : hors plage [{spec['min']}, {spec['max']}]"
        return None
    if kind == "str":
        if not isinstance(value, str):
            return f"{key} : chaîne attendue"
        if value == "":
            return f"{key} : chaîne vide refusée"
        if len(value) > spec["max"]:
            return f"{key} : {spec['max']} caractères max"
        if key == "docia_prompt_system" and (
            "{categories}" not in value or "{fields}" not in value
        ):
            return f"{key} : le template doit contenir {{categories}} et {{fields}}"
        return None
    # bool
    if not isinstance(value, bool):
        return f"{key} : booléen attendu"
    return None


@dataclasses.dataclass(frozen=True)
class RuntimeSettings:
    """Snapshot immuable des 18 réglages (lu à chaque tick / traitement)."""

    max_concurrent_analyses: int
    worker_enabled: bool
    analysis_budget_secs: int
    prompt_max_chars: int
    llm_num_ctx: int
    model: str
    temperature: float
    llm_timeout_secs: int
    prompt_system: str
    ocr_lang: str
    ocr_dpi: int
    vision_dpi: int
    scan_threshold_chars: int
    text_page_timeout_secs: int
    min_text_chars: int
    text_max_bytes: int
    max_file_bytes: int
    result_retention_days: int


def apply_db_overrides(
    cfg: Config, rows: list[tuple[str, Any]]
) -> tuple[RuntimeSettings, list[str]]:
    """Rebuild COMPLET et idempotent du snapshot (parité apply_db_overrides
    Rust) : défauts (Config boot) + overrides DB validés ; ligne invalide ou
    hors plage → sautée (l'appelant logge), jamais de blocage."""
    defaults = build_defaults(cfg)
    skipped: list[str] = []
    for key, value in rows:
        err = validate_value(key, value)
        if err is not None:
            skipped.append(key)
            continue
        spec = CATALOG[key]
        if spec["kind"] == "int":
            defaults[key] = int(value)
        elif spec["kind"] == "float":
            defaults[key] = float(value)
        else:
            defaults[key] = value
    fields = {k.removeprefix("docia_"): v for k, v in defaults.items()}
    return RuntimeSettings(**fields), skipped


async def reconcile_if_degraded(state, session_factory) -> None:
    """Mode dégradé (échec de lecture des réglages au boot) : retente le
    rebuild depuis les rows DB à chaque tick / GET settings, jusqu'à
    convergence (parité reconcile_if_degraded Rust). Ajuste aussi le
    sémaphore à la nouvelle cible."""
    if not state.degraded:
        return
    try:
        from models import AppSetting

        async with session_factory() as session:
            rows_db = (await session.execute(select(AppSetting))).scalars().all()
        rs, _skipped = apply_db_overrides(
            state.config, [(r.key, r.value) for r in rows_db]
        )
        state.store_settings(rs)
        await state.semaphore.set_target(rs.max_concurrent_analyses)
        state.degraded = False
        logging.getLogger(__name__).info(
            "🧰 Réglages runtime réconciliés avec la DB — mode dégradé levé"
        )
    except Exception:
        pass  # retente au prochain tick (jamais bloquant)
