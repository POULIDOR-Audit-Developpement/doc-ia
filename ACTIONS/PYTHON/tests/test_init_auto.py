# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""Tests pour le mode auto de INITIALISE.py."""
import sys
import pytest
from pathlib import Path

# Ajouter ACTIONS/PYTHON au path pour importer INITIALISE
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import INITIALISE
from INITIALISE import slugify, detect_host_ip, parse_cli_options, collect_app_info_auto


class TestSlugify:
    def test_simple_name(self):
        assert slugify("Gestion des Factures") == "gestion-des-factures"

    def test_accents_removed(self):
        assert slugify("Éléments à traiter") == "elements-a-traiter"

    def test_leading_trailing_spaces(self):
        assert slugify("  Ça marche !  ") == "ca-marche"

    def test_min_length_enforced(self):
        with pytest.raises(ValueError, match=r"Le slug g[ée]n[ée]r[ée].*invalide"):
            slugify("AB")  # 2 caractères après slugify → trop court

    def test_valid_slug_regex(self):
        import re
        slug = slugify("Mon App")
        assert re.match(r'^[a-z][a-z0-9-]*[a-z0-9]$', slug)
        assert len(slug) >= 3

    def test_consecutive_hyphens_reduced(self):
        assert slugify("a   b---c") == "a-b-c"


class TestDetectHostIp:
    def test_returns_string(self):
        ip = detect_host_ip()
        assert isinstance(ip, str)
        assert len(ip) > 0

    def test_returns_valid_format_or_fallback(self):
        ip = detect_host_ip()
        # soit une IP valide, soit le fallback
        import re
        assert re.match(r'^\d{1,3}\.\d{1,3}\.\d{1,3}\.\d{1,3}$', ip) or ip == "192.0.2.11"


class TestParseCliOptions:
    def test_auto_mode_with_name(self):
        opts = parse_cli_options(["Gestion des Factures"])
        assert opts["app_name"] == "Gestion des Factures"
        assert opts["interactive"] is False
        assert opts["profile_path"] is None

    def test_auto_mode_with_name_and_demo(self):
        opts = parse_cli_options(["Gestion des Factures", "--demo"])
        assert opts["app_name"] == "Gestion des Factures"
        assert "--demo" in opts["args"]

    def test_interactive_flag(self):
        opts = parse_cli_options(["--interactive"])
        assert opts["interactive"] is True
        assert opts["app_name"] is None

    def test_profile_mode(self):
        opts = parse_cli_options(["--profile", "/tmp/fake.json"])
        assert opts["profile_path"] == Path("/tmp/fake.json")
        assert opts["app_name"] is None

    def test_no_args_falls_to_interactive(self):
        opts = parse_cli_options([])
        assert opts["app_name"] is None
        assert opts["interactive"] is False
        assert opts["profile_path"] is None

    def test_parse_tool_flag(self):
        """`--tool` (mode auto) : opt-in pour une application outil, clé `tool` du parsing."""
        opts = parse_cli_options(["Mon Outil", "--tool"])
        assert opts["tool"] is True
        assert opts["app_name"] == "Mon Outil"

    def test_tool_flag_absent_defaults_to_false(self):
        opts = parse_cli_options(["Mon App"])
        assert opts["tool"] is False


