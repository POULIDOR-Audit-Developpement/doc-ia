"""STATUS : docker compose ps + health check API."""
import sys
import urllib.request
import urllib.error
from _common import compose, load_env, green, red, yellow, cyan


def main():
    cyan("→ État des conteneurs")
    compose("ps")
    env = load_env()
    api_port = env.get("API_PORT", "9045")
    url = f"http://localhost:{api_port}/api/health"
    cyan(f"\n→ Health check : {url}")
    try:
        with urllib.request.urlopen(url, timeout=3) as r:
            body = r.read().decode("utf-8", errors="replace")
            if r.status == 200:
                green(f"✓ API healthy ({r.status})")
                print(body)
            else:
                yellow(f"⚠ API HTTP {r.status}")
                print(body)
    except urllib.error.URLError as e:
        red(f"✗ API injoignable: {e}")
    except Exception as e:
        red(f"✗ Erreur health check: {e}")


if __name__ == "__main__":
    try:
        main()
    except Exception as e:
        red(f"✗ Erreur: {e}")
        sys.exit(1)
