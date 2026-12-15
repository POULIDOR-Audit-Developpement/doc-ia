"""E2E INITIALISE — filet de régression du scaffolding complet (repo-only).

Valide l'état COMMITTÉ du template : export `git archive HEAD` dans un tmp,
exécution réelle du scaffold, assertions sur le résultat (exit 0, aucune
étape « Fichier non trouvé », certificat/conftest substitués, scripts
d'action générés, self-destruct, démo absente/présente selon le mode).

C'est le filet qui manquait : INITIALISE a pourri silencieusement pendant
18 jours (2.35.0 → 2.37.0) après la restructuration app fine, faute de
couverture E2E — les tests unitaires ne couvraient que des fonctions isolées.
"""
import json
import re
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

yaml = pytest.importorskip("yaml")

_HERE = Path(__file__).resolve().parent
REPO = _HERE.parents[1]

pytestmark = pytest.mark.skipif(
    not (REPO / "ACTIONS" / "PYTHON" / "INITIALISE.py").is_file()
    or shutil.which("git") is None,
    reason="INITIALISE.py ou git absent de l'image api — test repo-only",
)


def _export_template(tmp: Path) -> None:
    """Exporte l'état committé (HEAD) du template dans tmp."""
    archive = subprocess.run(
        ["git", "archive", "HEAD"], cwd=REPO, check=True,
        capture_output=True, timeout=60,
    )
    subprocess.run(["tar", "-x", "-C", str(tmp)], input=archive.stdout,
                   check=True, timeout=60)


def _scaffold(tmp: Path, *extra: str) -> subprocess.CompletedProcess:
    return subprocess.run(
        [sys.executable, "INITIALISE.py", "Exemple App", "--yes", *extra],
        cwd=tmp,
        capture_output=True,
        text=True,
        timeout=180,
    )


def test_scaffold_auto_clean_exit0(tmp_path):
    """Mode auto (clean par défaut) : scaffold complet sans erreur."""
    tmp = tmp_path / "app"
    tmp.mkdir()
    _export_template(tmp)
    r = _scaffold(tmp)
    assert r.returncode == 0, f"scaffold KO:\n{r.stdout[-3000:]}\n{r.stderr[-2000:]}"
    assert "Fichier non trouvé" not in r.stdout, "une étape a ciblé un fichier absent"
    assert "avertissements" not in r.stdout
    # Scripts d'action générés + self-destruct effectué
    assert (tmp / "ACTIONS" / "LINUX" / "START.sh").is_file()
    assert not (tmp / "INITIALISE.py").exists()
    # Certificat substitué + identité mode auto (kind=business : certificat business)
    data = yaml.safe_load((tmp / "hub-app.yaml").read_text(encoding="utf-8"))
    assert data["metadata"]["slug"] == "exemple-app"
    assert data["metadata"]["name"] == "Exemple App"
    assert data["spec"]["type"] == "business"
    # Le gabarit de certification généré attend toujours `business` (chaîne exacte intacte)
    generated_certif = (tmp / "backend" / "tests" / "test_hub_app_yaml.py").read_text(
        encoding="utf-8"
    )
    assert 'EXPECTED_TYPE = "business"' in generated_certif
    # Libellés du kind business (LICENSE.md, README.md)
    assert "Application métier" in (tmp / "LICENSE.md").read_text(encoding="utf-8")
    assert "Initialisée comme application métier" in (tmp / "README.md").read_text(
        encoding="utf-8"
    )
    # Message final : plus d'URL à port vide (les ports arrivent au make sync-env)
    assert "make sync-env && make up" in r.stdout
    assert "ports alloués par le Hub au" in r.stdout
    assert not re.search(r"http://localhost:(?:\D|$)", r.stdout), "URL à port vide dans le message final"
    # Identité backend tests substituée (conftest APP_SLUG)
    conftest = (tmp / "backend" / "tests" / "conftest.py").read_text(encoding="utf-8")
    assert 'os.environ["APP_SLUG"] = "exemple-app"' in conftest
    # Démo retirée (mode clean) et router sans la route démo
    assert not (tmp / "frontend" / "src" / "components" / "ExampleList.jsx").exists()
    assert not (tmp / "frontend" / "src" / "routes" / "demo").exists()
    router_src = (tmp / "frontend" / "src" / "router.js").read_text(encoding="utf-8")
    assert "DemoFormRoute" not in router_src and "demo/form" not in router_src
    # Régression template ≥ 2.39.1 : l'ancre littérale du tableau ne matchait plus
    # depuis callbackRoute → demoFormRoute resté référencé (ReferenceError, écran blanc).
    assert "demoFormRoute" not in router_src
    assert "callbackRoute" in router_src
    index_jsx = (tmp / "frontend" / "src" / "routes" / "index.jsx").read_text(
        encoding="utf-8"
    )
    assert "ExampleList" not in index_jsx
    # Point d'entrée débarrassé du service de mocks (import statique sinon
    # cassé après suppression de src/mocks — régression C1 du 17/11/2026)
    main_jsx = (tmp / "frontend" / "src" / "main.jsx").read_text(encoding="utf-8")
    assert "startMockService" not in main_jsx
    assert "mocks" not in main_jsx
    assert "bootstrap" not in main_jsx
    # Résidus MSW retirés (worker public + dep package.json)
    assert not (tmp / "frontend" / "public" / "mockServiceWorker.js").exists()
    pkg = json.loads((tmp / "frontend" / "package.json").read_text(encoding="utf-8"))
    assert "msw" not in pkg.get("dependencies", {})
    assert "msw" not in pkg.get("devDependencies", {})
    assert "msw" not in pkg


