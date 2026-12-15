# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""Construction des prompts LLM — parité prompt.rs + tronquer_pour_prompt
(processor.rs, fix 0.8.1).

Prompt FERMÉ : le système vient du template éditable (settings), les
placeholders ``{categories}`` / ``{fields}`` sont remplacés par les listes
rendues de la taxonomie fermée du profil. L'utilisateur porte le texte
JSON-échappé entre balises ``<document>``.
"""
import json
from typing import Any

OUVERTURE_DOCUMENT = "<document>"
FERMETURE_DOCUMENT = "</document>"

_SUFFIXE_TRONQUE = "\n\n[… document tronqué — {} caractères omis …]"


def _description(valeur: Any) -> str:
    return valeur if valeur else "sans description"


def build_prompt(
    profile: dict[str, Any], texte: str, rs: Any
) -> tuple[str, str]:
    """Rend (prompt système, prompt utilisateur) — parité prompt.rs l.44-73."""
    categories = ""
    for categorie in profile.get("categories", []):
        description = _description(categorie.get("description"))
        categories += (
            f'- code "{categorie["code"]}" '
            f'({categorie["label"]} : {description})\n'
        )

    champs = ""
    for champ in profile.get("fields", []):
        description = _description(champ.get("description"))
        # Parité {:?} Rust : Text / Date (majuscule)
        ftype = {"text": "Text", "date": "Date"}.get(champ["type"], champ["type"])
        champs += f'- "{champ["name"]}" (type : {ftype}) : {description}\n'

    systeme = rs.prompt_system.replace("{categories}", categories).replace(
        "{fields}", champs
    )

    # Parité serde_json::json!({"texte": text}).to_string() : JSON compact
    # (aucun espace), non-ASCII préservé, guillemets/contrôles échappés.
    utilisateur = (
        f"{OUVERTURE_DOCUMENT}\n"
        f"{json.dumps({'texte': texte}, ensure_ascii=False, separators=(',', ':'))}\n"
        f"{FERMETURE_DOCUMENT}"
    )

    return systeme, utilisateur


def tronquer_pour_prompt(texte: str, max_chars: int) -> str:
    """Cap du texte PROMPTÉ (fix 0.8.1) : coupe aux frontières de char avec
    marqueur du compte omis. Le texte PERSISTÉ n'est jamais capé ici."""
    total = len(texte)
    if total <= max_chars:
        return texte
    coupe = texte[:max_chars]
    return coupe + _SUFFIXE_TRONQUE.format(total - max_chars)
