# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""Tests du nettoyage frontend du mode --clean de INITIALISE.py (router.js).

Régression trouvée en labo (template ≥ 2.39.1) : le retrait de `demoFormRoute`
du tableau `rootRoute.addChildren([...])` reposait sur une ancre littérale ;
l'ajout de `callbackRoute` (route /callback SSO) l'a périmée → remplacement
silencieux, `demoFormRoute` resté référencé → ReferenceError au boot du
routeur → écran blanc dans toute app Python scaffoldée en mode clean.
"""
import sys
from pathlib import Path

import pytest

_HERE = Path(__file__).resolve()
_PYTHON_DIR = _HERE.parents[1]
_REPO = _HERE.parents[3]
INITIALISE_PY = _PYTHON_DIR / "INITIALISE.py"
# Vrai router.js du gabarit : c'est lui que le scaffold nettoie.
REAL_ROUTER = _REPO / "frontend" / "src" / "router.js"

if not INITIALISE_PY.is_file() or not REAL_ROUTER.is_file():
    pytest.skip("INITIALISE.py ou frontend/src/router.js absent (app scaffoldée / image) — test repo-only",
                allow_module_level=True)

sys.path.insert(0, str(_PYTHON_DIR))
import INITIALISE  # noqa: E402

# Tout ce qui ne doit plus apparaître dans router.js après le nettoyage.
RESIDUES = ("demoFormRoute", "DemoFormRoute", "routes/demo")

# Bloc addChildren du vrai gabarit (sert d'ancre aux variantes synthétiques).
_REAL_CHILDREN = (
    "const routeTree = rootRoute.addChildren(\n"
    "  [indexRoute, demoFormRoute, callbackRoute, notFoundRoute].filter(Boolean)\n"
    ")"
)


def _scaffold_router(tmp_path: Path, router_src: str) -> Path:
    """Installe router.js + la page de démo sous tmp_path (layout frontend/src)."""
    src_dir = tmp_path / "frontend" / "src"
    demo_dir = src_dir / "routes" / "demo"
    demo_dir.mkdir(parents=True)
    (demo_dir / "form.jsx").write_text("export default function DemoForm() {}\n", encoding="utf-8")
    router = src_dir / "router.js"
    router.write_text(router_src, encoding="utf-8")
    return router


def _real_router_with(children: str) -> str:
    """Vrai router.js du gabarit, seul le bloc addChildren remplacé."""
    src = REAL_ROUTER.read_text(encoding="utf-8")
    assert _REAL_CHILDREN in src, "ancre du gabarit introuvable : adapter _REAL_CHILDREN"
    return src.replace(_REAL_CHILDREN, children)


def test_clean_demo_route_on_real_template_router(tmp_path):
    """Le VRAI router.js du gabarit (avec callbackRoute) : démo retirée, SSO conservé."""
    router = _scaffold_router(tmp_path, REAL_ROUTER.read_text(encoding="utf-8"))

    assert INITIALISE._clean_frontend_demo_route(tmp_path) is True

    src = router.read_text(encoding="utf-8")
    for residue in RESIDUES:
        assert residue not in src, f"résidu de route de démo dans router.js : {residue}"
    assert "rootRoute.addChildren(" in src
    assert "[indexRoute, callbackRoute, notFoundRoute].filter(Boolean)" in src
    assert "callbackRoute" in src
    assert not (tmp_path / "frontend" / "src" / "routes" / "demo").exists()


@pytest.mark.parametrize("children, expected", [
    pytest.param(
        "const routeTree = rootRoute.addChildren(\n"
        "  [demoFormRoute, indexRoute, callbackRoute, notFoundRoute].filter(Boolean)\n"
        ")",
        "const routeTree = rootRoute.addChildren(\n"
        "  [indexRoute, callbackRoute, notFoundRoute].filter(Boolean)\n"
        ")",
        id="demo-en-tete",
    ),
    pytest.param(
        "const routeTree = rootRoute.addChildren(\n"
        "  [\n"
        "    demoFormRoute,\n"
        "    indexRoute,\n"
        "    callbackRoute,\n"
        "    notFoundRoute,\n"
        "  ].filter(Boolean)\n"
        ")",
        "const routeTree = rootRoute.addChildren(\n"
        "  [\n"
        "    indexRoute,\n"
        "    callbackRoute,\n"
        "    notFoundRoute,\n"
        "  ].filter(Boolean)\n"
        ")",
        id="multiligne-demo-en-tete",
    ),
    pytest.param(
        "const routeTree = rootRoute.addChildren(\n"
        "  [\n"
        "    indexRoute,\n"
        "    callbackRoute,\n"
        "    demoFormRoute,\n"
        "  ].filter(Boolean)\n"
        ")",
        "const routeTree = rootRoute.addChildren(\n"
        "  [\n"
        "    indexRoute,\n"
        "    callbackRoute,\n"
        "  ].filter(Boolean)\n"
        ")",
        id="multiligne-demo-en-queue",
    ),
    pytest.param(
        "const routeTree = rootRoute.addChildren(\n"
        "  [indexRoute, callbackRoute, demoFormRoute].filter(Boolean)\n"
        ")",
        "const routeTree = rootRoute.addChildren(\n"
        "  [indexRoute, callbackRoute].filter(Boolean)\n"
        ")",
        id="demo-en-queue-sans-virgule-finale",
    ),
    pytest.param(
        "const routeTree = rootRoute.addChildren(\n"
        "  [demoFormRoute].filter(Boolean)\n"
        ")",
        "const routeTree = rootRoute.addChildren(\n"
        "  [].filter(Boolean)\n"
        ")",
        id="seul-dans-le-tableau",
    ),
])
def test_clean_demo_route_children_any_layout(tmp_path, children, expected):
    """Tableau des enfants (ordre, mise en forme, contenu variables) : retiré sans ancre littérale."""
    router = _scaffold_router(tmp_path, _real_router_with(children))

    assert INITIALISE._clean_frontend_demo_route(tmp_path) is True

    src = router.read_text(encoding="utf-8")
    for residue in RESIDUES:
        assert residue not in src, f"résidu de route de démo dans router.js : {residue}"
    assert expected in src


def test_clean_demo_route_residue_is_an_explicit_failure(tmp_path, capsys):
    """`demoFormRoute` hors du tableau attendu (ex. commentaire) : jamais silencieux → False + ✗."""
    src = REAL_ROUTER.read_text(encoding="utf-8") + "\n// demoFormRoute : à réviser\n"
    router = _scaffold_router(tmp_path, src)

    assert INITIALISE._clean_frontend_demo_route(tmp_path) is False

    out = capsys.readouterr().out
    assert "✗ router.js : résidu de route de démo" in out
    assert "demoFormRoute" in out
