"""STOP : docker compose down."""
import sys
from _common import compose, green, red


def main():
    compose("down")
    green("✓ Stack arrêtée")


if __name__ == "__main__":
    try:
        main()
    except Exception as e:
        red(f"✗ Erreur: {e}")
        sys.exit(1)