def test_scaffold_tool_flag(tmp_path):
    """`--tool` (opt-in) : certificat `spec.type: tool` + `EXPECTED_TYPE` substitué dans les tests générés."""
    tmp = tmp_path / "app"
    tmp.mkdir()
    _export_template(tmp)
    r = _scaffold(tmp, "--tool")
    assert r.returncode == 0, f"scaffold KO:\n{r.stdout[-3000:]}\n{r.stderr[-2000:]}"
    assert "Fichier non trouvé" not in r.stdout
    assert "avertissements" not in r.stdout
    assert not (tmp / "INITIALISE.py").exists()
    data = yaml.safe_load((tmp / "hub-app.yaml").read_text(encoding="utf-8"))
    assert data["spec"]["type"] == "tool"
    generated_certif = (tmp / "backend" / "tests" / "test_hub_app_yaml.py").read_text(
        encoding="utf-8"
    )
    assert 'EXPECTED_TYPE = "tool"' in generated_certif
    assert 'EXPECTED_TYPE = "business"' not in generated_certif


def test_scaffold_rejects_invalid_forced_slug(tmp_path):
    """`--force-slug` hors contrat Hub : refus sur stdout (exit 1), rien écrit, script conservé."""
    tmp = tmp_path / "app"
    tmp.mkdir()
    _export_template(tmp)
    r = _scaffold(tmp, "--force-slug", "Bad_Slug")
    assert r.returncode == 1, f"slug invalide avalé:\n{r.stdout[-3000:]}\n{r.stderr[-2000:]}"
    assert "Le slug forcé est invalide" in r.stdout
    assert "avertissements" not in r.stdout
    assert "✅ Initialisation terminée" not in r.stdout
    assert "Traceback" not in r.stderr
    assert not (tmp / ".env").exists()
    assert (tmp / "INITIALISE.py").is_file()
    data = yaml.safe_load((tmp / "hub-app.yaml").read_text(encoding="utf-8"))
    assert data["metadata"]["slug"] == "doc-ia"


def test_scaffold_rejects_app_name_with_forbidden_character(tmp_path):
    """Nom avec guillemet double (mode auto) : refus sur stdout, exit 1, rien écrit.

    Sinon le nom est injecté tel quel dans le source Python des tests générés :
    `make test` en SyntaxError dans l'app obtenue, alors que le scaffold dit « succès ».
    """
    tmp = tmp_path / "app"
    tmp.mkdir()
    _export_template(tmp)
    r = subprocess.run(
        [sys.executable, "INITIALISE.py", 'Mon "App"', "--yes"],
        cwd=tmp, capture_output=True, text=True, timeout=180,
    )
    assert r.returncode == 1, f"nom accepté:\n{r.stdout[-3000:]}\n{r.stderr[-2000:]}"
    assert "nom de l'application" in r.stdout
    assert "avertissements" not in r.stdout
    assert "✅ Initialisation terminée" not in r.stdout
    assert "Traceback" not in r.stderr
    assert not (tmp / ".env").exists()
    assert (tmp / "INITIALISE.py").is_file()


