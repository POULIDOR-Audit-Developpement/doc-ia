# doc-ia — Service d'intelligence documentaire du parc POULIDOR

- **Date** : 2026-11-23
- **Statut** : spec issue d'une session de brainstorming validée (design approuvé par l'utilisateur) — en attente de relecture avant plan d'implémentation
- **Auteur** : Jellycode
- **Projets concernés** : nouvelle app `doc-ia` (à créer) + intégration dans `ged-am` (v0.4.0)
- **Note de rangement** : spec rédigée depuis ged-am (app consommatrice v1) ; une copie sera placée dans le repo `doc-ia` au scaffolding.

---

## 1. Contexte et motivation

La GED `ged-am` (backend Rust/axum) gère des documents (contrats, avenants, justificatifs, diplômes…) dont :

- la **classification est 100 % manuelle** : l'utilisateur choisit le `document_types` à l'upload ;
- le **rangement** (titre, dates de début/fin, notes) est entièrement manuel ;
- l'**extraction de texte** (poppler + tesseract embarqués) alimente la recherche Meilisearch, sans aucune compréhension du contenu.

L'app Gotenberg du parc (v0.8.0, moteur officiel `gotenberg:8.27.0` + wrapper socle Python) couvre la **conversion PDF** pour 6 apps dépendantes (transmission, Transmission_Paie, trans-paie, Contrat_travail_AM, DIPEC_AM-V2, dipec-pr). **Elle n'est pas concernée par ce projet et reste inchangée.**

**Objectif** : un service autonome d'**intelligence documentaire** — reconnaissance du contenu, classification parmi des catégories prédéfinies par l'app appelante, et suggestions de rangement (titre, dates) — proposées à l'utilisateur pour validation (human-in-the-loop), **100 % auto-hébergé** : aucun document ne quitte l'infrastructure.

## 2. Décisions cadrées (validées le 23/11/2026)

1. **Positionnement** : service **partagé du parc** (comme Gotenberg), exposé en M2M (`IS_SHARED=true`). Premier consommateur : ged-am. Les autres apps pourront l'appeler sans modification du service.
2. **Langage du service** : **Rust** (axum + sqlx), même stack que le backend ged-am. Le Rust héberge l'orchestration (API, files, validation) ; l'inférence est déléguée à un conteneur **Ollama** dédié au service.
3. **Approche** : **A — processeurs pluggables**. Processeur « texte » (poppler/tesseract + petit LLM texte local) dès la v1 sur **CPU** ; processeur « vision » (GLM-OCR 0.9B) en v1.1+ quand le **GPU déporté** (projet en cours) sera disponible. **Contrat API identique** dans les deux cas : le GPU est un upgrade de config, pas une réécriture.
4. **Périmètre v1** : **nouveaux uploads uniquement** (phase de dev, pas de corpus à migrer). L'analyse rétroactive passe en v1.1.
5. **Modèle IA** : ia-admin **n'est pas réutilisable tel quel** (console d'admin chat + dictée, modèles texte only, rien d'exposé M2M, jobs en mémoire). Ses **patterns sont clonés** : baking offline d'un GGUF dans l'image (`Dockerfile.ollama`, sha256 vérifié au build), overlay GPU, gestion de modèle actif.
6. **Human-in-the-loop** : le service ne range jamais rien — il **propose** avec un niveau de confiance ; seul l'utilisateur valide.
7. **Nom de code** : `doc-ia` (à confirmer au scaffolding — voir §13).

## 3. Périmètre

### v1 (cible de ce design)

