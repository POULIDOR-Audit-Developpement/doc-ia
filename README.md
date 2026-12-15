# Doc IA

Application Doc IA

Initialisée comme application métier (type `business` du certificat Hub).

## 🚀 Démarrage rapide

### Prérequis

- Docker et Docker Compose
- Accès au Hub (authentification centralisée)

### Lancer l'application

```bash
# Linux / macOS
bash ACTIONS/LINUX/START.sh

# Windows
ACTIONS\WINDOWS\START.bat
```

### Accéder à l'application

- Frontend : http://localhost:
- API : http://localhost:
- Documentation API : http://localhost:/docs

## 🛠️ Actions disponibles

Toutes les actions sont sous `ACTIONS/<OS>/` :

| Action          | Description                                    |
|-----------------|------------------------------------------------|
| `START [-fe\|-be]` | down + build + up (full ou frontend/backend)|
| `STOP`          | docker compose down                            |
| `RESTART [-fe\|-be]` | docker compose restart                    |
| `LOGS [-fe\|-be\|-db]` | logs (suit en TTY)                     |
| `STATUS`        | ps + health check API                          |
| `UPDATE`        | git pull + build + up                          |
| `BACKUP_DB`     | dump PostgreSQL → `./backups/`                 |
| `DELETE_DATA`   | down -v (DESTRUCTIF, confirmation requise)     |
| `SHELL_API`     | bash dans le conteneur api                     |
| `SHELL_DB`      | psql dans le conteneur postgres                |
| `TEST`          | pytest dans le conteneur api                   |
| `COMMIT`        | bump version + changelog + git commit          |

## 🔐 Authentification

Cette application utilise le système d'authentification centralisé du Hub.

## 🔧 Configuration

| Variable | Valeur |
|----------|--------|
| `APP_SLUG` | `doc-ia` |
| `API_PORT` | `` |
| `FRONTEND_PORT` | `` |
| `HUB_HOST` | `192.168.1.68` |

