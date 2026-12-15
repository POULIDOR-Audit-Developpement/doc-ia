"""START : down complet puis build + up -d.
Avec --fe / --be : down complet puis build + up -d --no-deps du service ciblé.
"""
import sys
from _common import compose, parse_service, ensure_env_sync, cyan, green, red


def main():
    svc = parse_service(sys.argv)
    cyan("→ Arrêt complet de la stack")
    compose("down")
    cyan("→ Synchronisation du .env (allocation ports Hub si besoin)")
    ensure_env_sync()
    if svc:
        cyan(f"→ Build du service '{svc}' uniquement")
        compose("build", svc)
        cyan(f"→ Démarrage du service '{svc}' (--no-deps)")
        compose("up", "-d", "--no-deps", svc)
    else:
        cyan("→ Build de toutes les images")
        compose("build")
        cyan("→ Démarrage de la stack complète")
        compose("up", "-d")
    green("✓ Démarrage terminé")


if __name__ == "__main__":
    try:
        main()
    except Exception as e:
        red(f"✗ Erreur: {e}")
        sys.exit(1)
