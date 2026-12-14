# Échecs IA abrégés + annulation utilisateur — Plan d'implémentation

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Un échec IA systématique converge `error` en ~3 min 30 (1 tentative au lieu de 3 × pipeline complet), les pannes Ollama protègent la file (breaker), et l'utilisateur peut annuler une analyse `pending`/`running` (statut `cancelled`, « Annulée »).

**Architecture:** Worker Rust existant (file PostgreSQL, claim `SKIP LOCKED`) : nouvelle classification `ProcessorError::{Fatal, Cancelled}`, budget wall-clock par passage (`tokio::time::timeout`), circuit breaker ouvrant sur échec observé et fermant par sonde throttlée, annulation coopérative (`CancellationToken` registry + checkpoints + `select!` sur l'appel LLM), route cancel miroir de reprocess, statut `cancelled` (migration 120), frontend miroir ReprocessButton.

**Tech Stack:** Rust (axum, tokio, sqlx, reqwest, tokio-util `CancellationToken`), React + TanStack Query (`useApiQuery`/`useApiMutation` socle), PostgreSQL (migrations numérotées), wiremock (tests).

**Spec:** `docs/superpowers/specs/2026-12-14-echecs-ia-abrege-annulation-design.md` (même branche). Le plan argumente depuis la spec ; les exécuteurs lisent les deux.

## Global Constraints

- **Affinement de spec §B (décidé, tracé ici)** : le breaker est **failure-driven** — PAS de sonde à chaque tick quand il est fermé (zéro impact sur les tests existants, zéro taxe HTTP en régime normal). Il **s'ouvre sur échec observé** (`Fatal` de classe Ollama) et se referme par sonde throttlée 10 s tant qu'il est ouvert. Comportement approuvé préservé : dès la 1ʳᵉ panne détectée, plus aucune tentative brûlée, jobs `pending` intacts, reprise auto.
- Raisons stables préfixées de `Fatal` (posées en base, matchées par le breaker) — consts pub worker.rs : `ollama_injoignable`, `ollama_5xx`, `ollama_4xx`, `timeout_llm_sans_modele`, `budget_depasse`.
- `MAX_ATTEMPTS=3`, `POLL_INTERVAL=2 s`, `BACKOFF_SECS_PAR_TENTATIVE=10` **inchangés** (retryables only).
- Défauts spec : `docia_analysis_budget_secs` = **450** (plage 60–1800) ; timeout LLM 180 s inchangé ; cancel = console **ET** M2M (composite `autorise_console`, miroir reprocess).
- Migration **120** minimum (runner socle par numéro ; 100/110 prises).
- Frontend : tokens `--hub-*` uniquement (aucun hex), classes convention existante (`docia-badge-*`, `hub-button*`), icônes lucide + `hub-icon`, pas d'`alert()`.
- Hygiène (règle parc) : `cargo fmt --all` + `cargo clippy --all-targets -- -D warnings` avant chaque commit backend ; commits atomiques par intention.
- Tests backend : `cd backend && cargo test` (harness skip si PG absent) ; séquentiel `make test-seq` pour les flaky.

## Review Focus

1. **Modèle à froid** : 1ʳᵉ analyse après idle doit RÉUSSIR (timeout → sonde `/api/ps` → modèle chargé → 1 seul retry chaud). → Test `timeout_avec_modele_devenu_charge_rete_once` (Task 5).
2. **Panne Ollama en cours** : 1ʳᵉ analyse touchée → `error` immédiat, les suivantes restent `pending` sans brûler d'attempts, reprise auto quand la sonde re-réussit. → Tests `fatal_...` + `breaker_ouvert_bloque_le_claim_puis_sonde_ferme` (Tasks 4/6).
3. **Course cancel/claim** : cancel `pending` concurrent au claim → aucune analyse zombie (guards `WHERE status='pending'`, bascule vers le chemin running si 0 ligne) ; cancel d'une analyse qui vient de finir → 409 `deja_terminee`. → Tests Task 7.
4. **`docia_model` erroné (swap à chaud)** : 404 → `Fatal` immédiat + breaker `modele_absent` visible dans Moteur, zéro retry. → Tests Task 5 + Task 6 (sonde).
5. **Budget trop bas mal réglé** : analyse légitime lente coupée avec message explicite (`budget_depasse (…s)` — l'admin voit le réglage en cause). → Test Task 4.

---

### Task 1: Migration 120 — statut `cancelled` + sweep rétention

**Files:**
- Create: `backend/migrations/120_docia_cancelled_status.sql`
- Modify: `backend/src/types.rs:118-138` (`ResultStatus`)
- Modify: `backend/src/worker.rs:564-566` (`sweep_retention` critère)
- Test: `backend/tests/test_migrations.rs`, `backend/tests/test_worker.rs`

**Interfaces:**
- Produces: statut `cancelled` accepté par les CHECK `analyses_status_check` / `jobs_state_check` ; `ResultStatus::Cancelled` (`as_str() == "cancelled"`) ; sweep purge `cancelled`.
- Note: `ResultStatus` n'est matché nulle part hors types.rs (vérifié — les routes portent le statut en `String`) : l'ajout est sans risque.

- [ ] **Step 1: Étendre le test migrations (échoue d'abord)** — dans `test_migrations.rs`, miroir du test CHECK existant : INSERT `analyses(id, status, profile) VALUES ('a-cancel', 'cancelled', $1)` → OK ; INSERT `jobs(id, analysis_id, state) VALUES ('j-cancel','a-cancel','cancelled')` → OK ; INSERT `status='annule'` → violation de contrainte. Ajouter le doc-comment en tête de fichier.
- [ ] **Step 2: Run** `cd backend && cargo test --test test_migrations` → **FAIL** (contrainte refuse `cancelled`).
- [ ] **Step 3: Migration** `120_docia_cancelled_status.sql` :
```sql
ALTER TABLE analyses DROP CONSTRAINT analyses_status_check;
ALTER TABLE analyses ADD CONSTRAINT analyses_status_check
  CHECK (status IN ('pending','running','done','error','skipped','cancelled'));
ALTER TABLE jobs DROP CONSTRAINT jobs_state_check;
ALTER TABLE jobs ADD CONSTRAINT jobs_state_check
  CHECK (state IN ('pending','running','done','error','cancelled'));
```
- [ ] **Step 4: `ResultStatus::Cancelled`** — variante + bras `as_str()` (`"cancelled"`), doc-comment mis à jour (miroir du CHECK).
- [ ] **Step 5: Sweep** — `worker.rs` critère → `status IN ('done','error','skipped','cancelled')` (commentaire Task 6 mis à jour).
- [ ] **Step 6: Test sweep** — dans `test_worker.rs`, miroir du test de purge existant : une analyse `cancelled` + `finished_at` ancienne est purgée, une récente conservée.
- [ ] **Step 7: Run** `cargo test --test test_migrations --test test_worker` → **PASS**.
- [ ] **Step 8: fmt + clippy + commit** `feat: statut cancelled (migration 120, enum, sweep retention)`.

### Task 2: Réglage runtime `docia_analysis_budget_secs`

**Files:**
- Modify: `backend/src/settings.rs` (CATALOG ~ligne 93, `RuntimeSettings` ~118-142, `from_config` ~148, `get_json` ~169, `set_json` ~193)
- Test: `backend/tests/test_docia_settings.rs`

**Interfaces:**
- Produces: `RuntimeSettings.docia_analysis_budget_secs: u64` (défaut littéral **450** dans `from_config`, miroir `docia_worker_enabled: true`) ; clé pilotable `docia_analysis_budget_secs` (Int, min 60.0, max 1800.0, label `"Budget d'analyse (s)"`) validée 60–1800 par le PUT console.
- Consomme: rien.

- [ ] **Step 1: Test (échoue)** — miroir des tests existants du fichier : GET `docia_analysis_budget_secs` → 450 ; PUT 300 → snapshot 300 ; PUT 59 → 422/refus validation ; PUT 1801 → refus.
- [ ] **Step 2: Run** `cargo test --test test_docia_settings` → **FAIL** (clé inconnue).
- [ ] **Step 3: Implémenter** — entrée CATALOG (placer dans le groupe « rétention & limites », fin de liste), champ struct, défaut `from_config: 450`, branches `get_json` (`json!(self.docia_analysis_budget_secs)`) / `set_json` (`norm.as_u64().unwrap_or(450)`).
- [ ] **Step 4: Run** → **PASS**.
- [ ] **Step 5: fmt + clippy + commit** `feat: reglage runtime docia_analysis_budget_secs (defaut 450s)`.

### Task 3: Plomberie annulation — tokio-util, AppState, trait Processor

**Files:**
- Modify: `backend/Cargo.toml` (deps)
- Modify: `backend/src/state.rs` (`AppState` + nouveaux types/méthodes)
- Modify: `backend/src/worker.rs:99-112` (trait `Processor`)
- Modify: `backend/src/processor.rs` (impl `TextV1` — signature only)
- Modify: stubs des tests : `backend/tests/test_worker.rs`, `backend/tests/test_admin_api.rs`, `backend/tests/test_analyses_api.rs`, `backend/tests/test_processor.rs` (grep `impl Processor for` — TOUS les impls)
- Test: `backend/tests/test_worker.rs`

**Interfaces:**
- Produces:
  - `tokio_util::sync::CancellationToken` dispo ; dep `tokio-util = { version = "0.7", features = ["rt"] }` (si l'import `sync` exige une autre feature, `cargo build` le dira — ajuster la feature, ne pas changer de crate).
  - `AppState.cancel_tokens: Mutex<HashMap<String, Arc<CancellationToken>>>` + méthodes :
    - `pub fn token_de(&self, analysis_id: &str) -> Option<Arc<CancellationToken>>`
    - `pub fn cree_token(&self, analysis_id: &str) -> Arc<CancellationToken>` (entry or_insert)
    - `pub fn retire_token(&self, analysis_id: &str)`
  - `AppState.ollama_breaker: OllamaBreaker` avec `est_ouvert() -> bool`, `raison() -> Option<&'static str>` (`"panne" | "modele_absent"`), `ouvrir(&self, &'static str)`, `fermer()`, `sonde_autorisee() -> bool` (false si ouvert ET dernière sonde < 10 s), `noter_sonde()` — implémenté avec `AtomicBool` + `Mutex<Option<...>>` (jamais de guard across `.await`).
  - Trait : `async fn process(&self, analysis_id: &str, profile: &Profile, temp_path: &Path, settings: &RuntimeSettings, cancel: Option<&CancellationToken>) -> Result<ProcessorOutput, ProcessorError>` (dyn-compatible conservée).
- Comportement: strictement inchangé quand aucun token n'existe (tous les tests existants passent tels quels après MAJ de signature).

- [ ] **Step 1: Dep + types + méthodes AppState** (state.rs ; doc-comments alignés sur le style du fichier).
- [ ] **Step 2: Trait + TextV1 + stubs** — MAJ mécanique des signatures ; les stubs testent `cancel` en `let _ = cancel;` pour l'instant.
- [ ] **Step 3: Test (échoue d'abord)** — `test_worker.rs` : stub qui capture le token reçu (Arc<Mutex<Option<...>>> partagé) ; `state.cree_token("a1")` avant `run_once` → le stub doit recevoir `Some`. Sans token → `None`.
- [ ] **Step 4: Worker passe le token** — dans `process_job` : `let cancel = state.token_de(analysis_id);` puis `processor.process(analysis_id, &profile, &temp_path, settings, cancel.as_deref())`.
- [ ] **Step 5: Run** `cargo test` (tous les tests) → **PASS** (existants + nouveau).
- [ ] **Step 6: fmt + clippy + commit** `feat: plomberie cancellation token + breaker dans AppState, trait Processor`.

### Task 4: Worker — `Fatal`/`Cancelled`, budget, breaker sur échec

**Files:**
- Modify: `backend/src/worker.rs` (enum ~78, consts, `process_job` ~276-366, nouvelles fns, `retirer_chemin_source` → `pub`, doc module header)
- Test: `backend/tests/test_worker.rs`

**Interfaces:**
- Produces:
  - `ProcessorError::Fatal(String)` + `ProcessorError::Cancelled` (+ Display : `Fatal(r)` → `{r}`, `Cancelled` → `analyse annulée`).
  - Consts pub : `FATAL_OLLAMA_INJOIGNABLE: &str = "ollama_injoignable"`, `FATAL_OLLAMA_5XX = "ollama_5xx"`, `FATAL_OLLAMA_4XX = "ollama_4xx"`, `FATAL_TIMEOUT_SANS_MODELE = "timeout_llm_sans_modele"`, `FATAL_BUDGET = "budget_depasse"`.
  - `async fn fail_job_fatal(state, job_id, analysis_id, attempts: i32, err: &str)` — miroir du bras terminal de `fail_job` : job `state='error'`, `attempts+1`, `set_analysis_error`, `retirer_chemin_source`.
  - `async fn persist_cancelled(state, job_id, analysis_id)` — `UPDATE analyses SET status='cancelled', finished_at=NOW(), updated_at=NOW()` (result/warnings intacts), job `state='cancelled'`, `retirer_chemin_source`, `state.retire_token(analysis_id)`.
  - `fn raison_breaker(msg: &str) -> Option<&'static str>` : prefix `FATAL_BUDGET` → `None` ; prefix `FATAL_OLLAMA_4XX` → `Some("modele_absent")` ; autres prefixes FATAL_* → `Some("panne")` ; inconnu → `None`.
  - `retirer_chemin_source` passe `pub` (appelée par la route cancel en Task 7).
- Consomme: Task 2 (`docia_analysis_budget_secs`), Task 3 (`OllamaBreaker`, token registry).

- [ ] **Step 1: Tests (échouent)** — `test_worker.rs`, `StubMode` étendu (`Fatal`, `Annule`), 3 tests :
  - `fatal_converge_error_immediatement_sans_retry` : stub Fatal(`ollama_injoignable : …`) → job `error` `attempts=1` (PAS de re-queue : state≠pending, `next_attempt_at` intact), analyse `error` + message, entrée `temp_paths` retirée, breaker ouvert raison `panne`.
  - `annule_converge_cancelled_avec_purge` : stub `Cancelled` → analyse `cancelled` + `finished_at` posé, job `cancelled`, source purgée, token retiré du registre.
  - `budget_depasse_converge_error` : `#[tokio::test(start_paused = true)]`, snapshot muté `docia_analysis_budget_secs=1` (`state.store_settings`, bypass validation assumé), stub `tokio::time::sleep(10_000s)` → `Fatal("budget_depasse …")`, breaker FERMÉ (raison_breaker → None).
- [ ] **Step 2: Run** → **FAIL** (variantes inexistantes).
- [ ] **Step 3: Implémenter** — enum + consts + `fail_job_fatal` + `persist_cancelled` + `raison_breaker` ; `process_job` : budget wrapper autour du futur processeur :
```rust
let budget = Duration::from_secs(settings.docia_analysis_budget_secs);
let outcome = tokio::time::timeout(
    budget,
    AssertUnwindSafe(processor.process(analysis_id, &profile, &temp_path, settings, cancel.as_deref()))
        .catch_unwind(),
).await;
```
`Err(_elapsed)` → `Err(ProcessorError::Fatal(format!("{FATAL_BUDGET} : budget d'analyse dépassé ({} s — réglage docia_analysis_budget_secs)", budget.as_secs())))` ; bras du match : `Fatal` → ouvrir breaker si `raison_breaker` Some + `fail_job_fatal` ; `Cancelled` → `persist_cancelled`.
- [ ] **Step 4: Doc module header** worker.rs — sémantique retry mise à jour (`Fatal`/`Cancelled` non retryables, budget).
- [ ] **Step 5: Run** `cargo test --test test_worker` → **PASS**.
- [ ] **Step 6: fmt + clippy + commit** `feat: worker fatal/cancelled non-retryables + budget par passage + breaker sur echec`.

### Task 5: Processor TextV1 — classification, retry conditionnel timeout, checkpoints annulation

**Files:**
- Modify: `backend/src/processor.rs` (impl `TextV1` + helpers)
- Modify: `backend/src/ollama.rs` (helper partagé)
- Test: `backend/tests/test_processor.rs` (+ `test_ollama.rs` si pattern wiremock plus adapté)

**Interfaces:**
- Produces:
  - `ollama.rs` : `pub fn modele_present(loaded: &[LoadedModel], actif: &str) -> bool` (`m.name == actif || m.name.split(':').next() == Some(actif)` — `/api/ps` retourne `docia-llm:latest`).
  - `processor.rs` : `fn fatal_depuis_ollama(err: OllamaError) -> ProcessorError` — `Reseau(d)` → `Fatal("{FATAL_OLLAMA_INJOIGNABLE} : {d}")` ; `Statut(c,_) if c>=500` → `Fatal(ollama_5xx…)` ; `Statut(c,corps)` (4xx) → `Fatal(ollama_4xx…)` ; `Delai` → `Fatal(timeout_llm_sans_modele…)` ; `Reponse(d)` → `Other` (retryable, inchangé).
  - Checkpoints : `fn verifier_annulation(cancel: Option<&CancellationToken>) -> Result<(), ProcessorError>` — après copie, après extraction, avant LLM ; l'appel LLM (principal, fallback texte-seul, retry conditionnel) enveloppé :
```rust
let resultat = match cancel {
    Some(token) => tokio::select! {
        _ = token.cancelled() => return Err(ProcessorError::Cancelled),
        res = appel => res,
    },
    None => appel.await,
};
```
  - Timeout conditionnel (anti cold-start, spec §A) : `Err(OllamaError::Delai)` du call principal → sonde `list_loaded()` : `Ok(loaded)` + `modele_present` → **un seul** `chat_json_v` de plus (enveloppé annulation ; sa propre erreur → `fatal_depuis_ollama`, un 2ᵉ `Delai` inclus) ; `Ok(_)` sans modèle → `Fatal(timeout_llm_sans_modele…)` ; sonde `Err` → `Fatal(ollama_injoignable…)`.

- Consomme: Task 3 (token), Task 4 (variants + consts).

- [ ] **Step 1: Tests (échouent)** — miroir des wiremock-tests existants du fichier (`DOCIA_OLLAMA_URL` → MockServer dédié, settings snapshot muté `docia_llm_timeout_secs=1`) :
  - `ollama_5xx_converge_fatal_sans_retry` : `/api/chat` → 503 une seule fois attendue (`.expect(1)` + `verify()`) → `Fatal` prefix `ollama_5xx`.
  - `ollama_404_converge_fatal` : 404 `model not found` → `Fatal` prefix `ollama_4xx`.
  - `timeout_avec_modele_devenu_charge_rete_once` : 1ᵉʳ mock `/api/chat` (`.up_to_n_times(1)`) delay 3 s (timeout 1 s → `Delai`) ; mock `/api/ps` → `{"models":[{"name":"lfm2…:latest","size_vram":1}]}` ; 2ᵉ mock `/api/chat` → 200 JSON valide → **Ok** (2 appels chat exactement : `.expect(2)` global).
  - `timeout_sans_modele_charge_converge_fatal` : `/api/ps` → liste vide → `Fatal` prefix `timeout_llm_sans_modele`, 1 seul appel chat.
  - `annulation_avant_appel_llm_sans_hit` : token `cancel()` AVANT `process` → `Err(Cancelled)`, mock `/api/chat` `.expect(0)`.
  - `reponse_illisible_reste_retryable` : 2xx non-JSON → `Other` (régression guard).
- [ ] **Step 2: Run** → **FAIL**.
- [ ] **Step 3: Implémenter** — helpers + refactor du match LLM existant (le fallback 4xx-vision garde son comportement ; son erreur passe par `fatal_depuis_ollama`) + checkpoints aux 3 points + wrap `select!`.
- [ ] **Step 4: Run** `cargo test --test test_processor --test test_ollama` → **PASS**.
- [ ] **Step 5: fmt + clippy + commit** `feat: classification fatal des echecs systematiques + retry conditionnel timeout + checkpoints annulation`.

### Task 6: Breaker dans `run_once` + endpoints stats/engine

**Files:**
- Modify: `backend/src/worker.rs` (`run_once` ~218-232, nouvelle `sonde_ollama`)
- Modify: `backend/src/routes/admin.rs` (`admin_stats` ~443-504, `admin_engine` ~742-769)
- Test: `backend/tests/test_worker.rs`, `backend/tests/test_admin_api.rs`

**Interfaces:**
- Produces:
  - `async fn sonde_ollama(state: &Arc<AppState>, settings: &RuntimeSettings) -> bool` : throttle via `sonde_autorisee()` (sinon false sans requête) → `noter_sonde()` → `list_models()` : `Err` → `ouvrir("panne")`, false ; modèle absent (`!modele_present`) → `ouvrir("modele_absent")`, false ; présent → `fermer()`, true.
  - `run_once` : après le check pause → `if state.ollama_breaker.est_ouvert() && !sonde_ollama(state, &settings).await { return false; }` ( breaker fermé = zéro sonde).
  - `/api/v1/admin/stats` : `counts` + `"cancelled"` ; `terminales = d + s + e + c` (error_rate inchangé : `e / terminales`).
  - `/api/v1/admin/engine` : + `"ollama_breaker_open": bool`, `"ollama_breaker_reason": "panne"|"modele_absent"|null`.
- Consomme: Task 3 (breaker), Task 4 (raison_breaker à l'ouverture), Task 1 (statut).

- [ ] **Step 1: Tests worker (échouent)** — `test_worker.rs` :
  - `breaker_ouvert_bloque_le_claim_puis_sonde_ferme` : breaker ouvert manuellement (`state.ollama_breaker.ouvrir("panne")`), URL `http://127.0.0.1:1` → `run_once` false, job toujours `pending` `attempts=0` ; puis breaker `fermer()` → `run_once` traite normalement.
  - `fatal_reseau_ouvre_le_breaker_et_protege_la_file` : 2 analyses en file, stub Fatal réseau sur la 1ʳᵉ → 1ʳᵉ `error`, 2ᵉ **toujours `pending`** après un 2ᵉ `run_once` (breaker ouvert, sonde KO), breaker exposé ouvert.
- [ ] **Step 2: Test stats (échoue)** — `test_admin_api.rs` : une analyse `cancelled` en base → `counts.cancelled == 1` et elle compte dans les terminales (error_rate inchangé par rapport à avant son ajout : le numérateur `e` ne bouge pas).
- [ ] **Step 3: Test engine (échoue)** — breaker ouvert → GET engine (token admin console, miroir `reprocess_accessible_au_role_admin`) → `ollama_breaker_open == true`, `ollama_breaker_reason == "panne"`.
- [ ] **Step 4: Run** → **FAIL**.
- [ ] **Step 5: Implémenter** worker + les deux handlers.
- [ ] **Step 6: Run** → **PASS**.
- [ ] **Step 7: fmt + clippy + commit** `feat: circuit breaker ollama (failure-driven, sonde throttlee) + stats/engine exposes`.

### Task 7: Route `POST /api/v1/analyses/{id}/cancel` + contrat M2M

**Files:**
- Modify: `backend/src/routes/admin.rs` (router ~56-77 : `.route("/api/v1/analyses/{id}/cancel", post(cancel))` dans le sous-routeur m2m, miroir reprocess + handler)
- Modify: `backend/m2m_share.yaml` (entrée POST cancel + statuts `cancelled` dans la description du GET `/api/v1/analyses/{id}`)
- Modify: `docs/API.md` **si présent** (grep — sinon skip)
- Test: `backend/tests/test_admin_api.rs`

**Interfaces:**
- Produces: handler `async fn cancel(State, Path<String>, HubUser) -> Response` — gate composite `autorise_console` en tête (miroir reprocess:162-165) ; puis :
  1. 404 si id inconnu (SELECT id, miroir reprocess:167-181).
  2. SELECT `status` → terminal (`done|error|skipped|cancelled`) → **409 `erreur(CONFLICT, "deja_terminee")`**.
  3. `pending` → transaction : `DELETE FROM jobs WHERE analysis_id=$1 AND state='pending'` ; si `rows_affected == 0` (claim concurrent) → rollback implicite et bascule chemin running ; sinon `UPDATE analyses SET status='cancelled', finished_at=NOW(), updated_at=NOW() WHERE id=$1 AND status='pending'` (guard anti-course) → commit → `retirer_chemin_source(&state, analysis_id).await` + `state.retire_token` → **200 `{"id", "status": "cancelled"}`**.
  4. `running` → `state.cree_token(&analysis_id).cancel()` → **202 `{"id", "status": "running", "cancel_requested": true}`**.
- Consomme: Task 1 (CHECK), Task 3 (tokens), Task 4 (`retirer_chemin_source` pub, `persist_cancelled` côté worker).

- [ ] **Step 1: Tests intégration (échouent)** — `test_admin_api.rs`, miroir des tests reprocess existants (harness `bench_api`, `service_token_for`, `serve`) :
  - `cancel_pending_200_purge_et_supprime_job` : POST analyse (sans run_once) → POST cancel (token service ged-am) → 200 ; job supprimé, analyse `cancelled` + `finished_at`, entrée `temp_paths` vide, fichier source supprimé.
  - `cancel_running_202_puis_worker_converge_cancelled` : POST → spawn `run_once` (tokio::spawn) avec un stub « attend le token puis retourne Cancelled » (clone le `cancel` reçu, `select!` timer 5 s) ; sleep 200 ms (claim posé) → POST cancel → 202 ; join run_once → analyse `cancelled`.
  - `cancel_terminal_409` : analyse `done` (miroir `soumet_et_termine`) → 409 `deja_terminee`, AUCUNE écriture.
  - `cancel_inconnu_404` + `cancel_sans_token_401` + `cancel_role_insuffisant_403` (miroir des tests d'accès reprocess).
- [ ] **Step 2: Run** → **FAIL** (404 route inconnue).
- [ ] **Step 3: Implémenter** route + handler (miroir structurel de `reprocess`).
- [ ] **Step 4: m2m_share.yaml** — nouvelle entrée :
```yaml
  - path: /api/v1/analyses/{id}/cancel
    method: POST
    ia:
      description: "Annule une analyse (admin) : pending → 200 {\"id\":…,\"status\":\"cancelled\"} (job supprimé, source purgée) ; running → 202 {…, \"cancel_requested\": true} (interruption en vol, convergence \"cancelled\" par le worker) ; terminal (done|error|skipped|cancelled) → 409 deja_terminee. Les statuts du GET incluent désormais \"cancelled\"."
      name: "Annuler une analyse"
      klass: "write"
```
  + dans la description du GET `/api/v1/analyses/{id}` : `statut (pending|running|done|error|skipped|cancelled…)`.
- [ ] **Step 5: Run** `cargo test --test test_admin_api` → **PASS**.
- [ ] **Step 6: fmt + clippy + commit** `feat: route cancel analyses (console + M2M) + contrat m2m_share`.

### Task 8: Frontend — « Annulée », CancelButton, badges, Moteur

**Files:**
- Modify: `frontend/src/components/AnalysesTab.jsx` (STATUT_LABELS ~21-27, `CancelButton` exporté miroir `ReprocessButton` ~42-120, actions ~330-352, notice)
- Modify: `frontend/src/components/AnalyseDrawer.jsx` (STATUT_LABELS ~16-23, footer ~265-296)
- Modify: `frontend/src/components/JobsTab.jsx` (ETATS ~14-19)
- Modify: `frontend/src/components/EngineTab.jsx` (bandeau breaker, zone `ollamaOk` ~70+)
- Modify: `frontend/src/styles/index.css` (variantes badge ~110-147)
- Verify: `make lint-classes`, `make verify-ui APP=frontend`

**Interfaces:**
- Consomme: Task 6 (`counts.cancelled`, engine breaker fields), Task 7 (route cancel).
- Produces: `CancelButton({ analyse, onSuccess, onError })` — actif `pending` (POST direct) et `running` (confirmation 2 temps « Confirmer — l'analyse en cours sera interrompue ») ; états terminaux → disabled + title « Analyse terminée — rien à annuler » ; `useApiMutation` endpoint `/api/v1/analyses/${id}/cancel`, `invalidateKeys: [['admin','analyses'], ['admin','jobs'], ['admin','stats']]` ; icône lucide `Ban` + `hub-icon`.

- [ ] **Step 1: Labels** — `cancelled: 'Annulée'` dans les 2 `STATUT_LABELS` (chips comptes : auto-dérivés, backend Task 6 fournit `counts.cancelled`) ; JobsTab `ETATS` + `cancelled: { label: 'Annulé', variante: 'docia-badge-cancelled' }`.
- [ ] **Step 2: CSS** — `.docia-badge-cancelled { background: var(--hub-color-surface-muted); color: var(--hub-color-muted); }` (terminal neutre, parité skipped) + commentaire.
- [ ] **Step 3: CancelButton** dans `AnalysesTab.jsx` (export, miroir structurel ReprocessButton : cas inactifs disabled+title expliqué, confirmation inline 2 temps pour running, pas d'alert()).
- [ ] **Step 4: Intégrations** — table (cellule actions, à côté de ReprocessButton) + drawer footer ; notice dédiée `noticeCancel` (`hub-alert hub-alert-success`) : pending → « Analyse {id8} annulée. », running → « Annulation demandée — l'analyse converge « Annulée ». » ; erreur → réutilise `erreur` existant (message adapté : 409 déjà terminée).
- [ ] **Step 5: EngineTab** — bandeau sous le header moteur :
```jsx
{engine?.ollama_breaker_open && (
  <div className="hub-alert hub-alert-warning" role="status">
    {engine.ollama_breaker_reason === 'modele_absent'
      ? `Modèle « ${engine.active} » absent d'Ollama — analyses en attente (reprise automatique dès correction).`
      : 'Ollama injoignable — analyses en attente (reprise automatique dès le retour du service).'}
  </div>
)}
```
- [ ] **Step 6: Vérifier** — `make lint-classes` (classes fantômes) → 0 ; build frontend (`make build` ou dev server) sans erreur ; `make verify-ui APP=frontend` si banc dispo.
- [ ] **Step 7: Commit** `feat(front): bouton Annuler, statut Annulee, badges breaker moteur`.

### Task 9: Vérification complète (verify-feature)

**Files:** aucun (cycle Docker/make de l'app).

- [ ] **Step 1: Lint backend** — `cd backend && cargo fmt --all -- --check && cargo clippy --all-targets -- -D warnings` → 0 erreur.
- [ ] **Step 2: Tests complets** — `make test-seq` (séquentiel, base jetable) → tous PASS (skip propres si PG absent).
- [ ] **Step 3: Build + up** — `make build && make up` → images OK, conteneurs healthy.
- [ ] **Step 4: Health** — `curl -fsS http://localhost:8002/api/health` (ou port alloué : `make ps` / `.env`) → 200 ; `curl -fsS http://localhost/health` frontend.
- [ ] **Step 5: Migration appliquée** — `docker compose logs api | grep -i migration` → 120 appliquée sans erreur.
- [ ] **Step 6: Smoke API cancel** — POST analyse M2M → POST cancel → 200 `cancelled` visible dans `GET /api/v1/admin/analyses` (badge Annulée).
- [ ] **Step 7: Logs propres** — `docker compose logs api --since 5m` → aucune panic/erreur inattendue (breaking change trait, migration, breaker).
- [ ] **Step 8: Commit d'éventuels fixes** + push branche (`git push origin feat/echecs-ia-abrege-annulation`).
