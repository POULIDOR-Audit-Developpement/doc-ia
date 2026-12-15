# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""Tests processor text-v1 — parité processor.rs (pipeline, checkpoints
d'annulation, retries conditionnels, taxonomie ProcessorError, cap prompt
0.8.1). Le client Ollama est un double de test injecté dans l'AppState."""
import asyncio
import dataclasses
import logging

import pytest

import processor
import settings as settings_mod
from config import Config
from ollama import LlmOptions, OllamaDelai, OllamaReseau, OllamaReponse, OllamaStatut
from state import AppState, CancellationToken
from tests.pdf_fixture import build_pdf


def _lignes(texte, largeur=40):
    return [texte[i:i+largeur] for i in range(0, len(texte), largeur)]

LLM_OK = {
    "classification": [{"code": "contrat", "confidence": 0.9, "alternates": []}],
    "fields": {"titre": {"value": "Le contrat", "confidence": 0.8}},
    "warnings": [],
}

TEXTE_LONG = "Bonjour DOCIA " * 30  # 420 chars > seuil 200


@pytest.fixture
def app_state():
    cfg = Config.from_env()
    state = AppState.from_config(cfg)
    fake = FakeOllama()
    fake.chat_v_result = lambda: LLM_OK
    state.ollama = fake
    state.fake_ollama = fake
    return state


class FakeOllama:
    """Double de test : enregistre les appels, comportement piloté par test."""

    def __init__(self):
        self.calls_chat_v = []
        self.calls_chat = []
        self.calls_loaded = 0
        self.chat_v_result = lambda: LLM_OK  # callable ou exception
        self.chat_result = lambda: LLM_OK
        self.loaded_result = lambda: []

    async def chat_json_v(self, system, user, images, opts):
        self.calls_chat_v.append((system, user, images, opts))
        result = self.chat_v_result()
        if isinstance(result, Exception):
            raise result
        return result

    async def chat_json(self, system, user, opts=None):
        self.calls_chat.append((system, user))
        result = self.chat_result()
        if isinstance(result, Exception):
            raise result
        return result

    async def list_loaded(self):
        self.calls_loaded += 1
        result = self.loaded_result()
        if isinstance(result, Exception):
            raise result
        return result


def _source_pdf(tmp_path, text="Bonjour DOCIA " * 30):
    p = tmp_path / "source.pdf"
    p.write_bytes(build_pdf([_lignes(text)]))
    return p


async def _retourne_none():
    return None


def test_texte_insuffisant_sans_llm(app_state, tmp_path, monkeypatch):
    """Sous le seuil ET SANS image (rasterisation échouée) → propositions
    vides + warning, AUCUN appel LLM (jamais d'invention)."""
    source = tmp_path / "vide.pdf"
    source.write_bytes(build_pdf([["x"]]))  # pdftotext → quasi vide
    app_state.settings = dataclasses.replace(app_state.settings, min_text_chars=1000)
    monkeypatch.setattr(
        processor, "first_page_image", lambda *a, **k: _retourne_none()
    )
    app_state.fake_ollama.chat_v_result = lambda: (_ for _ in ()).throw(AssertionError("LLM ne doit pas être appelé"))

    result, texte = asyncio.run(
        processor.process(app_state, "a1", _profil(), source, None)
    )
    assert result["warnings"] == ["texte_insuffisant"]
    assert result["classification"] == []
    assert app_state.fake_ollama.calls_chat_v == []


def _profil():
    return {
        "categories": [{"code": "contrat", "label": "Contrats", "description": None}],
        "fields": [{"name": "titre", "type": "text", "description": None}],
        "locale": None,
    }


def test_format_non_supporte_skipped(app_state, tmp_path):
    from processor import ProcessorSkipped

    source = tmp_path / "doc.bin"
    source.write_bytes(b"PK\x03\x04" + b"0" * 64)
    with pytest.raises(ProcessorSkipped) as excinfo:
        asyncio.run(processor.process(app_state, "a1", _profil(), source, None))
    assert excinfo.value.reason == "format_non_supporte"


def test_vision_4xx_fallback_texte_seul(app_state, tmp_path, caplog):
    """Refus 4xx du modèle sur l'appel multimodal → retry UNE FOIS texte
    seul (chat_json), warning de log exact."""
    source = _source_pdf(tmp_path)
    fake = app_state.fake_ollama
    fake.chat_v_result = lambda: OllamaStatut(422, "vision refusée")
    fake.chat_result = lambda: LLM_OK

    with caplog.at_level(logging.WARNING, logger="docia.processor"):
        result, texte = asyncio.run(
            processor.process(app_state, "a1", _profil(), source, None)
        )
    assert "vision refusée par le modèle (HTTP 422) — retry texte seul" in caplog.text
    assert len(fake.calls_chat) == 1          # UN SEUL retry texte seul
    assert result["classification"][0]["code"] == "contrat"


def test_timeout_sonde_chargee_retry_accorde(app_state, tmp_path, caplog):
    source = _source_pdf(tmp_path)
    fake = app_state.fake_ollama
    fake.chat_v_result = lambda: LLM_OK
    etape = {"n": 0}

    def chat_v_avec_timeout_premier():
        etape["n"] += 1
        if etape["n"] == 1:
            raise OllamaDelai()
        return LLM_OK

    fake.chat_v_result = chat_v_avec_timeout_premier
    fake.loaded_result = lambda: [{"name": "docia-llm:latest", "size_vram": 1}]

    with caplog.at_level(logging.WARNING, logger="docia.processor"):
        result, _ = asyncio.run(
            processor.process(app_state, "a1", _profil(), source, None)
        )
    assert "timeout LLM mais modèle désormais chargé — retry accordé (1 fois)" in caplog.text
    assert fake.calls_loaded == 1
    assert len(fake.calls_chat_v) == 2        # UN SEUL retry (le 2e passe)
    assert result["classification"][0]["code"] == "contrat"


