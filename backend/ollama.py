# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""Client Ollama + structuration de la sortie LLM — parité ollama.rs.

- ``chat_json_v`` : POST ``/api/chat`` en JSON FORCÉ (``format: "json"``,
  ``stream: false``), options (température, num_ctx fix 0.8.1) lues à
  CHAQUE appel (hot-reload) ; images = base64 déjà encodés, champ au niveau
  du message user, ABSENT si vide ;
- ``chat_json`` : chemin historique texte-seul (fallback après 4xx vision),
  température 0.1 et ``num_ctx`` 16384 codés ;
- ``list_models`` / ``list_loaded`` : sondes GET (``/api/tags``,
  ``/api/ps``) timeout court 5 s — une santé ne doit jamais bloquer le
  timeout LLM ;
- réseau interne compose : JAMAIS de proxy d'env (``trust_env=False``).
"""
import dataclasses
import json
from typing import Any

import httpx

from validation import sanitize_result

#: Défaut ``num_ctx`` du chemin historique (fallback texte-seul) : calé
#: au-dessus du cap prompt par défaut (24 000 chars ≈ 6-7k tokens).
NUM_CTX_DEFAUT = 16384

#: Timeout COURT des sondes (list_models / list_loaded).
SONDAGE_TIMEOUT_SECS = 5


# ── Taxonomie d'erreurs (parité enum OllamaError Rust) ──────────────────

class OllamaError(Exception):
    """Base des erreurs Ollama."""


class OllamaReseau(OllamaError):
    """Serveur injoignable (connexion refusée, DNS, TLS…)."""

    def __init__(self, detail: str) -> None:
        super().__init__(detail)
        self.detail = detail

    def __str__(self) -> str:
        return f"Ollama injoignable : {self.detail}"


class OllamaDelai(OllamaError):
    """Timeout dépassé (modèle à froid trop lent compris)."""

    def __str__(self) -> str:
        return "Ollama : timeout dépassé"


class OllamaStatut(OllamaError):
    """Réponse HTTP hors 2xx (statut + corps pour le diagnostic)."""

    def __init__(self, code: int, corps: str) -> None:
        super().__init__(code, corps)
        self.code = code
        self.corps = corps

    def __str__(self) -> str:
        return f"Ollama : statut HTTP {self.code} — {self.corps.strip()}"


class OllamaReponse(OllamaError):
    """Réponse 2xx illisible (JSON invalide, message.content absent…)."""

    def __init__(self, detail: str) -> None:
        super().__init__(detail)
        self.detail = detail

    def __str__(self) -> str:
        return f"Ollama : réponse illisible ({self.detail})"


@dataclasses.dataclass
class LlmOptions:
    """Options LLM d'un appel (snapshot runtime lu à chaque traitement)."""

    model: str
    timeout_secs: int
    temperature: float
    num_ctx: int


class OllamaClient:
    def __init__(self, base_url: str, model: str, timeout_secs: int) -> None:
        self.base_url = base_url
        self.model = model
        self.timeout_secs = timeout_secs
        self._transport: httpx.AsyncBaseTransport | None = None  # injection tests

    def _url(self, path: str) -> str:
        return f"{self.base_url.rstrip('/')}{path}"

    async def _request(
        self, method: str, url: str, timeout_secs: int, json_body: Any = None
    ) -> httpx.Response:
        client_kwargs: dict[str, Any] = {"trust_env": False, "timeout": timeout_secs}
        if self._transport is not None:
            client_kwargs["transport"] = self._transport
        try:
            async with httpx.AsyncClient(**client_kwargs) as http:
                return await http.request(method, url, json=json_body)
        except httpx.TimeoutException:
            raise OllamaDelai() from None
        except httpx.HTTPError as err:
            raise OllamaReseau(str(err)) from err

    async def chat_json(
        self, system: str, user: str, opts: LlmOptions | None = None
    ) -> Any:
        """Chemin historique texte-seul : température 0.1 + num_ctx défaut."""
        if opts is None:
            opts = LlmOptions(
                model=self.model,
                timeout_secs=self.timeout_secs,
                temperature=0.1,
                num_ctx=NUM_CTX_DEFAUT,
            )
        return await self.chat_json_v(system, user, [], opts)

    async def chat_json_v(
        self, system: str, user: str, images: list[str], opts: LlmOptions
    ) -> Any:
        """Chat multimodal : ``images`` base64 DÉJÀ ENCODÉS, portés par le
        message user ; vide → champ ABSENT du payload."""
        message_user: dict[str, Any] = {"role": "user", "content": user}
        if images:
            message_user["images"] = list(images)
        corps = {
            "model": opts.model,
            "messages": [
                {"role": "system", "content": system},
                message_user,
            ],
            "stream": False,
            "format": "json",
            "options": {"temperature": opts.temperature, "num_ctx": opts.num_ctx},
        }
        response = await self._request(
            "POST", self._url("/api/chat"), opts.timeout_secs, json_body=corps
        )
        if not (200 <= response.status_code < 300):
            raise OllamaStatut(response.status_code, response.text)
        try:
            enveloppe = response.json()
        except ValueError as err:
            raise OllamaReponse(str(err)) from err
        contenu = (
            enveloppe.get("message", {}).get("content")
            if isinstance(enveloppe, dict)
            else None
        )
        if not isinstance(contenu, str):
            raise OllamaReponse(f"champ message.content absent : {enveloppe}")
        try:
            return json.loads(contenu)
        except ValueError as err:
            raise OllamaReponse(f"contenu non-JSON : {err}") from err

    async def list_models(self) -> list[str]:
        """GET ``/api/tags`` — noms des modèles installés (sonde 5 s)."""
        response = await self._request(
            "GET", self._url("/api/tags"), SONDAGE_TIMEOUT_SECS
        )
        if not (200 <= response.status_code < 300):
            raise OllamaStatut(response.status_code, response.text)
        try:
            enveloppe = response.json()
        except ValueError as err:
            raise OllamaReponse(str(err)) from err
        models = enveloppe.get("models") if isinstance(enveloppe, dict) else None
        if not isinstance(models, list):
            raise OllamaReponse(f"réponse sans tableau 'models' : {enveloppe}")
        return [m["name"] for m in models if isinstance(m, dict) and isinstance(m.get("name"), str)]

    async def list_loaded(self) -> list[dict[str, Any]]:
        """GET ``/api/ps`` — modèles chargés + VRAM (sonde 5 s). Champs
        absents/non numériques → entrée sautée ; pas de tableau → []."""
        response = await self._request(
            "GET", self._url("/api/ps"), SONDAGE_TIMEOUT_SECS
        )
        if not (200 <= response.status_code < 300):
            raise OllamaStatut(response.status_code, response.text)
        try:
            enveloppe = response.json()
        except ValueError as err:
            raise OllamaReponse(str(err)) from err
        return parse_loaded(enveloppe)


