# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""Tests de update_file (INITIALISE.py) : substitution des valeurs par défaut.

Une substitution sans effet n'est pas un échec : quand la valeur cible est
déjà celle du fichier (identité identique aux défauts du gabarit, ex. slug
`mon-app`), « Aucun motif trouvé » ne doit pas suivre — sinon le scaffold
finit en avertissements, exit 1, sans auto-suppression. Un motif réellement
absent (cible absente aussi) reste une erreur.
"""
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import INITIALISE  # noqa: E402


def _file(tmp_path: Path, content: str) -> Path:
    path = tmp_path / "target.txt"
    path.write_text(content, encoding="utf-8")
    return path


def test_identity_replacements_are_a_no_op_success(tmp_path, capsys):
    """Ancienne == nouvelle valeur sur tous les motifs (défauts du gabarit conservés) : succès, rien réécrit."""
    path = _file(tmp_path, "ARG A=8000\nARG B=mon-app\n")
    assert INITIALISE.update_file(
        path, [("ARG A=8000", "ARG A=8000"), ("ARG B=mon-app", "ARG B=mon-app")], "desc",
    ) is True
    assert path.read_text(encoding="utf-8") == "ARG A=8000\nARG B=mon-app\n"
    assert "Aucun motif trouvé" not in capsys.readouterr().out


def test_target_already_effective_is_tolerated(tmp_path):
    """Motif d'origine absent mais valeur cible déjà dans le fichier : toléré, les autres motifs s'appliquent."""
    path = _file(tmp_path, 'name: "Mon Application"\nslug: mon-app\n')
    assert INITIALISE.update_file(
        path,
        [("name: Mon Application", 'name: "Mon Application"'), ("slug: mon-app", "slug: autre-app")],
        "desc",
    ) is True
    assert path.read_text(encoding="utf-8") == 'name: "Mon Application"\nslug: autre-app\n'


def test_missing_pattern_is_still_an_error(tmp_path, capsys):
    """Motif absent et valeur cible absente : erreur, rien écrit."""
    path = _file(tmp_path, "ARG A=1\n")
    assert INITIALISE.update_file(path, [("ARG A=8000", "ARG A=9000")], "desc") is False
    assert path.read_text(encoding="utf-8") == "ARG A=1\n"
    assert "Aucun motif trouvé" in capsys.readouterr().out