def test_timeout_sonde_modele_absent_fatal_exact(app_state, tmp_path):
    from processor import ProcessorFatal

    source = _source_pdf(tmp_path)
    fake = app_state.fake_ollama
    fake.chat_v_result = lambda: OllamaDelai()
    fake.loaded_result = lambda: [{"name": "autre:latest", "size_vram": 1}]
    with pytest.raises(ProcessorFatal) as excinfo:
        asyncio.run(processor.process(app_state, "a1", _profil(), source, None))
    assert excinfo.value.args[0] == (
        "timeout_llm_sans_modele : timeout LLM et modèle non chargé "
        "— échec systématique probable"
    )


def test_timeout_sonde_ko_fatal_exact(app_state, tmp_path):
    from processor import ProcessorFatal

    source = _source_pdf(tmp_path)
    fake = app_state.fake_ollama
    fake.chat_v_result = lambda: OllamaDelai()
    fake.loaded_result = lambda: OllamaReseau("connexion refusée")
    with pytest.raises(ProcessorFatal) as excinfo:
        asyncio.run(processor.process(app_state, "a1", _profil(), source, None))
    # {sonde} = Display de l'erreur (parité fmt Rust)
    assert excinfo.value.args[0] == (
        "ollama_injoignable : timeout LLM puis sonde KO (Ollama injoignable : connexion refusée)"
    )


def test_5xx_fatal_message_exact(app_state, tmp_path):
    from processor import ProcessorFatal

    source = _source_pdf(tmp_path)
    app_state.fake_ollama.chat_v_result = lambda: OllamaStatut(500, " boom interne ")
    with pytest.raises(ProcessorFatal) as excinfo:
        asyncio.run(processor.process(app_state, "a1", _profil(), source, None))
    assert excinfo.value.args[0] == "ollama_5xx : HTTP 500 — boom interne"


def test_reponse_illisible_retryable(app_state, tmp_path):
    from processor import ProcessorOther

    source = _source_pdf(tmp_path)
    app_state.fake_ollama.chat_v_result = lambda: OllamaReponse("contenu non-JSON")
    with pytest.raises(ProcessorOther) as excinfo:
        asyncio.run(processor.process(app_state, "a1", _profil(), source, None))
    assert excinfo.value.args[0] == (
        "appel LLM impossible : réponse illisible (contenu non-JSON)"
    )


def test_checkpoint_avant_extraction(app_state, tmp_path):
    """Token déjà annulé → Cancelled immédiat, AUCUNE extraction ni LLM."""
    from processor import ProcessorCancelled

    source = _source_pdf(tmp_path)
    token = CancellationToken()
    token.cancel()
    app_state.fake_ollama.chat_v_result = lambda: (_ for _ in ()).throw(AssertionError("LLM appelé"))
    with pytest.raises(ProcessorCancelled):
        asyncio.run(processor.process(app_state, "a1", _profil(), source, token))


def test_checkpoint_apres_extraction(app_state, tmp_path):
    """Annulé PENDANT l'extraction → checkpoint 2 → Cancelled sans LLM."""
    import extraction as extraction_mod
    from processor import ProcessorCancelled

    source = _source_pdf(tmp_path)
    token = CancellationToken()
    original = extraction_mod.run_extraction

    async def spy_run_extraction(mime, path, rs):
        await original(mime, path, rs)
        token.cancel()                       # annulation pendant l'OCR/extraction
        return "texte suffisamment long pour passer le seuil de lisibilité du test"

    import processor

    processor.run_extraction = spy_run_extraction
    try:
        app_state.fake_ollama.chat_v_result = lambda: (_ for _ in ()).throw(AssertionError("LLM appelé"))
        with pytest.raises(ProcessorCancelled):
            asyncio.run(processor.process(app_state, "a1", _profil(), source, token))
    finally:
        processor.run_extraction = original


def test_prompt_cappe_texte_persiste_complet(app_state, tmp_path):
    """Fix 0.8.1 : le texte PROMPTÉ est capé (suffixe), le texte PERSISTÉ
    reste complet."""
    long_texte = "Bonjour DOCIA " * 30   # 420 chars
    source = _source_pdf(tmp_path, long_texte)
    app_state.settings = dataclasses.replace(app_state.settings, prompt_max_chars=100)
    result, texte = asyncio.run(
        processor.process(app_state, "a1", _profil(), source, None)
    )
    system, user, images, opts = app_state.fake_ollama.calls_chat_v[0]
    # le suffixe est dans le texte JSON-échappé (retours = \n littéraux) ;
    # le compte omis = len(texte extrait) - prompt_max_chars
    omis = len(texte) - 100
    assert f"document tronqué — {omis} caractères omis" in user
    # texte persisté COMPLET : poppler perd l'espace de fin de ligne au
    # wrapping, mais la SÉQUENCE de caractères hors espaces est intacte
    assert "".join(texte.split()) == long_texte.replace(" ", "")
    assert opts.num_ctx == app_state.settings.llm_num_ctx


def test_vision_jointe_en_base64(app_state, tmp_path):
    """Vision systématique sur PDF : la 1ʳᵉ page rasterisée part en base64
    standard sur le message user."""
    source = _source_pdf(tmp_path)
    result, _ = asyncio.run(
        processor.process(app_state, "a1", _profil(), source, None)
    )
    system, user, images, opts = app_state.fake_ollama.calls_chat_v[0]
    assert len(images) == 1
    import base64
    base64.b64decode(images[0], validate=True)   # base64 STANDARD décodable