# --- Identité identique aux défauts du gabarit (slug doc-ia) : substitutions sans effet ---

# Fiche « identique aux défauts » du gabarit : slug, nom, description, Hub et ports
# de docker-compose/Dockerfile.frontend sont ceux du template → rien à remplacer.
_DEFAULTS_PROFILE = {
    "format_version": "1.0",
    "app": {"slug": "doc-ia", "name": "Doc IA",
            "description": "Template d'application avec authentification Hub"},
    "client": {"name": "POULIDOR Test"},
    "license": {"quote_number": "TEST-2026-0001", "quote_date": "2026-12-03"},
    "hub": {"host": "192.0.2.11", "api_port": 8000, "frontend_port": 80},
    "ports": {"api": 9045, "frontend": 4250},
    "options": {"clean_demo": True},
}


def test_scaffold_accepts_template_default_identity(tmp_path):
    """Slug `doc-ia` + nom « Doc IA » (défauts du gabarit, exemple des docs) : exit 0.

    Régression (revue de branche) : substitutions identiques → « Aucun motif trouvé »
    dans Dockerfile.frontend → avertissements, exit 1, pas d'auto-suppression.
    """
    tmp = tmp_path / "app"
    tmp.mkdir()
    _export_template(tmp)
    r = subprocess.run(
        [sys.executable, "INITIALISE.py", "Doc IA", "--yes", "--force-slug", "doc-ia"],
        cwd=tmp, capture_output=True, text=True, timeout=180,
    )
    assert r.returncode == 0, f"scaffold KO:\n{r.stdout[-3000:]}\n{r.stderr[-2000:]}"
    assert "Aucun motif trouvé" not in r.stdout
    assert "avertissements" not in r.stdout
    assert not (tmp / "INITIALISE.py").exists()
    data = yaml.safe_load((tmp / "hub-app.yaml").read_text(encoding="utf-8"))
    assert data["metadata"]["slug"] == "doc-ia"
    assert data["metadata"]["name"] == "Doc IA"


def test_scaffold_profile_identical_to_template_defaults(tmp_path):
    """Fiche client identique aux défauts du gabarit : exit 0, certificat slug `doc-ia`."""
    tmp = tmp_path / "app"
    tmp.mkdir()
    _export_template(tmp)
    (tmp / "profile.json").write_text(json.dumps(_DEFAULTS_PROFILE), encoding="utf-8")
    r = subprocess.run(
        [sys.executable, "INITIALISE.py", "--profile", "profile.json", "--yes"],
        cwd=tmp, capture_output=True, text=True, timeout=180,
    )
    assert r.returncode == 0, f"scaffold KO:\n{r.stdout[-3000:]}\n{r.stderr[-2000:]}"
    assert "Aucun motif trouvé" not in r.stdout
    assert "avertissements" not in r.stdout
    assert not (tmp / "INITIALISE.py").exists()
    data = yaml.safe_load((tmp / "hub-app.yaml").read_text(encoding="utf-8"))
    assert data["metadata"]["slug"] == "doc-ia"
    assert data["metadata"]["name"] == "Doc IA"


def test_scaffold_demo_keeps_demo_content(tmp_path):
    """Mode --demo : scaffold OK, contenu de démonstration conservé."""
    tmp = tmp_path / "app"
    tmp.mkdir()
    _export_template(tmp)
    r = _scaffold(tmp, "--demo")
    assert r.returncode == 0, f"scaffold KO:\n{r.stdout[-3000:]}\n{r.stderr[-2000:]}"
    assert "Fichier non trouvé" not in r.stdout
    assert (tmp / "frontend" / "src" / "components" / "ExampleList.jsx").exists()
    data = yaml.safe_load((tmp / "hub-app.yaml").read_text(encoding="utf-8"))
    assert data["metadata"]["slug"] == "exemple-app"


# --- Liste blanche stricte : aucune option inconnue avalée en silence ---

# Fiche client minimale valide (champs requis par load_client_profile).
# Valeurs volontairement ≠ défauts du template (slug doc-ia, port 9045) :
# update_file() signale « Aucun motif trouvé » si les substitutions sont des identités.
_MINIMAL_PROFILE = {
    "format_version": "1.0",
    "app": {"slug": "profil-app", "name": "App Profil", "description": "App de test"},
    "client": {"name": "POULIDOR Test"},
    "license": {"quote_number": "TEST-2026-0001", "quote_date": "2026-12-03"},
    "hub": {"host": "192.0.2.11", "api_port": 8000, "frontend_port": 80},
    "ports": {"api": 9145, "frontend": 4350},
    "options": {"clean_demo": True},
}


