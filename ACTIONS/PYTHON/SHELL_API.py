"""SHELL_API : ouvre un shell dans le conteneur api (bash, fallback sh)."""
import sys
import subprocess
from _common import project_root, red


def main():
    root = str(project_root())
    for shell in ("bash", "sh"):
        r = subprocess.run(
            ["docker", "compose", "exec", "api", "which", shell],
            cwd=root, capture_output=True, text=True
        )
        if r.returncode == 0:
            subprocess.run(["docker", "compose", "exec", "api", shell], cwd=root)
            return
    red("✗ Aucun shell trouvé dans le conteneur api")
    sys.exit(1)


if __name__ == "__main__":
    try:
        main()
    except Exception as e:
        red(f"✗ Erreur: {e}")
        sys.exit(1)
