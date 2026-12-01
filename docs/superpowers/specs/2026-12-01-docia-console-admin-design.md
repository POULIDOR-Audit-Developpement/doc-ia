# Console admin Doc IA v0.5 — onglets, détail d'analyse, file de jobs, réglages à chaud

Date : 2026-12-01 · Branche : `feat/console-admin` · Version cible : **0.5.0** (bump à la merge, release-on-main)
Base de discussion : exploration du 2026-12-01 (backend Rust/Axum, frontend React socle), maquettes validées par l'utilisateur.

---

## 1. Intention et pourquoi

Doc IA devient le **service IA unique du parc** (design 2026-11-30, ged-am consommateur M2M), mais sa console
admin v0.1 ne montre qu'une fraction de ce que l'app sait, et rien n'est pilotable :

- le **résultat d'une analyse** (classification, champs, confidences, texte) est inaccessible aux admins
  humains — le GET `/api/v1/analyses/{id}` est gated service-account → 403 avec un token utilisateur ;
- les **causes d'échec** (`analyses.error`, `warnings`) ne remontent pas dans la liste ;
- la **file de jobs** (table `jobs` : état, tentatives, backoff) n'a aucun endpoint — cœur du fonctionnement
  asynchrone invisible ;
- la **configuration** est figée : lue une seule fois au boot (`config.rs::from_env`) ou codée en dur
  (température 0.1, langue OCR `fra`, DPI, seuil scan 20 car.) — tout changement = edit `.env` + rebuild/restart ;
- piège connu : Reprocess sur une analyse terminale converge `fichier_source_introuvable` (source purgée,
  ruling E-①), sans avertissement dans l'UI.

**But** : une console à onglets qui (1) expose les données métier et opérationnelles détenues par le backend,
(2) rend pilotable à chaud le nécessaire au fonctionnement du moteur d'analyse, sans toucher au contrat M2M.

## 2. Objectifs / non-objectifs / anti-objectifs

### Objectifs
1. Un admin voit le **détail complet** d'une analyse : statut, profil de l'app appelante, classification
   (+ alternates + confidences), champs extraits, warnings, texte extrait, cause d'erreur, durées.
2. La liste admin est **enrichie et navigable** : erreur/warnings en colonne, durée, appelant, recherche,
   pagination (le plafond dur « 100 dernières » disparaît).
3. La **file de jobs** est visible : état, tentatives, prochaine tentative (backoff), comptes par état.
4. Les **réglages vivants** : température, prompt système (avec remise à défaut), concurrence, rétention,
   timeouts, seuils OCR/vision, taille max, modèle actif, pause/reprise du worker — éditables en UI,
   **appliqués à chaud** sans redémarrage, validés et tracés (qui, quand).
5. Le **moteur est observable** : modèle actif, installés, modèles chargés Ollama (+ VRAM par modèle),
   joignabilité, état du worker.
6. L'honnêteté sur les limites : Reprocess désactivé + expliqué sur les analyses terminales (source purgée —
   la conservation de la source est l'option C, explicitement non retenue dans cette itération).

### Non-objectifs (cette itération)
- **Conservation du document source** (option C) — reprocess fiable + traçabilité nom/taille/mime : reporté.
- **Quotas / rate-limit par app appelante** (jalon v1.0, arbitrage du 30/11 déjà reporté).
- **UI outils socle** (backup/restore, M2M status, outbox) — routes déjà montées, restent en curl ;
  éventuel onglet « Outils » dans une itération future.
