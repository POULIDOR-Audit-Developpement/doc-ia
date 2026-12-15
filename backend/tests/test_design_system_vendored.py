# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""
DS vendored (frontend/public/design-system/current) — intégrité et fraîcheur.

Un fichier CSS altéré après le vendor (ex. en-tête SPDX ajouté par un script
d'en-têtes) casse le sha256 du manifest : l'app embarque un DS qui n'est plus
celui de HUBCSS, sans erreur visible. Ces tests verrouillent :

- chaque asset runtime vendored = manifest (sha256 + taille) ;
- frontend/index.html référence le DS vendored (exactement 3 liens) ;
- la version vendored = celle de HUBCSS/manifest.json (sinon vendor périmé)
  — template seul : sauté dans une app générée (INITIALISE.py auto-détruit),
  sinon toutes les apps rougissent dès que HUBCSS du parc passe devant.

Seuls les assets runtime sont vendored (cf. scripts/update_design_system.py) :
react/ et python/ sont des bibliothèques optionnelles, jamais copiées.
Repo-only : dans l'image api, frontend/ n'est pas copié → skip propre.
"""
import hashlib
import json
import re
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

_HERE = Path(__file__).resolve().parent
REPO = _HERE.parents[1]
DS_DIR = REPO / "frontend" / "public" / "design-system" / "current"
INDEX_HTML = REPO / "frontend" / "index.html"
MANIFEST_NAME = "manifest.json"
# Marqueur d'auto-suppression du scaffold : absent dans une app générée.
INITIALISE_PY = REPO / "ACTIONS" / "PYTHON" / "INITIALISE.py"

if not (DS_DIR / MANIFEST_NAME).is_file() or not INDEX_HTML.is_file():
    pytest.skip("DS vendored / frontend/index.html absents de l'image api — test repo-only",
                allow_module_level=True)

# Même chargement que test_update_design_system.py : <repo>/scripts (local)
# ou /app/scripts (conteneur). Source de vérité de « ce qui est vendored ».
for _candidate in (REPO / "scripts", _HERE.parents[1] / "scripts"):
    if (_candidate / "update_design_system.py").is_file():
        sys.path.insert(0, str(_candidate))
        break

import update_design_system as uds  # noqa: E402


def _manifest() -> dict:
    return json.loads((DS_DIR / MANIFEST_NAME).read_text(encoding="utf-8"))


def _runtime_entries() -> list[dict]:
    """Entrées du manifest réellement vendored (assets runtime, hors react/ et python/)."""
    entries = [item for item in _manifest()["files"] if uds.is_runtime_asset(item["path"])]
    assert entries, "le manifest ne liste aucun asset runtime"
    return entries


def test_vendored_manifest_matches_files():
    """Chaque asset runtime vendored est identique octet pour octet au manifest (sha256 + taille)."""
    errors = []
    for item in _runtime_entries():
        rel = item["path"]
        path = DS_DIR / rel
        if not path.is_file():
            errors.append(f"{rel} : fichier vendored absent")
            continue
        data = path.read_bytes()
        if len(data) != item["size"]:
            errors.append(f"{rel} : taille {len(data)} ≠ manifest {item['size']}")
        digest = hashlib.sha256(data).hexdigest()
        if digest != item["sha256"]:
            errors.append(f"{rel} : sha256 {digest[:16]}… ≠ manifest {item['sha256'][:16]}…")
    assert not errors, "DS vendored ≠ manifest :\n" + "\n".join(errors)


def test_index_html_links_design_system():
    """index.html référence le DS vendored par exactement 3 liens (global, fonts, bootstrap-icons)."""
    html = INDEX_HTML.read_text(encoding="utf-8")
    links = re.findall(r'href="/design-system/current/[^"]+"', html)
    assert len(links) == 3, f"attendu 3 liens vers le DS, obtenu {len(links)} : {links}"


def _hubcss_manifest() -> Path | None:
    """manifest.json du checkout HUBCSS du parc : premier <parent du template>/HUBCSS/manifest.json."""
    for parent in REPO.parents:
        candidate = parent / "HUBCSS" / MANIFEST_NAME
        if candidate.is_file():
            return candidate
    return None


_TEMPLATE_ONLY_REASON = (
    "app générée (INITIALISE.py auto-détruit) : comparaison à HUBCSS du parc réservée au template"
)


@pytest.mark.skipif(not INITIALISE_PY.is_file(), reason=_TEMPLATE_ONLY_REASON)
def test_vendored_version_tracks_hubcss():
    """La version du manifest vendored = celle de HUBCSS/manifest.json (sinon le vendor est périmé)."""
    hubcss = _hubcss_manifest()
    if hubcss is None:
        pytest.skip("checkout HUBCSS introuvable au-dessus du template — version non vérifiable ici")
    hub_version = json.loads(hubcss.read_text(encoding="utf-8")).get("version")
    vendored_version = _manifest().get("version")
    assert vendored_version == hub_version, (
        f"DS vendored {vendored_version} ≠ HUBCSS {hub_version} : relancer "
        f"python3 scripts/update_design_system.py --from <HUBCSS du parc>"
    )


# --- Le test de version ne concerne que le template lui-même -----------------
#
# backend/tests/*.py est emporté dans chaque app générée, et `make test` tourne
# sur l'hôte : dès que HUBCSS du parc passe devant (nouvelle version), le test
# de version rougirait dans toutes les apps alors que leur DS vendored est
# intègre. Dans une app générée, INITIALISE.py s'est auto-détruit : c'est le
# marqueur qui réserve ce test au template. Les tests sha256 et index.html
# restent actifs partout.

def _fake_parc(tmp_path: Path, *, generated_app: bool) -> Path:
    """Parc miniature : un HUBCSS en avance sur le DS vendored + une app au DS intègre.

    L'app reçoit une copie de ce fichier de test et du script de vendor ;
    `generated_app=True` → sans ACTIONS/PYTHON/INITIALISE.py (auto-détruit).
    """
    parc = tmp_path / "parc"
    hubcss = parc / "HUBCSS"
    hubcss.mkdir(parents=True)
    (hubcss / MANIFEST_NAME).write_text(
        json.dumps({"version": "0.0.0-parc-en-avance", "files": []}), encoding="utf-8")
    app = parc / "APP" / "demo"
    ds = app / "frontend" / "public" / "design-system" / "current"
    ds.mkdir(parents=True)
    css = b":root{--hub-x:1}\n"
    (ds / "global.css").write_bytes(css)
    (ds / MANIFEST_NAME).write_text(
        json.dumps({"version": "0.3.8-vendored-integre", "generated_at": "1970-01-01T00:00:00.000Z",
                    "files": [{"path": "global.css", "size": len(css),
                               "sha256": hashlib.sha256(css).hexdigest()}]}),
        encoding="utf-8")
    (app / "frontend" / "index.html").write_text(
        "".join(f'<link rel="stylesheet" href="/design-system/current/{name}">\n'
                for name in ("global.css", "fonts.css", "bootstrap-icons/bootstrap-icons.css")),
        encoding="utf-8")
    (app / "scripts").mkdir()
    shutil.copy(REPO / "scripts" / "update_design_system.py",
                app / "scripts" / "update_design_system.py")
    tests = app / "backend" / "tests"
    tests.mkdir(parents=True)
    shutil.copy(Path(__file__), tests / Path(__file__).name)
    if not generated_app:
        (app / "ACTIONS" / "PYTHON").mkdir(parents=True)
        (app / "ACTIONS" / "PYTHON" / "INITIALISE.py").write_text("# template\n", encoding="utf-8")
    return app


def _run_vendored_tests(app: Path) -> dict[str, str]:
    """Lance réellement pytest sur la copie du fichier (les 3 tests DS seulement) → {test: statut}."""
    proc = subprocess.run(
        [sys.executable, "-m", "pytest", "-v", "--tb=no", "-p", "no:cacheprovider",
         "-k", "manifest_matches_files or index_html_links_design_system or version_tracks_hubcss",
         str(app / "backend" / "tests" / Path(__file__).name)],
        cwd=app, capture_output=True, text=True, timeout=120,
    )
    statuses = dict(re.findall(r"::(test_\w+) (PASSED|FAILED|SKIPPED|ERROR)\b", proc.stdout))
    assert len(statuses) == 3, f"les 3 tests DS n'ont pas tous été collectés/exécutés :\n{proc.stdout[-1500:]}"
    return statuses


@pytest.mark.skipif(not INITIALISE_PY.is_file(), reason=_TEMPLATE_ONLY_REASON)
def test_version_check_is_template_only(tmp_path):
    """Le test de version s'exécute dans le template (HUBCSS en avance → FAILED) et est
    sauté dans une app générée (INITIALISE.py auto-détruit) ; sha256 et index.html
    restent exécutés et verts dans les deux cas."""
    # App générée : sans ACTIONS/PYTHON/INITIALISE.py
    statuses = _run_vendored_tests(_fake_parc(tmp_path, generated_app=True))
    assert statuses["test_vendored_manifest_matches_files"] == "PASSED"
    assert statuses["test_index_html_links_design_system"] == "PASSED"
    assert statuses["test_vendored_version_tracks_hubcss"] == "SKIPPED", (
        "app générée : le test de version doit être sauté (sinon toutes les apps "
        "rougissent dès que HUBCSS du parc passe devant)"
    )

    # Template : INITIALISE.py présent → test exécuté, et ici rouge (HUBCSS en avance)
    statuses = _run_vendored_tests(_fake_parc(tmp_path / "template", generated_app=False))
    assert statuses["test_vendored_manifest_matches_files"] == "PASSED"
    assert statuses["test_index_html_links_design_system"] == "PASSED"
    assert statuses["test_vendored_version_tracks_hubcss"] == "FAILED", (
        "template : le test de version doit être exécuté"
    )
