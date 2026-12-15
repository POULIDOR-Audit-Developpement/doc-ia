# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""Processeur texte v1 — parité processor.rs (Rust 0.8.1).

Pipeline : copie tempdir dédié → checkpoints d'annulation → sniff mime →
extraction (Skipped remonte tel quel) → vision SYSTÉMATIQUE (1ʳᵉ page,
best-effort) → filet de lisibilité (sous le seuil ET sans image →
« texte_insuffisant », AUCUN appel LLM) → prompt capé (fix 0.8.1) → appel
LLM annulable en vol → retries conditionnels (vision 4xx → texte seul ;
timeout → sonde /api/ps puis UN retry) → parse gardé + sanitize.

Le texte PERSISTÉ n'est jamais capé ici — la troncature ne touche que le
prompt ; ``result["text"]`` est ajouté par le worker (persist_success).
"""
import asyncio
import base64
import logging
import tempfile
from pathlib import Path

import extraction
from extraction import (
    ExtractionError,
    ExtractionSkipped,
    first_page_image,
    run_extraction,
    sniff_mime,
)
from ollama import (
    LlmOptions,
    OllamaDelai,
    OllamaError,
    OllamaReponse,
    OllamaReseau,
    OllamaStatut,
    modele_present,
)
from prompt import build_prompt, tronquer_pour_prompt
from state import TokenCancelled

logger = logging.getLogger("docia.processor")

# Préfixes FATAUX stables (raison_breaker côté worker ouvre le breaker).
FATAL_OLLAMA_INJOIGNABLE = "ollama_injoignable"
FATAL_OLLAMA_5XX = "ollama_5xx"
FATAL_OLLAMA_4XX = "ollama_4xx"
FATAL_TIMEOUT_SANS_MODELE = "timeout_llm_sans_modele"


class ProcessorError(Exception):
    """Base des erreurs processeur."""


class ProcessorSkipped(ProcessorError):
    """Mime non extractible — état final ``skipped`` (pas de retry)."""

    def __init__(self, reason: str) -> None:
        super().__init__(reason)
        self.reason = reason


class ProcessorFatal(ProcessorError):
    """Échec systématique — ``error`` immédiat SANS retry."""


class ProcessorCancelled(ProcessorError):
    """Analyse annulée — état final ``cancelled``."""


class ProcessorOther(ProcessorError):
    """Incident potentiellement transitoire — retry ×3 puis ``error``."""


def fatal_depuis_ollama(err: OllamaError) -> ProcessorError:
    """Classification des échecs systématiques (parité fatal_depuis_ollama
    Rust) : Reseau/5xx/4xx/Delai → Fatal (préfixes stables), Reponse →
    Other (retryable, comportement historique)."""
    if isinstance(err, OllamaReseau):
        return ProcessorFatal(f"{FATAL_OLLAMA_INJOIGNABLE} : {err.detail}")
    if isinstance(err, OllamaStatut):
        corps = err.corps.strip()
        if err.code >= 500:
            return ProcessorFatal(f"{FATAL_OLLAMA_5XX} : HTTP {err.code} — {corps}")
        return ProcessorFatal(f"{FATAL_OLLAMA_4XX} : HTTP {err.code} — {corps}")
    if isinstance(err, OllamaDelai):
        return ProcessorFatal(f"{FATAL_TIMEOUT_SANS_MODELE} : timeout LLM")
    if isinstance(err, OllamaReponse):
        return ProcessorOther(
            f"appel LLM impossible : réponse illisible ({err.detail})"
        )
    raise err  # erreur inconnue : pas de mapping silencieux


def _verifier_annulation(cancel) -> None:
    """Checkpoint coopératif : token déjà signalé → Cancelled immédiat."""
    if cancel is not None and cancel.is_cancelled():
        raise ProcessorCancelled()


async def _wait_token(cancel) -> None:
    await cancel.wait()


async def appel_annulable(client, systeme, utilisateur, images_b64, options, cancel):
    """UN appel chat_json_v interrompable : le signal d'annulation OU la
    réponse, premier arrivé. Annulé en vol → la tâche interne est cancellée
    (la requête httpx est réellement coupée), → ProcessorCancelled."""
    inner = asyncio.ensure_future(
        client.chat_json_v(systeme, utilisateur, images_b64, options)
    )
    waiter = (
        asyncio.ensure_future(_wait_token(cancel)) if cancel is not None else None
    )
    tasks = {inner} | ({waiter} if waiter is not None else set())
    try:
        done, _ = await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
    except asyncio.CancelledError:
        # Annulation de la TÂCHE ENGLOBANTE (cancel route) : couper l'appel
        # en vol aussi — jamais de requête orpheline.
        inner.cancel()
        await asyncio.gather(inner, return_exceptions=True)
        if waiter is not None:
            waiter.cancel()
        raise
    finally:
        if waiter is not None and not waiter.done():
            waiter.cancel()
    if inner in done:
        return inner.result()  # propage OllamaError
    # token annulé pendant l'appel → couper la requête en vol
    inner.cancel()
    await asyncio.gather(inner, return_exceptions=True)
    raise ProcessorCancelled()


async def process(app_state, analysis_id: str, profile: dict, source_path: Path,
                  cancel_token=None) -> tuple[dict, str]:
    """Pipeline text-v1 complet → (result dict, texte extrait)."""
    rs = app_state.snapshot()
    client = app_state.ollama

    # 1. Copie dans un tempdir dédié (l'original n'est PAS touché — la
    #    source survit aux attempts intermédiaires).
    try:
        tmp = tempfile.TemporaryDirectory(prefix="docia-work-")
    except Exception as err:
        raise ProcessorOther(f"tempdir impossible : {err}") from err
    with tmp:
        travail = Path(tmp.name) / "source"
        try:
            import shutil

            await asyncio.to_thread(shutil.copyfile, source_path, travail)
        except OSError as err:
            raise ProcessorOther(f"copie du fichier source impossible : {err}") from err
        # Checkpoint 1 : annulé pendant la file → sortie gratuite.
        _verifier_annulation(cancel_token)

        # 2. Mime par magic bytes + extraction ; Skipped remonte tel quel.
        try:
            head = await asyncio.to_thread(_read_head, travail)
        except OSError as err:
            raise ProcessorOther(f"lecture magic bytes impossible : {err}") from err
        mime = sniff_mime(head)
        try:
            texte = await run_extraction(mime, travail, rs)
        except ExtractionSkipped as skipped:
            raise ProcessorSkipped(skipped.reason) from None
        except ExtractionError as err:
            raise ProcessorOther(f"extraction impossible : {err}") from err
        # Checkpoint 2 : l'extraction (OCR jusqu'à 30 s/page) vient de finir.
        _verifier_annulation(cancel_token)

        # 3. Vision systématique (v0.4) — best-effort, None si échec.
        image = await first_page_image(mime, travail, rs)

        # 4. Filet de lisibilité : sous le seuil ET aucune image → warning,
        #    AUCUN appel LLM.
        texte_ok = len(texte.strip()) >= rs.min_text_chars
        if not (texte_ok or image is not None):
            return (
                {"classification": [], "fields": {}, "warnings": ["texte_insuffisant"]},
                texte,
            )

        # 5. Structuration LLM — texte PROMPTÉ capé (fix 0.8.1), texte
        #    persisté complet ; image jointe en base64 standard.
        systeme, utilisateur = build_prompt(
            profile,
            tronquer_pour_prompt(texte, rs.prompt_max_chars),
            rs,
        )
        images_b64 = (
            [base64.b64encode(image[1]).decode("ascii")] if image is not None else []
        )
        options = LlmOptions(
            model=rs.model,
            timeout_secs=rs.llm_timeout_secs,
            temperature=rs.temperature,
            num_ctx=rs.llm_num_ctx,
        )
        # Checkpoint 3 : annulé entre extraction et LLM → sortie gratuite.
        _verifier_annulation(cancel_token)
        try:
            valeur = await appel_annulable(
                client, systeme, utilisateur, images_b64, options, cancel_token
            )
        except ProcessorCancelled:
            raise
        except OllamaStatut as err:
            if 400 <= err.code < 500 and image is not None:
                # Refus multimodal → retry UNE FOIS texte seul (chat_json).
                logger.warning(
                    "vision refusée par le modèle (HTTP %s) — retry texte seul",
                    err.code,
                )
                _verifier_annulation(cancel_token)
                try:
                    valeur = await client.chat_json(systeme, utilisateur)
                except OllamaError as second:
                    raise fatal_depuis_ollama(second) from None
            else:
                raise fatal_depuis_ollama(err) from None
        except OllamaDelai:
            # Cold start OU service muet ? La sonde courte tranche.
            try:
                loaded = await client.list_loaded()
            except OllamaError as sonde:
                raise ProcessorFatal(
                    f"{FATAL_OLLAMA_INJOIGNABLE} : timeout LLM puis sonde KO ({sonde})"
                ) from None
            if modele_present(loaded, rs.model):
                logger.warning(
                    "timeout LLM mais modèle désormais chargé — retry accordé (1 fois)"
                )
                _verifier_annulation(cancel_token)
                try:
                    valeur = await appel_annulable(
                        client, systeme, utilisateur, images_b64, options, cancel_token
                    )
                except ProcessorCancelled:
                    raise
                except OllamaError as second:
                    raise fatal_depuis_ollama(second) from None
            else:
                raise ProcessorFatal(
                    f"{FATAL_TIMEOUT_SANS_MODELE} : timeout LLM et modèle non "
                    "chargé — échec systématique probable"
                ) from None
        except OllamaError as err:
            raise fatal_depuis_ollama(err) from None

        from ollama import parse_llm_json

        result = parse_llm_json(valeur, profile)
        return result, texte


def _read_head(path: Path, size: int = 16) -> bytes:
    with open(path, "rb") as f:
        return f.read(size)
