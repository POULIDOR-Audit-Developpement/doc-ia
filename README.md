# Doc IA

Service d'intelligence documentaire du parc POULIDOR : classification documentaire et suggestions de rangement, 100 % auto-hébergé

App fine générée par **INITIALISE v2** — socle POULIDOR `2.45.1`.

- API : port alloué par le Hub au premier `make sync-env` (pool API 9000–9499, variable `API_PORT`) (backend Rust, CRUD `/api/items`)
- Front : port alloué par le Hub (pool 4200–4699, HTTPS = `FRONTEND_PORT + 1`) (React + @poulidor/hub-socle)

## Démarrage

```bash
cd frontend && npm install && npm run build && cd ..
printf 'APP_VERSION=0.1.0\n' > .env && python3 scripts/update_env.py
docker compose build && docker compose up -d
curl "http://localhost:$API_PORT/api/health"
```

> **Prérequis GPU** (analyse vision) : NVIDIA GPU + NVIDIA Container Toolkit/CDI
> sur l'hôte — cf. « Modèle d'analyse » ci-dessous.


## Modèle d'analyse (vision, v0.4)

Le LLM est **Ollama 100 % local** : `docia-llm` = **Qwen2.5-VL-7B-Instruct** (vision, licence Apache 2.0), baked offline dans l'image au `docker build` (GGUF **+ projector mmproj** téléchargés avec sha256 vérifiés — **aucun pull au boot**, recréation hors ligne possible depuis `/models`).

- **Vision systématique** : chaque PDF/image analysé joint texte **ET** image de la 1ʳᵉ page (le layout est décisif même sur PDF natif) — un scan sans couche texte est analysé par l'image seule.
- **Filet** : texte insuffisant **et** rasterisation impossible → propositions vides + warning `texte_insuffisant` (jamais d'invention).
- **GPU** : ACTIF PAR DÉFAUT depuis v0.5.2 (réservation `deploy.resources` du service `ollama`) — l'inférence vision en CPU pur (~6 t/s) dépasse la patience d'analyse ; l'hôte de déploiement exige un NVIDIA GPU + NVIDIA Container Toolkit/CDI. `OLLAMA_KEEP_ALIVE` garde le modèle chaud entre analyses (VRAM).
- **Contrat API inchangé** : les apps du parc appellent `POST /api/v1/analyses` + `GET /api/v1/analyses/{id}` en M2M (cf. `backend/m2m_share.yaml`) — le GPU/vision est un upgrade de config, pas de contrat.
