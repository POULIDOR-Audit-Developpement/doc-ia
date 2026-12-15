# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""État partagé du worker/pipeline — parité state.rs (Rust).

- ``AdjustableSemaphore`` : permis ajustables à chaud (réglages) — la baisse
  draine en tâche de fond (plancher 1), la hausse libère immédiatement.
- ``CancellationToken`` : annulation coopérative par checkpoints + coupure
  réelle de l'appel LLM en vol (la tâche asyncio est cancellée par le worker).
- ``AppState`` : un seul objet monté sur ``app.state.docia``.
"""
import asyncio
import dataclasses
from typing import Any


class TokenCancelled(Exception):
    """Checkpoint d'annulation atteint (converti en ProcessorError.Cancelled
    par le processor)."""


class CancellationToken:
    """Parité tokio_util::CancellationToken (usage doc-ia)."""

    def __init__(self) -> None:
        self._event = asyncio.Event()

    def cancel(self) -> None:
        self._event.set()

    def is_cancelled(self) -> bool:
        return self._event.is_set()

    def checkpoint(self) -> None:
        if self._event.is_set():
            raise TokenCancelled()

    async def wait(self) -> None:
        await self._event.wait()


class AdjustableSemaphore:
    """Permis ajustables à chaud (parité tokio Semaphore + add/forget_permits,
    plancher 1). La baisse est IMMÉDIATE et forcée (forget) : un acquire
    postérieur à ``set_target`` voit toujours la nouvelle cible."""

    def __init__(self, target: int) -> None:
        self._target = max(1, int(target))
        self._available = self._target
        self._cond = asyncio.Condition()

    def __enter__(self):
        raise TypeError("AdjustableSemaphore est asynchrone : utiliser 'async with'")

    def __exit__(self, *exc):
        return False

    async def __aenter__(self):
        await self.acquire()
        return self

    async def __aexit__(self, *exc):
        await self.release()
        return False

    @property
    def target(self) -> int:
        return self._target

    async def acquire(self) -> None:
        async with self._cond:
            await self._cond.wait_for(lambda: self._available > 0)
            self._available -= 1

    async def release(self) -> None:
        # Appelé par le worker après traitement ; boucle mono-thread → pas de
        # course data-race avec set_target.
        async with self._cond:
            self._available += 1
            self._cond.notify(1)

    async def set_target(self, new_target: int) -> None:
        new_target = max(1, int(new_target))
        async with self._cond:
            old = self._target
            self._target = new_target
            if new_target > old:
                self._available += new_target - old
                self._cond.notify(new_target - old)
            elif new_target < self._available:
                # forget_permits : réduction forcée et immédiate du compteur —
                # les nouveaux acquires bloquent dès maintenant.
                self._available = new_target
                self._cond.notify_all()


@dataclasses.dataclass
class BreakerState:
    """Circuit breaker Ollama (panne / modele_absent)."""

    open: bool = False
    reason: str | None = None
    last_probe_monotonic: float = 0.0


@dataclasses.dataclass
class AppState:
    """État partagé — monté sur ``app.state.docia`` (cf. Task 13)."""

    config: Any
    settings: Any  # RuntimeSettings (swap atomique, snapshot() = l'objet lui-même)
    write_lock: asyncio.Lock
    semaphore: AdjustableSemaphore
    temp_paths: dict[str, str]
    temp_paths_lock: asyncio.Lock
    cancel_tokens: dict[str, CancellationToken]
    breaker: BreakerState
    running_tasks: dict[str, asyncio.Task]
    degraded: bool

    @classmethod
    async def from_config(cls, config: Any) -> "AppState":
        """Primitives asyncio créées DANS la boucle courante (Python ≤ 3.11 :
        Lock/Event/Condition captent le loop à la création)."""
        from settings import apply_db_overrides

        rs, _ = apply_db_overrides(config, [])
        return cls(
            config=config,
            settings=rs,
            write_lock=asyncio.Lock(),
            semaphore=AdjustableSemaphore(rs.max_concurrent_analyses),
            temp_paths={},
            temp_paths_lock=asyncio.Lock(),
            cancel_tokens={},
            breaker=BreakerState(),
            running_tasks={},
            degraded=False,
        )

    def snapshot(self) -> Any:
        """Le RuntimeSettings est immuable : le snapshot EST l'objet."""
        return self.settings

    def store_settings(self, rs: Any) -> None:
        self.settings = rs
