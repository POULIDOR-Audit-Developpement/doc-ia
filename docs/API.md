# 📚 API doc-ia — contrat v0.1

![Version](https://img.shields.io/badge/version-0.2.0-blue)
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
7. [GET /api/v1/admin/analyses (console)](#get-apiv1adminanalyses-console)
8. [Warnings & sémantique du résultat](#warnings--sémantique-du-résultat)
9. [Codes d'erreur](#codes-derreur)
10. [Limites & quotas](#limites--quotas)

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
| GET | `/api/v1/models` | service **ou** admin | Santé du modèle d'analyse |
| POST | `/api/v1/analyses/{id}/reprocess` | service **ou** admin | Ré-analyse → 202 |
| GET | `/api/v1/admin/analyses` | **admin** (route interne, hors M2M) | Liste des 100 dernières analyses |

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

- `active` : modèle servi par la config (`DOCIA_MODEL`, défaut `docia-llm` =
  Qwen3-1.7B Q4_K_M — **Apache 2.0**).
- `installed` : modèles visibles dans Ollama (`/api/tags`) ; `[]` si Ollama est
  injoignable (alors `ollama_ok:false`).

## POST /api/v1/analyses/{id}/reprocess

Ré-analyse un document déjà soumis — **acte admin explicite** (spec §10) :
reset `result=null`, `error=null`, `warnings=[]`, `status="pending"` +
NOUVEAU job, atomiques (jamais d'analyse `pending` sans job frais).

| Code | Corps | Quand |
|---|---|---|
| 202 | `{"id": "<uuid>", "status": "pending"}` | Reset + nouveau job créés |
| 404 | `{"error": "Analyse introuvable"}` | Identifiant inconnu |

⚠️ v0.1 : le fichier source est **purgé dès l'état terminal** — un reprocess
d'une analyse déjà terminale (`done`/`skipped`/`error`) converge donc vers
`status:"error"`, `error:"fichier_source_introuvable"`. Le reprocess est
pertinent pour une analyse non terminale (retry après un `running` bloqué) ;
pour ré-analyser un document clos, re-poster un nouveau `POST /api/v1/analyses`
avec le fichier.

## GET /api/v1/admin/analyses (console)

Liste des **100 dernières** analyses pour la console frontend — route INTERNE
(hors contrat M2M, absente de `m2m_share.yaml`) : rôle app `admin` STRICT.

```
GET /api/v1/admin/analyses?status=done
→ 200 :
[
  {"id": "…", "status": "done", "processor": "text-v1",
   "created_at": "2026-11-23T14:32:00.000000+00:00",
   "finished_at": "2026-11-23T14:33:25.000000+00:00"}
]
```

- Ordre `created_at DESC`, plafond 100 lignes (v0.1 — pas de pagination).
- `?status=` optionnel (`pending|running|done|error|skipped`) : une valeur
  inconnue matche strictement aucune ligne (liste vide, pas d'erreur).
- Shape minimal volontaire : le détail complet d'une analyse reste l'affaire
  de `GET /api/v1/analyses/{id}` (M2M).
- 403 `{"detail": "Rôle insuffisant. Requis: admin, Actuel: <rôle>"}` sans
  rôle admin ; 401 sans token.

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
| `{"error": "…"}` | métier doc-ia | 404 `Analyse introuvable` ; 413 fichier trop volumineux ; 422 champs/profile invalides ; 500 `Opération impossible : …` |

## Limites & quotas

| Limite | Config | Défaut |
|---|---|---|
| Taille max du fichier soumis | `DOCIA_MAX_FILE_BYTES` | 52 428 800 (50 Mo) → 413 |
| Texte extrait envoyé au LLM / stocké | `DOCIA_TEXT_MAX_BYTES` | 2 097 152 (2 Mo) |
| Garde de lisibilité | `DOCIA_MIN_TEXT_CHARS` | 200 |
| Analyses simultanées | `DOCIA_MAX_CONCURRENT_ANALYSES` | 1 (CPU) |
| Timeouts | extraction | 30 s/page ; LLM généreux (chargement du modèle à froid ~60-120 s CPU) |

**Quotas (v1.0, à venir)** : rate limit par app appelante (ex. 60 analyses/h,
configurable) — non implémenté en v0.1.
