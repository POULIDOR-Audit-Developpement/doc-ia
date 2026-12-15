"""
Helpers partagés par tous les scripts d'action.

Tous les scripts sous ACTIONS/PYTHON/ supposent que ce module existe.
La racine du projet est ACTIONS/PYTHON/<X>.py -> remonter 2 niveaux.
"""
import os
import sys
import subprocess
from pathlib import Path


def project_root() -> Path:
    return Path(__file__).resolve().parents[2]


def load_env() -> dict:
    """Charge .env (clé=valeur) en dictionnaire. Pas de substitution."""
    env_path = project_root() / ".env"
    result = {}
    if not env_path.exists():
        return result
    for line in env_path.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line or line.startswith("#") or "=" not in line:
            continue
        key, _, value = line.partition("=")
        result[key.strip()] = value.strip().strip('"').strip("'")
    return result


def compose(*args, check=True, capture=False) -> subprocess.CompletedProcess:
    """Lance `docker compose <args>` depuis la racine du projet."""
    cmd = ["docker", "compose", *args]
    print(f"\n\033[96m$ {' '.join(cmd)}\033[0m")
    return subprocess.run(
        cmd,
        cwd=str(project_root()),
        check=check,
        capture_output=capture,
        text=True if capture else None,
    )


def parse_service(argv) -> str | None:
    """Retourne 'api', 'frontend' ou None selon les flags --fe / --be."""
    for a in argv[1:]:
        if a in ("--fe", "-fe", "--frontend"):
            return "frontend"
        if a in ("--be", "-be", "--backend", "--api"):
            return "api"
    return None


def parse_logs_target(argv) -> str | None:
    """Retourne 'api', 'frontend', 'postgres' ou None."""
    for a in argv[1:]:
        if a in ("--fe", "-fe", "--frontend"):
            return "frontend"
        if a in ("--be", "-be", "--backend", "--api"):
            return "api"
        if a in ("--db", "-db", "--postgres"):
            return "postgres"
    return None


def has_flag(argv, *flags) -> bool:
    return any(a in flags for a in argv[1:])


def set_env_var(env_path, key, value) -> bool:
    """Écrit key=value dans le .env (remplace ou ajoute). True si modifié."""
    env_path = Path(env_path)
    lines = env_path.read_text(encoding="utf-8").splitlines() if env_path.exists() else []
    new_line = f"{key}={value}"
    for i, line in enumerate(lines):
        if line.startswith(f"{key}="):
            if line == new_line:
                return False
            lines[i] = new_line
            env_path.write_text("\n".join(lines) + "\n", encoding="utf-8")
            return True
    lines.append(new_line)
    env_path.write_text("\n".join(lines) + "\n", encoding="utf-8")
    return True


def sync_https_port(env_path) -> bool:
    """Recalcule FRONTEND_HTTPS_PORT = FRONTEND_PORT + 1 (no-op si port absent/vide)."""
    frontend_port = load_env().get("FRONTEND_PORT", "").strip()
    if not frontend_port.isdigit():
        return False
    return set_env_var(env_path, "FRONTEND_HTTPS_PORT", str(int(frontend_port) + 1))


def ensure_env_sync() -> None:
    """Synchronise le .env avant tout build/up (équivalent de `make sync-env`).

    - sync_hub_host.py --quiet : découverte du Hub (best-effort, non bloquant)
    - allocate_ports.py        : allocation ports/subnet par le Hub si absents (bloquant)
    - FRONTEND_HTTPS_PORT      : recalculé = FRONTEND_PORT + 1
    """
    root = project_root()
    env_path = root / ".env"
    if not env_path.exists():
        red("✗ .env introuvable — copiez .env.example vers .env puis relancez.")
        sys.exit(1)
    actions = root / "ACTIONS" / "PYTHON"
    subprocess.run(
        [sys.executable, str(actions / "sync_hub_host.py"), "--quiet"],
        cwd=str(root), capture_output=True, text=True,
    )
    result = subprocess.run(
        [sys.executable, str(actions / "allocate_ports.py")],
        cwd=str(root),
    )
    if result.returncode != 0:
        red("✗ Allocation des ports auprès du Hub échouée — démarrage annulé.")
        sys.exit(result.returncode or 1)
    sync_https_port(env_path)


def confirm_typed(expected: str) -> bool:
    """Demande à l'utilisateur de retaper `expected` pour confirmer."""
    print(f"\n\033[91m⚠  Action destructive — tapez '{expected}' pour confirmer (sinon Entrée pour annuler):\033[0m")
    try:
        answer = input("> ").strip()
    except (EOFError, KeyboardInterrupt):
        return False
    return answer == expected


def red(msg): print(f"\033[91m{msg}\033[0m")
def green(msg): print(f"\033[92m{msg}\033[0m")
def yellow(msg): print(f"\033[93m{msg}\033[0m")
def cyan(msg): print(f"\033[96m{msg}\033[0m")
