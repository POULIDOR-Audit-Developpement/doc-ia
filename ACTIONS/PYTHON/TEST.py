"""TEST : pytest dans le conteneur api. Args supplémentaires passés à pytest."""
import sys
import subprocess
from _common import project_root, red


def main():
    extra = sys.argv[1:]
    cmd = ["docker", "compose", "exec", "api", "python", "-m", "pytest", "-v", *extra]
    r = subprocess.run(cmd, cwd=str(project_root()))
    sys.exit(r.returncode)


if __name__ == "__main__":
    try:
        main()
    except Exception as e:
        red(f"✗ Erreur: {e}")
        sys.exit(1)
