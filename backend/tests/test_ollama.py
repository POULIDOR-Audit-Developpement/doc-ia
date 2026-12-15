# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""Tests client Ollama — parité ollama.rs (payload /api/chat, taxonomie
d'erreurs, sondes 5 s, parse gardé + sanitize, tag-tolérance)."""
import dataclasses
import json

import httpx
import pytest

from ollama import (
    LlmOptions,
    OllamaClient,
    OllamaDelai,
    OllamaReponse,
    OllamaReseau,
    OllamaStatut,
    modele_present,
    nom_present,
    parse_llm_json,
)

PROFIL = {
    "categories": [{"code": "contrat", "label": "Contrats", "description": None}],
    "fields": [{"name": "titre", "type": "text", "description": None}],
    "locale": None,
}

OPTS = LlmOptions(model="docia-llm", timeout_secs=180, temperature=0.2, num_ctx=8192)


def _client_with(handler) -> OllamaClient:
    """Client pointant vers un transport mocké (base_url factice)."""
    transport = httpx.MockTransport(handler)
    client = OllamaClient("http://ollama-test:11434", "docia-llm", 180)
    client._transport = transport  # injection test (cf. implémentation)
    return client


def _captured_payload(client, **kwargs):
    payloads = {}

    def handler(request: httpx.Request) -> httpx.Response:
        payloads["chat"] = json.loads(request.read())
        return httpx.Response(200, json={"message": {"content": "{}"}})

    client._transport = httpx.MockTransport(handler)

    async def run():
        if kwargs.get("opts") is None:
            await client.chat_json("SYS", "USR")
        elif kwargs.get("images") is None:
            await client.chat_json_v("SYS", "USR", [], kwargs["opts"])
        else:
            await client.chat_json_v("SYS", "USR", kwargs["images"], kwargs["opts"])

    import asyncio

    asyncio.run(run())
    return payloads["chat"]


def test_payload_chat_json_v_complet():
    client = _client_with(lambda request: httpx.Response(200))
    payload = _captured_payload(
        client, images=["aWNvbg=="], opts=OPTS
    )
    assert payload["model"] == "docia-llm"
    assert payload["messages"][0] == {"role": "system", "content": "SYS"}
    assert payload["messages"][1] == {
        "role": "user", "content": "USR", "images": ["aWNvbg=="],
    }
    assert payload["stream"] is False
    assert payload["format"] == "json"
    assert payload["options"] == {"temperature": 0.2, "num_ctx": 8192}


def test_payload_sans_images_champ_absent():
    client = _client_with(lambda request: httpx.Response(200))
    payload = _captured_payload(client, images=[], opts=OPTS)
    assert "images" not in payload["messages"][1]


def test_chat_json_defauts_temperature_01_num_ctx_16384():
    client = _client_with(lambda request: httpx.Response(200))
    payload = _captured_payload(client, images=None, opts=None)
    assert payload["options"] == {"temperature": 0.1, "num_ctx": 16384}


def test_erreurs_taxonomie():
    import asyncio

    def reseau(request):
        raise httpx.ConnectError("connexion refusée")

    def timeout(request):
        raise httpx.ReadTimeout("trop lent")

    def statut_500(request):
        return httpx.Response(500, text="boom interne")

    def statut_404(request):
        return httpx.Response(404, text="not found")

    async def run(client):
        await client.chat_json_v("S", "U", [], OPTS)

    with pytest.raises(OllamaReseau):
        asyncio.run(run(_client_with(reseau)))
    with pytest.raises(OllamaDelai):
        asyncio.run(run(_client_with(timeout)))
    with pytest.raises(OllamaStatut) as e500:
        asyncio.run(run(_client_with(statut_500)))
    assert e500.value.args[0] == 500
    assert e500.value.args[1] == "boom interne"
    with pytest.raises(OllamaStatut) as e404:
        asyncio.run(run(_client_with(statut_404)))
    assert e404.value.args[0] == 404


def test_reponse_illisible():
    import asyncio

    def sans_content(request):
        return httpx.Response(200, json={"message": {}})

    def contenu_non_json(request):
        return httpx.Response(200, json={"message": {"content": "hello pas du JSON"}})

    async def run(client):
        await client.chat_json_v("S", "U", [], OPTS)

    with pytest.raises(OllamaReponse) as e1:
        asyncio.run(run(_client_with(sans_content)))
    assert e1.value.args[0].startswith("champ message.content absent : ")

    with pytest.raises(OllamaReponse) as e2:
        asyncio.run(run(_client_with(contenu_non_json)))
    assert e2.value.args[0].startswith("contenu non-JSON : ")


def test_list_models_et_erreurs():
    import asyncio

    def ok(request):
        assert request.url.path == "/api/tags"
        return httpx.Response(200, json={"models": [
            {"name": "docia-llm:latest"}, {"name": "autre:7b"},
        ]})

    def sans_tableau(request):
        return httpx.Response(200, json={"note": "rien"})

    client = _client_with(ok)
    assert asyncio.run(client.list_models()) == ["docia-llm:latest", "autre:7b"]

    with pytest.raises(OllamaReponse) as err:
        asyncio.run(_client_with(sans_tableau).list_models())
    assert err.value.args[0].startswith("réponse sans tableau 'models' : ")


def test_list_loaded_parse_prudent():
    import asyncio

    def ok(request):
        assert request.url.path == "/api/ps"
        return httpx.Response(200, json={"models": [
            {"name": "docia-llm:latest", "size_vram": 6500000000},
            {"name": "sans-vram"},                      # sauté
            {"size_vram": 12},                          # sauté
        ]})

    def vide(request):
        return httpx.Response(200, json={"autres": 1})  # pas de tableau → []

    client = _client_with(ok)
    loaded = asyncio.run(client.list_loaded())
    assert loaded == [{"name": "docia-llm:latest", "size_vram": 6500000000}]
    assert asyncio.run(_client_with(vide).list_loaded()) == []


def test_tag_tolerance():
    assert modele_present([{"name": "docia-llm:latest"}], "docia-llm") is True
    assert modele_present([{"name": "docia-llm"}], "docia-llm") is True
    assert modele_present([{"name": "autre:latest"}], "docia-llm") is False
    assert nom_present(["docia-llm:latest"], "docia-llm") is True
    assert nom_present(["autre"], "docia-llm") is False


def test_parse_llm_json_garde_et_defaults():
    # clés absentes → défauts vides, puis sanitize (rien à rejeter)
    out = parse_llm_json({}, PROFIL)
    assert out == {"classification": [], "fields": {}, "warnings": []}

    # proposition valide conservée
    valeur = {
        "classification": [{"code": "contrat", "confidence": 0.9, "alternates": []}],
        "fields": {"titre": {"value": "T", "confidence": 0.7}},
    }
    out = parse_llm_json(valeur, PROFIL)
    assert out["classification"][0]["code"] == "contrat"
    assert out["fields"]["titre"]["value"] == "T"

    # code hors liste → rejeté + warning (sanitize en sortie de parse)
    hors_liste = {
        "classification": [{"code": "invente", "confidence": 0.9, "alternates": []}],
        "fields": {},
        "warnings": [],
    }
    out = parse_llm_json(hors_liste, PROFIL)
    assert out["classification"] == []
    assert out["warnings"] == ["categorie_hors_liste_rejetee: invente"]

    # forme non conforme (classification pas un tableau) → résultat VIDE
    out = parse_llm_json({"classification": "bavardage"}, PROFIL)
    assert out == {"classification": [], "fields": {}, "warnings": []}