class TestParseCliOptionsStrict:
    """Liste blanche stricte : aucune option inconnue n'est avalée en silence."""

    @pytest.mark.parametrize("flag", [
        "--backend", "--be", "-be", "--api", "--frontend", "--fe", "-fe",
    ])
    def test_backend_selector_flags_raise_oriented_error(self, flag):
        """Les sélecteurs de service du générateur v2 sont rejetés avec une orientation."""
        with pytest.raises(ValueError) as ei:
            parse_cli_options(["--profile", "/tmp/fake.json", "--yes", flag, "rust"])
        message = str(ei.value)
        assert flag in message
        assert "create_app.sh" in message
        assert "--backend rust" in message
        assert "HUBsocle/INITIALISE.py" in message

    def test_backend_flag_never_becomes_app_name(self):
        """`--backend rust` (sans --profile) ne doit jamais créer une app nommée « rust »."""
        with pytest.raises(ValueError, match="--backend"):
            parse_cli_options(["--backend", "rust"])

    def test_backend_flag_equals_form_rejected(self):
        with pytest.raises(ValueError, match="--backend"):
            parse_cli_options(["--backend=rust"])

    @pytest.mark.parametrize("flag", ["--tailwind", "-x", "--nonsense"])
    def test_unknown_option_rejected(self, flag):
        with pytest.raises(ValueError, match="Option inconnue"):
            parse_cli_options(["Mon App", flag])

    def test_extra_positional_rejected(self):
        with pytest.raises(ValueError, match="positionnel"):
            parse_cli_options(["Mon App", "extra"])

    def test_whitelist_still_accepted(self):
        """Chemin A inchangé : --profile / -y / --clean / --demo / --force-slug passent."""
        opts = parse_cli_options([
            "--profile", "/tmp/fake.json", "-y", "--clean", "--demo", "--force-slug", "mon-slug",
        ])
        assert opts["profile_path"] == Path("/tmp/fake.json")
        assert opts["assume_yes"] is True
        assert opts["app_name"] is None
        assert opts["args"] == ["--clean", "--demo", "--force-slug", "mon-slug"]

    def test_main_returns_1_before_any_write_on_backend_flag(self, tmp_path, monkeypatch, capsys):
        """Le rejet remonte en exit 1 sur stdout, avant tout accès disque."""
        monkeypatch.chdir(tmp_path)
        monkeypatch.setattr(
            sys, "argv",
            ["INITIALISE.py", "--profile", "/tmp/fake.json", "--yes", "--backend", "rust"],
        )
        assert INITIALISE.main() == 1
        out = capsys.readouterr().out
        assert "--backend" in out
        assert "create_app.sh" in out
        assert list(tmp_path.iterdir()) == []

    @pytest.mark.parametrize("help_flag", ["--help", "-h"])
    def test_help_prints_usage_and_exits_0(self, tmp_path, monkeypatch, capsys, help_flag):
        """`-h`/`--help` affiche l'usage et sort en 0, sans lancer le mode interactif."""
        monkeypatch.chdir(tmp_path)
        monkeypatch.setattr(sys, "argv", ["INITIALISE.py", help_flag])
        with pytest.raises(SystemExit) as ei:
            INITIALISE.main()
        assert ei.value.code in (0, None)
        out = capsys.readouterr().out
        assert "--profile" in out
        assert "--force-slug" in out
        assert "--tool" in out

    def test_unknown_option_message_lists_help(self):
        """Le rejet d'une option inconnue énumère les options acceptées, `-h/--help` compris."""
        with pytest.raises(ValueError, match="Option inconnue") as ei:
            parse_cli_options(["Mon App", "--nonsense"])
        for accepted in ("-h/--help", "--profile", "--force-slug", "--tool", "--clean", "--demo"):
            assert accepted in str(ei.value)

    @pytest.mark.parametrize("argv", [
        ["--profile", "/tmp/fake.json", "--tool"],  # --profile (fiche client)
        ["--interactive", "--tool"],                 # --interactive
        ["--tool"],                                  # sans nom positionnel
    ], ids=["profile", "interactive", "sans-nom"])
    def test_tool_rejected_with_profile_or_interactive(self, argv):
        """`--tool` hors mode auto (profil, interactif, sans nom d'app) : refus explicite, jamais avalé."""
        with pytest.raises(ValueError, match="n'est utilisable qu'en mode auto"):
            parse_cli_options(argv)

    def test_force_slug_backend_rust_rejected(self):
        """Reproduction reviewer : `--force-slug` ne doit jamais absorber `--backend` comme slug."""
        with pytest.raises(ValueError) as ei:
            parse_cli_options(["--force-slug", "--backend", "rust", "--yes"])
        assert "--backend" in str(ei.value)
        assert "create_app.sh" in str(ei.value)

    def test_profile_backend_rust_rejected_oriente(self):
        """`--profile --backend rust` : rejet orienté vers `--backend`, pas « positionnel inattendu »."""
        with pytest.raises(ValueError) as ei:
            parse_cli_options(["--profile", "--backend", "rust", "--yes"])
        assert "--backend" in str(ei.value)
        assert "create_app.sh" in str(ei.value)

    def test_profile_dash_value_rejected(self):
        """`--profile`/`--force-slug` n'absorbent jamais une valeur commençant par '-'."""
        with pytest.raises(ValueError, match="attend un chemin"):
            parse_cli_options(["--profile", "--help"])
        with pytest.raises(ValueError, match="attend un slug"):
            parse_cli_options(["--force-slug", "-h"])

    def test_force_slug_empty_value_rejected(self):
        """`--force-slug ""` : valeur refusée dès le parsing, jamais avalée."""
        with pytest.raises(ValueError, match="attend un slug non vide"):
            parse_cli_options(["Mon App", "--force-slug", ""])


