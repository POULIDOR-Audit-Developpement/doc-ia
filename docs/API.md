# 📚 API doc-ia — contrat v0.1

![Version](https://img.shields.io/badge/version-0.8.0-blue)
Service d'intelligence documentaire du parc POULIDOR : classification documentaire
et suggestions de rangement, 100 % auto-hébergé. Licence applicative
**AGPL-3.0-or-later** ; modèle d'analyse **Qwen3-1.7B** (Q4_K_M, unsloth) —
licence **Apache 2.0**, poids importés au build de l'image Ollama (sha256
vérifié, aucun téléchargement au démarrage).

Référence de conception : `docs/superpowers/specs/2026-11-23-doc-ia-design.md` (§5).
Partage M2M : `backend/m2m_share.yaml` (allowlist fermée — seuls les endpoints
déclarés y figurent ; premier consommateur : ged-am).

---

## 🔗 Sommaire

1. [Authentification](#authentification)
2. [Endpoints](#endpoints)
3. [POST /api/v1/analyses](#post-apiv1analyses)
4. [GET /api/v1/analyses/{id}](#get-apiv1analysesid)
5. [GET /api/v1/models](#get-apiv1models)
6. [POST /api/v1/analyses/{id}/reprocess](#post-apiv1analysesidreprocess)
7. [POST /api/v1/analyses/{id}/cancel](#post-apiv1analysesidcancel)
8. [GET /api/v1/admin/analyses (console)](#get-apiv1adminanalyses-console)
9. [Warnings & sémantique du résultat](#warnings--sémantique-du-résultat)
10. [Codes d'erreur](#codes-derreur)
11. [Limites & quotas](#limites--quotas)

---

## Authentification

Deux portes d'entrée, gates socle hub-client (401/403 byte-exact) :

| Public | Token | Routes |
|---|---|---|
| Apps du parc (M2M) | **service-account** du Hub (`Authorization: Bearer`, token `type: "service"` minté client-credentials) | `POST /api/v1/analyses`, `GET /api/v1/analyses/{id}`, `GET /api/v1/models`, `POST …/reprocess` |
| Console doc-ia (humain) | **token utilisateur** Hub portant le **rôle app `admin`** sur `doc-ia` | `GET /api/v1/admin/analyses` (strict) **et** `models`/`reprocess` (composite : service OU rôle app ≥ admin — la console appelle ces derniers avec le token utilisateur) |

`GET /api/health` est public (socle). Un token utilisateur SANS rôle admin sur
`/api/v1/admin/analyses` → 403 ; sans token → 401.

## Endpoints

| Méthode | Chemin | Auth | Description |
|---|---|---|---|
| GET | `/api/health` | public | Sonde socle (`{"status":"healthy", …}`) |
| POST | `/api/v1/analyses` | service | Soumet un document → 202 async |
| GET | `/api/v1/analyses/{id}` | service | Consulte une analyse → 200/404 |
| GET | `/api/v1/models` | service **ou** admin | Santé du modèle d'analyse (`active` = snapshot runtime, v0.5) |
| POST | `/api/v1/analyses/{id}/reprocess` | service **ou** admin | Ré-analyse → 202 (remplace les jobs `pending` ; **409** si un travail est en vol, v0.5) |
| POST | `/api/v1/analyses/{id}/cancel` | service **ou** admin | Annule → 200 (pending) / **202** (running, convergence par le worker) / **409** terminal — statut final `cancelled` |
| GET | `/api/v1/admin/analyses/{id}` | admin | **Détail complet** d'une analyse (résultat, profil, diagnostics — v0.5) |
| GET | `/api/v1/admin/jobs` | admin | File de jobs (états, tentatives, backoff — v0.5) |
| GET | `/api/v1/admin/stats` | admin | Agrégats (comptes, 24 h, durée moy., taux d'erreur — v0.5) |
| GET/PUT/DELETE | `/api/v1/admin/settings` | admin | Réglages runtime pilotables à chaud (v0.5) |
| GET | `/api/v1/admin/engine` | admin | Vue moteur : tags, chargés + VRAM, worker (v0.5) |
| GET | `/api/v1/admin/analyses` | **admin** (route interne, hors M2M) | Liste console enrichie et paginée (`total`/`limit`/`offset`, diagnostics) |

---

## POST /api/v1/analyses

Soumet UN document (multipart) à une analyse documentaire : classification parmi
les catégories fournies par l'app appelante + extraction de champs. Le
traitement est **asynchrone** (worker interne) : la réponse est immédiate, le
résultat se consulte via `GET /api/v1/analyses/{id}`.

```
POST /api/v1/analyses
Content-Type: multipart/form-data

  file     binaire (PDF natif, PDF scanné, image ; ≤ DOCIA_MAX_FILE_BYTES, défaut 50 Mo)
  profile  JSON string :
    {
      "categories": [{"code": "contrat", "label": "Contrat", "description": "…"}, …],
      "fields":     [{"name": "titre", "type": "text"}, {"name": "date_debut", "type": "date"}, …],
      "locale":     "fra"
    }
```

**Réponses**

| Code | Corps | Quand |
|---|---|---|
| 202 | `{"id": "<uuid>", "status": "pending"}` | Analyse créée + job en file |
| 401 | `{"detail": "…"} (+ WWW-Authenticate: Bearer)` | Token absent/invalide/expiré |
| 403 | `{"detail": "Accès réservé aux service accounts"}` | Token utilisateur (non M2M) |
| 413 | `{"error": "Fichier trop volumineux : <nom> (x,y Mo, maximum 50 Mo)"}` | Dépassement `DOCIA_MAX_FILE_BYTES` (flux interrompu, rien de persisté) |
| 422 | `{"error": "…"}` (`Champ 'file' requis`, `Champ 'profile' requis`, profil illisible ou invalide) | Requête malformée — AUCUNE écriture en base |

Règles de validation du profil : ≥ 1 catégorie, codes uniques, types de champs
`text|date`, locale acceptée, ignorée en v0.1 (langue OCR fixée `fra`).

## GET /api/v1/analyses/{id}

```json
GET /api/v1/analyses/{id}
→ 200 :
{
  "id": "…",
  "status": "pending|running|done|error|skipped",
  "processor": "text-v1",
  "result": {
    "text": "CONTRAT DE TRAVAIL — …",
    "classification": [{"code": "contrat", "confidence": 0.87,
                        "alternates": [{"code": "avenant", "confidence": 0.09}]}],
    "fields": {"titre": {"value": "…", "confidence": 0.81},
               "date_debut": {"value": "2026-01-15", "confidence": 0.9}},
    "warnings": []
  },
  "error": null,
  "created_at": "2026-11-23T14:32:00.000000+00:00",
  "finished_at": "2026-11-23T14:33:25.000000+00:00"
}
```

- `result` est `null` tant que l'analyse n'est pas terminale (`pending`,
  `running`) — le résultat COMPLET est niché sous `"result"` (texte extrait +
  propositions fusionnés).
- `error` porte un message lisible quand `status = "error"` (ex.
  `fichier_source_introuvable` — cf. cycle de vie du fichier source).
- `finished_at` est `null` avant l'état terminal ; horodatages RFC 3339.
- 404 `{"error": "Analyse introuvable"}` si l'identifiant est inconnu.

## GET /api/v1/models

Santé du modèle. Jamais une erreur HTTP pour un Ollama injoignable : la sonde
répond un STATUT (`ollama_ok:false`) — une sonde qui casse l'endpoint serait
contre-productive.

```json
GET /api/v1/models
→ 200 :
{"active": "docia-llm", "installed": ["docia-llm:latest"], "ollama_ok": true}
```

- `active` : modèle réellement servi — **snapshot runtime** depuis v0.5 (un
  changement de modèle dans la console Réglages est reflété immédiatement ;
  en v0.4 la valeur venait de l'env boot `DOCIA_MODEL`).
- `installed` : modèles visibles dans Ollama (`/api/tags`) ; `[]` si Ollama est
  injoignable (alors `ollama_ok:false`).

## POST /api/v1/analyses/{id}/reprocess

Ré-analyse un document déjà soumis — **acte admin explicite** (spec §10).
**Sémantique v0.5 (correctif)** : dans la MÊME TRANSACTION,
1. un travail **en vol** (`job running`) → **409** sans aucune écriture (un
   job en vol n'est pas annulable proprement) ;
2. les jobs `pending` antérieurs sont **remplacés** (DELETE) — v0.1 les
   empilait : à concurrence 1, le job d'origine purgeait la source et le job
   empilé convergeait `fichier_source_introuvable` ;
3. reset `result=null`, `error=null`, `warnings=[]`, `status="pending"` +
   NOUVEAU job (jamais d'analyse `pending` sans job frais).

| Code | Corps | Quand |
|---|---|---|
| 202 | `{"id": "<uuid>", "status": "pending"}` | Jobs `pending` remplacés + reset + nouveau job |
| 409 | `{"error": "analyse_en_cours", "detail": "analyse_en_cours"}` | Un job `running` existe (travail en vol) — **aucune écriture** |
| 404 | `{"error": "Analyse introuvable", "detail": "Analyse introuvable"}` | Identifiant inconnu |

⚠️ l'état terminal (`done`/`skipped`/`error`) reste non re-analysable : le
fichier source est **purgé** (conservation source : option future) — le
reprocess est utile pour débloquer une analyse `pending` collée. La console
désactive le bouton hors `pending` avec ces explications.

## POST /api/v1/analyses/{id}/cancel

Annule une analyse (plan 2026-12-14) — **acte admin explicite**, console ET
apps du parc (composite service OU rôle app ≥ admin, miroir reprocess).

| Code | Corps | Quand |
|---|---|---|
| 200 | `{"id": "<uuid>", "status": "cancelled"}` | Analyse `pending` : job supprimé + analyse `cancelled` + source purgée (immédiat) |
| 202 | `{"id": "<uuid>", "status": "running", "cancel_requested": true}` | Travail **en vol** : token d'annulation signalé — le worker converge `cancelled` (interruption en vol de l'appel LLM ; un résultat déjà produit est abandonné à la persistance) |
| 409 | `{"error": "deja_terminee", "detail": "deja_terminee"}` | Analyse terminale (`done`/`error`/`skipped`/`cancelled`) — **aucune écriture** |
| 404 | `{"error": "Analyse introuvable", "detail": "Analyse introuvable"}` | Identifiant inconnu |

Sémantique du statut `cancelled` (« Annulée ») : état final à part entière —
ni `error` (le taux d'erreur ne se dégrade pas), ni `skipped` (format). La
source est purgée comme pour tout état terminal : pas de reprocess d'une
annulée. Les analyses annulées suivent la rétention standard.

**Limite résiduelle assumée** : sur un cancel `running` qui arrive dans la
fenêtre de quelques micro-secondes séparant la dernière relecture du token
de l'écriture finale du résultat, l'analyse peut converger `done` malgré le
202 (l'annulation arrive « trop tard » : le traitement était déjà fini).
Le message console « Annulation demandée » reste honnête — l'utilisateur
obtient un résultat au lieu d'une annulation.

## GET /api/v1/admin/analyses (console)

Liste console **enrichie et paginée** (v0.5) — route INTERNE (hors contrat
M2M) : rôle app `admin` STRICT.

```
GET /api/v1/admin/analyses?status=done&limit=50&offset=0
→ 200 :
{"items": [
   {"id": "…", "status": "done", "processor": "text-v1",
    "requested_by": "doc-ia.ged-am",
    "created_at": "2026-11-23T14:32:00+00:00",
    "updated_at": "2026-11-23T14:33:25+00:00",
    "finished_at": "2026-11-23T14:33:25+00:00",
    "duration_secs": 85.0, "error": null, "warning": null}
 ], "total": 42, "limit": 50, "offset": 0}
```

- Filtres : `?status=` (`pending|running|done|error|skipped`), `?q=` préfixe
  d'id, `?requested_by=` appelant ; `limit` défaut 50 cap 100, `offset` — le
  plafond dur « 100 dernières » de v0.1 disparaît (`total` absolu).
- Diagnostics en colonne : `error` (cause d'échec), `warning` (premier
  warning du résultat, ex. `texte_insuffisant`), `duration_secs` (SQL).
- `requested_by` = `sub` du token service-account (v0.5, migration 110) ;
  `null` pour l'existant.
- 403/401 socle (rôle admin STRICT).

## GET /api/v1/admin/analyses/{id} (console, v0.5)

Le **détail complet** — lève le 403 de v0.1 : un admin humain peut enfin lire
ce que le service a répondu à une app (le GET M2M
`/api/v1/analyses/{id}` reste gated service-account, inchangé).

```
GET /api/v1/admin/analyses/{id}
→ 200 : {"id","status","processor","requested_by",
         "profile":{...taxonomie de l'app appelante...},
         "result":{"classification":[...],"fields":{...},"warnings":[...],"text":"..."},
         "warnings":[...],"error":null,"created_at","updated_at","finished_at",
         "duration_secs"}
| 404 {"error": "Analyse introuvable"}
```

## GET /api/v1/admin/jobs (console, v0.5)

La file interne devient visible (aucun endpoint ne lisait `jobs` en v0.1) :

```
GET /api/v1/admin/jobs
→ 200 : {"items": [{"id", "analysis_id", "state": "pending|running|done|error",
                    "attempts", "next_attempt_at", "updated_at"}],
         "counts": {"pending": 0, "running": 0, "done": 0, "error": 0},
         "limit": 100}
```

Lecture seule (100 derniers, `updated_at DESC`) — la resoumission passe par
reprocess.

## GET /api/v1/admin/stats (console, v0.5)

```
GET /api/v1/admin/stats
→ 200 : {"counts": {"pending","running","done","skipped","error"},
         "last_24h": {"total","done","error"},
         "avg_duration_secs", "error_rate",  // erreur / analyses terminales
         "queue_depth",                      // jobs pending+running
         "retention_days"}                   // valeur active du snapshot
```

## GET/PUT/DELETE /api/v1/admin/settings (console, v0.5)

**Réglages runtime pilotables à chaud** — overrides DB au-dessus des défauts
env (table `app_settings`, migration 110), appliqués SANS redémarrage
(snapshot mémoire rechargé, worker/processeur lisent à chaque traitement).

```
GET /api/v1/admin/settings
→ 200 : {"settings": {"<key>": {"value", "source": "default|env|db",
                                 "label", "updated_by?", "updated_at?"}},
         "defaults": {"<key>": <défaut>}}

PUT  /api/v1/admin/settings  body {"<key>": <value>, ...}
→ 200 {"updated": [keys]}
| 422 {"error": "réglages invalides", "detail": "…", "details": {"<key>": raison}}

DELETE /api/v1/admin/settings/{key}
→ 200 {"reset": [key]}   // retour au défaut env
| 422 {"error": "clé non pilotable : …"}
```

Clés pilotables (plages validées, toute clé invalide = **PUT refusé en bloc**,
aucune écriture) : `docia_max_concurrent_analyses` (1-8),
`docia_worker_enabled` (pause/reprise runtime), `docia_model`,
`docia_temperature` (0-1), `docia_llm_timeout_secs` (10-900),
`docia_prompt_system` (template **à placeholders `{categories}`/`{fields}`
obligatoires**, ≤ 10 000 car. — la garde anti-hallucination reste active),
`docia_ocr_lang`, `docia_ocr_dpi` (72-600), `docia_vision_dpi` (72-300),
`docia_scan_threshold_chars` (0-2000), `docia_text_page_timeout_secs` (5-120),
`docia_min_text_chars`, `docia_text_max_bytes`, `docia_max_file_bytes`
(1-500 Mo ; plafond dur compose ~500 Mo : au-delà, redéploiement),
`docia_result_retention_days` (1-3650). Env-only : `DOCIA_OLLAMA_URL`,
`DOCIA_PROCESSOR`.

## GET /api/v1/admin/engine (console, v0.5)

```
GET /api/v1/admin/engine
→ 200 : {"active", "installed": [noms],
         "loaded": [{"name", "size_vram"}],   // sonde Ollama /api/ps
         "ollama_ok": true, "worker_enabled": true}
```

Toute erreur Ollama → `installed:[]`/`loaded:[]` + `ollama_ok:false` (STATUT,
jamais une erreur HTTP — même philosophie que la sonde v0.1).

---

## Warnings & sémantique du résultat

- `confidence` est **auto-déclarée par le modèle** (indicative, non calibrée).
  Affichage conseillé en 3 niveaux : bas < 0.5, moyen 0.5–0.8, haut > 0.8.
- **Garde anti-hallucination** : toute catégorie hors de la liste du profil est
  **rejetée** (retirée du résultat + warning `categorie_hors_liste_rejetee`) ;
  les champs non demandés sont ignorés ; les dates respectent `YYYY-MM-DD`.
- `status:"skipped"` = format non analysable (Office, archives, vidéos) avec
  warning `format_non_supporte` — séparation des rôles avec Gotenberg.
- `status:"done"` + warning `texte_insuffisant` = document illisible (texte <
  `DOCIA_MIN_TEXT_CHARS`, défaut 200) : classification et champs **vides**,
  jamais d'invention.
- `alternates` : suggestions secondaires avec leur propre `confidence`.

## Codes d'erreur

Deux shapes, parité socle :

| Shape | Émetteur | Exemples |
|---|---|---|
| `{"detail": "…"}` (+ `WWW-Authenticate: Bearer` sur 401) | auth socle hub-client | 401 `Token d'authentification requis` / `Token expiré` ; 403 `Accès réservé aux service accounts` / `Rôle insuffisant. Requis: admin, Actuel: user` |
| `{"error": "…"}` | métier doc-ia **M2M** | 404 `Analyse introuvable` ; 413 fichier trop volumineux ; 422 champs/profile invalides ; 500 `Opération impossible : …` |
| `{"error": "…", "detail": "…"}` | métier doc-ia **console** (v0.5) | mêmes messages + `detail` identique : le hook socle frontend n'affiche que `detail` (convention FastAPI). Le 422 PUT settings ajoute `details` par clé |

## Limites & quotas

| Limite | Config | Défaut |
|---|---|---|
| Taille max du fichier soumis | `DOCIA_MAX_FILE_BYTES` | 52 428 800 (50 Mo) → 413 — **pilotable à chaud** (v0.5, plafond dur ~500 Mo) |
| Texte extrait envoyé au LLM / stocké | `DOCIA_TEXT_MAX_BYTES` | 2 097 152 (2 Mo) |
| Garde de lisibilité | `DOCIA_MIN_TEXT_CHARS` | 200 |
| Analyses simultanées | `DOCIA_MAX_CONCURRENT_ANALYSES` | 1 (CPU) |
| Timeouts | extraction | 30 s/page ; LLM généreux (chargement du modèle à froid ~60-120 s CPU) |

**Quotas (v1.0, à venir)** : rate limit par app appelante (ex. 60 analyses/h,
configurable) — non implémenté en v0.1.
