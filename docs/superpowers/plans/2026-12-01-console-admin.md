# Console admin Doc IA v0.5 — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Console admin à onglets (Analyses+détail, Jobs, Moteur, Réglages) exposant données métier et opérationnelles de Doc IA, avec 15 réglages pilotables à chaud (DB → snapshot mémoire) sans toucher au contrat M2M.

**Architecture:** Backend Rust : nouvelle table `app_settings` (overrides JSONB au-dessus des défauts env), snapshot `RuntimeSettings` en `RwLock` dans `AppState` (lecture clone, jamais de guard across `.await`), worker/processeur lisent le snapshot par tick/appel ; 8 routes admin internes gated `require_role(ADMIN)`. Frontend React : shell à onglets ARIA, composants par onglet, hooks socle `useApiQuery`/`useApiMutation`.

**Tech Stack:** Rust/Axum/SQLx/PostgreSQL 15 (tests : harness `common/mod.rs` — wiremock JWKS + PG jetable), React 18 + Vite + TanStack Query via `@poulidor/hub-socle`, Docker (cycle make de l'app).

**Spec:** `docs/superpowers/specs/2026-12-01-docia-console-admin-design.md` (lire avec ce plan ; les numéros § renvoient à la spec).

## Global Constraints

- Contrat M2M intact : shapes de `POST /api/v1/analyses`, `GET /api/v1/analyses/{id}` (service-account) et `/api/v1/models` INCHANGÉS ; `m2m_share.yaml` diff vide ; `reprocess` reste dans le yaml (409 = évolution additive, à noter dans `docs/API.md`).
- `validation.rs::sanitize_result` toujours appliqué, quel que soit le prompt édité.
- Aucun guard `RwLock` maintenu across `.await` : toujours `settings_snapshot()` (clone) en tête.
- Styles frontend : tokens `--hub-*` uniquement (aucun hex), classes existantes (`.card`, `.data-table*`, `.docia-badge-*`, `hub-*`), Lucide + `hub-icon`, pas d'`alert()`, pas de polling hors onglet Jobs (`refetchInterval: 5000`).
- Nouvelles routes : sous-routeur console `require_role(RoleLevel::ADMIN)` existant (`admin.rs:64-66`) — jamais dans `m2m_share.yaml`.
- Nouveaux fichiers Rust : en-tête SPDX AGPL + doc-comment français (convention du dépôt) ; commentaires français.
- Plages de validation (spec §5.2) copiées telles quelles dans `CATALOG` (ex. concurrence 1..=8, rétention 1..=3650, température 0.0..=1.0, prompt ≤ 10 000 car. avec `{categories}` ET `{fields}` requis).
- Branche `feat/console-admin` (worktree `.worktrees/_agents/feat-console-admin/`) ; commits conventionnels français ; pas de push `main` (merge final sérialisé = étape 4 agent-isolation-git + release-on-main).
- Build front local dans le worktree : symlink `socle → ../../HUBsocle` absent — le recréer (`ln -s ../../HUBsocle socle` depuis `APPS/doc-ia/socle`, cible relative `file:../socle/frontend`) ou valider via Docker.

## Review Focus

1. **PUT settings non atomique** (une clé invalide écrite quand même) → le test `settings_put_refuse_en_bloc` (Task 8) pin le 422 + zéro écriture + snapshot inchangé.
2. **Guard RwLock across `.await`** (blocage runtime) → règle : `settings_snapshot()` en tête de chaque tick/handler ; test `worker_lit_le_snapshot_courant` (Task 4).
3. **Reprocess en course** (double traitement, fichier purgé sous un job vivant) → test `reprocess_409_si_running_sans_ecriture` (Task 5).
4. **Régression contrat M2M** → tests existants de `test_analyses_api.rs`/`test_admin_api.rs` verts sans modif de shape ; `models_reflete_le_snapshot` (Task 8).
5. **Prompt privé de taxonomie** (placeholder manquant appliqué) → test `template_sans_placeholder_refuse` (Task 2) + validation PUT (Task 8).

---

### Task 1: Migration `110_docia_settings.sql`

**Files:**
- Create: `backend/migrations/110_docia_settings.sql`
- Modify: `backend/tests/test_migrations.rs`

**Interfaces:**
- Produces: table `app_settings(key TEXT PK, value JSONB NOT NULL, updated_by TEXT NOT NULL, updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW())` ; colonne `analyses.requested_by TEXT NULL`. Utilisé par Tasks 3, 5, 7, 8.

- [ ] **Step 1: Écrire la migration** (SQL exact de la spec §5.1 — `CREATE TABLE IF NOT EXISTS`, `ALTER TABLE ... ADD COLUMN IF NOT EXISTS`).
- [ ] **Step 2: Étendre `test_migrations.rs`** : après `apply_app_migrations`, asserter existence de `app_settings` (SELECT 1 FROM app_settings LIMIT 1) et de la colonne (`information_schema.columns WHERE table_name='analyses' AND column_name='requested_by'`).
- [ ] **Step 3: Run** `DATABASE_URL=$HUB_TEST_DATABASE_URL cargo test --test test_migrations` → PASS (skip gracieux sans DATABASE_URL : les steps test de ce plan supposent `HUB_TEST_DATABASE_URL` posée, convention harness).
- [ ] **Step 4: Commit** `feat: migration 110 settings + requested_by`

### Task 2: Module `settings.rs` — `RuntimeSettings`, `CATALOG`, validation, prompt par défaut

**Files:**
- Create: `backend/src/settings.rs`
- Modify: `backend/src/lib.rs` (+ `pub mod settings;`)
- Test: `backend/tests/test_docia_settings.rs` (nouveau)

**Interfaces:**
- Produces (Tasks 3,4,5,6,7,8,9-11 en dépendent) :
  - `#[derive(Clone, Debug)] pub struct RuntimeSettings` — les 15 champs typés de la spec §5.2 (noms = clés snake_case).
  - `pub const PROMPT_SYSTEM_DEFAULT: &str` — texte actuel de `build_prompt` (`prompt.rs:32-73`) avec `{categories}` et `{fields}` aux emplacements des listes rendues, consignes/schéma incluses.
  - `pub enum SettingKind { Int, Float, Str, Bool }` ; `pub struct SettingDef { pub key: &'static str, pub kind: SettingKind, pub min: f64, pub max: f64, pub max_len: usize, pub label: &'static str }` ; `pub const CATALOG: &[SettingDef]` (15 entrées, plages spec §5.2 ; Str : max_len seulement ; Bool : min=max=0).
  - `impl RuntimeSettings { pub fn from_config(cfg: &Config) -> RuntimeSettings ; pub fn get_json(&self, key: &str) -> Option<Value> ; pub fn set_json(&mut self, key: &str, value: &Value) -> Result<(), String> }` — `set_json` valide via `validate_value` puis affecte.
  - `pub fn validate_value(key: &str, value: &Value) -> Result<Value, String>` — clé inconnue → Err ; coerce + plages ; prompt : `contains("{categories}") && contains("{fields}")` + ≤ 10 000 car.
  - `pub fn build_prompt(profile: &Profile, text: &str, settings: &RuntimeSettings) -> (String, String)` — `prompt.rs` délégué : template = `settings.docia_prompt_system`, `{categories}`/`{fields}` remplacés par les blocs rendus aujourd'hui (`prompt.rs:36-54`), partie utilisateur inchangée (`<document>` + json! échappé).

- [ ] **Step 1: Écrire les tests failing** dans `tests/test_docia_settings.rs` : `defauts_conformes_a_la_spec` (from_config(map vide) → chaque champ = valeur §5.2 : 1, 90, 180, 30, 200, 2_097_152, 52_428_800, "docia-llm", 0.1, template défaut, "fra", 300, 100, 20, true) ; `plages_acceptent_et_refusent` (validate_value("docia_max_concurrent_analyses", 4)→Ok(4) ; 0 et 9→Err ; temperature 1.0→Ok, 1.5→Err) ; `template_sans_placeholder_refuse` (prompt sans `{categories}` → Err) ; `build_prompt_rend_le_template_et_la_taxonomie` (profils 2 catégories → la sortie contient les codes et plus aucun placeholder).
- [ ] **Step 2: Run** `cargo test --test test_docia_settings` → FAIL (module absent).
- [ ] **Step 3: Implémenter `settings.rs` + déplacer le texte de prompt dans `PROMPT_SYSTEM_DEFAULT`** ; `build_prompt` garde sa partie utilisateur telle quelle ; `prompt.rs` ne contient plus que le rendu des blocs + délégation.
- [ ] **Step 4: Run** `cargo test --test test_docia_settings` → PASS ; `cargo test` (tous) → PASS (processor/others compilent : `build_prompt` change de signature — mettre à jour les appels dans `processor.rs` avec un snapshot factice en attendant la Task 4, ou faire Task 4 d'un seul tenant si préféré : voir note Task 4).
- [ ] **Step 5: Commit** `feat: module settings (RuntimeSettings, CATALOG, template prompt)`

### Task 3: Snapshot en `AppState` — load DB, swap, réconciliation dégradée, concurrence

**Files:**
- Modify: `backend/src/state.rs` (champs + helpers), `backend/src/settings.rs` (fonctions DB), `backend/src/main.rs` (appel boot), `backend/src/worker.rs` (reconcile par tick)
- Test: `backend/tests/test_docia_settings.rs`

**Interfaces:**
- Produces :
  - `state.rs` : `pub settings: RwLock<RuntimeSettings>`, `pub settings_degraded: AtomicBool` ; `impl AppState { pub fn settings_snapshot(&self) -> RuntimeSettings ; pub fn store_settings(&self, s: RuntimeSettings) ; pub fn ajuster_concurrence(&self, nouvelle: usize) }` (plancher 1 ; croissance `add_permits(diff)`, réduction `forget(diff)`).
  - `settings.rs` : `pub async fn apply_db_overrides(state: &Arc<AppState>) -> sqlx::Result<usize>` (rebuild depuis `state.cfg` + rows `app_settings` coercées → `store_settings` ; retourne nb overrides) ; `pub async fn reconcile_if_degraded(state: &Arc<AppState>)` (si flag : retente, succès → flag bas + `info!`) ; `pub async fn upsert_setting(pool, key, value: &Value, updated_by: &str) -> sqlx::Result<()>` ; `pub async fn delete_setting(pool, key) -> sqlx::Result<()>` ; `pub async fn read_settings_state(pool, cfg: &Config) -> sqlx::Result<Value>` (shape GET de la spec §5.4 : `{settings:{<key>:{value,source,updated_by,updated_at}}, defaults:{...}}`).
  - `main.rs` : après `AppState::new` → `settings::reconcile_if_degraded(&state).await;` (pose/baisse le flag initial).
  - `worker.rs` : en tête de `worker_loop` loop → `settings::reconcile_if_degraded(&state).await;` (no-op si flag bas).

- [ ] **Step 1: Tests failing** (`test_docia_settings.rs`, PG via `setup_test_db`/`apply_app_migrations`) : `override_db_applique_au_snapshot` (upsert temperature 0.4 → apply_db_overrides → snapshot.docia_temperature==0.4 et retour 1) ; `reconcile_converge_le_mode_degrade` (flag levé + table présente → reconcile → flag bas) ; `ajuster_concurrence_croit_et_decroit` (permits init 1 → ajuster(3) → available_permits()==3 → ajuster(2) → 2 ; plancher : ajuster(0) → 1).
- [ ] **Step 2: Run** → FAIL.
- [ ] **Step 3: Implémenter** champ à champ (fonctions ci-dessus ; `apply_db_overrides` reconstruit TOUJOURS depuis cfg — idempotent, source de vérité = cfg+DB).
- [ ] **Step 4: Run** → PASS ; `cargo test` global vert.
- [ ] **Step 5: Commit** `feat: snapshot RuntimeSettings en AppState (DB overrides, reconcile, concurrence)`

### Task 4: Plumbing à chaud — worker, processeur, extraction, ollama

**Files:**
- Modify: `backend/src/worker.rs`, `backend/src/processor.rs`, `backend/src/extraction.rs`, `backend/src/ollama.rs`, `backend/src/prompt.rs` (signature)
- Test: `backend/tests/test_worker.rs`, `backend/tests/test_processor.rs`, `backend/tests/test_ollama.rs`, `backend/tests/test_docia_settings.rs`

**Interfaces:**
- Produces :
  - `worker.rs` : `run_once(state, processor)` (signature inchangée) — lit `settings_snapshot()` en tête ; `!settings.docia_worker_enabled` → `return false` sans claim ; `process_job(..., settings: &RuntimeSettings)` ; `persist_success(..., settings)` (text_max_bytes) ; `sweep_retention` lit le snapshot (rétention).
  - `worker::Processor` : `async fn process(&self, analysis_id: &str, profile: &Profile, temp_path: &Path, settings: &RuntimeSettings) -> Result<ProcessorOutput, ProcessorError>` (trait — `StubProcessor` du harness mis à jour).
  - `processor.rs` : `TextV1 { base_url: String }` (`cfg` figé supprimé) ; lit du snapshot : min_text_chars, page timeout, ocr lang/dpi, vision dpi, scan threshold, `LlmOptions`.
  - `extraction.rs` : `run_extraction(path, mime, settings: &RuntimeSettings)`, `first_page_image(path, mime, settings) -> Option<String>` — constantes `SCAN_TEXT_THRESHOLD`/`OCR_DPI`/`OCR_LANG`/`VISION_DPI` supprimées (défauts vivent dans `settings.rs`) ; `truncate_text` inchangé.
  - `ollama.rs` : `pub struct LlmOptions { pub model: String, pub timeout_secs: u64, pub temperature: f64 }` ; `chat_json_v(&self, system, user, images, opts: &LlmOptions)` (temperature du payload = `opts.temperature`, plus le littéral 0.1 de `ollama.rs:127`) ; `chat_json` conservé, délègue avec `LlmOptions` dérivé de `self` (compat tests).

- [ ] **Step 1: Test failing** `worker_lit_le_snapshot_courant` (test_worker.rs) : insère analyse+job via helpers existants (`insert_analysis`/`insert_job`, `backdate_job`), `store_settings` avec `docia_worker_enabled=false` → `run_once` → `false` et job toujours `pending` ; puis `docia_worker_enabled=true` avec `StubProcessor` → job converge. (Compile : adapter `StubProcessor::process` au nouveau trait.)
- [ ] **Step 2: Run** `cargo test --test test_worker` → FAIL/compile errors.
- [ ] **Step 3: Implémenter** les signatures ci-dessus, chaines d'appel mises à jour (`run_once` → `process_job` → `processor.process(..., &settings)`) ; `main.rs` inchangé (TextV1::new garde sa signature, construit `base_url` depuis cfg).
- [ ] **Step 4: Run** `cargo test` global → PASS (tests extraction/ollama adaptés aux nouvelles signatures : passer un `RuntimeSettings::from_config` factice).
- [ ] **Step 5: Commit** `feat: lecture des réglages à chaud (worker, processeur, extraction, ollama)`

### Task 5: Reprocess corrigé + POST analyses (requested_by, limite snapshot, plafond corps)

**Files:**
- Modify: `backend/src/routes/admin.rs` (reprocess), `backend/src/routes/analyses.rs`
- Test: `backend/tests/test_admin_api.rs`, `backend/tests/test_analyses_api.rs`

**Interfaces:**
- Produces :
  - `reprocess` (admin.rs) : dans la transaction existante — 1) `SELECT EXISTS(... FROM jobs WHERE analysis_id=$1 AND state='running')` → true ⇒ **409** `{"error":"analyse_en_cours"}` (aucune écriture) ; 2) `DELETE FROM jobs WHERE analysis_id=$1 AND state='pending'` ; 3) reset analyses + INSERT nouveau job (existant) → 202.
  - `analyses.rs` : `const PLAFOND_MAX_FILE_BYTES: u64 = 524_288_000;` ; `router()` : `DefaultBodyLimit::max(PLAFOND_MAX_FILE_BYTES + MARGE_MULTIPART_BYTES)` ; `create_analysis` : `let max = state.settings_snapshot().docia_max_file_bytes;` ; INSERT → `INSERT INTO analyses (id, processor, profile, requested_by) VALUES ($1,$2,$3::jsonb,$4)` avec `$4 = guard.payload().sub.clone()` (renommer `_guard` en `guard`).

