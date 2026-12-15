"""UPDATE : git pull --ff-only puis build + up -d."""
import sys
import subprocess
from _common import project_root, compose, ensure_env_sync, cyan, green, red, yellow


def main():
    root = project_root()
    cyan("→ Vérification de l'état Git")
    status = subprocess.run(["git", "status", "--porcelain"], cwd=str(root),
                            capture_output=True, text=True, check=True)
    if status.stdout.strip():
        red("✗ Working tree non propre, abort. Committez ou stashez d'abord.")
        print(status.stdout)
        sys.exit(1)
    cyan("→ git pull --ff-only")
    r = subprocess.run(["git", "pull", "--ff-only"], cwd=str(root))
    if r.returncode != 0:
        red("✗ git pull a échoué (conflits ou non fast-forward).")
        sys.exit(1)
    cyan("→ Synchronisation du .env (allocation ports Hub si besoin)")
    ensure_env_sync()
    cyan("→ Build des images")
    compose("build")
    cyan("→ Up -d")
    compose("up", "-d")
    green("✓ Mise à jour terminée")


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as e:
        red(f"✗ Commande échouée: {e}")
        sys.exit(e.returncode or 1)
    except Exception as e:
        red(f"✗ Erreur: {e}")
        sys.exit(1)