class TestValidateSlug:
    @pytest.mark.parametrize("slug", ["foo\n", "foo\r", "foo\r\n", "foo\nbar"])
    def test_newline_rejected(self, slug):
        """`$` matche avant un saut de ligne final : `foo\\n` doit être refusé (fullmatch)."""
        assert INITIALISE.validate_slug(slug) is False

    @pytest.mark.parametrize("slug", ["mon-app", "ab9", "abc", "a-b-9"])
    def test_valid_slug_accepted(self, slug):
        assert INITIALISE.validate_slug(slug) is True


class TestCollectAppInfoAuto:
    def test_returns_expected_config(self):
        config = collect_app_info_auto("Gestion des Factures", clean_demo=True)
        assert config["APP_SLUG"] == "gestion-des-factures"
        assert config["APP_NAME"] == "Gestion des Factures"
        assert config["APP_DESCRIPTION"] == "Application Gestion des Factures"
        assert config["API_PORT"] == ""
        assert config["FRONTEND_PORT"] == ""
        assert config["HUB_API_PORT"] == "8000"
        assert config["HUB_FRONTEND_PORT"] == "80"
        assert config["CLEAN_DEMO"] is True
        assert config["APP_KIND"] == "business"
        assert config["APP_KIND_LABEL"] == "Application métier"

    def test_auto_tool_flag_sets_tool_kind(self):
        """`tool=True` (CLI `--tool`) : application outil, certificat Hub `spec.type: tool`."""
        config = collect_app_info_auto("Mon Outil", tool=True)
        assert config["APP_KIND"] == "tool"
        assert config["APP_KIND_LABEL"] == "Application outil"

    def test_demo_mode(self):
        config = collect_app_info_auto("Test App", clean_demo=False)
        assert config["CLEAN_DEMO"] is False

    def test_force_slug_overrides_auto(self):
        config = collect_app_info_auto("Gestion des Factures", force_slug="my-custom-slug")
        assert config["APP_SLUG"] == "my-custom-slug"

    def test_force_slug_rescues_invalid_name(self):
        """--force-slug doit fonctionner même si le nom produit un slug invalide (< 3 car)."""
        config = collect_app_info_auto("AB", force_slug="ab-app")
        assert config["APP_SLUG"] == "ab-app"

    @pytest.mark.parametrize("bad_slug", ["Bad_Slug", "ab", "a_b", "foo\n"])
    def test_auto_force_slug_invalid_rejected(self, bad_slug):
        """`--force-slug` hors contrat Hub (majuscule/underscore, moins de 3 car., saut de ligne) : refus, jamais avalé."""
        with pytest.raises(ValueError, match="Le slug forcé est invalide"):
            collect_app_info_auto("Mon App", force_slug=bad_slug)

    def test_auto_force_slug_empty_rejected(self):
        """`--force-slug ""` : valeur refusée, jamais avalée (ne retombe pas sur le slug du nom)."""
        with pytest.raises(ValueError, match="attend un slug non vide"):
            collect_app_info_auto("Mon App", force_slug="")


class TestAppNameForbiddenCharacters:
    """Le nom du mode auto est injecté tel quel dans des littéraux Python des tests
    backend générés (update_backend_tests_identity) : un guillemet double, un
    antislash ou un saut de ligne y mettent l'app en SyntaxError (`make test` KO).
    """

    @pytest.mark.parametrize("name", ['Mon "App"', "Mon \\ App", "Mon\nApp", "Mon\rApp"])
    def test_app_name_with_quote_backslash_or_newline_rejected(self, name):
        with pytest.raises(ValueError, match="nom de l'application"):
            collect_app_info_auto(name)
        # Même refus au parsing : erreur sur stdout, exit 1, avant toute écriture.
        with pytest.raises(ValueError, match="nom de l'application"):
            parse_cli_options([name])

    @pytest.mark.parametrize("name", ["Gestion : factures", "[Démo] App", "App #1", "L'Atelier d'Élodie"])
    def test_auto_mode_still_accepts_other_names(self, name):
        """Seuls ces caractères sont refusés : les noms à risque YAML restent admis (certificat échappé)."""
        assert collect_app_info_auto(name)["APP_NAME"] == name

    def test_interactive_mode_is_not_affected(self):
        """`--interactive` (nom positionnel ignoré) : pas de refus au parsing."""
        opts = parse_cli_options(['Mon "App"', "--interactive"])
        assert opts["interactive"] is True