- [ ] **Step 1: Tests failing** : `reprocess_remplace_les_jobs_pending` (soumet → job `pending` → reprocess admin → 202 → `SELECT COUNT(*) jobs WHERE analysis_id`==1) ; `reprocess_409_si_running_sans_ecriture` (job forcé `running` via UPDATE → reprocess → 409, `updated_at`/rows inchangées, analysis toujours `running`) ; `post_persiste_requested_by` (POST service sub "ged-am" → colonne lue == "ged-am") ; régression : `reprocess_terminal_202_converge_source_absente` (comportement v0.1 conservé).
- [ ] **Step 2: Run** → FAIL.
- [ ] **Step 3: Implémenter** les deux fichiers (SQL et valeurs ci-dessus).
- [ ] **Step 4: Run** `cargo test` global → PASS (shapes POST/GET M2M inchangés — tests existants verts sans modif).
- [ ] **Step 5: Commit** `feat: reprocess supersede+409 ; requested_by ; limite de taille à chaud`

### Task 6: Routes console — liste enrichie + détail

**Files:**
- Modify: `backend/src/routes/admin.rs`
- Test: `backend/tests/test_admin_api.rs`

**Interfaces:**
- Produces :
  - `#[derive(Deserialize)] struct FiltreListe { status: Option<String>, q: Option<String>, requested_by: Option<String>, limit: Option<i64>, offset: Option<i64> }` (limit défaut 50, cap 100 ; offset défaut 0).
  - `admin_analyses` réécrite → `GET /api/v1/admin/analyses` : `{items:[{id,status,processor,requested_by,created_at,updated_at,finished_at,duration_secs,error,warning}], total, limit, offset}` — SQL : `COUNT(*) OVER() AS total`, `EXTRACT(EPOCH FROM (finished_at-created_at))`, `result->'warnings'->>0`, `id LIKE q||'%'` quand `q` ; ordre `created_at DESC`.
  - `admin_analyse_detail` → `GET /api/v1/admin/analyses/{id}` : `{id,status,processor,requested_by,profile,result,warnings,error,created_at,updated_at,finished_at,duration_secs}` | 404 `{"error":"Analyse introuvable"}` (row complète via SELECT *).