def test_scaffold_rejects_backend_flag(tmp_path):
    """`--backend rust` rejeté avant toute écriture : pas d'app Python pour une demande Rust."""
    tmp = tmp_path / "app"
    tmp.mkdir()
    _export_template(tmp)
    r = _scaffold(tmp, "--backend", "rust")
    assert r.returncode == 1, f"option avalée:\n{r.stdout[-3000:]}\n{r.stderr[-2000:]}"
    assert "--backend" in r.stdout
    assert "create_app.sh" in r.stdout
    assert "✅ Initialisation terminée" not in r.stdout
    assert (tmp / "INITIALISE.py").is_file()
    assert not (tmp / ".env").exists()
    data = yaml.safe_load((tmp / "hub-app.yaml").read_text(encoding="utf-8"))
    assert data["metadata"]["slug"] == "doc-ia"


def test_scaffold_profile_rejects_backend_flag(tmp_path):
    """Chemin A (profil + --yes) : `--backend rust` rejeté, rien écrit, VERSION intacte."""
    tmp = tmp_path / "app"
    tmp.mkdir()
    _export_template(tmp)
    (tmp / "profile.json").write_text(json.dumps(_MINIMAL_PROFILE), encoding="utf-8")
    version_before = (tmp / "VERSION").read_text(encoding="utf-8")
    r = subprocess.run(
        [sys.executable, "INITIALISE.py", "--profile", "profile.json", "--yes",
         "--backend", "rust"],
        cwd=tmp, capture_output=True, text=True, timeout=180,
    )
    assert r.returncode == 1, f"option avalée:\n{r.stdout[-3000:]}\n{r.stderr[-2000:]}"
    assert "--backend" in r.stdout
    assert "create_app.sh" in r.stdout
    assert not (tmp / ".env").exists()
    assert (tmp / "VERSION").read_text(encoding="utf-8") == version_before
    assert (tmp / "INITIALISE.py").is_file()


def test_scaffold_rejects_unknown_option(tmp_path):
    """Option inconnue (`--tailwind`) : erreur explicite, pas de scaffold."""
    tmp = tmp_path / "app"
    tmp.mkdir()
    _export_template(tmp)
    r = _scaffold(tmp, "--tailwind")
    assert r.returncode == 1, f"option avalée:\n{r.stdout[-3000:]}\n{r.stderr[-2000:]}"
    assert "Option inconnue" in r.stdout


def test_scaffold_force_slug_backend_rust_rejected(tmp_path):
    """`--force-slug --backend rust` : `--backend` n'est jamais absorbé comme slug, message orienté."""
    tmp = tmp_path / "app"
    tmp.mkdir()
    _export_template(tmp)
    r = _scaffold(tmp, "--force-slug", "--backend", "rust")
    assert r.returncode == 1, f"option absorbée:\n{r.stdout[-3000:]}\n{r.stderr[-2000:]}"
    assert "--backend" in r.stdout
    assert "create_app.sh" in r.stdout
    assert not (tmp / ".env").exists()
    assert (tmp / "INITIALISE.py").is_file()


def test_scaffold_bare_force_slug_backend_rust_never_names_app(tmp_path):
    """Reproduction reviewer (sans nom d'app) : `--force-slug --backend rust --yes` ne doit
    jamais livrer une app « rust » (slug --backend) ni s'auto-détruire."""
    tmp = tmp_path / "app"
    tmp.mkdir()
    _export_template(tmp)
    r = subprocess.run(
        [sys.executable, "INITIALISE.py", "--force-slug", "--backend", "rust", "--yes"],
        cwd=tmp, capture_output=True, text=True, timeout=180,
    )
    assert r.returncode == 1, f"app nommée rust:\n{r.stdout[-3000:]}\n{r.stderr[-2000:]}"
    assert "--backend" in r.stdout
    assert "create_app.sh" in r.stdout
    assert not (tmp / ".env").exists()
    assert (tmp / "INITIALISE.py").is_file()
    data = yaml.safe_load((tmp / "hub-app.yaml").read_text(encoding="utf-8"))
    assert data["metadata"]["slug"] == "doc-ia"
    assert data["metadata"]["name"] == "Doc IA"
