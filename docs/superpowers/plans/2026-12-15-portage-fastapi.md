# Portage doc-ia vers FastAPI — Plan d'implémentation

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Reconstruire doc-ia (service d'intelligence documentaire partagé du parc) sur le template FastAPI à jour, avec parité comportementale exacte vis-à-vis de l'implémentation Rust 0.8.1 (contrat M2M inchangé pour ged-am).

**Architecture:** App fine Python sur socle `poulidor/socle-api` (`create_app()`), modules métier plats dans `backend/` miroir 1:1 des modules Rust (`extraction.py`, `ollama.py`, `processor.py`, `worker.py`, `settings.py`, `validation.py`, `prompt.py`), worker asyncio piloté par `lifespan_extra`, upload multipart streamé avec 413 early-abort, infra compose (postgres + ollama GPU + nginx) reprise telle quelle du repo Rust archivé.

**Tech Stack:** Python 3.12 / FastAPI (socle hub_socle), SQLAlchemy async + asyncpg, httpx, pytest + httpx ASGITransport, Docker compose (postgres:15, ollama/ollama:0.40.17 GPU Qwen2.5-VL baked, nginx), poppler-utils + tesseract-ocr-fra.

**Spec:** `docs/superpowers/specs/2026-12-15-portage-fastapi-design.md` (approbation 15/12/2026). Sources de vérité comportementale : repo Rust archivé (chemin fixé en Task 1, ex. `APPS_archives/doc-ia-rust-0.8.1/`) — `backend/src/*.rs`, `docs/API.md`, `backend/m2m_share.yaml`, tests `backend/tests/*.rs`.

## Global Constraints

- Parité byte-exact des réponses : messages 422/413/409/404/403 et warnings EXACTEMENT ceux de l'Annexe A (source : code Rust cité). Aucune reformulation.
- Slug `doc-ia`, `IS_SHARED=true` (env), `depends.yaml: depends_on: []`, `hub-app.yaml type: business`, healthCheck `/api/health`.
- CRUD démo `items` **non monté** : routes du router démo socle vidées AVANT `create_app` (pattern `REFERENCE-APP-FINE.md` §items) ; suite de contrat jouée **hors `test_contract_items.py`**.
- VERSION de la nouvelle app : `1.0.0` au premier release (gate `release-on-main`) ; avant, développement en `0.x`.
- Isolation : exécution sous `agent-isolation-git` (worktree + registre) ; chaque commit atomique par intention.
- Vérification : `make test` (host, tests unitaires) + `make test-docker` (tests intégration PG) + `make health` + logs propres après chaque tâche touchant les routes ou le worker (skill app `verify-feature`).
- Les timestamps de l'API sont RFC3339 (`datetime.now(timezone.utc)`, `.isoformat()`) ; jamais `utcnow()`.
- Aucun appel shell pour poppler/tesseract : `asyncio.create_subprocess_exec` (arg-list, kill sur timeout).

## Review Focus

1. **Upload surdimensionné** : un fichier > `docia_max_file_bytes` doit déclencher 413 SANS lire la suite du flux et SANS rien persister (aucun fichier résiduel, aucune ligne DB). → Task 10, tests `test_upload_413_*`.
2. **Annulation running** : le 202 `cancel_requested` doit réellement couper l'appel Ollama en vol ; une annulation qui arrive pendant la finalisation ne doit JAMAIS produire `done`/`error` après coup (late-annulation → `cancelled`). → Task 9, tests `test_worker_cancel_*`.
3. **Settings tout-ou-rien** : PUT avec une seule clé invalide → 422 et AUCUNE écriture ; le sémaphore suit la nouvelle valeur sans redémarrage. → Tasks 3/13, tests `test_settings_put_atomic_*`.
4. **Retries** : exactement 3 tentatives (`attempts >= 3` → error), backoff `attempts × 10 s`, erreurs `Fatal*` sans retry. → Task 9, tests `test_worker_retry_*`.
5. **Wording warnings** : `categorie_hors_liste_rejetee: {code}`, `champ_date_invalide: {name}`, `texte_insuffisant`, `format_non_supporte` — divergence = ged-am affiche des warnings faux. → Task 7, tests `test_sanitize_*`.

---

## Annexe A — Valeurs exactes (référence des tâches)

### A1. Endpoints métier & réponses (sources : `m2m_share.yaml`, `docs/API.md`, `routes/analyses.rs`, `routes/admin.rs` du repo Rust)

| Endpoint (auth) | Succès | Erreurs (corps exact) |
|---|---|---|
| `POST /api/v1/analyses` (service-account) | 202 `{"id": "<uuid4>", "status": "pending"}` — multipart champs `file` (streamé vers disque) + `profile` (JSON string) ; INSERT analyses+jobs même transaction ; `requested_by`=sub ; `processor`=cfg | 413 `{"error": "Fichier trop volumineux : <nom> (<x.x> Mo, maximum <y> Mo)"}` ; 422 `{"error": …}` : `Champ 'file' requis` / `Champ 'profile' requis` / `Profil invalide : {err}` / `Le profil doit définir au moins une catégorie` / `Code de catégorie vide dans le profil` / `Code de catégorie dupliqué : {code}` / `Nom de champ vide dans le profil` / `Nom de champ dupliqué : {name}` / `Requête multipart invalide` ; 403 `{"detail": "Accès réservé aux service accounts"}` ; 500 `{"error": "Opération impossible : {err}"}` |
| `GET /api/v1/analyses/{id}` (service-account) | 200 `{"id","status","processor","result","error","created_at","finished_at"}` (timestamps RFC3339) | 404 `{"error": "Analyse introuvable"}` |
| `GET /api/v1/models` (composite) | **toujours 200** `{"active": "<snapshot docia_model>", "installed": [names /api/tags], "ollama_ok": bool}` ; erreur Ollama → `installed: [], ollama_ok: false` | — |
| `POST /api/v1/analyses/{id}/reprocess` (composite) | 202 `{"id":…,"status":"pending"}` — si job running → **409 `{"error":"analyse_en_cours","detail":"analyse_en_cours"}`** sans écriture ; sinon tx : DELETE jobs pending → UPDATE analyses (result NULL, warnings `[]`, error NULL, status pending, finished_at NULL, updated_at NOW) → INSERT job | 404 `{"error":"Analyse introuvable","detail":"Analyse introuvable"}` ; reprocess d'une terminale dont la source est purgée converge `fichier_source_introuvable` |
| `POST /api/v1/analyses/{id}/cancel` (composite) | pending → 200 `{"id":…,"status":"cancelled"}` (+ purge fichier) ; running → 202 `{"id":…,"status":"running","cancel_requested": true}` | 404 `{"error":"Analyse introuvable","detail":…}` (avant toute écriture) ; terminale → 409 `{"error":"deja_terminee","detail":"deja_terminee"}` |
| `GET /api/v1/admin/analyses` (admin STRICT) | 200 `{"items":[{id,status,processor,requested_by,created_at,updated_at,finished_at,duration_secs,error,warning}],"total","limit","offset"}` — params `status,q,requested_by,limit(50,1..100),offset(0)` ; `q` = préfixe d'id (`LIKE q||'%'`) ; `warning` = `result->'warnings'->>0` ; `duration_secs` = `EXTRACT(EPOCH FROM (finished_at-created_at))::float8` ; total via `COUNT(*) OVER()` | — |
| `GET /api/v1/admin/analyses/{id}` (admin) | 200 `{"id","status","processor","profile","result","warnings","error","created_at","updated_at","finished_at","duration_secs"}` | 404 `{"error":"Analyse introuvable","detail":…}` |
| `GET /api/v1/admin/jobs` (admin) | 200 `{"items":[{id,analysis_id,state,attempts,next_attempt_at,updated_at}],"counts":{"pending":n,"running":n,"done":n,"error":n},"limit":100}` — 100 derniers, counts clés en dur (0 si absentes) | — |
| `GET /api/v1/admin/stats` (admin) | 200 `{"counts":{pending,running,done,skipped,error,cancelled},"last_24h":{total,done,error},"avg_duration_secs":f64 (AVG des done, 0.0 si null),"error_rate":f64 = error/(done+skipped+error+cancelled) (0.0 si dénom. 0),"queue_depth": jobs pending+running,"retention_days": snapshot}` | — |
| `GET /api/v1/admin/settings` (admin) | 200 `{"settings":{key:{value,source,label,updated_by?,updated_at?}},"defaults":{key:default}}` — source `db` si row, sinon `default` si snapshot==défaut code, sinon `env` ; ordre du CATALOG | — |
| `PUT /api/v1/admin/settings` (admin) | 200 `{"updated":[keys]}` — body objet `{key:value}` ; validation EN BLOC puis upserts 1 tx puis rebuild snapshot | body non-objet → 422 `{"error":"objet {clé: valeur} attendu","detail":…}` ; clé(s) invalide(s) → 422 `{"error":"réglages invalides","detail":"réglages invalides — <k1> : <raison> ; <k2> : <raison>","details":{k:raison}}` |
| `DELETE /api/v1/admin/settings/{key}` (admin) | 200 `{"reset":[key]}` | clé hors CATALOG → 422 `{"error":"clé non pilotable : {key}","detail":…}` |
| `GET /api/v1/admin/engine` (admin) | 200 `{"active","installed","loaded":[{name,size_vram}],"ollama_ok","worker_enabled","ollama_breaker_open","ollama_breaker_reason":"panne"\|"modele_absent"\|null}` — erreur /api/tags → installed/loaded `[]`+`ollama_ok:false` ; erreur /api/ps seule → loaded `[]`, `ollama_ok:true` | — |

Erreurs 500 admin : `{"error": "Opération impossible : {err}", "detail": idem}`. Gate composite (models/reprocess/cancel) : service-account **OU** rôle app ≥ admin ; refus → 403 `{"detail": "Rôle insuffisant. Requis: admin, Actuel: <rôle>"}` (rôle absent → `aucun`). Admin console : rôle admin STRICT.

### A2. CATALOG settings (18 clés — `settings.rs` l.92-111, 164-187)

| clé | type | min..max / max_len | défaut | label |
|---|---|---|---|---|
| `docia_max_concurrent_analyses` | Int | 1..8 | env `DOCIA_MAX_CONCURRENT_ANALYSES` (1) | Analyses simultanées max |
| `docia_worker_enabled` | Bool | — | `true` | Worker activé |
| `docia_analysis_budget_secs` | Int | 60..1800 | `450` | Budget d'analyse (s) |
| `docia_prompt_max_chars` | Int | 1000..200000 | `24000` | Texte max envoyé au LLM (caractères) |
| `docia_llm_num_ctx` | Int | 512..32768 | `16384` | Fenêtre de contexte LLM (num_ctx) |
| `docia_model` | Str | len ≤ 128 | env `DOCIA_MODEL` (`docia-llm`) | Modèle Ollama actif |
| `docia_temperature` | Float | 0.0..1.0 | `0.1` | Température LLM |
| `docia_llm_timeout_secs` | Int | 10..900 | env `DOCIA_LLM_TIMEOUT_SECS` (180) | Timeout LLM (s) |
| `docia_prompt_system` | Str | len ≤ 10000 + placeholders `{categories}` ET `{fields}` requis | `PROMPT_SYSTEM_DEFAULT` | Prompt système (template) |
| `docia_ocr_lang` | Str | len ≤ 16 | `"fra"` | Langue OCR |
| `docia_ocr_dpi` | Int | 72..600 | `300` | DPI OCR |
| `docia_vision_dpi` | Int | 72..300 | `100` | DPI vision (1re page) |
| `docia_scan_threshold_chars` | Int | 0..2000 | `20` | Seuil scan OCR (caractères) |
| `docia_text_page_timeout_secs` | Int | 5..120 | env `DOCIA_TEXT_PAGE_TIMEOUT_SECS` (30) | Timeout extraction par page (s) |
| `docia_min_text_chars` | Int | 0..10000 | env `DOCIA_MIN_TEXT_CHARS` (200) | Texte minimal utile (caractères) |
| `docia_text_max_bytes` | Int | 100000..10485760 | env `DOCIA_TEXT_MAX_BYTES` (2097152) | Texte max stocké (octets) |
| `docia_max_file_bytes` | Int | 1048576..524288000 | env `DOCIA_MAX_FILE_BYTES` (52428800) | Taille max fichier (octets) |
| `docia_result_retention_days` | Int | 1..3650 | env `DOCIA_RESULT_RETENTION_DAYS` (90) | Rétention résultats (jours) |

Raisons de validation exactes : `clé inconnue : {key}` ; `{key} : hors plage [{min}, {max}]` ; `{key} : entier attendu` ; `{key} : nombre attendu` ; `{key} : chaîne vide refusée` ; `{key} : {max_len} caractères max` ; `{key} : le template doit contenir {categories} et {fields}`. Bool = strict JSON (pas de coercion). Env-only (jamais pilotables) : `DOCIA_OLLAMA_URL`, `DOCIA_PROCESSOR`.

### A3. Constantes worker (source : `worker.rs`)

| Constante | Valeur |
|---|---|
| `MAX_ATTEMPTS` | 3 |
| `POLL_INTERVAL` | 2 s |
| `SWEEP_INTERVAL` | 24 h |
| backoff | `attempts × 10 s` (`next_attempt_at = NOW() + interval`) |
| reset orphans (boot) | `UPDATE jobs SET state='pending', updated_at=NOW() WHERE state='running'` |
| claim | `UPDATE jobs SET state='running', updated_at=NOW() WHERE id = (SELECT id FROM jobs WHERE state='pending' AND next_attempt_at <= NOW() ORDER BY next_attempt_at, id LIMIT 1 FOR UPDATE SKIP LOCKED) RETURNING id, analysis_id, attempts` puis `UPDATE analyses SET status='running', updated_at=NOW() WHERE id=$1` |
| budget wall-clock | `docia_analysis_budget_secs` (450) → `Fatal("budget_depasse : budget d'analyse dépassé ({N} s — réglage docia_analysis_budget_secs)")` |
| breaker | sonde `GET /api/tags` timeout 5 s, throttlée 10 s ; raisons : `panne` / `modele_absent` ; mapping : `budget_depasse`→None, `ollama_4xx`→`modele_absent`, `ollama_injoignable`/`ollama_5xx`/`timeout_llm_sans_modele`→`panne` |
| sweep rétention | 1 tx : DELETE jobs puis analyses `status IN (done,error,skipped,cancelled) AND finished_at < NOW() - interval days` ; rollback si échec partiel |
| worker maître | env `DOCIA_WORKER_ENABLED` (`"0"` → pas de spawn) ; pause runtime via setting `docia_worker_enabled=false` (jobs restent pending, POST M2M accepté) |

Taxonomie ProcessorError : `Skipped(msg)` → final `skipped` ; `Fatal(msg)` → error SANS retry (préfixes : `ollama_injoignable`, `ollama_5xx`, `ollama_4xx`, `timeout_llm_sans_modele`, `budget_depasse`) ; `Cancelled` → final `cancelled` ; `Other(msg)` → retry ×3 puis error. Persistance : success → `result["text"] = truncate_text(text, docia_text_max_bytes)` + status done ; fail non-terminal → re-queue (backoff), analyse laissée `running`, `temp_paths` intacte ; fail fatal/terminal → purge source + retrait token ; **late-annulation** : à chaque finalisation done/skipped/error, relire le token d'annulation → si annulé, persister `cancelled` à la place.

### A4. Pipeline, extraction, prompts, validation (sources : `processor.rs`, `extraction.rs`, `prompt.rs`, `ollama.rs`, `validation.rs`)

- Pipeline (ordre STRICT, SPEC §6) : copie tempdir dédié → checkpoint annulation → sniff mime magic bytes (`%PDF-`, PNG `\x89PNG\r\n\x1a\n`, JPEG `\xff\xd8\xff`, TIFF `II*\x00`/`MM\x00*`, WEBP `RIFF`+`WEBP`@8..12, sinon `application/octet-stream`) → extraction (Skipped remonte tel quel) → checkpoint → vision SYSTÉMATIQUE (`first_page_image`, best-effort None) → filet lisibilité (`texte_ok = len(trim) >= docia_min_text_chars` ; si `not (texte_ok or image)` → result `{warnings:["texte_insuffisant"], …}` sans LLM) → prompt (troncature char-boundary + suffixe `"\n\n[… document tronqué — {N} caractères omis …]"`, texte persisté complet) → images base64 standard → checkpoint → `appel_annulable` (task.cancel coupe la requête httpx en vol) → classification erreurs → retries conditionnels → parse (défauts vides + sanitize).
- Retries conditionnels : vision refusée 4xx **avec image** → warn `"vision refusée par le modèle (HTTP {code}) — retry texte seul"` + checkpoint + 1 seul `chat_json` texte seul ; timeout → sonde `/api/ps` : modèle chargé (tag-tolérant) → warn `"timeout LLM mais modèle désormais chargé — retry accordé (1 fois)"` + 1 retry ; non chargé → `Fatal("timeout_llm_sans_modele : timeout LLM et modèle non chargé — échec systématique probable")` ; sonde KO → `Fatal("ollama_injoignable : timeout LLM puis sonde KO ({sonde})")` ; réponse 2xx illisible → `Other("appel LLM impossible : réponse illisible ({detail})")` (retryable).
- Ollama `/api/chat` body : `{"model", "messages":[{role:"system",content},{role:"user",content,"images":[b64…] (absent si vide)}], "stream": false, "format": "json", "options": {"temperature", "num_ctx"}}` ; client httpx par appel, `trust_env=False`, timeout `docia_llm_timeout_secs` ; fallback texte seul : `temperature=0.1` codé, `num_ctx=16384`. `/api/tags` et `/api/ps` timeout 5 s. Tag-tolérance : `name == actif or name.split(':')[0] == actif`.
- Extraction : PDF `pdftotext -enc UTF-8 <path> -` ; si `len(trim) < docia_scan_threshold_chars` → OCR entier : `pdftoppm -r {ocr_dpi} -png <path> <tmp>/page` + `tesseract <page> - -l {ocr_lang}` par page (tri numérique du suffixe, `\n` join) ; images : tesseract direct ; autres mimes → `Skipped("format_non_supporte")` ; chaque subprocess : timeout `docia_text_page_timeout_secs` + kill ; messages d'erreur : `"{program} : lancement impossible ({err})"`, `"{program} : code {n} — {stderr}"`, `"{program} : timeout de {dur} dépassé"`, `"pdftoppm : aucune page rasterisée"`. `truncate_text` : coupure à `max_bytes` octets, frontière UTF-8. `first_page_image` : png/jpeg/gif/bmp octets bruts ; **tiff/webp → None** ; pdf → `pdftoppm -f 1 -l 1 -r {vision_dpi} -png` → `("image/png", bytes)` ; tout incident → None.
- Prompt système défaut : `PROMPT_SYSTEM_DEFAULT` (texte intégral dans `settings.rs` l.36-56, placeholders `{categories}`/`{fields}`, se termine par `\n`) — **copier le texte à l'identique depuis le repo Rust**. Rendu : catégorie → `- code "{code}" ({label} : {description|Sans description})\n` ; champ → `- "{name}" (type : {Text|Date}) : {description|sans description}\n` ; user = `<document>\n{json.dumps({"texte": texte}, ensure_ascii=False)}\n</document>` (texte JSON-échappé).
- Validation : profil → ≥1 catégorie, codes/noms non vides + uniques. Sanitize : suggestions hors liste → retirées + `"categorie_hors_liste_rejetee: {code}"` (aussi pour `alternates`) ; champs limités aux demandés, ordre du profil ; date hors `YYYY-MM-DD` **valide calendrier** → `value=None` + `"champ_date_invalide: {name}"` ; abstention → rien. Confidences : jamais recalculées ni plafonnées.

### A5. Schéma DB final (une seule migration — base vide)

`backend/migrations/020_docia_schema.sql` (idempotent, tables+contraintes finaux y compris `cancelled`) :

```sql
CREATE TABLE IF NOT EXISTS analyses (
    id VARCHAR(36) PRIMARY KEY,
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending','running','done','error','skipped','cancelled')),
    processor VARCHAR(32),
    profile JSONB NOT NULL,
    result JSONB,
    warnings JSONB NOT NULL DEFAULT '[]',
    error TEXT,
    requested_by TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    finished_at TIMESTAMPTZ
);
CREATE TABLE IF NOT EXISTS jobs (
    id VARCHAR(36) PRIMARY KEY,
    analysis_id VARCHAR(36) NOT NULL REFERENCES analyses(id),
    state TEXT NOT NULL DEFAULT 'pending'
        CHECK (state IN ('pending','running','done','error','cancelled')),
    attempts INT NOT NULL DEFAULT 0,
    next_attempt_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_jobs_state_next_attempt ON jobs (state, next_attempt_at);
CREATE INDEX IF NOT EXISTS idx_analyses_status ON analyses (status);
CREATE TABLE IF NOT EXISTS app_settings (
    key TEXT PRIMARY KEY,
    value JSONB NOT NULL,
    updated_by TEXT NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
```

Modèles SQLAlchemy (`backend/models.py`, sur `hub_socle.database.Base`, importés avant `create_app`) : `Analysis`, `Job`, `AppSetting` avec les mêmes colonnes ; JSON via `sa.JSON().with_variant(postgresql.JSONB(), "postgresql")` (compat SQLite tests) ; `CheckConstraint` identiques dans les modèles (create_all les émet aussi).

### A6. Config env (defaults, `config.rs` l.73-93)

`DOCIA_MAX_FILE_BYTES=52428800`, `DOCIA_MIN_TEXT_CHARS=200`, `DOCIA_TEXT_MAX_BYTES=2097152`, `DOCIA_TEXT_PAGE_TIMEOUT_SECS=30`, `DOCIA_LLM_TIMEOUT_SECS=180`, `DOCIA_RESULT_RETENTION_DAYS=90`, `DOCIA_MAX_CONCURRENT_ANALYSES=1`, `DOCIA_PROCESSOR=text-v1`, `DOCIA_MODEL=docia-llm`, `DOCIA_OLLAMA_URL=http://ollama:11434`, `DOCIA_WORKER_ENABLED=1`.

---

### Task 1: Bascule infra — archive Rust + scaffold + socle sain

**Files:** (ops) `APPS_archives/doc-ia-rust-0.8.1/` (déplacement), nouvelle `APPS/doc-ia/` scaffoldée ; copie `backend/m2m_share.yaml` ; `.env` : `IS_SHARED=true` + les 10 `DOCIA_*` de A6 ; `depends.yaml` inchangé (`depends_on: []`).

**Interfaces:** Produces : app scaffoldée saine (`make health` 200, tests template verts), `backend/m2m_share.yaml` en place (contrat M2M du socle), archive Rust à `APPS_archives/doc-ia-rust-0.8.1/` (chemin référencé par toutes les tâches suivantes).

- [ ] **Step 1: Backup coffre par précaution** — `./hubctl vault backup_all` ou backup de l'app via MCP (`hub_backup`). Vérifier l'archive créée (non destinée à être restaurée).
- [ ] **Step 2: Arrêter et archiver l'app Rust** — `cd APPS/doc-ia && make down` (conteneurs stoppés ; **l'image `doc-ia-ollama` et le volume `ollama_models` — modèle Qwen2.5-VL baked — persistent sur l'hôte et seront réutilisés tels quels en Task 13**) ; `mkdir -p APPS_archives && git -C APPS/doc-ia status` propre (specs déjà commitées) ; `mv APPS/doc-ia APPS_archives/doc-ia-rust-0.8.1`. Vérifier : `APPS/doc-ia` n'existe plus.
- [ ] **Step 3: Scaffold** — depuis la racine POULIDOR : `bash scripts/create_app.sh doc-ia --name "doc-ia"` (Python, mode clean). Vérifier post-conditions : `hub-app.yaml` `type: business`, `VERSION`=0.0.1, `INITIALISE.py` auto-supprimé.
- [ ] **Step 4: Boot sain** — `cd APPS/doc-ia && make sync-env && make up` ; `make health` → 200 ; `make logs-api` sans ERROR ; `make test` (template) vert. Puis `.env` : `IS_SHARED=true` + `restart-api` + health re-OK ; copier `m2m_share.yaml` du repo archivé vers `backend/m2m_share.yaml`.
- [ ] **Step 5: Copier ce plan + le spec** dans `APPS/doc-ia/docs/superpowers/` ; commit initial de la nouvelle app (`git init` si non fait) : `chore: scaffold doc-ia (portage FastAPI) — spec + plan`.

### Task 2: Modèles + migration unique

**Files:** Create `backend/models.py`, `backend/migrations/020_docia_schema.sql` (A5). Test: `backend/tests/test_models.py`.

**Interfaces:** Produces : `Analysis`, `Job`, `AppSetting` (classes SQLAlchemy sur `hub_socle.database.Base`, importables par toutes les tâches). Colonnes exactes = A5.

- [ ] **Step 1: Test** — `test_models_create_all_and_constraints` : engine PG de la fixture `pg_engine` (conftest, cf. Task 3), `Base.metadata.create_all` ; INSERT `Analysis(status='cancelled')` OK ; INSERT `status='bogus'` → `IntegrityError` (CHECK) ; `Job.state='cancelled'` OK. `test_json_roundtrip` : `result={"classification":[{"code":"c","confidence":0.9,"alternates":[]}]}` relu identique.
- [ ] **Step 2: Run** `pytest backend/tests/test_models.py -v` → FAIL (modules absents).
- [ ] **Step 3: Implémenter** `models.py` (colonnes A5, CheckConstraint, JSON variant) + migration SQL A5.
- [ ] **Step 4: Run** → PASS (via Task 3 conftest PG).
- [ ] **Step 5: Commit** `feat(models): schéma analyses/jobs/app_settings (parité Rust 100-120 fusionnée)`.

### Task 3: Conftest PG jetable + config env

**Files:** Modify `backend/tests/conftest.py` (ajouts, garder les fixtures template) ; Create `backend/tests/pg_utils.py`, `backend/config.py`. Test: `backend/tests/test_config.py`.

**Interfaces:** Produces : fixture `pg_engine` (async engine sur database jetable `docia_test`, créée/détruite par session pytest ; skip si PG injoignable — les tests PG tournent dans `make test-docker` et localement si compose up), fixture `docia_state` (AppState minimal, cf. Task 4), fixture `service_token` (token type=service via `create_mock_token` socle) ; module `config.py` : `@dataclass(frozen=True) Config` + `Config.from_env()` lisant A6 (os.getenv, defaults exacts).

- [ ] **Step 1: pg_utils** — `async def create_test_db() -> dsn` : connect asyncpg sur la base `postgres` (env POSTGRES_*), `DROP DATABASE IF EXISTS docia_test WITH (FORCE)`, `CREATE DATABASE docia_test`, retourne DSN ; fixture `pg_engine` : create_async_engine(dsn) + `Base.metadata.create_all` + `apply_migrations`, teardown drop. (Miroir du harness Rust `backend/tests/common/`.)
- [ ] **Step 2: Test config** — `test_config_defaults` : env vide → toutes les valeurs A6 ; `test_config_env_override` : `DOCIA_MAX_FILE_BYTES=1000` → 1000.
- [ ] **Step 3: Run** `pytest backend/tests/test_config.py -v` → FAIL puis implémenter `config.py` → PASS.
- [ ] **Step 4: Run** `pytest backend/tests/test_models.py -v` avec compose up → PASS (PG réel). `make test-docker` : tests PG non-skippés.
- [ ] **Step 5: Commit** `test(conftest): PG jetable + config DOCIA env`.

### Task 4: State + settings (catalogue, validation, hot-reload)

**Files:** Create `backend/state.py` (AppState, RuntimeSettings, AdjustableSemaphore, CancellationToken), `backend/settings.py` (CATALOG A2, `validate_value`, `apply_db_overrides`, `marquer/reconcile_if_degraded`). Test: `backend/tests/test_settings.py`.

**Interfaces:** Produces (consommées par Tasks 6-13) :
- `RuntimeSettings` : dataclass immuable, champs = les 18 clés A2 (types Python).
- `AppState` : `.config`, `.ollama` (OllamaClient sur `config.DOCIA_OLLAMA_URL` — utilisé par worker, processor et routes engine/models), `.settings` (RuntimeSettings, swap atomique), `.settings_lock` (asyncio.Lock pour écritures), `.semaphore` (AdjustableSemaphore, cible = `docia_max_concurrent_analyses`), `.temp_paths` (dict id→path + lock), `.cancel_tokens` (dict id→CancellationToken), `.breaker` (dataclass `open: bool, reason: str|None, last_probe: float`), `.running_tasks` (dict id→asyncio.Task), `.degraded: bool`. Méthodes : `snapshot() -> RuntimeSettings`, `store_settings(rs)`, `adjust_semaphore(target)`.
- `AdjustableSemaphore` : `.target`, `async acquire()`, `release()`, `async set_target(n)` (hausse : release immédiat de la diff ; baisse : acquire de la diff en tâche de fond, plancher 1).
- `CancellationToken` : `.event` (asyncio.Event), `cancel()`, `is_cancelled()`, `checkpoint()` (raise `ProcessorError.Cancelled` si annulé).
- `settings.validate_value(key, value) -> str|None` (raisons A2) ; `settings.apply_db_overrides(state, rows)` (rebuild depuis config+rows, rows illisibles → warn+saut) ; `settings.reconcile_if_degraded(state, session_factory)`.

- [ ] **Step 1: Tests** — `test_validate_value_messages` : chaque raison de A2 (inconnue, hors plage, entier attendu, nombre attendu, chaîne vide, max_len, placeholders manquants, bool non strict `"true"`→rejet) ; `test_catalog_complet` : 18 clés, plages/défauts/labels = A2 ; `test_apply_db_overrides_rebuild` : rows DB → snapshot, row hors plage → warn+sautée, env-only jamais pilotables ; `test_semaphore_adjust` : cible 1→3 (3 acquire concurrents OK), 3→1 (les nouveaux acquire attendent).
- [ ] **Step 2: Run** → FAIL.
- [ ] **Step 3: Implémenter** `settings.py` + `state.py` (PROMPT_SYSTEM_DEFAULT copié intégralement de `settings.rs` l.36-56 du repo archivé — vérifier par comparaison de chaîne dans le test `test_prompt_default_identique`).
- [ ] **Step 4: Run** → PASS.
- [ ] **Step 5: Commit** `feat(settings): catalogue 18 clés + hot-reload + state partagé`.

### Task 5: Prompt

**Files:** Create `backend/prompt.py`. Test: `backend/tests/test_prompt.py`.

**Interfaces:** Produces : `build_prompt(profile: dict, texte: str, rs: RuntimeSettings) -> tuple[str, str]` (system, user) — rendu A4 (catégories/champs, placeholders replace, user `<document>\n{json}\n</document>`) ; `tronquer_pour_prompt(texte, max_chars) -> str` (frontière de char + suffixe `"\\n\\n[… document tronqué — {N} caractères omis …]"`).

- [ ] **Step 1: Tests** — `test_build_prompt_categories_fields` : profil 2 catégories (1 sans description) + champ date avec/sans description → lignes `- code "…" (…)`, `(type : Text|Date)` exactes ; `test_user_message_json_escape` : texte avec guillemets+retours → JSON-échappé, balises `<document>` ; `test_tronquer_suffixe` : 100 chars, max 50 → 50 chars + suffixe comptant `{N}` omis ; `test_tronquer_utf8_boundary` : texte avec emoji, coupe sans casser de char.
- [ ] **Step 2: Run** → FAIL. **Step 3: Implémenter.** **Step 4: Run** → PASS. **Step 5: Commit** `feat(prompt): rendu template + troncature (parité prompt.rs)`.

### Task 6: Extraction

**Files:** Create `backend/extraction.py`. Test: `backend/tests/test_extraction.py`.

**Interfaces:** Produces : `async run_extraction(mime, path, rs) -> str` (Skipped/erreurs via exceptions `ExtractionSkipped(reason)` / `ExtractionError(msg)`, messages A4) ; `truncate_text(texte, max_bytes) -> str` ; `first_page_image(mime, path, rs) -> tuple[str, bytes] | None` ; `sniff_mime(head16: bytes) -> str`.

- [ ] **Step 1: Tests** — `test_sniff_mime` : les 6 familles + fallback octet-stream ; `test_pdf_natif_vs_ocr` (skip si poppler/tesseract absents : `shutil.which`) : PDF texte riche (fixture `tests/fixtures/text.pdf` générée par pdftotext roundtrip ou PDF minimal committé) → direct ; PDF quasi vide (fixture 1 page blanche) → OCR (assert texte non vide si tesseract présent) ; `test_image_tesseract` (PNG committé avec texte) → texte contient le mot ; `test_format_non_supporte` : bytes ZIP → `ExtractionSkipped("format_non_supporte")` ; `test_truncate_utf8` ; `test_first_page_image_pdf` → `("image/png", …)`, tiff/webp → None ; `test_timeout_subprocess` : faux binaire lent (script sh) → `ExtractionError("… timeout de …")`.
- [ ] **Step 2: Run** → FAIL (hors skips). **Step 3: Implémenter** (`asyncio.create_subprocess_exec`, timeout+kill, tempdir, tri numérique pages). **Step 4: Run** → PASS. **Step 5: Commit** `feat(extraction): poppler/tesseract subprocess + truncate + vision (parité extraction.rs)`.

### Task 7: Validation

**Files:** Create `backend/validation.py`. Test: `backend/tests/test_validation.py`.

**Interfaces:** Produces : `validate_profile(profile: dict) -> list[str]` (messages A1) ; `sanitize_result(result: dict, profile: dict) -> dict` (A4 : filtre classification+alternates, champs demandés ordre profil, dates strictes, warnings exacts) ; `est_date_iso(v: str) -> bool` (forme + calendrier).

- [ ] **Step 1: Tests** (miroir `test_validation.rs` l.137-278) — `test_hors_liste_rejetee` : classification `code="inconnu"` → retirée + warning exact `categorie_hors_liste_rejetee: inconnu` ; alternates idem ; `test_champs_ordre_profil` : champs non demandés ignorés, demandés ordre profil ; `test_date_invalide` : `2026-02-30` → value None + `champ_date_invalide: naissance` ; `2026-02-28` OK ; `test_abstention_sans_warning` ; `test_validate_profile_messages` (5 messages A1).
- [ ] **Step 2: Run** → FAIL. **Step 3: Implémenter.** **Step 4: Run** → PASS. **Step 5: Commit** `feat(validation): garde anti-hallucination (parité validation.rs)`.

### Task 8: Client Ollama

**Files:** Create `backend/ollama.py`. Test: `backend/tests/test_ollama.py`.

**Interfaces:** Produces : `@dataclass LlmOptions(model, timeout_secs, temperature, num_ctx)` ; `class OllamaError(Exception)` variantes `Reseau(detail)`, `Statut(code, corps)`, `Delai`, `Reponse(detail)` ; `class OllamaClient(base_url)` avec `async chat_json_v(system, user, images, opts) -> dict`, `async chat_json(system, user, opts|None) -> dict` (temp 0.1 + num_ctx 16384 codés), `async list_models() -> list[str]`, `async list_loaded() -> list[dict]` ; `modele_present(models, actif) -> bool` (tag-tolérant A4).

- [ ] **Step 1: Tests** (httpx `MockTransport`) — `test_chat_payload_shape` : body = A4 exact (stream false, format json, options temperature/num_ctx, `images` absent si vide) ; `test_erreurs_taxonomie` : connexion refusée → `Reseau` ; 500 → `Statut(500, corps)` ; 404 → `Statut(404,…)` ; timeout → `Delai` ; 2xx sans `message.content` → `Reponse("champ message.content absent : …")` ; contenu non-JSON → `Reponse("contenu non-JSON : …")` ; `test_list_models_tags` : parse `models[].name`, tableau absent → `Reponse` ; `test_list_loaded` ; `test_tag_tolerant` : `docia-llm:latest` ≡ `docia-llm`.
- [ ] **Step 2: Run** → FAIL. **Step 3: Implémenter** (`httpx.AsyncClient(trust_env=False, timeout=…)` par appel). **Step 4: Run** → PASS. **Step 5: Commit** `feat(ollama): client httpx + taxonomie erreurs (parité ollama.rs)`.

### Task 9: Worker

**Files:** Create `backend/worker.py`. Test: `backend/tests/test_worker.py` (fixture `pg_engine`).

**Interfaces:** Consumes : `AppState` (Task 4), `OllamaClient` (8), `run_extraction` (6), `build_prompt` (5), `sanitize_result` (7), `ProcessorError` + `process` (Task 10 — **ordre d'exécution : implémenter la Task 10 AVANT celle-ci**, la taxonomie vit dans `processor.py` et `worker.py` l'importe). Produces : `async worker_loop(app)` (tick 2 s, sweep 24 h, reconcile degraded), `reset_orphans(session)`, `claim_job(session) -> Job|None` (SQL A3), `process_job(app, job)` (budget wait_for + annulation), `persist_success/skipped/cancelled`, `fail_job` (backoff `attempts*10 s`), `fail_job_fatal`, `annulation_tardive`, `sweep_retention(session, days)`, `sonde_ollama(app)` (breaker, throttle 10 s), `pause_active(app)` (setting `docia_worker_enabled`).

- [ ] **Step 1: Tests PG** — `test_claim_skip_locked` : 2 jobs pending, 2 claims concurrents (2 sessions) → ids distincts ; `test_retry_backoff` : process lève `Other` → après tick, job pending attempts=1, `next_attempt_at ≈ now+10 s`, analyse reste `running` ; attempts=3 → job error + analyse error ; `test_fatal_no_retry` : `Fatal("ollama_injoignable : x")` → error immédiat, 1 seule tentative ; `test_budget_depasse` : process qui dort > budget (setting réduit) → `Fatal("budget_depasse : budget d'analyse dépassé (…)")` ; `test_cancel_running` : process long + `cancel` (token set + task.cancel) → analyse `cancelled`, job `cancelled`, source purgée ; `test_annulation_tardive` : process réussit MAIS token annulé pendant finalisation → analyse `cancelled` (jamais done) ; `test_late_cancel_never_done_after_202` (doublon d'assertion du Review Focus 2) ; `test_sweep_retention` : analyses terminales anciennes purgées (jobs puis analyses), récentes conservées, rollback sur erreur ; `test_reset_orphans` ; `test_breaker_reopen` : breaker ouvert + sonde KO → pas de claim, attempts intactes ; `test_breaker_close` : sonde OK + modèle présent (tag-tolérant) → refermé.
- [ ] **Step 2: Run** `pytest backend/tests/test_worker.py -v` → FAIL. **Step 3: Implémenter** worker.py (SQL A3 exact, taxonomie, persistance, late-annulation, sweep, breaker). **Step 4: Run** → PASS (local si compose up, sinon `make test-docker`). **Step 5: Commit** `feat(worker): claim SKIP LOCKED, retries/backoff, annulation, breaker, sweep`.

### Task 10: Processor + upload streaming

**Files:** Create `backend/processor.py` (taxonomie + pipeline), `backend/upload.py` (streamer_fichier). Test: `backend/tests/test_processor.py`, `backend/tests/test_upload.py`.

**Interfaces:** Produces : `class ProcessorError(Exception)` variantes `.Skipped(msg)`, `.Fatal(msg)`, `.Cancelled`, `.Other(msg)` ; `async def process(app_state, analysis_id, profile, source_path, session_factory, cancel_token) -> tuple[dict, str]` (result, texte ; client Ollama = `app_state.ollama`) — pipeline A4 (checkpoints 1-3, vision systématique, filet lisibilité, retries conditionnels, parse+défauts vides+sanitize) ; `streamer_fichier(request, limite_bytes) -> tuple[str, str|None]` (chemin temp, profile JSON string) — multipart incrémental via `python-multipart`, champs `file`/`profile`, inconnus ignorés, `file` dupliquée = dernier gagnant, dépassement → `UploadTooLarge(nom, taille_mo, max_mo)` (ne lit PAS la suite).

- [ ] **Step 1: Tests processor** (OllamaClient factice injecté) — `test_texte_insuffisant` : min_chars élevé, sans image → result warnings `["texte_insuffisant"]`, **aucun appel LLM** ; `test_vision_systematique` : PDF natif → first_page_image appelé ; `test_vision_4xx_fallback_texte` : chat_v 422 avec image → warn exact `"vision refusée par le modèle (HTTP 422) — retry texte seul"` + chat_json une fois ; `test_timeout_probe_retry` : Delai puis /api/ps modèle chargé → retry 1 fois OK ; modèle absent → `Fatal("timeout_llm_sans_modele : …")` exact ; `test_5xx_fatal` : `Fatal("ollama_5xx : HTTP 500 — …")` ; `test_reponse_illisible_retryable` : `Other("appel LLM impossible : réponse illisible (…)")` ; `test_checkpoint_cancel` : token annulé au checkpoint 2 → `Cancelled` ; `test_result_text_tronque_persist` : result.text borné à `docia_text_max_bytes`, prompt borné à `docia_prompt_max_chars` (suffixe).
- [ ] **Step 2: Tests upload** (httpx ASGI client Task 11 ou transport direct) — `test_413_message_exact` : fichier > limite (snapshot) → `UploadTooLarge` avec message `"Fichier trop volumineux : gros.pdf (52.1 Mo, maximum 50 Mo)"` ; le serveur ne consomme pas la suite (assert via stream artificiellement lent / compteur de chunks lus) ; `test_champs_inconnus_ignores` ; `test_file_duplique_dernier_gagnant` ; `test_profile_json_string`.
- [ ] **Step 3: Run** → FAIL. **Step 4: Implémenter.** **Step 5: Run** → PASS. **Step 6: Commit** `feat(processor+upload): pipeline text-v1 + multipart streamé 413 (parité processor.rs/analyses.rs)`.

### Task 11: Routes analyses + deps auth

**Files:** Create `backend/routes/__init__.py`, `backend/routes/deps.py`, `backend/routes/analyses.py`. Modify `backend/main.py` (assemblage : clear routes démo items AVANT create_app, `create_app(routers=[analyses_router, admin_router], models=[Analysis, Job, AppSetting], lifespan_extra=worker_lifespan)`) — assembly complète finalisée en Task 13. Test: `backend/tests/test_analyses_api.py`.

**Interfaces:** Produces : `deps.require_service_account` (dépendance FastAPI : token type=service via `hub_socle.auth`, 401/403 byte-exact socle, 403 `{"detail": "Accès réservé aux service accounts"}`) ; `deps.autorise_console` (service OU rôle app ≥ admin via primitives `hub_socle.auth`, 403 `{"detail": "Rôle insuffisant. Requis: admin, Actuel: <rôle>"}`) ; `analyses_router` (POST + GET) ; `admin_router` (Tasks 12). Shapes = A1 (202/413/422/404/401/403/500).

- [ ] **Step 1: Tests** (fixtures template `client`/`m2m_client` + `mock_hub_auth`, service token) — `test_post_202` : multipart `file`+`profile` valide → 202 `{"id": uuid4, "status": "pending"}` + lignes analyses+jobs créées (même transaction : rollback simulé?) + `requested_by`=sub + fichier présent dans `temp_paths` ; `test_413` (Review Focus 1) ; `test_422_sans_file` / `test_422_sans_profile` / `test_422_profil_invalide` (JSON cassé + catégories vides/dupliquées : messages A1) ; `test_422_multipart_invalide` ; `test_get_200_shape` (champs exacts, timestamps RFC3339, result null) ; `test_get_404` ; `test_403_user_token` (`Accès réservé aux service accounts`) ; `test_unknown_fields_ignored`.
- [ ] **Step 2: Run** → FAIL. **Step 3: Implémenter** deps + analyses. **Step 4: Run** → PASS + `make test-docker` + `make health` + logs propres (verify-feature). **Step 5: Commit** `feat(api): POST/GET analyses + auth service-account (byte-exact)`.

### Task 12: Routes admin (composite + console 8 routes)

**Files:** Create `backend/routes/admin.py`. Test: `backend/tests/test_admin_api.py`.

**Interfaces:** Consumes : `autorise_console`, `OllamaClient.list_models/list_loaded`, settings store. Produces : `admin_router` complet (A1 : models, reprocess, cancel + 8 routes console, shapes et SQL exacts — list avec window count, jobs counts en dur, stats `error_rate` dénominateur avec cancelled, engine probes dégradées).

- [ ] **Step 1: Tests** (miroir `test_admin_api.rs` l.482-1277) — `test_models_ollama_ko` → 200 `{"active":…,"installed":[],"ollama_ok":false}` ; `test_reprocess_running_409` (`analyse_en_cours`, aucune écriture) ; `test_reprocess_202_reset` (result NULL, warnings [], status pending, nouveau job) ; `test_reprocess_404` ; `test_cancel_pending_200` (+ purge fichier + token retiré) ; `test_cancel_running_202` (`cancel_requested: true`) ; `test_cancel_terminal_409` (`deja_terminee`) ; `test_list_filtres` (status/q préfixe/requested_by/limit clamp 1..100/offset, `duration_secs`, `warning` = premier warning, `total`) ; `test_detail_200_404` ; `test_jobs_counts` (clés en dur à 0) ; `test_stats_formules` (avg 0.0, error_rate dénominateur, queue_depth) ; `test_settings_get_sources` (db/default/env) ; `test_settings_put_atomic` (Review Focus 3 : 1 clé invalide → 422 + détail composite + AUCUNE écriture) ; `test_settings_put_ok` (upserts, `{"updated":[keys]}`, snapshot rebuilt) ; `test_settings_delete_422_inconnue` / `200` ; `test_engine_probes` (tags KO vs ps KO seul) ; `test_gate_composite` : service OK, user admin OK, user viewer → 403 byte-exact.
- [ ] **Step 2: Run** → FAIL. **Step 3: Implémenter.** **Step 4: Run** + verify-feature. **Step 5: Commit** `feat(admin): routes M2M + console (shapes byte-exact)`.

### Task 13: Assemblage main.py + lifespan + compose/infra

**Files:** Modify `backend/main.py`, `docker-compose.yml`, `Dockerfile.backend` (poppler/tesseract), `.env.example` (DOCIA_* A6), copie `docker/Dockerfile.ollama`, `docker/ollama-entrypoint.sh`, `docker/Modelfile`, `nginx.conf` (`client_max_body_size 1G`), volumes `storage_data`/`uploads_data`/`ollama_models`, alias réseau `backend`. Test: `backend/tests/test_assembly.py`.

**Interfaces:** Produces : app montée complète (routes socle + analyses + admin, items NON servi → 404), worker spawné par `lifespan_extra` (reset orphans + loop ; `DOCIA_WORKER_ENABLED=0` → pas de spawn), settings dégradés → reconcile au tick + GET.

- [ ] **Step 1: Test assembly** — `test_items_demo_absent` : GET `/api/items` → 404 ; `test_routes_metier_montees` ; `test_worker_master_switch` : env `DOCIA_WORKER_ENABLED=0` + lifespan → aucun tick (mock) ; `test_lifespan_extra_after_migrations` (pattern canari : `app.router.lifespan_context(app)`).
- [ ] **Step 2: Run** → FAIL. **Step 3: Implémenter** main.py + infra. **Réutilisation Ollama SANS rebuild ni re-téléchargement** (décision partenaire « réutiliser ollama ») : le nouveau compose déclare le service `ollama` **identique** à l'archivé (image épinglée 0.40.17, `OLLAMA_KEEP_ALIVE=30m`, healthcheck start_period 300 s, mem 12g) — même nom de projet (`doc-ia`) ⇒ Docker réutilise **l'image déjà buildée** (`doc-ia-ollama`) et **le volume existant** `ollama_models` (modèle Qwen2.5-VL baked déjà dedans) : `make up` recrée le conteneur en secondes, aucun GGUF re-téléchargé. Les fichiers `docker/{Dockerfile.ollama,ollama-entrypoint.sh,Modelfile}` sont copiés de l'archive **uniquement comme recette de rebuild si l'image était purgée** (couches cachées ⇒ instantané). Api : env DOCIA_* + `DOCIA_OLLAMA_URL=http://ollama:11434` forcé + volumes `storage_data`/`uploads_data` + alias réseau `backend`. **Step 4: Run** + `make up` + `make health` + `make logs-api` (boot propre, register Hub OK, ollama healthy). **Step 5: Commit** `feat(app): assemblage create_app + infra compose (ollama GPU, volumes, nginx)`.

### Task 14: Frontend

**Files:** Copy depuis l'archive Rust vers `frontend/src/` : `App.jsx`, `components/{AnalysesTab,AnalyseDrawer,JobsTab,EngineTab,SettingsTab}.jsx`, `lib/format.js`, `styles/index.css` (et remplacer `routes/index.jsx` squelette par le shell App — adapter `main.jsx` template pour rendre `<App/>` au lieu du RouterProvider, ou conserver le routeur template avec une seule route index rendant App) ; Modify `frontend/package.json` (+ `lucide-react ^0.460.0`), `frontend/vite.config.js` (proxy `/api` → port API réel du `.env`), `frontend/index.html` (titre « doc-ia »). Test: `make verify-ui` (smoke Playwright) + build.

**Interfaces:** Consumes : endpoints Task 11-12 (identiques). Produces : console 4 onglets fonctionnelle contre le backend Python.

- [ ] **Step 1: Copier + adapter** (imports `@poulidor/hub-socle` identiques ; seule adaptation attendue : point d'entrée et proxy). **Step 2:** `npm install && npm run build` OK ; `make up` → console accessible, 4 onglets rendent, stats/analyses/jobs/engine/settings s'affichent contre les fixtures DB de test. **Step 3:** `make lint-classes` + `make verify-ui` verts. **Step 4: Commit** `feat(front): console doc-ia recopiée (4 onglets, HUBCSS socle)`.

### Task 15: Recette finale + docs + release

**Files:** Create `docs/API.md` (adapté du repo archivé), README ; Modify `VERSION` → `1.0.0`, `CHANGELOG.md` (entrée 1.0.0 : portage depuis Rust 0.8.1, parité contrat). Recette :

- [ ] **Step 1: Portage complet des tests** — vérifier la couverture des 8 fichiers Rust de référence (A1 note finale : `test_analyses_api`, `test_admin_api`, `test_worker`, `test_docia_settings`, `test_validation`, `test_processor`, `test_extraction`, `test_ollama`) : chaque comportement testé en Rust a son pytest équivalent ; compléter les gaps. `make test` + `make test-docker` verts.
- [ ] **Step 2: Suite de contrat** — `cd HUBsocle && CONTRACT_BASE_URL=http://localhost:<API_PORT> CONTRACT_ADMIN_TOKEN=… make test-contract` : verte **hors `test_contract_items.py`** (décision §5 du spec).
- [ ] **Step 3: E2E M2M** — POST d'un PDF réel avec token service-account (via `/api/m2m/call/doc-ia` depuis une autre app ou curl direct) → 202 → polling GET → done avec classification/champs/warnings ; reprocess + cancel (pending et running).
- [ ] **Step 4: E2E ged-am** — depuis ged-am : dépôt d'un document → job IA créé → suggestion appliquée (discovery par slug `doc-ia`, polling `GET /api/v1/analyses/{id}` OK).
- [ ] **Step 5: Docs + release** — README/API.md mis à jour (stack Python), VERSION 1.0.0, CHANGELOG ; gate `release-on-main` (bump cohérent, commit, push) ; `make health` post-deploy.