- [ ] **Step 1: Tests failing** (bench_api + `token_for(key, "admin-console", "admin")`, pattern existant) : `liste_enrichie_shape_et_filtres` (error/warning/duration/requested_by présents ; `?q=<préfixe>` ne retourne que la ligne ; `?limit=1&offset=1` → total==2 mais 1 item) ; `detail_complet_sans_403` (admin → 200 avec `profile` et `result` ; viewer → 403 byte-exact socle ; inconnu → 404).
- [ ] **Step 2: Run** → FAIL (404 route détail, ancien shape liste).
- [ ] **Step 3: Implémenter** dans `admin.rs` (sous-routeur console existant — rien à changer aux gates).
- [ ] **Step 4: Run** `cargo test --test test_admin_api` → PASS ; global vert.
- [ ] **Step 5: Commit** `feat: console — liste enrichie paginée + détail d'analyse`

### Task 7: Routes console — jobs + stats

**Files:**
- Modify: `backend/src/routes/admin.rs`
- Test: `backend/tests/test_admin_api.rs`

**Interfaces:**
- Produces :
  - `admin_jobs` → `GET /api/v1/admin/jobs` : `{items:[{id,analysis_id,state,attempts,next_attempt_at,updated_at}], counts:{pending,running,done,error}}` (SELECT 100 derniers `ORDER BY updated_at DESC` ; counts = GROUP BY).
  - `admin_stats` → `GET /api/v1/admin/stats` : `{counts:{pending,running,done,skipped,error}, last_24h:{total,done,error}, avg_duration_secs, error_rate, queue_depth, retention_days}` — `error_rate` = error/(done+error+skipped) (0 si dénominateur 0) ; `avg_duration_secs` sur `done` avec `finished_at IS NOT NULL` ; `queue_depth` = jobs pending+running ; `retention_days` = snapshot (`settings_snapshot().docia_result_retention_days`).

