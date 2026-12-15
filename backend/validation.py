# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""Garde anti-hallucination — parité validation.rs (Rust 0.8.1).

Le LLM est INDOUVIÉ : toute sortie est filtrée contre la liste fermée du
profil avant persistance. Ordres déterministes : rejets de catégories dans
l'ordre du résultat (principales puis alternates), invalidations de dates
dans l'ordre du profil.
"""
import datetime
import re
from typing import Any

_DATE_RE = re.compile(r"[0-9]{4}-[0-9]{2}-[0-9]{2}")


def valider_structure_profil(profile: Any) -> str | None:
    """Parité désérialisation serde du ``Profile`` Rust (analyses.rs
    parser_profil) : structure typée stricte AVANT la validation métier.
    Retourne le message d'erreur (préfixé « Profil invalide : » côté route)
    ou None. Les clés inconnues sont IGNORÉES (serde), jamais les types."""
    if not isinstance(profile, dict):
        return "objet attendu"
    categories = profile.get("categories", [])
    if not isinstance(categories, list):
        return "categories : liste attendue"
    for categorie in categories:
        if not isinstance(categorie, dict):
            return "categories : objets attendus"
        if not isinstance(categorie.get("code"), str):
            return "categories : code (chaîne) requis"
        if not isinstance(categorie.get("label"), str):
            return "categories : label (chaîne) requis"
        description = categorie.get("description")
        if description is not None and not isinstance(description, str):
            return "categories : description (chaîne ou null) attendue"
    champs = profile.get("fields", [])
    if not isinstance(champs, list):
        return "fields : liste attendue"
    for champ in champs:
        if not isinstance(champ, dict):
            return "fields : objets attendus"
        if not isinstance(champ.get("name"), str):
            return "fields : name (chaîne) requis"
        if champ.get("type") not in ("text", "date"):
            return "fields : type (text ou date) requis"
        description = champ.get("description")
        if description is not None and not isinstance(description, str):
            return "fields : description (chaîne ou null) attendue"
    locale = profile.get("locale")
    if locale is not None and not isinstance(locale, str):
        return "locale : chaîne ou null attendue"
    return None


def validate_profile(profile: dict[str, Any]) -> str | None:
    """Première erreur du profil, ou None si valide (parité Result<(),String>
    Rust : UN seul message, le premier trouvé)."""
    categories = profile.get("categories", [])
    if not categories:
        return "Le profil doit définir au moins une catégorie"
    codes_vus: set[str] = set()
    for categorie in categories:
        code = categorie["code"]
        if code == "":
            return "Code de catégorie vide dans le profil"
        if code in codes_vus:
            return f"Code de catégorie dupliqué : {code}"
        codes_vus.add(code)
    noms_vus: set[str] = set()
    for champ in profile.get("fields", []):
        name = champ["name"]
        if name == "":
            return "Nom de champ vide dans le profil"
        if name in noms_vus:
            return f"Nom de champ dupliqué : {name}"
        noms_vus.add(name)
    return None


def est_date_iso(valeur: str) -> bool:
    """Forme stricte YYYY-MM-DD ET validité calendrier (2026-02-30 rejeté —
    une telle sortie du modèle est une hallucination au même titre que
    15/01/2026)."""
    if _DATE_RE.fullmatch(valeur) is None:
        return False
    try:
        datetime.date(
            int(valeur[0:4]), int(valeur[5:7]), int(valeur[8:10])
        )
    except ValueError:
        return False
    return True


def sanitize_result(result: dict[str, Any], profile: dict[str, Any]) -> dict[str, Any]:
    """Filtre un résultat de processeur contre le profil. Warnings originaux
    préservés et complétés (ordre déterministe : catégories dans l'ordre du
    résultat — principales puis alternates —, dates dans l'ordre du profil).
    Ne mute PAS l'entrée (copie défensive)."""
    out = {
        "classification": list(result.get("classification") or []),
        "fields": dict(result.get("fields") or {}),
        "warnings": list(result.get("warnings") or []),
    }

    codes_profil = {c["code"] for c in profile.get("categories", [])}

    # 1. Classification : code absent de la liste → retiré + warning.
    gardees: list[dict] = []
    for suggestion in out["classification"]:
        if suggestion["code"] in codes_profil:
            gardees.append(suggestion)
        else:
            out["warnings"].append(
                f"categorie_hors_liste_rejetee: {suggestion['code']}"
            )

    # 1bis. Alternates des suggestions CONSERVÉES : même garde, même warning
    #       par occurrence — un code halluciné logé dans alternates
    #       traverserait sinon la garde jusqu'à analyses.result.
    for suggestion in gardees:
        alternates_gardes = []
        for alternate in suggestion.get("alternates", []):
            if alternate["code"] in codes_profil:
                alternates_gardes.append(alternate)
            else:
                out["warnings"].append(
                    f"categorie_hors_liste_rejetee: {alternate['code']}"
                )
        suggestion["alternates"] = alternates_gardes
    out["classification"] = gardees

    # 2. Champs : seuls les DEMANDÉS sont gardés, dans l'ordre du profil.
    champs: dict[str, Any] = {}
    for spec in profile.get("fields", []):
        name = spec["name"]
        suggestion = out["fields"].pop(name, None)
        if suggestion is None:
            continue  # champ demandé absent : abstention, rien à faire
        # 3. Champ date : valeur non YYYY-MM-DD → invalidée + warning.
        #    Une abstention (None) n'est PAS une hallucination.
        if spec.get("type") == "date":
            valeur = suggestion.get("value")
            if valeur is not None and not est_date_iso(valeur):
                out["warnings"].append(f"champ_date_invalide: {name}")
                suggestion = {**suggestion, "value": None}
        champs[name] = suggestion
    out["fields"] = champs
    return out
