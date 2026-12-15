"""COMMIT : bump version + CHANGELOG.md + git commit.

Sources possibles du message de commit, dans l'ordre :
1. `-m/--message "..."`
2. variable d'environnement `AI_COMMIT_MESSAGE`
3. commande externe `AI_COMMIT_CMD` (reçoit le diff staged sur stdin)
4. saisie interactive
5. message fallback basé sur les fichiers modifiés

Exemples :
  python ACTIONS/PYTHON/COMMIT.py -m "feat: add billing page"
  python ACTIONS/PYTHON/COMMIT.py --minor -m "feat: add export module"
  AI_COMMIT_CMD='mods --format plain' python ACTIONS/PYTHON/COMMIT.py
"""
import os
import re
import sys
import tempfile
import subprocess
from datetime import datetime
from _common import project_root, green, red, yellow, cyan


MONTHS_FR = {
    1: "janvier", 2: "février", 3: "mars", 4: "avril",
    5: "mai", 6: "juin", 7: "juillet", 8: "août",
    9: "septembre", 10: "octobre", 11: "novembre", 12: "décembre",
}

CATEGORY_BY_TYPE = {
    "feat": "✨ Nouvelles fonctionnalités",
    "fix": "🐛 Corrections",
    "docs": "📝 Documentation",
    "refactor": "🔧 Modifications code",
    "perf": "🔧 Modifications code",
    "test": "🧪 Tests",
    "chore": "🔧 Modifications code",
    "build": "🔧 Modifications code",
    "ci": "🔧 Modifications code",
    "style": "🔧 Modifications code",
}


def usage():
    print("""Usage:
  COMMIT [-m "message"] [--patch|--minor|--major|--no-bump] [--no-stage] [--no-ai] [--dry-run] [--no-verify]

Par défaut :
  - stage tous les changements (`git add -A`)
  - génère/récupère le message si `-m` absent
  - incrémente VERSION en patch
  - alimente CHANGELOG.md avec le message final
  - synchronise les versions via scripts/bump_version.py
  - crée le commit Git

Variables IA optionnelles :
  AI_COMMIT_MESSAGE="feat: ..."        Message déjà généré par l'IA
  AI_COMMIT_CMD="commande ..."         Commande externe recevant le diff staged sur stdin
""")


def parse_args(argv):
    opts = {
        "messages": [],
        "bump": "patch",
        "stage": True,
        "use_ai": True,
        "dry_run": False,
        "no_verify": False,
    }
    i = 1
    while i < len(argv):
        arg = argv[i]
        if arg in ("-h", "--help"):
            usage()
            sys.exit(0)
        if arg in ("-m", "--message"):
            i += 1
            if i >= len(argv):
                red("✗ -m/--message nécessite une valeur")
                sys.exit(1)
            opts["messages"].append(argv[i])
        elif arg == "--patch":
            opts["bump"] = "patch"
        elif arg == "--minor":
            opts["bump"] = "minor"
        elif arg == "--major":
            opts["bump"] = "major"
        elif arg == "--no-bump":
            opts["bump"] = None
        elif arg == "--no-stage":
            opts["stage"] = False
        elif arg == "--no-ai":
            opts["use_ai"] = False
        elif arg == "--dry-run":
            opts["dry_run"] = True
        elif arg == "--no-verify":
            opts["no_verify"] = True
        else:
            red(f"✗ Argument inconnu: {arg}")
            usage()
            sys.exit(1)
        i += 1
    return opts


def git(*args, capture=False, check=True):
    return subprocess.run(
        ["git", *args],
        cwd=str(project_root()),
        capture_output=capture,
        text=True,
        check=check,
    )


def staged_has_changes() -> bool:
    return git("diff", "--cached", "--quiet", check=False).returncode != 0


def staged_diff_payload() -> str:
    stat = git("diff", "--cached", "--stat", capture=True).stdout
    names = git("diff", "--cached", "--name-status", capture=True).stdout
    patch = git("diff", "--cached", capture=True).stdout
    if len(patch) > 120000:
        patch = patch[:120000] + "\n\n[diff tronqué pour génération du message]"
    return (
        "Tu es un assistant de commit Git. Génère un message de commit clair, "
        "court, en anglais ou français selon le contexte, idéalement au format Conventional Commits.\n\n"
        "Contraintes : première ligne <= 72 caractères, corps optionnel, pas de markdown.\n\n"
        f"STAT:\n{stat}\n\nFILES:\n{names}\n\nDIFF:\n{patch}\n"
    )


