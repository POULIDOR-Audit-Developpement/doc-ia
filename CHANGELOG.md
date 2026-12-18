# Changelog

## [1.0.1] - 2026-12-18

- Sync copie hub_mcp → 0.17.0 (profils durcis : 3 outils full-only + marqueur X-Hub-Via) — source hub-mcp publique (AGPL).

## [1.0.0] - 2026-12-15

### Portage majeur — reconstruction sur le template FastAPI

Reconstruction complète du backend sur le template canonique Python
(HUBapp_TEMPLATE_base 2.41.0, socle 2.48.1), en remplacement de
l'implémentation Rust 0.8.1 (archivée : APPS_archives/doc-ia-rust-0.8.1).
Spec : docs/superpowers/specs/2026-12-15-portage-fastapi-design.md.

### Changed
- Backend Rust/axum → **FastAPI** (app fine sur socle `poulidor/socle-api`) :
  mêmes routes, même contrat M2M (`m2m_share.yaml` inchangé), mêmes messages
  d'erreur (byte-exact), mêmes shapes de réponse — ged-am et les apps
  consommatrices ne voient AUCUNE différence.
- Worker : claim PostgreSQL `FOR UPDATE SKIP LOCKED`, retries ×3 (backoff
  attempts × 10 s), budget wall-clock (450 s), annulation en vol + tardive,
  circuit breaker Ollama — sémantique identique, portée en asyncio.
- Ollama : moteur IA RÉUTILISÉ tel quel (image `doc-ia-ollama:latest` +
  volume `doc-ia-ollama-models` du déploiement Rust — zéro re-téléchargement).

### Added
- Console admin FastAPI : analyses (filtres/pagination), jobs, stats
  (error_rate, queue_depth), settings 18 clés hot-reload, engine (sondes
  tags/ps + breaker).
- Tests : 150+ tests pytest (API byte-exact, worker sur PostgreSQL réel
  jetable, processor, extraction poppler/tesseract, settings, ollama mocké).

### Removed
- Vendor crate `hub-client` (10 073 lignes Rust) — remplacée par le socle
  Python canonique (cert_sync, canari, coverage, `make dev` récupérés).
- CRUD démo `items` du socle : non monté (parité app Rust).

### Notes de migration
- Base vide au démarrage (l'app ne stocke rien de durable — décision
  partenaire) ; backup coffre préalable conservé dans APPS_archives/.
- Ollama réutilisé tel quel (image + volume) : aucun re-téléchargement du GGUF.

# Changelog

## [1.0.1] - 2026-12-18

- Sync copie hub_mcp → 0.17.0 (profils durcis : 3 outils full-only + marqueur X-Hub-Via) — source hub-mcp publique (AGPL). - Doc IA

Historique des modifications de l'application.

Format basé sur [Keep a Changelog](https://keepachangelog.com/fr/1.0.0/),
et ce projet adhère au [Semantic Versioning](https://semver.org/lang/fr/).

---

## [0.0.1] - 15 décembre 2026

### ✨ Initialisation

- Création du projet à partir de HUBapp_TEMPLATE
- Configuration initiale : `doc-ia`
- Type d'application : Application métier
- Intégration authentification Hub

---
