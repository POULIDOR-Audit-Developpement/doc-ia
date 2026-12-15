# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""Tests du module prompt — parité prompt.rs + tronquer_pour_prompt
(processor.rs l.326-336, fix 0.8.1)."""

import dataclasses

import pytest

import settings as settings_mod
from config import Config

PROFILE = {
    "categories": [
        {"code": "contrat", "label": "Contrats", "description": "Contrats de travail"},
        {"code": "facture", "label": "Factures", "description": None},
    ],
    "fields": [
        {"name": "titre", "type": "text", "description": "Le titre du document"},
        {"name": "date_debut", "type": "date", "description": None},
    ],
    "locale": None,
}


@pytest.fixture
def rs():
    cfg = Config.from_env()
    snapshot, _ = settings_mod.apply_db_overrides(cfg, [])
    return snapshot


def test_build_prompt_categories_et_champs(rs):
    from prompt import build_prompt

    system, _ = build_prompt(PROFILE, "texte", rs)
    assert (
        '- code "contrat" (Contrats : Contrats de travail)\n' in system
    )
    # description absente → « sans description » (minuscule, parité prompt.rs)
    assert '- code "facture" (Factures : sans description)\n' in system
    # {:?} Rust = Text / Date (majuscule)
    assert '- "titre" (type : Text) : Le titre du document\n' in system
    assert '- "date_debut" (type : Date) : sans description\n' in system
    # placeholders remplacés : plus aucun {categories}/{fields} dans le rendu
    assert "{categories}" not in system
    assert "{fields}" not in system


def test_user_message_json_escape(rs):
    from prompt import build_prompt

    _, user = build_prompt(PROFILE, 'ligne1\navec "guillemets"', rs)
    assert user.startswith("<document>\n")
    assert user.endswith("\n</document>")
    # JSON compact (sans espaces), non-ASCII préservé, guillemets échappés
    assert '"texte":"ligne1\\navec \\"guillemets\\""' in user


def test_placeholders_sur_template_editable():
    cfg = Config.from_env()
    rs = dataclasses.replace(settings_mod.apply_db_overrides(cfg, [])[0],
                             prompt_system="A {categories} B {fields} C")
    from prompt import build_prompt

    system, _ = build_prompt(PROFILE, "t", rs)
    assert system.startswith("A ")
    assert " C" in system


def test_tronquer_suffixe():
    from prompt import tronquer_pour_prompt

    texte = "a" * 100
    out = tronquer_pour_prompt(texte, 50)
    assert out == "a" * 50 + "\n\n[… document tronqué — 50 caractères omis …]"


def test_tronquer_sous_la_limite_inchange():
    from prompt import tronquer_pour_prompt

    texte = "a" * 10
    assert tronquer_pour_prompt(texte, 50) == texte


def test_tronquer_frontiere_utf8():
    from prompt import tronquer_pour_prompt

    # emoji = 1 char (point de code) ; la coupe ne casse pas le caractère
    texte = "é" * 30 + "📄" * 30
    out = tronquer_pour_prompt(texte, 40)
    assert out.startswith(texte[:40])
    assert "20 caractères omis" in out