def clean_ai_message(raw: str) -> str:
    msg = raw.strip()
    if not msg:
        return ""
    msg = re.sub(r"^```[a-zA-Z0-9_-]*\n", "", msg)
    msg = re.sub(r"\n```$", "", msg)
    msg = re.sub(r"^(commit message|message de commit)\s*:\s*", "", msg, flags=re.I)
    return msg.strip().strip('"').strip("'")


def ai_message_from_command(payload: str) -> str | None:
    cmd = os.environ.get("AI_COMMIT_CMD", "").strip()
    if not cmd:
        return None
    cyan(f"→ Génération du message via AI_COMMIT_CMD: {cmd}")
    result = subprocess.run(
        cmd,
        cwd=str(project_root()),
        input=payload,
        capture_output=True,
        text=True,
        shell=True,
    )
    if result.returncode != 0:
        yellow("⚠ AI_COMMIT_CMD a échoué, fallback interactif/fichiers.")
        if result.stderr.strip():
            print(result.stderr.strip())
        return None
    return clean_ai_message(result.stdout)


def fallback_message() -> str:
    files = [line.strip() for line in git("diff", "--cached", "--name-only", capture=True).stdout.splitlines() if line.strip()]
    if not files:
        return "chore: update project"
    if len(files) == 1:
        return f"chore: update {files[0]}"
    return f"chore: update {len(files)} files"


def resolve_commit_message(opts) -> str:
    if opts["messages"]:
        return clean_ai_message("\n\n".join(opts["messages"]))
    env_message = os.environ.get("AI_COMMIT_MESSAGE", "").strip()
    if env_message:
        cyan("→ Message récupéré depuis AI_COMMIT_MESSAGE")
        return clean_ai_message(env_message)
    if opts["use_ai"]:
        generated = ai_message_from_command(staged_diff_payload())
        if generated:
            return generated
    if sys.stdin.isatty():
        try:
            typed = input("Message de commit (Entrée = fallback automatique): ").strip()
        except (EOFError, KeyboardInterrupt):
            typed = ""
        if typed:
            return clean_ai_message(typed)
    return fallback_message()


def read_version() -> str:
    version_file = project_root() / "VERSION"
    if not version_file.exists():
        return "0.0.0"
    return version_file.read_text(encoding="utf-8").strip()


def bump_version(current: str, bump_type: str | None) -> str:
    if bump_type is None:
        return current
    match = re.match(r"^(\d+)\.(\d+)\.(\d+)$", current)
    if not match:
        red(f"✗ Version invalide dans VERSION: {current}")
        sys.exit(1)
    major, minor, patch = map(int, match.groups())
    if bump_type == "major":
        return f"{major + 1}.0.0"
    if bump_type == "minor":
        return f"{major}.{minor + 1}.0"
    return f"{major}.{minor}.{patch + 1}"


def changelog_category(message: str) -> str:
    subject = first_subject_line(message)
    match = re.match(r"^([a-zA-Z]+)(\([^)]+\))?!?:\s+", subject)
    if not match:
        return "📝 Modifications"
    return CATEGORY_BY_TYPE.get(match.group(1).lower(), "📝 Modifications")


def first_subject_line(message: str) -> str:
    for line in message.splitlines():
        line = line.strip()
        if line:
            return line
    return "chore: update project"


def changelog_summary(message: str) -> str:
    subject = first_subject_line(message)
    subject = re.sub(r"^[a-zA-Z]+(\([^)]+\))?!?:\s+", "", subject).strip()
    return subject[:1].upper() + subject[1:] if subject else "Mise à jour du projet"


def today_fr() -> str:
    now = datetime.now()
    return f"{now.day} {MONTHS_FR[now.month]} {now.year}"


