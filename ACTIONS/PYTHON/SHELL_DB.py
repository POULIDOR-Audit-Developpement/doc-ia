"""SHELL_DB : psql dans le conteneur postgres."""
import sys
import subprocess
from _common import project_root, load_env, red


def main():
    env = load_env()
    pg_user = env.get("POSTGRES_USER", "app_user")
    pg_db = env.get("POSTGRES_DB", "app_db")
    subprocess.run(
        ["docker", "compose", "exec", "postgres", "psql", "-U", pg_user, "-d", pg_db],
        cwd=str(project_root())
    )


if __name__ == "__main__":
    try:
        main()
    except Exception as e:
        red(f"✗ Erreur: {e}")
        sys.exit(1)
