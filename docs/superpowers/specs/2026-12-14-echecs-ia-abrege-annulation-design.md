# Design — Abréger les échecs IA + annulation utilisateur (doc-ia)

Date : 2026-12-14 · Branche : `feat/echecs-ia-abrege-annulation` · Statut : en attente d'approbation

## Intent et pourquoi

Une analyse qui échoue côté IA met **~11 min 32 s** à atteindre le statut `error` :
le worker rejoue **3 fois le pipeline complet** (recopie + extraction pdftotext/OCR +
rasterisation + appel LLM 180 s de timeout), avec backoff 10 s / 20 s, alors que
l'échec est systématique (Ollama muet, timeout, service down). Les 3 tentatives
échouent à l'identique pour rien.

Objectif double, validé par l'utilisateur :

1. **Abréger automatiquement** les processus voués à l'échec (détection → abrégement).
2. **Donner à l'utilisateur un bouton « Annuler »** sur les analyses en attente/en cours.

## Goals

- **G1** — Échec systématique → erreur finale en **~3 min 30** au lieu de 11 min 32
  (1 tentative au lieu de 3 pour les cas non-retryables).
- **G2** — Ollama down/injoignable → **aucune tentative brûlée** : les jobs restent
  `pending` (circuit breaker), reprise automatique au retour du service.
- **G3** — **Budget global par analyse** (réglage runtime) : pire cas borné même pour
  les grosses extractions OCR (tesseract page par page × 30 s).
- **G4** — Bouton **« Annuler »** dans la console sur statuts `pending`/`running`
  → statut final `cancelled` (« Annulée »), avec interruption en vol de l'appel LLM.

## Non-goals

- Ne pas changer `DOCIA_LLM_TIMEOUT_SECS` (180 s par défaut : couvre le chargement à
  froid du modèle 7B sur CPU — le baisser casserait la 1ʳᵉ analyse après idle).
- Ne pas toucher aux timeouts d'extraction subprocess (30 s/page, déjà bornés).
- Pas d'annulation automatique d'analyses sans action utilisateur (la détection
  abrège, elle ne juge pas la pertinence du document).
- Pas de reprocess d'une analyse `cancelled` (cohérent avec les autres états
  terminaux : la source est purgée).

## Anti-goals (échec du design)

- Faire échouer des analyses qui réussiraient aujourd'hui — notamment le cas
  **modèle à froid** : 1ᵉʳ appel > 180 s pendant le chargement, réessai 10 s plus
  tard réussi. Ce cas DOIT rester gagnant (voir classification conditionnelle).

## Contraintes

- Backend Rust (axum + sqlx + tokio, socle hub-client), frontend React + TanStack
  Query — conventions template HUBapp (tokens `--hub-*`, `useApiQuery`/`useApiMutation`).
- Le worker est mono-instance, file PostgreSQL (`FOR UPDATE SKIP LOCKED`),
  concurrence 1..8 (sémaphore à chaud).
- Le client reqwest Ollama est reconstruit **par appel** (`ollama.rs:182-185`) :
  abandonner le future coupe bien la requête HTTP en vol.
- Migrations numérotées (100, 110 existantes) → nouvelle migration **120**.

## Approches considérées