def add_entry_to_existing_version(content: str, version: str, category: str, bullet: str) -> str | None:
    section_match = re.search(rf"(## \[{re.escape(version)}\].*?)(?=\n---\n\n## \[|\n## \[|\Z)", content, flags=re.S)
    if not section_match:
        return None
    section = section_match.group(1)
    if bullet in section:
        return content
    header = f"### {category}"
    if header in section:
        new_section = section.replace(header, f"{header}\n\n{bullet}", 1)
    else:
        new_section = section.rstrip() + f"\n\n{header}\n\n{bullet}\n"
    return content[:section_match.start(1)] + new_section + content[section_match.end(1):]


def insert_new_changelog_section(content: str, section: str) -> str:
    unreleased = re.search(r"(## \[Unreleased\].*?\n---\n\n)", content, flags=re.S)
    if unreleased:
        return content[:unreleased.end(1)] + section + content[unreleased.end(1):]
    marker = "\n---\n\n"
    if marker in content:
        index = content.index(marker) + len(marker)
        return content[:index] + section + content[index:]
    return content.rstrip() + "\n\n" + section.rstrip() + "\n"


def update_changelog(version: str, message: str) -> None:
    changelog = project_root() / "CHANGELOG.md"
    if not changelog.exists():
        changelog.write_text("# Changelog\n\n---\n\n", encoding="utf-8")
    content = changelog.read_text(encoding="utf-8")
    category = changelog_category(message)
    bullet = f"- {changelog_summary(message)}"
    updated = add_entry_to_existing_version(content, version, category, bullet)
    if updated is None:
        section = f"## [{version}] - {today_fr()}\n\n### {category}\n\n{bullet}\n\n---\n\n"
        updated = insert_new_changelog_section(content, section)
    changelog.write_text(updated, encoding="utf-8")
    green(f"✓ CHANGELOG.md alimenté pour {version}")


def sync_version(bump_type: str | None) -> None:
    script = project_root() / "scripts" / "bump_version.py"
    if not script.exists():
        yellow("⚠ scripts/bump_version.py introuvable, VERSION/CHANGELOG seuls seront utilisés")
        return
    args = [sys.executable, str(script)]
    if bump_type is not None:
        args.append(bump_type)
    cyan(f"→ Synchronisation version: {' '.join(args)}")
    subprocess.run(args, cwd=str(project_root()), check=True)


def commit_with_message(message: str, no_verify: bool) -> int:
    commit_file = tempfile.NamedTemporaryFile("w", encoding="utf-8", delete=False)
    try:
        commit_file.write(message.strip() + "\n")
        commit_file.close()
        cmd = ["git", "commit", "-F", commit_file.name]
        if no_verify:
            cmd.append("--no-verify")
        return subprocess.run(cmd, cwd=str(project_root())).returncode
    finally:
        try:
            os.unlink(commit_file.name)
        except OSError:
            pass


def main():
    opts = parse_args(sys.argv)
    root = project_root()
    if not (root / ".git").exists():
        red("✗ Ce dossier n'est pas un dépôt Git")
        sys.exit(1)
    if opts["stage"]:
        cyan("→ Stage de tous les changements (git add -A)")
        git("add", "-A")
    if not staged_has_changes():
        red("✗ Aucun changement staged à committer")
        sys.exit(1)

    message = resolve_commit_message(opts)
    current_version = read_version()
    next_version = bump_version(current_version, opts["bump"])

    cyan("\nMessage de commit retenu:")
    print(message)
    cyan(f"\nVersion: {current_version} -> {next_version}")

    if opts["dry_run"]:
        yellow("--dry-run actif : aucun fichier modifié, aucun commit créé.")
        return

    update_changelog(next_version, message)
    sync_version(opts["bump"])
    git("add", "-A")

    rc = commit_with_message(message, opts["no_verify"])
    if rc != 0:
        red(f"✗ git commit a échoué (code {rc})")
        sys.exit(rc)
    green(f"✓ Commit créé pour la version {next_version}")


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as e:
        red(f"✗ Commande échouée: {e}")
        sys.exit(e.returncode or 1)
    except Exception as e:
        red(f"✗ Erreur: {e}")
        sys.exit(1)