- **Changement de processeur** (`DOCIA_PROCESSOR`) et **URL Ollama** : restent env-only (un seul processeur
  existe ; l'URL est un choix de déploiement compose).
- **Historique complet des modifications de réglages** : on trace `updated_by`/`updated_at` + logs, pas de
  table d'audit versionnée.
- Chat / conversation sur documents : hors produit.

### Anti-objectifs (échecs même si ça marche)
- **Casser le contrat M2M** : les shapes de `POST /api/v1/analyses` et `GET /api/v1/analyses/{id}` (service
  accounts) ne changent PAS ; `m2m_share.yaml` inchangé ; les nouvelles routes sont internes console.
- **Régresser sur la garde anti-hallucination** : le prompt éditable reste un template à placeholders ;
  `validation.rs::sanitize_result` s'applique toujours, quel que soit le prompt.
- **Polling front agressif** : React Query + invalidations ; seul l'onglet File de jobs a un
  `refetchInterval` (5 s, actif seulement quand l'onglet est monté).
- **Styles hors tokens** : aucun hex, dark mode automatique via `--hub-*`.

## 3. Contraintes

- App **fine** du socle : aucune modification de `hub-client` (socle Rust) ni du socle frontend ; tout le
  travail est dans la couche doc-ia (backend/src, migrations, frontend/src).
- Parité des patterns du parc : `useApiQuery`/`useApiMutation` socle côté front ; gates socle
  (`require_role(RoleLevel::ADMIN)`, composite `autorise_console`) côté back ; erreurs 403 byte-exact socle.
- Migrations numérotées (actuelle : `100_docia_analyses.sql`) ; runners socle.
- Backend Rust/Axum/SQLx, PostgreSQL 15 ; frontend React 18 + Vite + TanStack Query via `@poulidor/hub-socle`.
- Worker panic-free par tick (`catch_unwind`) — propriété à préserver ; les guards de lecture de réglages ne
  sont JAMAIS maintenus across `.await`.

## 4. Approches considérées

**Portée** (choix utilisateur) :
- A — Console enrichie lecture seule : rapide, sans risque, mais rien n'est pilotable → écarté (« gérer le
  nécessaire » était la moitié de la demande).
- **B — Console + réglages vivants : RETENU.** Migration `app_settings` + couche env→DB + hot-reload.
- C — B + conservation du document source : le plus complet, mais décide d'une politique de rétention
  disque non arbitrée → reporté explicitement (non-objectif).

**Structure de la console** (choix utilisateur sur maquettes) :
- **A — Onglets + panneau de détail : RETENU** (4 onglets : Analyses | File de jobs | Moteur | Réglages ;
  le clic sur une analyse ouvre un panneau latéral). Navigation focalisée, page jamais longue, l'App.jsx
  anticipait déjà des onglets (« pas d'onglets à une entrée »).
- B — Tableau de bord continu (sections empilées) : tout visible d'un coup d'œil mais page longue, détail
  d'analyse mal résolu → écarté.

## 5. Design backend

### 5.1 Migration `110_docia_settings.sql`

```sql
-- Réglages runtime (overrides DB au-dessus des défauts env)
CREATE TABLE IF NOT EXISTS app_settings (
    key        TEXT PRIMARY KEY,
    value      JSONB NOT NULL,
    updated_by TEXT NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- Traçabilité de l'appelant M2M sur chaque analyse (console : colonne « Appelant »)
ALTER TABLE analyses ADD COLUMN IF NOT EXISTS requested_by TEXT;
```

- `requested_by` est posé à l'INSERT de `POST /api/v1/analyses` = `sub` du token service-account
  (ex. `doc-ia.ged-am`). Colonnes NULL pour l'existant (affiché « — »).
- Les lignes `app_settings` sont des **overrides** : absent = défaut env/boot s'applique.

### 5.2 Réglages runtime — `settings.rs` (nouveau module)

Deux couches :

1. `config.rs::Config` **inchangé** = défauts boot (env). Restent env-only : `docia_ollama_url`,
   `docia_processor` (+ toutes les clés socle).
2. `RuntimeSettings` (nouveau) = le sous-ensemble **pilotable** :

| Clé | Type | Défaut (env/code actuel) | Plages de validation |
|---|---|---|---|
| `docia_max_concurrent_analyses` | usize | 1 | 1..=8 |
| `docia_result_retention_days` | u64 | 90 | 1..=3650 |
| `docia_llm_timeout_secs` | u64 | 180 | 10..=900 |
| `docia_text_page_timeout_secs` | u64 | 30 | 5..=120 |
| `docia_min_text_chars` | usize | 200 | 0..=10_000 |
| `docia_text_max_bytes` | usize | 2 097 152 | 100_000..=10_485_760 |
| `docia_max_file_bytes` | u64 | 52 428 800 | 1_048_576..=524_288_000 |
| `docia_model` | String | `docia-llm` | non vide ; avertissement si absent des installés Ollama |
| `docia_temperature` | f64 | 0.1 (codé en dur aujourd'hui, `ollama.rs:127`) | 0.0..=1.0 |
| `docia_prompt_system` | String | template = texte actuel de `prompt.rs` avec placeholders | ≤ 10 000 car., doit contenir `{categories}` et `{fields}` |
| `docia_ocr_lang` | String | `fra` (codé en dur, `extraction.rs`) | non vide, ≤ 16 car. |
| `docia_ocr_dpi` | u32 | 300 (codé en dur) | 72..=600 |
| `docia_vision_dpi` | u32 | 100 (codé en dur, `extraction.rs`) | 72..=300 |
| `docia_scan_threshold_chars` | usize | 20 (codé en dur) | 0..=2_000 |
| `docia_worker_enabled` | bool | true (`DOCIA_WORKER_ENABLED` reste le interrupteur maître boot) | — |

**Portage en mémoire** : `AppState.settings : Arc<RwLock<RuntimeSettings>>` (std `RwLock`, pas de nouvelle
dépendance ; guard jamais maintenu across `.await` — lecture snapshot par `load()` clone).

- **Boot** (main.rs, après `socle.build` qui fournit le pool) : `RuntimeSettings::from_config(&cfg)` puis
  `apply_db_overrides(state)` **best-effort** — deux causes d'échec assumées : DB absente (mode dégradé socle)
  OU table `app_settings` pas encore créée (la migration 110 est appliquée dans `run_lifespan`, APRÈS
  `AppState::new`/`worker::spawn`). En échec : `state.settings_degraded = true` (AtomicBool), défauts env,
  log warn. **Réconciliation paresseuse** : tant que le flag est levé, le tick du worker ET chaque
  `GET /api/v1/admin/settings` retentent `apply_db_overrides` ; au premier succès → swap + flag baissé +
  log info. Une seule instance api écrit (PUT) → pas d'autre source de divergence ; le flag garantit
  qu'aucune divergence « affiché ≠ effectif » ne survit à la DB revenue.
- **PUT** (une modification) : valider → upsert DB (`updated_by` = sub du token) → rebuild snapshot complet
  → `*state.settings.write() = nouveau` → log info. Écriture DB réussie AVANT le swap (source de vérité DB).
- **DELETE** reset d'une clé : `DELETE FROM app_settings WHERE key=$1` → rebuild+swap (retour au défaut env).

### 5.3 Application à chaud — plumbing

- **Worker** (`worker.rs`) : `run_once` lit `state.settings.read().clone()` en tête de tick → passe le
  snapshot à `process_job`/`persist_success`/`sweep_retention` (rétention). `docia_worker_enabled=false` →
  le tick **saute le claim** (pause : les jobs restent `pending`, le POST M2M reste accepté et se traitera
  à la reprise). Le sweep utilise le snapshot du jour.
- **Concurrence** : ajustement du `Semaphore` à chaque changement — croissance : `add_permits(diff)` ;
  réduction : `Semaphore::forget(diff)` (les permis en cours ne sont pas révoqués : effectif quand les
  analyses en vol finissent). Plancher 1 conservé.
- **Processeur** (`processor.rs`) : `Processor::process` gagne un paramètre `settings: &RuntimeSettings` ;
  `TextV1` ne lit plus son `cfg` figé pour : min_text_chars, text_max_bytes, page timeout, OCR lang/dpi,
  vision dpi, scan threshold, modèle, temperature, timeout LLM, prompt. Le `reqwest::Client` reste construit
  par appel (déjà le cas aujourd'hui, `ollama.rs:129`) — l'esprit du « ruling 4 » (pas de client lourd
  partagé muté) est préservé ; l'URL Ollama reste la valeur boot (env-only).
- **Prompt** (`prompt.rs`) : `build_prompt(profile, text, settings)` — le template `docia_prompt_system`
  remplace le texte statique ; `build_prompt` injecte `{categories}` (liste fermée rendue comme aujourd'hui)
  et `{fields}`. Les consignes (schéma JSON, abstention, dates ISO) vivent DANS le template éditable —
  l'admin peut les affaiblir, c'est assumé et documenté dans l'UI (« modifier le prompt change le comportement
  du moteur ; la garde anti-hallucination reste active »). `validation.rs` n'est pas contournable.
- **POST analyses** : la limite de taille est lue du snapshot au fil des chunks (limite effective à chaud,
  hausse comme baisse). La couche axum `DefaultBodyLimit` (aujourd'hui calculée une fois au boot,
  `analyses.rs:64-79`) est posée au **plafond dur** = borne haute de la plage de validation + marge
  multipart (≈ 550 Mo) : elle ne borne que le pire cas réseau ; la limite métier effective reste celle du
  snapshot. Hausse au-delà du plafond dur = redéploiement (documenté dans l'UI Réglages).
- `OllamaClient` : `chat_json_v` gagne `model`, `timeout`, `temperature` en paramètres (lus du snapshot par
  l'appelant) ; `temperature` n'est plus le littéral 0.1.

### 5.4 Nouvelles routes (toutes INTERNES console — jamais dans `m2m_share.yaml`)

Sous-routeur console existant (`require_role(RoleLevel::ADMIN)` strict, comme `/api/v1/admin/analyses`) :

| Route | Shape (succès) | Notes |
|---|---|---|
| `GET /api/v1/admin/analyses` | `{items:[{id,status,processor,requested_by,created_at,updated_at,finished_at,duration_secs,error,warnings}], total, limit, offset}` | `?status=&q=<préfixe id>&requested_by=&limit=50&offset=` (limit ≤ 100) ; `warnings` = premier élément de `result->'warnings'` (affichage colonne) ; `duration_secs` calculé SQL (`EXTRACT(EPOCH FROM finished_at-created_at)`) |
| `GET /api/v1/admin/analyses/{id}` | `{id,status,processor,requested_by,profile,result,warnings,error,created_at,updated_at,finished_at,duration_secs}` | LE détail complet — lève le 403 des admins (l'ancien GET M2M reste gated service-account, inchangé) ; 404 si inconnu |
| `GET /api/v1/admin/jobs` | `{items:[{id,analysis_id,state,attempts,next_attempt_at,updated_at}], counts:{pending,running,done,error}, limit:100}` | JOIN analyses pour l'affichage ; lecture seule (la resoumission passe par reprocess) |
| `GET /api/v1/admin/stats` | `{counts:{pending,running,done,skipped,error}, last_24h:{total,done,error}, avg_duration_secs, error_rate, queue_depth, retention_days}` | agrégats SQL (indexes existants `idx_analyses_status`, `idx_jobs_state_next_attempt`) |
| `GET /api/v1/admin/settings` | `{settings:{<key>:{value,source:"default"|"env"|"db",updated_by,updated_at}}, defaults:{<key>:value}}` | `source:"env"` quand la valeur diffère du défaut code (lue du Config boot) |
| `PUT /api/v1/admin/settings` | `{updated:[<keys>]}` | body partiel `{<key>: value,...}` ; 422 avec `{error, details:{<key>: raison}}` si validation échoue (UNE clé invalide = TOUT le PUT refusé, atomique) |
| `DELETE /api/v1/admin/settings/{key}` | `{reset:[<key>]}` | remise au défaut env ; 422 si clé non pilotable |
| `GET /api/v1/admin/engine` | `{active, installed, loaded:[{name,size_vram}], ollama_ok, worker_enabled}` | fusion models + sonde `GET {ollama}/api/ps` (nouvelle méthode `list_loaded`, timeout sondage 5 s, échec → `loaded:[]` sans erreur HTTP, même philosophie que `list_models`) |

Les routes composite existantes (`/api/v1/models`, reprocess) ne changent pas de shape ; `/api/v1/models`
reste pour le contrat M2M, la console consomme `/api/v1/admin/engine`. **`/api/v1/models` lit désormais
`active` depuis le snapshot runtime** (décision designer, builder check : sinon un switch à chaud laisserait
ged-am lire un modèle mensonger) — shape 200 et clé `ollama_ok` identiques, yaml inchangé ; les tests M2M
assertant `active == DOCIA_MODEL` env sont mis à jour (`active == snapshot`).

**Reprocess — sémantique corrigée** (décision designer, builder check 01/12 : la v0.1 insère un second job
sans annuler le premier ; à concurrence 1, le job d'origine est claimé le premier, atteint l'état terminal,
purge la source (E-①) → le job du reprocess converge `fichier_source_introuvable`. Le reprocess « qui
marche » n'existait donc nulle part). Correctif, dans la MÊME TRANSACTION que le reset :
- `DELETE FROM jobs WHERE analysis_id=$1 AND state='pending'` — les jobs jamais claimés sont remplacés par
  le nouveau (le reprocess retrouve une utilité réelle : débloquer une analyse `pending` collée) ;
- un job `state='running'` (travail en vol, non annulable proprement sans token d'annulation) → **409**
  `{error:"analyse_en_cours"}`, rien n'est écrit ;
- l'état terminal reste traité comme aujourd'hui (reset + nouveau job → `fichier_source_introuvable` au
  claim : source purgée) — c'est le FRONT qui désactive le cas avec explication (§6.2), la conservation
  source étant l'option C non retenue.
`POST /api/v1/analyses/{id}/reprocess` reste dans `m2m_share.yaml` (shape inchangé, 202/404 identiques,
**409 ajouté** — évolution additive du contrat, à mentionner dans docs/API.md).

### 5.5 Sécurité

- Toutes les nouvelles routes : `require_role(RoleLevel::ADMIN)` strict via le sous-routeur console existant
  (route_layer, pattern `admin.rs:64-66`). Aucune nouvelle route composite nécessaire.
- `PUT/DELETE settings` : `updated_by` = `sub` du `HubUser` ; log `info!` structuré à chaque changement
  (clé, avant→après, par qui) — traçabilité minimale assumée.
- Validation systématique des valeurs (plages §5.2) : un PUT hors plage = 422, rien n'est écrit.

## 6. Design frontend

### 6.1 Structure (option A validée sur maquette)

`App.jsx` : remplace le bloc unique par un shell à onglets accessible (rôles ARIA `tablist`/`tab`/`tabpanel`,
état `useState`) — visible seulement aux admins (gating `hasMinRole('admin')` existant) :

```
Header socle (inchangé)
MessageBanner / MessageArchive (inchangés)
[Analyses] [File de jobs] [Moteur] [Réglages]
```

Nouveaux composants (`frontend/src/components/`) :

| Composant | Rôle | Données |
|---|---|---|
| `AnalysesTab.jsx` | strip de comptes par statut (chips cliquables = filtres), table enrichie, pagination 20/page, recherche par préfixe d'id | `['admin','analyses',{status,q,offset}]` + `['admin','stats']` |
| `AnalyseDrawer.jsx` | panneau latéral (détail complet), ouvert au clic « Voir »/ligne | `['admin','analyses',id]` |
| `JobsTab.jsx` | table jobs + comptes par état, `refetchInterval: 5000` (monté seulement si onglet actif) | `['admin','jobs']` |
| `EngineTab.jsx` | carte modèle (actif — sélecteur de changement, installés, chargés + VRAM, ollama_ok), carte worker (état + pause/reprise), résumé santé socle `/api/health/detailed` | `['admin','engine']`, mutations settings |
| `SettingsTab.jsx` | formulaire des 15 clés (§5.2) groupées (Analyse / Moteur LLM / Extraction & OCR / Rétention & limites), textarea prompt + « Remettre à défaut », badges `source` (défaut/env/DB) + `updated_by/at`, bouton Enregistrer (PUT partiel sur les clés modifiées) | `['admin','settings']` |

`CarteModele.jsx` actuel est absorbé par `EngineTab.jsx` (supprimé).

### 6.2 Conventions et décisions UI

- **Exclusivement** `useApiQuery`/`useApiMutation` socle (queryKeys hiérarchiques, `invalidateKeys` par
  préfixe après mutations : settings → `['admin','settings'],['admin','engine'],['admin','stats']` ;
  reprocess → `['admin','analyses'],['admin','jobs']`).
- **Classes existantes** : `.card`, `.data-table*`, `.docia-badge-*`, `.category-badge`, `hub-alert`,
  `hub-button*`, `hub-field/hub-select`, `.data-loading/.data-empty/.data-error`. Le drawer est le seul
  nouveau pattern CSS (une classe `docia-drawer` dans `styles/index.css`, tokens `--hub-*`, panneau absolu à
  droite de la carte, sans animation lourde — apparition sèche, char performance).
- **Icônes** Lucide React + `hub-icon` (pas d'emoji). Aucun `alert()` : notices via `hub-alert` (succès
  reprocess existant) et erreurs inline.
- **Reprocess honnête** (aligné sur la sémantique corrigée §5.4) : bouton actif seulement pour `pending`
  (le seul cas réellement fonctionnel — débloquer une analyse collée) avec **confirmation inline en deux
  temps** (« Confirmer — le résultat courant sera écrasé ») ; `running` → désactivé avec tooltip
  « Analyse en cours — attendre la fin (le serveur refuserait : 409) » ; états terminaux → désactivé +
  tooltip « Source purgée — ré-analyse impossible (conservation source : option future C) ». Le drawer
  affiche le même gating. Un 409 éventuel s'affiche en `hub-alert`.
- **Changement de modèle actif** (EngineTab) : sélecteur parmi `installed` (sonde /api/tags) ; si Ollama est
  injoignable, saisie libre avec avertissement. Le changement passe par PUT settings → chaud.
- **Prompt** : textarea mono + compteur de caractères + bouton « Remettre à défaut » (DELETE) + rappel que la
  garde anti-hallucination reste active.
- **Dark mode** : automatique via tokens (aucun override manuel). **Mobile** : le drawer passe en plein écran
  (`@media max-width 768px`, breakpoint existant du header).

## 7. Ce qui reste au builder (décisions déléguées)

- Découpage exact fichiers (nouveau `settings.rs` vs extension `config.rs`) — recommandé : module séparé.
- Rendu exact du template par défaut : le texte actuel de `build_prompt` avec `{categories}`/`{fields}`
  insérés aux bons endroits (lire `prompt.rs:30-73`, ne rien changer à la sémantique des consignes).
- Shape précis des réponses d'erreur 422 (détails par clé) — suivre le style `{error}` existant.
- Tests unitaires cargo : validation des plages, rendu du template (placeholders requis), hot-swap
  (PUT → snapshot lu par le tick suivant), `sanitize_result` inchangé ; tests de routes avec pool de test
  (pattern existant).
- Front : découpage des sous-composants du formulaire Réglages si `SettingsTab` devient trop gros.
- Le texte exact des tooltips/notices (français, ton de l'app).
- **Build local dans le worktree** : le symlink `socle → ../../HUBsocle` (référencé par le `file:../socle/*`
  de `frontend/package.json`) n'existe pas dans le worktree — le recréer pour un dev front local, ou builder
  via Docker (le `COPY --from=socle` du Dockerfile.frontend ne dépend pas du symlink).

## 8. Vérification (critères de succès)

1. `cargo test` vert dans le conteneur ; cycles `make` de l'app (verify-feature) après chaque tranche.
2. Un admin connecté voit le résultat complet d'une analyse **sans 403** (le cas d'usage ged-am : « que
   répond le service à cette app ? »).
3. Une analyse `error` affiche sa cause ; une analyse avec warning l'affiche dans la liste.
4. La file de jobs montre les états/tentatives/backoff ; les comptes de l'onglet Analyses matchent `/stats`.
5. Changer `docia_temperature` OU `docia_prompt_system` OU `docia_max_concurrent_analyses` OU le modèle actif
   OU la taille max prend effet **sans redémarrage** (prochaine analyse / prochain tick) — vérifié par une
   analyse post-changement ; la hausse de taille max est efficace jusqu'au plafond dur compose (~550 Mo).
6. `docia_worker_enabled=false` met la file en pause observable (jobs restent `pending`) ; la reprise traite.
7. Le contrat M2M est intact : POST/GET analyses service-account répondent pareil (tests existants verts),
   `m2m_share.yaml` inchangé (diff vide) ; `/api/v1/models` reflète le snapshot après un switch à chaud.
8. Un PUT hors plage → 422, aucune écriture, aucun swap.
9. Console utilisable en dark mode sans régression visuelle (tokens uniquement).
10. Reprocess : `pending` → 202 et les jobs `pending` antérieurs sont remplacés (un seul job reste) ;
    `running` → 409 sans aucune écriture ; terminal → 202 (comportement v0.1) mais l'UI l'explique.
11. Boot en mode dégradé (DB down ou migration pas encore passée) : dès que la DB répond, le snapshot
    converge automatiquement (tick worker ou premier GET settings) — flag `settings_degraded` baissé,
    vérifié par les logs.

## 9. Risques et parades

| Risque | Parade |
|---|---|
| Template prompt édité qui casse le rendu (placeholders manquants) | Validation 422 stricte (`{categories}` et `{fields}` requis) + bouton reset + garde `sanitize_result` toujours active |
| Guard `RwLock` maintenu across `.await` (deadlock/blocage runtime) | Règle de code : snapshot cloné en tête, guard droppé ; revue systématique des diffs |
| Settings édités mais le worker lit encore l'ancien snapshot | Le swap est atomique ; chaque tick/process lit le snapshot courant — test de hot-swap dédié |
| `/api/ps` indisponible selon version Ollama | Échec → `loaded:[]`, jamais d'erreur HTTP (même contrat que `ollama_ok`) |
| Découverte tardive de besoins de persistance supplémentaires | Le schéma `app_settings` (clé/valeur JSONB) absorbe de nouvelles clés sans migration |