| # | Approche | Verdict |
|---|---|---|
| 1 | Classification non-retryable seule (timeout/Ollama down → fatal) | Retenue, **affinée** : timeout LLM → retry conditionnel (risque modèle à froid sinon) |
| 2 | Budget global seul | Retenu en complément (borne les extractions interminables, ne corrige pas les 3 tentatives à l'identique) |
| 3 | Circuit breaker sur sonde Ollama | Retenu (évite de brûler des tentatives + évite de démarrer pendant une panne) |
| 4 | Annulation utilisateur (CancellationToken + route + UI) | Retenue (choix utilisateur « Les deux ») |
| — | Réglages only (baisser le timeout, warmup) | Écarté : casse le cold start ou ne traite que la surface |

Choix utilisateur : **1 + 2 + 3 + 4** (les deux volets, abréger + annuler).

## Design

### A. Classification des erreurs non-retryables

**Nouvelle variante** `ProcessorError::Fatal(String)` (worker.rs, enum ligne 78) :
incident non transitoire → état final `error` immédiat (même chemin que
`abandon_job` : job `error`, analyse `error` + message, purge de la source).

Mapping (dans `processor.rs`, aux points où `OllamaError` est déjà discriminé,
ex. match 4xx multimodal lignes 146-170, et à la conversion d'erreur LLM) :

| Erreur | Classification | Raison |
|---|---|---|
| `OllamaError::Reseau` (injoignable) | **Fatal** | La sonde pré-vol (§B) vient de vérifier Ollama ; injoignable quelques secondes plus tard = panne → retenter à l'identique ne sert à rien |
| `OllamaError::Statut(5xx)` | **Fatal** | Service surchargé/down ; 3 retries en 40 s aggravent la charge. Les jobs `pending` attendent via breaker |
| `OllamaError::Statut(4xx)` hors chemin vision (ex. 404 `model not found`) | **Fatal** | Échec systématique (typiquement `docia_model` erroné — réglage swappable à chaud) ; le breaker « modèle absent » (§B) protège les jobs suivants |
| Chemin vision 4xx | inchangé (fallback texte-solein existant) ; 4xx répété après fallback → **Fatal** | Comportement actuel préservé, puis sortie propre |
| `OllamaError::Delai` (timeout) | **Retry conditionnel** (voir ci-dessous) | Protège le cold start |
| Extraction, disk, panic, JSON illisible (`Reponse`) | `Other` (retryable, ×3 max comme aujourd'hui) | Incidents potentiellement transitoires |

**Timeout conditionnel (anti cold-start)** — à la réception d'un `Delai` :
1. Sonde rapide `list_loaded` (5 s, `ollama.rs:224`).
2. Sonde OK **et** modèle `docia-llm` présent dans la liste chargée → le modèle
   vient de finir de charger pendant l'appel : **1 seul retry autorisé** (et
   uniquement si `attempts == 0` ; un 2ᵉ timeout → Fatal).
3. Sonde KO ou modèle absent → **Fatal** (« timeout LLM, modèle non chargé :
   échec systématique probable »).

Pire cas revu : timeout (215 s) + retry réussi ≈ 4 min ; échec dur ≈ 3 min 30
(au lieu de 11 min 32). `OllamaError` doit traverser la frontière processeur →
worker : soit enrichir `Fatal`/`Other` d'une raison stable, soit porter un
`ProcessorError::Fatal` directement depuis processor.rs (builder détaille).

**Décision associée (mon choix)** : `ProcessorError::Cancelled` (§D) est le 3ᵉ
cas non-retryable, mais il aboutit à `cancelled`, pas à `error`.

### B. Circuit breaker Ollama (sonde pré-vol)

- Sonde existante réutilisée : `list_models` (GET `/api/tags`, timeout 5 s,
  `ollama.rs:256`).
- **Critère d'ouverture** (décision, cf. retour builder) : la sonde vérifie
  **(a)** la joignabilité d'Ollama **et (b)** la présence du modèle actif
  (`docia_model` ∈ liste installée). Modèle absent → breaker ouvert avec
  raison `modele_absent` : les jobs restent `pending` (aucune analyse erronée
  par une faute de frappe sur le réglage ; reprise dès correction dans
  Réglages).
- **Où** : en tête de `run_once` (worker.rs:218), avant le claim. Sonde KO →
  le tick ne claim **pas** (jobs restent `pending`, `attempts` intactes) ; log
  warn + compteur.
- **État** dans `AppState` : `breaker_open: AtomicBool` +
  `consecutive_probe_failures: AtomicU32` + timestamp dernière sonde. Quand le
  breaker est ouvert, sonder au plus toutes les **10 s** (throttle, pas de
  marteau sur un service mort) ; sonde OK → breaker fermé, reprise immédiate.
- `docia_worker_enabled=false` reste prioritaire (pause existante inchangée).
- **Exposition** : `/api/v1/admin/engine` enrichi (`ollama_breaker_open`,
  `ollama_breaker_reason` (`panne` | `modele_absent`), `ollama_last_probe_at`)
  → affiché dans l'onglet Moteur (badge « Ollama : injoignable — analyses en
  attente » / « modèle absent — analyses en attente »).
- Tous les jobs passent par le LLM (TextV1) → breaker global correct.

### C. Budget global par analyse

- Nouveau réglage runtime **`docia_analysis_budget_secs`** (Int, min 60, max
  1800, défaut **450**) — `SettingDef` dans `settings.rs::CATALOG` + champ
  `RuntimeSettings` + branches get/set (hot-reload comme les autres).
- **Implémentation** : dans `process_job` (worker.rs:345), envelopper l'appel
  processeur : `tokio::time::timeout(budget, catch_unwind(...))`. Elapsed →
  `Fatal("budget d'analyse dépassé (Xs)")`.
- Le budget couvre **un passage complet** du pipeline (extraction + LLM +
  éventuel retry conditionnel timeout), pas les backoffs (inter-tentatives).
- **Arithmétique du défaut 450 s** (résolution du conflit relevé au builder
  check) : extraction ~30 s + 1ᵉʳ appel timeout 180 s + sonde 5 s + retry
  chaud ≈ jusqu'à ~235 s d'inférence → le chemin cold-start protégé (§A,
  anti-goal) tient dans 450 s. Pas de mécanisme de ré-armement du timer
  (machinerie superflue) ; risque résiduel assumé : inférence chaude > 235 s
  sur document géant → coupure, contournable à chaud via le réglage
  (plage 60–1800). Les extractions OCR géantes restent bornées : c'est G3.
- Nota : `tokio::select!` d'annulation (§D) vit **dans** ce budget.

### D. Annulation utilisateur

**Statut** — nouveau statut **`cancelled`** (« Annulée ») côté analyses ; côté
jobs, `state` étendu également (un job annulé ne doit pas s'afficher `error`
dans l'onglet File).

**Migration `120_docia_cancelled_status.sql`** :
```sql
ALTER TABLE analyses DROP CONSTRAINT <nom_constaté>,  -- analyses_status_check
  ADD CONSTRAINT analyses_status_check
    CHECK (status IN ('pending','running','done','error','skipped','cancelled'));
ALTER TABLE jobs DROP CONSTRAINT <nom_constaté>,      -- jobs_state_check
  ADD CONSTRAINT jobs_state_check
    CHECK (state IN ('pending','running','done','error','cancelled'));
```
Miroir Rust : `ResultStatus::Cancelled` (types.rs) + labels frontend.

**Token d'annulation** :
- Dépendance `tokio-util` (feature `sync`) → `CancellationToken`.
- `AppState` : registre `cancelled_tokens: Mutex<HashMap<String, Arc<CancellationToken>>>`
  (à côté de `temp_paths`, state.rs:45). Entrée créée à la demande (cancel d'une
  analyse `running`), retirée en finalisation et au boot (`reset_orphans`).

**Checkpoints coopératifs** dans `TextV1::process` (le token traverse le trait
`Processor` — paramètre additionnel ou porté par la struct d'input, au choix du
builder, trait restant dyn-compatible) :
1. après copie TempDir,
2. après extraction (avant rasterisation),
3. avant l'appel LLM,
4. **en vol LLM** : `tokio::select! { _ = token.cancelled() => Cancelled, res =
   chat_json_v(...) => … }` — l'abandon du future coupe la requête reqwest.

**Variant** `ProcessorError::Cancelled` → `persist_cancelled` : analyse
`cancelled` + `finished_at`, job `cancelled`, purge source + temp path
(identique aux autres états terminaux), retrait du token du registre.
Ni retry ni incrément d'attempts.

**Route `POST /api/v1/analyses/{id}/cancel`** (admin.rs) — **console ET M2M**
(amendement d'approbation utilisateur : la route est posée sur le routeur
composite M2M en miroir de `reprocess` — appelable par la console
(`require_role` ADMIN) **et** par les apps du parc via service account ;
capabilité ajoutée à `m2m_share.yaml` + statut `cancelled` complété dans la
description du GET partagé. Le contrat partagé s'étend explicitement, assumé) :

| État analyse | Action | Réponse |
|---|---|---|
| `pending` (job pas encore claimé) | DELETE job + UPDATE `cancelled` + purge | 200 |
| `running` | create/signal token du registre (le worker finalise) | 202 |
| terminal (`done`/`error`/`skipped`/`cancelled`) | — | 409 `deja_terminee` |

- Course « cancel juste après claim » : le token est vérifié aux checkpoints ;
  déjà annulée au 1ᵉʳ checkpoint → finalisation immédiate. Cancel d'une analyse
  déjà terminée entre-temps → 409 (réponse honnête).
- **Reprocess** (admin.rs:207-226) inchangé : 409 sur `running` toujours valable
  (on annule puis on reprocess, pas l'inverse) ; refus sur `cancelled` (source
  purgée) via le chemin existant des états terminaux.

**Agrégats et rétention** (`cancelled` est un état terminal à part entière ;
décision, cf. retour builder) :
- `sweep_retention` (worker.rs:565, critère codé en dur
  `status IN ('done','error','skipped')`) → **`cancelled` ajouté** : les
  analyses annulées suivent la même politique de rétention que les autres
  terminales (pas d'accumulation permanente en base).
- `admin_stats` : « terminales » = done + skipped + error + **cancelled** ;
  `cancelled` n'est **pas** une erreur → hors numérateur du `error_rate`
  (dénominateur = terminales).

**Frontend** (conventions template, TanStack Query) :
- `STATUT_LABELS` + badges : `cancelled: 'Annulée'` — `AnalysesTab.jsx:21-27`,
  `AnalyseDrawer.jsx:16`, CSS badge (tone neutre) + chip filtre/compteur via
  `/api/v1/admin/stats` (vérifier le GROUP BY du endpoint).
- **`CancelButton.jsx`** miroir de `ReprocessButton.jsx` (exporté, utilisé dans
  `AnalysesTab` lignes 330-352 et `AnalyseDrawer` :276) : visible pour
  `pending`/`running`, `useApiMutation` + invalidation `['analyses']` /
  `['admin-stats']`, désactivé pendant le vol. Message retour : « Analyse
  annulée » / « Annulation demandée ».
- Onglet Moteur : ligne d'état breaker (§B).

## Tests

- **Unitaires Rust** : mapping `OllamaError` → Fatal/conditional (table ci-dessus,
  y compris timeout+modèle chargé → retry autorisé une fois seulement) ;
  `persist_cancelled` ; contrainte migration (status `cancelled` accepté).
- **Intégration Rust** (tests/ existants, mock `Processor` implémentant le trait,
  pattern `test_admin_api.rs`) : Fatal → `error` immédiat (attempts=1, pas de
  re-queue), y compris 404 `model not found` ; budget dépassé → `error` ;
  timeout + modèle chargé → retry une seule fois (pas deux) ; cancel `pending`
  → `cancelled` + job supprimé ; cancel `running` (mock qui attend le token)
  → `cancelled` + purge ; cancel sur terminal → 409 ; breaker ouvert (panne ET
  modèle absent) → aucun claim ; sweep_retention purge `cancelled` ;
  `admin_stats` compte `cancelled` en terminales hors erreur.
- **Frontend** : cycle `verify-feature` de l'app (make test-docker / health /
  restart-api) + parcours manuel : bouton Annuler visible sur pending/running,
  badge Annulée, chips de compteurs.

## Risques & mitigations

| Risque | Mitigation |
|---|---|
| Régression cold start (1ᵉʳ appel après idle) | Retry conditionnel : timeout + modèle chargé → 1 retry autorisé |
| Breaker marteau sur service mort | Throttle sonde 10 s quand ouvert |
| Cancel en course avec le claim | Checkpoints + 409 si déjà terminée ; registre purgé au boot |
| Trait `Processor` : signature étendue | Interne uniquement (impl unique TextV1) ; dyn-compatible préservé |
| Faux `error` sur 5xx transitoires | Assumé : 3 retries contre un serveur surchargé n'aide pas ; les jobs `pending` restent protégés par le breaker |

## Laissé au builder

- Fichiers de migration/revert selon la convention du template (les contraintes
  CHECK inline de la migration 100 sont auto-nommées `analyses_status_check` /
  `jobs_state_check` — le SQL du design fonctionne tel quel).
- Forme du passage du token (`Processor` trait param vs struct d'input) et du
  portage de la raison `Fatal` (string stable type `timeout_llm`).
- Paramètres fins du throttle breaker ; champs exacts `/admin/engine`.
- Tone/étiquette exacte du badge `cancelled` dans le design system existant.
- Ordre des commits (hygiène git-test-hygiene : atomiques par intention).
- Précision : `ReprocessButton` est exporté depuis `AnalysesTab.jsx` (pas un
  fichier dédié) — `CancelButton` suivra la même convention d'export.