- [ ] **Step 1: Tests failing** : `jobs_shape_et_compteurs` (1 pending + 1 done → counts exacts, items ordonnés) ; `stats_agregats` (insère done×2 avec durées contrôlées via UPDATE backdaté, error×1 → avg cohérent, error_rate==1/3, queue_depth==1 pending) ; 403 viewer sur les deux.
- [ ] **Step 2: Run** → FAIL (routes absentes).
- [ ] **Step 3: Implémenter** (agrégats SQL purs ; `retention_days` depuis le snapshot).
- [ ] **Step 4: Run** → PASS ; global vert.
- [ ] **Step 5: Commit** `feat: console — file de jobs + stats agrégées`

### Task 8: Routes settings GET/PUT/DELETE + engine + models snapshot

**Files:**
- Modify: `backend/src/routes/admin.rs`, `backend/src/ollama.rs`
- Test: `backend/tests/test_admin_api.rs`, `backend/tests/test_docia_settings.rs`, `backend/tests/test_ollama.rs`

**Interfaces:**
- Produces :
  - `admin_settings_get` → `GET /api/v1/admin/settings` (délègue `read_settings_state`).
  - `admin_settings_put` → `PUT /api/v1/admin/settings` : body `{<key>: value, ...}` — **validation EN BLOC d'abord** (toute clé via `validate_value`, une seule erreur ⇒ 422 `{"error":…, "details":{<key>:raison}}`, zéro écriture) ; puis upserts (`updated_by` = sub du HubUser), `apply_db_overrides` (rebuild+swap), `ajuster_concurrence` si la clé concernée a changé de valeur, `info!` par clé (avant→après) → 200 `{"updated":[keys]}`.
  - `admin_settings_delete` → `DELETE /api/v1/admin/settings/{key}` : clé inconnue ⇒ 422 ; sinon `delete_setting` + rebuild+swap → 200 `{"reset":[key]}`.
  - `admin_engine` → `GET /api/v1/admin/engine` : `{active (snapshot), installed, loaded:[{name,size_vram}], ollama_ok, worker_enabled}` — `installed` via `list_models()`, `loaded` via nouvelle sonde, toute erreur Ollama ⇒ `installed:[]`,`loaded:[]`,`ollama_ok:false` (jamais d'erreur HTTP).
  - `ollama.rs` : `pub struct LoadedModel { pub name: String, pub size_vram: u64 }` ; `pub fn parse_loaded(v: &Value) -> Vec<LoadedModel>` (unit-test pur) ; `pub async fn list_loaded(&self) -> Result<Vec<LoadedModel>, OllamaError>` (GET `/api/ps`, sondage 5 s — miroir `list_models`).
  - `models()` : `active` lu depuis `state.settings_snapshot().docia_model` (shape inchangé).

- [ ] **Step 1: Tests failing** : `settings_get_shape_sources` (aucune row → `source:"default"` partout + `defaults`) ; `settings_put_refuse_en_bloc` (PUT mixte `{"docia_temperature":0.5,"docia_max_concurrent_analyses":99}` → 422 avec `details` sur la seule clé hors plage, aucune row en DB, snapshot inchangé) ; `settings_put_applique_a_chaud` (PUT temperature 0.4 → 200 → snapshot 0.4 + row avec `updated_by`) ; `settings_delete_retourne_au_defaut` ; `engine_avec_wiremock` (mount `/api/tags` + `/api/ps` sur MockServer, `test_config` pointe DOCIA_OLLAMA_URL dessus → 200 shape) ; `models_reflete_le_snapshot` (PUT model → GET /api/v1/models `active`==nouveau) ; `parse_loaded_lit_ps` (unit, json fixture).
- [ ] **Step 2: Run** → FAIL.
- [ ] **Step 3: Implémenter** routes + sonde + lecture snapshot dans `models`.
- [ ] **Step 4: Run** `cargo test` global → PASS (tests M2M models existants adaptés : assert sur snapshot, pas sur env).
- [ ] **Step 5: Commit** `feat: routes settings + engine, sonde /api/ps, models lit le snapshot`

### Task 9: Frontend — shell onglets + AnalysesTab + AnalyseDrawer

**Files:**
- Modify: `frontend/src/App.jsx` (shell onglets ARIA, gating admin existant), `frontend/src/lib/format.js` (+ `formatDuration(secs)` fr), `frontend/src/styles/index.css` (+ `.docia-drawer`, media 768px plein écran)
- Create: `frontend/src/components/AnalysesTab.jsx`, `frontend/src/components/AnalyseDrawer.jsx`
- Delete: rien (CarteModele supprimé en Task 10)

**Interfaces:**
- Consumes : routes Tasks 6-7 (`['admin','analyses',{status,q,offset}]`, `['admin','analyses',id]`, `['admin','stats']`) via `useApiQuery`.
- Produces : `App.jsx` exporte le shell avec `useState` onglet actif (`'analyses' | 'jobs' | 'engine' | 'settings'`), rôles ARIA `tablist/tab/tabpanel`, 4 boutons d'onglet (libellés : Analyses, File de jobs, Moteur, Réglages) ; `AnalysesTab` props aucune (queries internes) ; chips de comptes par statut (query `stats`) servant de filtres ; table : ID (8 car, title complet) | Statut | Appelant | Durée | Diagnostics (badge `docia-badge-error` pour `error`, `docia-badge-skipped` pour `warning`) | Créée | Actions (Voir ; Reprocess gating Task 11-§6.2 : `pending` → confirm inline 2 temps, sinon désactivé + `title` explicite) ; pagination boutons ‹ › (offset ± limit, total) ; drawer : `AnalyseDrawer({id, onClose})` — méta, classification (badge + confidences ×100), alternates, champs (`name = value (conf)`), warnings, texte extrait (bloc scroll), bouton Reprocess même gating.

- [ ] **Step 1: Implémenter** les 5 fichiers (patterns `AnalysesAdmin.jsx` : `useApiQuery`, `.card`, `.data-table`, `.data-empty/loading/error`, `formatDateTime`).
- [ ] **Step 2: Vérifier** `npm run build` (vite) OK + `npm run lint:classes` OK.
- [ ] **Step 3: Vérifier visuellement** (make up-dev + navigateur ou hub-app web panel) : onglets naviguent, liste enrichie, drawer s'ouvre/ferme, dark mode cohérent.
- [ ] **Step 4: Commit** `feat(front): shell onglets + analyses enrichies + drawer de détail`

### Task 10: Frontend — JobsTab + EngineTab (CarteModele absorbée)

**Files:**
- Create: `frontend/src/components/JobsTab.jsx`, `frontend/src/components/EngineTab.jsx`
- Modify: `frontend/src/App.jsx` (monter les onglets), Delete: `frontend/src/components/CarteModele.jsx`

**Interfaces:**
- Consumes : `['admin','jobs']` (`refetchInterval: 5000`), `['admin','engine']`, `['admin','health']` (`/api/health/detailed` socle, résumé : version/uptime), mutation PUT settings pour `docia_model` (sélecteur `installed`) et `docia_worker_enabled` (toggle pause) — `useApiMutation({endpoint:'/api/v1/admin/settings', method:'PUT', invalidateKeys:[['admin','settings'],['admin','engine'],['admin','stats']]})`.
- Produces : JobsTab — comptes par état (badges `docia-badge-*` mappés pending/running/done→success/error) + table (Job, Analyse, État, Tentatives `n/3`, Prochaine tentative, Mise à jour). EngineTab — carte Modèle (badge actif, sélecteur installés → PUT, installés + chargés + VRAM Go en badges, `ollama_ok`), carte Worker (état + bouton Pause/Reprendre), carte Santé socle.

- [ ] **Step 1: Implémenter** (patterns existants ; `formatDuration` pour rien ici, dates `formatDateTime`).
- [ ] **Step 2: Vérifier** `npm run build` + `lint:classes` OK.
- [ ] **Step 3: Vérifier visuellement** (dev) : jobs rafraîchis toutes les 5 s (onglet actif), switch modèle met à jour le badge, pause fige la file.
- [ ] **Step 4: Commit** `feat(front): file de jobs + moteur (modèle, worker, santé)`

### Task 11: Frontend — SettingsTab

**Files:**
- Create: `frontend/src/components/SettingsTab.jsx`
- Modify: `frontend/src/App.jsx` (monter l'onglet)

**Interfaces:**
- Consumes : `['admin','settings']` ; PUT partiel (diff form vs chargé) ; DELETE `/api/v1/admin/settings/{key}` pour « Remettre à défaut » du prompt.
- Produces : formulaire groupé (Analyse / Moteur LLM / Extraction & OCR / Rétention & limites) — chaque champ : label `label` du CATALOG rendu par le GET, input typé (number/bool switch/text), badge `source` (défaut/env/DB) + `updated_by/at` si DB ; textarea mono pour `docia_prompt_system` (compteur car., bouton « Remettre à défaut », notice « la garde anti-hallucination reste active ») ; 422 → `hub-alert` listant `details` par clé ; note honnêteté : « hausse de taille max au-delà du plafond dur (~500 Mo) : redéploiement requis » ; Enregistrer → PUT diff → invalidations Task 10.

- [ ] **Step 1: Implémenter** (champs contrôlés ; validation min/max côté HTML `min`/`max` + re-erreur backend affichée).
- [ ] **Step 2: Vérifier** `npm run build` + `lint:classes` OK.
- [ ] **Step 3: Vérifier visuellement** : PUT temperature → badge passe `db` + updated_by ; 422 affiché ; reset prompt → `source` retourne `default`.
- [ ] **Step 4: Commit** `feat(front): onglet Réglages vivants`

### Task 12: Vérification d'ensemble + docs

**Files:**
- Modify: `docs/API.md` (reprocess 409 ; nouvelles routes admin internes), `CHANGELOG.md` (entrée 0.5.0 — patchnote à la merge via release-on-main)

- [ ] **Step 1: Cycle verify-feature de l'app** : `make build && make up` → `make health` (API + frontend) → `make test-docker` (cargo test dans le conteneur, DATABASE_URL réelle) → logs API propres (`make logs-api`, aucune erreur runtime).
- [ ] **Step 2: Smoke API console** (curl avec token admin depuis le conteneur ou le hub) : liste enrichie, détail (plus de 403), jobs, stats, settings GET/PUT/DELETE, engine — shapes §5.4.
- [ ] **Step 3: Smoke hot-reload** : PUT `docia_max_concurrent_analyses=2` → soumettre 2 analyses → 2 `running` simultanées visibles dans jobs ; PUT temperature/prompt → analyse suivante comportement conforme ; pause worker → jobs restent pending.
- [ ] **Step 4: Régression M2M** : tests `test_analyses_api.rs` verts (shapes) ; `m2m_share.yaml` diff vide (`git diff main -- backend/m2m_share.yaml` vide).
- [ ] **Step 5: Dark mode** : vérifier les 4 onglets en thème sombre (tokens uniquement).
- [ ] **Step 6: Docs + commit** `docs: API 409 + routes console ; changelog 0.5.0`

---

## Rappels d'exécution

- 1 commit par task (atomique), push régulier sur `origin/feat/console-admin`.
- Tout échec de test après implémentation = retour Step 1 de la task (pas de contournement).
- Merge final : étape 4 `agent-isolation-git` sous lock + skill `release-on-main` (bump 0.4.1 → 0.5.0 minor), puis `--cleanup feat/console-admin`.