| Inclus | Exclus (explicitement) |
|---|---|
| API M2M `POST/GET /api/v1/analyses` | Analyse rétroactive du corpus (v1.1) |
| Processeur `text-v1` : PDF natif, PDF scanné, images | Conversion Office→PDF (domaine Gotenberg, inchangé) |
| Classification parmi les catégories de l'app appelante | Embeddings / RAG / recherche vectorielle |
| Extraction de champs (titre, dates, + générique) | Callback webhook (polling uniquement en v1) |
| Worker interne asynchrone (jobs PostgreSQL) | Multi-tenant avancé (quotas fins) — quotas simples en v1.0 |
| Console admin minimale (analyses, santé modèle) | Processeur vision (v1.1, GPU déporté) |
| Formats Office/archives/vidéos → `skipped` + warning | |

## 4. Architecture du service `doc-ia`

### 4.1 Compose (4 services)

| Service | Image / techno | Rôle |
|---|---|---|
| `api` | Rust (axum, sqlx, reqwest, serde, tokio, tracing), image multi-stage ; runtime alpine avec `poppler-utils`, `tesseract-ocr`, `tesseract-ocr-fra` | Orchestrateur : API M2M, worker interne, validation, persistance |
| `ollama` | Image construite par `Dockerfile.ollama` (pattern ia-admin) : GGUF **baked au build** avec sha256 vérifié, **aucun pull au boot** ; jamais publié hors du réseau compose | Inférence locale (chat JSON structuré) |
| `postgres` | postgres:15-alpine | Tables `analyses`, `jobs`, rétention résultats |
| `frontend` | React + Vite (template parc) | Console admin : liste analyses + statuts, santé modèle, reprocess |

- Scaffolding : `create-hub-app --backend rust` (crate axum avec hub-client embarquée).
- Ports + subnet : allocation standard via `create_app.sh` (non fixés ici).
- Modèle par défaut : **LFM2.5-1.2B-Thinking (Q4_K_M)** — pattern de baking déjà éprouvé dans le parc (ia-admin). Swappable par config `DOCIA_MODEL` sans changement de code (micro-benchmark au scaffolding, cf. §13).
- Overlay GPU `docker-compose.gpu.yml` (nvidia, pattern ia-admin) : activé en v1.1 pour le processeur vision.

### 4.2 Worker interne

