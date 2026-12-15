"""RESTART [--fe|--be] : docker compose restart [service]."""
import sys
from _common import compose, parse_service, green, red, cyan


def main():
    svc = parse_service(sys.argv)
    if svc:
        cyan(f"→ Redémarrage du service '{svc}'")
        compose("restart", svc)
    else:
        cyan("→ Redémarrage de tous les services")
        compose("restart")
    green("✓ Redémarrage terminé")


if __name__ == "__main__":
    try:
        main()
    except Exception as e:
        red(f"✗ Erreur: {e}")
        sys.exit(1)