def parse_loaded(enveloppe: Any) -> list[dict[str, Any]]:
    """Parse ``/api/ps`` — fonction pure, prudente (jamais de panic)."""
    models = enveloppe.get("models") if isinstance(enveloppe, dict) else None
    if not isinstance(models, list):
        return []
    loaded = []
    for modele in models:
        if not isinstance(modele, dict):
            continue
        name = modele.get("name")
        size_vram = modele.get("size_vram")
        if not isinstance(name, str) or isinstance(size_vram, bool) or not isinstance(size_vram, int):
            continue
        loaded.append({"name": name, "size_vram": size_vram})
    return loaded


def _tag_base(name: str) -> str:
    return name.split(":", 1)[0]


def modele_present(loaded: list[dict[str, Any]], actif: str) -> bool:
    """Le modèle actif est-il chargé ? Ollama retourne des noms TAGGUÉS
    (``docia-llm:latest``) alors que le réglage actif est souvent sans tag."""
    return any(m["name"] == actif or _tag_base(m["name"]) == actif for m in loaded)


def nom_present(installed: list[str], actif: str) -> bool:
    """Variante noms simples (``/api/tags``, sonde du breaker)."""
    return any(n == actif or _tag_base(n) == actif for n in installed)


def parse_llm_json(valeur: Any, profile: dict[str, Any]) -> dict[str, Any]:
    """Parse GARDÉ de la sortie du modèle — parité serde v0.4.1 (types.rs) :
    clés ABSENTES → défauts (``confidence`` 0.0, ``alternates``/``warnings``
    vides, ``value`` null) car le LLM omet fréquemment ces champs ; VALEUR non
    conforme au type → résultat ENTIER vide (``unwrap_or_default`` Rust), puis
    garde anti-hallucination systématique (sanitize_result)."""
    resultat: dict[str, Any] = {"classification": [], "fields": {}, "warnings": []}
    if not isinstance(valeur, dict):
        return resultat
    try:
        classification = valeur.get("classification", [])
        if not isinstance(classification, list):
            return resultat
        classification = [_suggestion_serde(s) for s in classification]
        fields_bruts = valeur.get("fields", {})
        if not isinstance(fields_bruts, dict):
            return resultat
        fields = {k: _champ_serde(v) for k, v in fields_bruts.items()}
        warnings = valeur.get("warnings", [])
        if not isinstance(warnings, list) or not all(isinstance(w, str) for w in warnings):
            return resultat
        resultat = {
            "classification": classification,
            "fields": fields,
            "warnings": warnings,
        }
    except (TypeError, KeyError, ValueError):
        return resultat
    return sanitize_result(resultat, profile)


def _suggestion_serde(suggestion: Any) -> dict[str, Any]:
    """Miroir Suggestion serde (tous champs defaulted, types.rs l.68-97) :
    clés absentes → défauts ; type non conforme → TypeError (vide tout,
    comme serde unwrap_or_default)."""
    if not isinstance(suggestion, dict):
        raise TypeError("suggestion non-objet")
    code = suggestion.get("code", "")
    if not isinstance(code, str):
        raise TypeError("code non-str")
    confidence = suggestion.get("confidence", 0.0)
    if isinstance(confidence, bool) or not isinstance(confidence, (int, float)):
        raise TypeError("confidence non-numérique")
    alternates = suggestion.get("alternates", [])
    if not isinstance(alternates, list):
        raise TypeError("alternates non-liste")
    return {
        "code": code,
        "confidence": confidence,
        "alternates": [_suggestion_serde(a) for a in alternates],
    }


def _champ_serde(champ: Any) -> dict[str, Any]:
    """Miroir FieldSuggestion serde : value null par défaut, confidence 0.0."""
    if not isinstance(champ, dict):
        raise TypeError("champ non-objet")
    valeur = champ.get("value")
    if valeur is not None and not isinstance(valeur, str):
        raise TypeError("value ni str ni null")
    confidence = champ.get("confidence", 0.0)
    if isinstance(confidence, bool) or not isinstance(confidence, (int, float)):
        raise TypeError("confidence non-numérique")
    return {"value": valeur, "confidence": confidence}