- File en PostgreSQL (table `jobs`), claim `FOR UPDATE SKIP LOCKED`, poll 2 s — **pattern `worker.rs` de ged-am**.
- Retries : 3 tentatives, backoff `attempts × 10 s` ; reset des jobs orphelins au boot.
- Timeouts : 30 s/page (extraction), timeout LLM généreux (premier appel = chargement du modèle dans Ollama, jusqu'à ~60-120 s à froid sur CPU).

## 5. Contrat API (M2M)

Auth : tokens M2M service-account du Hub. Toutes les routes `/api/v1/*` sauf `health` exigent un token M2M valide (app enregistrée). Le service est générique : **la taxonomie vient de l'app appelante**.

```
POST /api/v1/analyses            202 {id, status: "pending"}
  multipart :
    file     binaire (≤ DOCIA_MAX_FILE_BYTES, défaut 50 Mo)
    profile  JSON string :
      {
        "categories": [{"code": "contrat", "label": "Contrat", "description": "…"}, …],
        "fields":     [{"name": "titre", "type": "text"}, {"name": "date_debut", "type": "date"}, …],
        "locale":     "fra"
      }

GET /api/v1/analyses/{id}        200 | 404
  {
    "id": "…", "status": "pending|running|done|error|skipped",
    "processor": "text-v1",
    "classification": [{"code": "contrat", "confidence": 0.87,
                        "alternates": [{"code": "avenant", "confidence": 0.09}]}],
    "fields": {"titre": {"value": "…", "confidence": 0.81},
               "date_debut": {"value": "2026-01-15", "confidence": 0.9}},
    "warnings": [],
    "created_at": "…", "finished_at": "…"
  }

GET  /api/v1/health               (socle standard)
GET  /api/v1/models               (admin) modèle actif, état de chargement Ollama
POST /api/v1/analyses/{id}/reprocess   (admin) ré-analyse
```

**Sémantique des garanties :**

- `confidence` est **auto-déclarée par le modèle** (indicative, non calibrée). Affichage en 3 niveaux : bas < 0.5, moyen 0.5–0.8, haut > 0.8 (seuils configurables).
- **Garde-fou anti-hallucination** : toute catégorie renvoyée hors de la liste du profil est **rejetée** (retirée du résultat + warning `categorie_hors_liste_rejetee`). Les champs non demandés sont ignorés.
- `skipped` = format non analysable (Office, archives, vidéos) avec warning `format_non_supporte` — comportement cohérent avec l'extraction ged-am actuelle et la séparation des rôles avec Gotenberg.
- Quotas (v1.0) : rate limit par app appelante (ex. 60 analyses/h, configurable).

## 6. Processeurs d'analyse

### 6.1 Interface

Trait Rust `Processor` : `run(fichier, profil) -> AnalysisResult`. Registre sélectionné par config `DOCIA_PROCESSOR` (défaut `text-v1`). Le contrat API ne dépend jamais du processeur.

### 6.2 Processeur `text-v1` (v1, CPU)

1. **Extraction** (réimplémentation Rust du pattern `extraction.rs` de ged-am) :
   - PDF natif : `pdftotext -enc UTF-8` ; heuristique scan (< 20 caractères) → `pdftoppm -r 300 -png` + `tesseract fra` page par page ;
   - images (`png/jpg/tiff/webp`) : tesseract direct ;
   - autres formats → `skipped` ;
   - timeout 30 s/page ; texte tronqué à `DOCIA_TEXT_MAX_BYTES` (défaut 2 Mo).
2. **Garde de lisibilité** : texte < `DOCIA_MIN_TEXT_CHARS` (défaut 200) → `done` + warning `texte_insuffisant`, classification et champs **vides** (jamais d'invention sur un document illisible).
3. **Structuration LLM** : appel Ollama `/api/chat` (modèle actif), sortie **JSON forcée** (`format: "json"`), prompt système : rôle documentaire, liste **fermée** des catégories (code + label + description), schéma des champs demandés, consigne explicite d'abstention (incertain → confidence basse ou `null`).
4. **Validation stricte côté Rust** (serde) : codes hors liste rejetés + warning ; champs extraits typés (`text`/`date` — formats `YYYY-MM-DD` exigés).
5. **Persistance** : résultat JSON en base ; le fichier source n'est **jamais persisté** — répertoire temporaire purgé en finally après chaque analyse.

*Duplication assumée* : ged-am extrait déjà son propre texte (pour Meilisearch). doc-ia refait son extraction pour rester **autoportant** vis-à-vis des autres apps ; coût faible, isolation maximale.

### 6.3 Processeur `vision-v1` (v1.1+, GPU déporté)

Rasterisation des pages (`pdftoppm`) → **GLM-OCR 0.9B** (Ollama, licence MIT) → markdown + layout → même étape de structuration (§6.2 étapes 3-5). Même contrat, activation par config. Qualité supérieure sur layouts complexes et tableaux.

## 7. Intégration ged-am

- `backend/depends.yaml` : ajout de **`doc-ia`**.
- **Migration** : `documents` + `ai_suggestions` (JSONB) + `ai_status` (TEXT NOT NULL DEFAULT `'none'`, CHECK IN `'none','pending','done','error','ignored'`).
- **Worker** : après l'INSERT du document, enqueue d'un job `'analyze'` **en parallèle** du job `'extract'` (il lit `stored_path` directement, sans dépendre du texte extrait). Le job :
  1. construit le profil : catégories depuis `document_types` (`code = type_id`, `label = nom`), champs `titre` (text), `date_debut` (date), `date_fin` (date) ;
  2. `POST /api/v1/analyses` en multipart via hub-client M2M (discovery + call — skill `hub-m2m-communication`) ;
  3. poll `GET /api/v1/analyses/{id}` puis stocke le résultat dans `ai_suggestions`, `ai_status = 'done'` (ou `'error'` après 3 retries avec backoff existant).
- **API** : les réponses documents (liste + détail) incluent `ai_status` + `ai_suggestions`. Nouveaux endpoints : `POST /api/documents/{id}/ai/ignore` (`ai_status = 'ignored'`) et `POST /api/documents/{id}/ai/retry` (ré-enqueue, si `error`). La validation des suggestions est un **PATCH classique** (écrit `type_id`, `titre`, `date_debut`, `date_fin`) — aucun chemin d'écriture parallèle.
- **Fail-safe** : doc-ia indisponible → retries → `ai_status = 'error'` discret. L'upload, la consultation, la recherche et l'édition restent **100 % fonctionnels** sans suggestions. Aucune réponse HTTP ged-am ne dépend de doc-ia.
- Les documents Office passent en `skipped` côté doc-ia → ged-am mappe en `ai_status = 'none'` + warning consultable (pas de fausse attente).

## 8. UX de validation (conventions template ged-am)

- **Détail document** — card « Suggestions IA » si `ai_status ∈ {pending, done, error}` :
  - `pending` : ligne `.data-loading` discrète ;
  - `done` : propositions affichées — type suggéré en badge catégorie (style `.role-badge`) + pastille de confiance (3 niveaux), titre et dates proposés ; boutons **Valider** (primary → PATCH), **Modifier** (pré-remplit le formulaire d'édition existant), **Ignorer** (secondary → `ai/ignore`) ;
  - `error` : ligne sobre + bouton **Réessayer** (`ai/retry`) ; pas de banner alarmant.
- **Listes** : indicateur discret par ligne (badge/point), pas de colonne envahissante.
- Exclusivité des conventions : `.card`, `.role-badge`, `.data-*`, Lucide (`hub-icon`), feedback via `MessageBanner` — pas d'emoji, pas d'`alert()`, pas de style inline massif, hex interdit (tokens `--hub-*` uniquement, dark mode automatique).
- Mutations via `useApiMutation` (rollback + invalidation) ; queryKeys incluant `ai_status`.

## 9. Confidentialité et sécurité

- **Aucune URL externe** dans le code ; aucune clé cloud ; modèles **baked au build** avec sha256 vérifié, **aucun pull au boot** (posture plus stricte qu'ia-admin, qui pull qwen3 au premier démarrage).
- Ollama jamais publié hors du réseau compose ; `no-new-privileges` + `cap_drop: ALL` + limites mémoire sur tous les services (durcissement standard du parc).
- Documents des apps : purgés après analyse ; en base ne subsistent que texte extrait (tronqué) + résultat JSON, rétention `DOCIA_RESULT_RETENTION_DAYS` (défaut 90 j, purge sweep quotidienne).
- Logs sans contenu de documents (ids et statuts uniquement).
- Auth M2M sur toutes les routes métier.

## 10. Erreurs et cas limites

| Cas | Comportement |
|---|---|
| doc-ia down / timeout M2M | Job ged-am : 3 retries backoff → `ai_status = 'error'` ; GED pleinement fonctionnelle |
| Scan illisible | `done` + warning `texte_insuffisant`, propositions vides |
| LLM renvoie une catégorie hors liste | Rejet + warning `categorie_hors_liste_rejetee` |
| Fichier > limite | 413 dès le POST, job ged-am en `error` explicite |
| Format non supporté (Office…) | `skipped` + warning ; ged-am → `ai_status = 'none'` |
| Ollama à froid (chargement modèle) | Timeout worker généreux ; statut reste `running` pendant le chargement |
| Redémarrage worker | Reset des jobs orphelins au boot (pattern ged-am) |
| Idempotence | Ré-analyse (reprocess) écrase `ai_suggestions` ; validation utilisateur jamais écrasée automatiquement |

## 11. Tests

- **doc-ia (Rust)** :
  - unitaires : validation de profil, parsing JSON LLM + garde anti-hallucination, heuristique scan, troncature/limites ;
  - intégration : **stub Ollama** (serveur HTTP mock, réponses golden JSON) → cycle complet API ;
  - e2e compose : PDF natif → `done` ; PDF scanné → `done` avec texte OCR ; image → `done` ; .docx → `skipped` ; ollama offline → `error` propre.
- **ged-am** :
  - job `analyze` avec stub doc-ia (serveur M2M factice) : done / error / skipped / retries ;
  - migrations (contrainte `ai_status`), endpoints `ai/ignore`, `ai/retry` ;
  - UI suggestions : cycle `verify-feature` (make app) à chaque changement non trivial.
- **Charge (v0.1)** : mesure du débit CPU (docs/min) ; critère indicatif à valider : ≤ 60 s pour un PDF de 5 pages en CPU — ajuster modèle/config si hors cible.
- Discipline `git-test-hygiene` : cycle rouge/vert sur état propre, `verify-feature` en fin de cycle uniquement.

## 12. Phasage

| Jalon | Contenu | Livrable |
|---|---|---|
| **v0.1 doc-ia** | Scaffold `create-hub-app --backend rust`, API + worker + processeur `text-v1` + Ollama baked + console admin minimale + tests | Service déployable, testable via API M2M |
| **v0.2 ged-am** | `depends.yaml`, migration `ai_suggestions`/`ai_status`, job `analyze`, endpoints `ai/ignore`/`ai/retry`, UI card suggestions | Expérience complète human-in-the-loop |
| **v1.0** | Durcissement : rétention résultats + purge, quotas par app, métriques, `docs/API.md` | Production-ready |
| **v1.1+** | Analyse rétroactive (déclenchée admin), callback webhook optionnel, processeur `vision-v1` (GLM-OCR, GPU déporté) | Upgrade qualité sans changement de contrat |

Chaque merge vers `main` (des deux repos) suit `release-on-main` (bump + CHANGELOG technique) et `release-sync` pour la cohérence VERSION.

## 13. Points ouverts (tranchés à l'implémentation)

1. **Slug définitif** : `doc-ia` proposé — vérifier la disponibilité dans le registre Hub au scaffolding ; le renommage ne coûte rien avant création.
2. **Modèle texte définitif** : LFM2.5-1.2B-Thinking (pattern éprouvé) vs qwen3:1.7b — micro-benchmark de classification/extraction sur 10-20 documents ged-am réels (anonymisés via `data-generate`) au scaffolding v0.1 ; la config permet le swap sans code.
3. **Ports + subnet** : allocation `create_app.sh`.
4. **Seuils** : `DOCIA_MIN_TEXT_CHARS`, bornes des niveaux de confiance affichés — calés sur les mesures v0.1.
5. **Dimensionnement** : RAM du conteneur ollama en CPU (défaut 4-6 Go), concurrency worker (défaut 1 analyse simultanée en v1).

## 14. Références

- **Patterns clonés** : `ia-admin/Dockerfile.ollama` + `docker/ollama-entrypoint.sh` (baking offline), `ia-admin/Makefile` (détection GPU), `ia-admin/backend/routes/llm_models.py` (gestion modèle actif), `ged-am/backend/src/extraction.rs` (poppler/tesseract), `ged-am/backend/src/worker.rs` (jobs SKIP LOCKED).
- **Inchangé** : app Gotenberg du parc (conversion PDF, 6 apps dépendantes).
- **Skills parc mobilisés à l'implémentation** : `create-hub-app --backend rust`, `hub-m2m-communication` (appel + `depends.yaml`), `verify-feature` (ged-am), `cache-busting-deployment` (frontend doc-ia), `backup-restore-ops` (branchement backup générique socle), `release-on-main` + `release-sync` (merges), `data-generate` (jeux de test anonymisés), `agent-isolation-git` (worktrees).
