# Doc IA — Service d'intelligence documentaire du parc POULIDOR

Classification documentaire et suggestions de rangement, 100 % auto-hébergé :
PDF/image → extraction (poppler + OCR tesseract) → analyse LLM vision locale
(Ollama GPU, Qwen2.5-VL) → classification avec confidences + champs extraits
+ warnings, en human-in-the-loop côté app consommatrice (ged-am).

Service **partagé** du parc (`IS_SHARED=true`) : endpoints M2M dans
`backend/m2m_share.yaml` — voir `docs/API.md` pour le contrat.

## Stack (portage 1.0.0)

- Backend **FastAPI** (app fine sur socle `poulidor/socle-api`) — portage du
  backend Rust 0.8.1 (archivé, contrat inchangé) ;
- Worker asyncio : PostgreSQL `FOR UPDATE SKIP LOCKED`, retries, budget,
  annulation en vol, circuit breaker Ollama ;
- Ollama GPU (Qwen2.5-VL-7B-Instruct, image `doc-ia-ollama`) ;
- Frontend React + HUBCSS (`@poulidor/hub-socle`) : console admin
  Analyses / Jobs / Moteur / Réglages.

## Démarrage

```bash
make sync-env && make up && make health
```

Docs : `docs/API.md` (contrat), `docs/superpowers/specs/` (conception du
portage et spec fondatrice), `CHANGELOG.md` (historique).
