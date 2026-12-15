"""LOGS [--fe|--be|--db] : suit les logs (-f par défaut en TTY)."""
import sys
from _common import compose, parse_logs_target, has_flag, red


def main():
    target = parse_logs_target(sys.argv)
    follow = has_flag(sys.argv, "-f", "--follow") or sys.stdout.isatty()
    args = ["logs"]
    if follow:
        args.append("-f")
    args.extend(["--tail", "200"])
    if target:
        args.append(target)
    try:
        compose(*args)
    except KeyboardInterrupt:
        print()


if __name__ == "__main__":
    try:
        main()
    except Exception as e:
        red(f"✗ Erreur: {e}")
        sys.exit(1)
