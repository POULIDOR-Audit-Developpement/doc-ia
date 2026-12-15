"""BACKUP_DB : pg_dump → ./backups/<slug>-YYYYMMDD-HHMMSS.sql.gz"""
import sys
import gzip
import subprocess
from datetime import datetime
from _common import project_root, load_env, cyan, green, red


def main():
    env = load_env()
    slug = env.get("APP_SLUG", "app")
    pg_user = env.get("POSTGRES_USER", "app_user")
    pg_db = env.get("POSTGRES_DB", "app_db")
    backups_dir = project_root() / "backups"
    backups_dir.mkdir(exist_ok=True)
    ts = datetime.now().strftime("%Y%m%d-%H%M%S")
    out = backups_dir / f"{slug}-{ts}.sql.gz"
    cyan(f"→ Dump PostgreSQL → {out.name}")
    cmd = ["docker", "compose", "exec", "-T", "postgres",
           "pg_dump", "-U", pg_user, "-d", pg_db]
    proc = subprocess.Popen(cmd, cwd=str(project_root()),
                            stdout=subprocess.PIPE)
    try:
        with gzip.open(out, "wb") as gz:
            assert proc.stdout is not None
            for chunk in iter(lambda: proc.stdout.read(64 * 1024), b""):
                gz.write(chunk)
        rc = proc.wait()
    except Exception:
        proc.kill()
        raise
    if rc != 0:
        red(f"✗ pg_dump a échoué (code {rc})")
        out.unlink(missing_ok=True)
        sys.exit(rc)
    size_mb = out.stat().st_size / (1024 * 1024)
    green(f"✓ Backup créé: {out} ({size_mb:.2f} MB)")


if __name__ == "__main__":
    try:
        main()
    except Exception as e:
        red(f"✗ Erreur: {e}")
        sys.exit(1)
