# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""Tests validation — parité validation.rs (wording EXACT des warnings,
ruling test_validation.rs)."""
import pytest

import validation
from validation import est_date_iso, sanitize_result, validate_profile

PROFIL = {
    "categories": [
        {"code": "contrat", "label": "Contrats", "description": None},
        {"code": "facture", "label": "Factures", "description": None},
    ],
    "fields": [
        {"name": "titre", "type": "text", "description": None},
        {"name": "date_debut", "type": "date", "description": None},
    ],
    "locale": None,
}


class TestValidateProfile:
    def test_valide(self):
        assert validate_profile(PROFIL) is None

    def test_aucune_categorie(self):
        err = validate_profile({"categories": [], "fields": [], "locale": None})
        assert err == "Le profil doit définir au moins une catégorie"

    def test_code_vide(self):
        profil = {**PROFIL, "categories": [{"code": "", "label": "x", "description": None}]}
        assert validate_profile(profil) == "Code de catégorie vide dans le profil"

    def test_code_duplique(self):
        profil = {
            **PROFIL,
            "categories": [
                {"code": "a", "label": "x", "description": None},
                {"code": "a", "label": "y", "description": None},
            ],
        }
        assert validate_profile(profil) == "Code de catégorie dupliqué : a"

    def test_nom_vide(self):
        profil = {**PROFIL, "fields": [{"name": "", "type": "text", "description": None}]}
        assert validate_profile(profil) == "Nom de champ vide dans le profil"

    def test_nom_duplique(self):
        profil = {
            **PROFIL,
            "fields": [
                {"name": "titre", "type": "text", "description": None},
                {"name": "titre", "type": "date", "description": None},
            ],
        }
        assert validate_profile(profil) == "Nom de champ dupliqué : titre"


class TestSanitizeResult:
    def test_hors_liste_rejetee_principal_et_alternates(self):
        result = {
            "classification": [
                {"code": "contrat", "confidence": 0.9, "alternates": [
                    {"code": "hallucination", "confidence": 0.4},
                    {"code": "facture", "confidence": 0.3},
                ]},
                {"code": "invente", "confidence": 0.8, "alternates": []},
            ],
            "fields": {},
            "warnings": [],
        }
        out = sanitize_result(result, PROFIL)
        # seul « contrat » survit (avec alternates filtrés)
        assert [s["code"] for s in out["classification"]] == ["contrat"]
        assert [a["code"] for a in out["classification"][0]["alternates"]] == ["facture"]
        # warnings : rejets PRINCIPAUX d'abord (retain classification),
        # puis alternates des suggestions conservées (ordre Rust)
        assert out["warnings"] == [
            "categorie_hors_liste_rejetee: invente",
            "categorie_hors_liste_rejetee: hallucination",
        ]

    def test_champs_demandes_seuls_ordre_profil(self):
        result = {
            "classification": [],
            "fields": {
                "invente": {"value": "x", "confidence": 0.9},
                "date_debut": {"value": "2026-01-15", "confidence": 0.8},
                "titre": {"value": "Le contrat", "confidence": 0.7},
            },
            "warnings": [],
        }
        out = sanitize_result(result, PROFIL)
        # ordre du profil (titre puis date_debut) ; champ non demandé ignoré
        assert list(out["fields"].keys()) == ["titre", "date_debut"]
        assert "invente" not in out["fields"]

    def test_champ_absent_du_resultat_abstention(self):
        result = {"classification": [], "fields": {"titre": {"value": "x", "confidence": 0.5}}, "warnings": []}
        out = sanitize_result(result, PROFIL)
        assert out["fields"]["titre"]["value"] == "x"
        assert "date_debut" not in out["fields"]
        assert out["warnings"] == []

    def test_date_invalide_et_abstention(self):
        result = {
            "classification": [],
            "fields": {
                "titre": {"value": "T", "confidence": 0.5},
                "date_debut": {"value": "15/01/2026", "confidence": 0.6},
            },
            "warnings": ["texte_insuffisant"],
        }
        out = sanitize_result(result, PROFIL)
        assert out["fields"]["date_debut"]["value"] is None
        # warnings originaux préservés + garde ajoutée en fin
        assert out["warnings"] == ["texte_insuffisant", "champ_date_invalide: date_debut"]

    def test_abstention_null_sans_warning(self):
        result = {
            "classification": [],
            "fields": {"date_debut": {"value": None, "confidence": 0.2}},
            "warnings": [],
        }
        out = sanitize_result(result, PROFIL)
        assert out["fields"]["date_debut"]["value"] is None
        assert out["warnings"] == []

    def test_dates_ordre_profil_deterministe(self):
        profil = {
            **PROFIL,
            "fields": [
                {"name": "date_debut", "type": "date", "description": None},
                {"name": "titre", "type": "text", "description": None},
                {"name": "date_fin", "type": "date", "description": None},
            ],
        }
        result = {
            "classification": [],
            "fields": {
                "date_fin": {"value": "pas une date", "confidence": 0.1},
                "date_debut": {"value": "mauvaise", "confidence": 0.1},
                "titre": {"value": "T", "confidence": 0.5},
            },
            "warnings": [],
        }
        out = sanitize_result(result, profil)
        assert out["warnings"] == [
            "champ_date_invalide: date_debut",
            "champ_date_invalide: date_fin",
        ]


class TestEstDateIso:
    @pytest.mark.parametrize("valeur", ["2026-02-28", "2024-02-29", "1999-12-31"])
    def test_valides(self, valeur):
        assert est_date_iso(valeur) is True

    @pytest.mark.parametrize("valeur", [
        "2026-02-30",      # calendrier : février 30 n'existe pas
        "2023-02-29",      # non bissextile
        "15/01/2026",      # mauvais séparateurs
        "2026-1-1",        # sans zéros de remplissage
        "20260101",        # sans tirets
        "2026-01-015",     # trop long
        "",                # vide
        "abcd-ef-gh",      # non numérique
    ])
    def test_invalides(self, valeur):
        assert est_date_iso(valeur) is False
