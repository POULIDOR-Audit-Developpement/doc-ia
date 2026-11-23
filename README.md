# Doc IA

Service d'intelligence documentaire du parc POULIDOR : classification documentaire et suggestions de rangement, 100 % auto-hébergé

App fine générée par **INITIALISE v2** — socle POULIDOR `2.39.0`.

- API : `http://localhost:46904` (backend Rust, CRUD `/api/items`)
- Front : `http://localhost:46952` (React + @poulidor/hub-socle)

## Démarrage

```bash
cd frontend && npm install && npm run build && cd ..
printf 'APP_VERSION=0.1.0\n' > .env && python3 scripts/update_env.py
docker compose build && docker compose up -d
curl http://localhost:46904/api/health
```

Référence du pattern : `HUBsocle/docs/REFERENCE-APP-FINE.md`.
