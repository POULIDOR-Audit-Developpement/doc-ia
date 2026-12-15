"""DELETE_DATA : docker compose down -v (DESTRUCTIF).
Confirmation : retaper APP_SLUG.
"""
import sys
from _common import compose, load_env, confirm_typed, red, yellow, green


def main():
    env = load_env()
    slug = env.get("APP_SLUG", "")
    if not slug:
        red("✗ Impossible de lire APP_SLUG dans .env")
        sys.exit(1)
    yellow(f"⚠  Cette action va SUPPRIMER les volumes Docker de '{slug}' :")
    yellow("   • postgres_data (toute la base de données)")
    yellow("   • uploads_data  (tous les fichiers uploadés)")
    if not confirm_typed(slug):
        red("✗ Annulé.")
        sys.exit(1)
    compose("down", "-v")
    green("✓ Volumes supprimés")


if __name__ == "__main__":
    try:
        main()
    except Exception as e:
        red(f"✗ Erreur: {e}")
        sys.exit(1)
