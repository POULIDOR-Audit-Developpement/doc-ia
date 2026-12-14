# Changelog - Doc IA

## [0.8.1] - 14 décembre 2026

### ⚡ JSON tronqué sur gros documents — cap prompté + num_ctx

- **Cause racine** (constatée en prod sur un document de 43 354 caractères) :
  le Modelfile ne règle pas `num_ctx` → défaut Ollama (~2k tokens) pour un
  document ≈ 12k tokens → prompt rogné, espace de génération minuscule →
  sortie JSON coupée (« EOF while parsing ») → 2 faux échecs retryables →
  analyse réussie au 3ᵉ essai après ~11 min 42.
- **Cap du texte prompté** : réglage runtime `docia_prompt_max_chars`
  (défaut 24 000, plage 1 000–200 000) — au-delà, coupure aux frontières
  de char avec marqueur `[… document tronqué — N caractères omis …]`.
  Le texte PERSISTÉ (audit) reste complet.
- **`num_ctx` explicite dans le payload** : réglage runtime
  `docia_llm_num_ctx` (défaut 16 384, plage 512–32 768 — Qwen2.5-VL
  supporte 128k), calé au-dessus du cap prompt ; s'applique aussi au
  fallback texte-seul (`NUM_CTX_DEFAUT`).
- Les deux réglages sont hot-reload dans l'onglet Réglages ; un prompt
  capé à 24k chars ≈ 6-7k tokens + image vision rentre intégralement
  dans 16 384 → sortie complète, tentative 1 réussie (~2-3 min au lieu
  de 11 min 42 sur le même document).

## [0.8.0] - 14 décembre 2026

### ⚡ Échecs IA abrégés + annulation utilisateur

- **Échecs systématiques abrégés** (`ProcessorError::Fatal`, non-retryable) :
  Ollama injoignable, 5xx, 4xx (modèle absent), timeout LLM sans modèle chargé
  convergent `error` en **~3 min 30** au lieu de ~11 min 32 (1 tentative au lieu
  de 3 × pipeline complet : extraction OCR rejouée + appel LLM 180 s ×3 + backoffs).
  Timeout avec modèle **devenu** chargé (sonde `/api/ps`) → 1 retry conditionnel :
  le cold start (1ʳᵉ analyse après idle) reste gagnant.
- **Circuit breaker Ollama** (failure-driven) : ouvert sur échec IA observé
  (`panne` ou `modele_absent` — ex. `docia_model` erroné), refermé par sonde
  `/api/tags` throttlée 10 s. Pendant une panne : jobs `pending` intacts
  (aucune tentative brûlée), reprise automatique au retour du service.
  Exposé à `/api/v1/admin/engine` (`ollama_breaker_open/_reason`).
- **Budget wall-clock par passage** : réglage runtime `docia_analysis_budget_secs`
  (défaut 450 s, plage 60–1800) — dépassement → `budget_depasse` (borne les
  extractions OCR interminables ; ne qualifie pas de panne IA).
- **Annulation utilisateur** : statut `cancelled` (« Annulée » — migration 120,
  CHECK analyses + jobs), route `POST /api/v1/analyses/{id}/cancel` (console
  **et** M2M, composite service/admin — miroir reprocess) : pending → 200 (job
  supprimé + purge), running → 202 (token signalé, interruption en vol de
  l'appel LLM via CancellationToken + checkpoints + `select!`), terminal → 409.
  Relecture fraîche du token à CHAQUE finalisation terminale : jamais `done`
  après un 202 (limite micro-seconde documentée dans `docs/API.md`).
- **Agrégats** : `cancelled` compté dans les terminales (hors taux d'erreur) et
  purgé par le sweep rétention ; client Ollama `.no_proxy()` (trafic interne
  compose jamais détouré par un proxy d'environnement).
- **Console** : bouton « Annuler » (table + drawer, confirmation en vol),
  badge/chip « Annulée », bandeau Moteur sur breaker ouvert.
- Contrat M2M étendu (capabilité cancel + statuts élargis) : `m2m_share.yaml`,
  `docs/API.md` ; 120 tests (migration 120, classification, retry conditionnel,
  annulation en vol + tardive, breaker, route cancel, stats/engine).

## [0.7.2] - 13 décembre 2026

### 📝 Doc publique — allocation de ports Hub

- README et `.env.example` : ports hérités du sweep INITIALISE v2 (46904/46952/46953)
  remplacés par la convention réelle — allocation par le Hub au premier `make sync-env`
  (pool API 9000–9499, frontend 4200–4699, pas de 2 :
  `FRONTEND_HTTPS_PORT = FRONTEND_PORT + 1`) ; exemples `.env.example` recalés sur
  9000/4200/4201.
- Fallbacks `docker-compose.yml` inchangés (inertes tant que le `.env` définit les
  valeurs — `sync-env` ne réalloue que si absentes).

## [0.7.1] - 12 décembre 2026

### 🌐 Préparation publication open source

- **Anonymisation fixtures** : « POULIDOR Audit & Développement » / « Valerian
  Poulidor » → « ACME Atelier » / « Thomas Bernard » dans `contrat.ps` ; dérivés
  régénérés selon la procédure documentée (`sample_native.pdf`, `photo.png`,
  `scan_fallback.pdf`) — propriétés inchangées (texte natif ≥ 20 chars, scan sans
  couche texte, rendu OCR non vide).
- **Licence** : ajout `LICENSE` (MIT, aligné sur les en-têtes SPDX du code) ;
  `.gitignore` complète (`data/`, `exports/`).
- **README** : version de socle corrigée (`2.45.1`, annoncé `2.39.0`), référence
  interne `HUBsocle/…` retirée, prérequis GPU ajouté au démarrage.
- **Tests** : IP fixture `10.50.150.167` → `192.0.2.10` (RFC 5737) dans
  `ACTIONS/PYTHON/test_allocate_ports.py` — pytest 4/4 verts.

## [0.7.0] - 4 décembre 2026

### 🔧 Montée socle — resync crate hub-client 0.2.0 (fix M2M deadlock, socle 2.44.0)

- Resync de la crate embarquée `backend/hub-client` sur `HUBsocle/rust` 0.2.0
  (matrice socle 2.44.x) : `APP_SOCLE_TARGET` 2.41.0 → **2.45.1**,
  `APP_HUB_CLIENT_VERSION` 0.1.0 → **0.2.0** (alignés par `make sync-env`).
- Contenu du resync :
  - fix M2M 403 « SA désactivé » : credentials **conservées**, plus aucune
    réinscription en boucle (deadlock post-approbation — le Hub refusait la
    réinscription sans le jeton du SA, socle 2.44.0) ; cooldown plafonné 300 s ;
  - boucle de re-sonde M2M au boot (parité `hub_reconnection_loop`) :
    rétablissement ≤ ~5 min après une approbation différée ;
  - santé véridique : `hub_connected` false (statut `degraded`) tant que le
    mint M2M est refusé — fin du faux vert ;
  - `M2mError::Shutdown` (variante publique), register idempotent, écritures
    atomiques des credentials (tmp+rename) ;
  - commentaires rescrubés OSS (placeholders, sans nom d'app privée).
- **Adaptation locale préservée** (documentée, cf. config.rs) : défaut
  `HUB_TRANSFERT_SLUG` = `file-transfert` — slug réel partagé de la flotte,
  pas le placeholder OSS `exemple-app` du socle (champ inutilisé par le métier
  doc-ia) ; assertion de défaut du test alignée sur cette valeur conservée.
- `depends.yaml` ajouté (`backend/depends.yaml`, `depends_on: []` — doc-ia
  n'appelle aucune app Hub : il EXPOSE l'IA documentaire consommée par ged-am
  et d'autres, relation déclarée côté appelants) + `COPY depends.yaml /app/`
  dans `Dockerfile.backend` (poussé au Hub par `sync_state_to_hub`).
- Volume compose `/app/storage` : la persistance des credentials M2M + cache
  JWKS était **déjà** en place sous le nom `storage_data` (fix 0.3.2) — parité
  fonctionnelle avec `hub_shared_state` (ged-am / metier-console). Le volume
  nommé existant n'est pas renommé (un renommage recréerait un volume vide →
  perte des credentials prod).
- Tests : `cargo test` vert des deux crates (hub-client 147 ✅, doc-ia 99 ✅).
  Note connue : le test métier `stub_offline_erreur_other_source_survit`
  (tests/test_processor.rs) est instable sous forte charge CPU (race du
  shutdown wiremock : serveur mock encore à l'écoute après drop →
  `expect_err` reçoit Ok). Qualifié §A/B : code `src/` + `tests/` identiques
  avant/après montée, échec non déterministe — pré-existant, hors périmètre
  resync.
- Sonde M2M (vague D, prod locale) : register + poussée `is_shared=true` +
  `depends.yaml` vérifiés dans les logs du process réel au boot ; doc-ia
  n'ayant aucune dépendance sortante, la sonde se limite au contrat exposé.

## [0.6.0] - 1er décembre 2026

### ⚡ GPU RTX 3090 par défaut pour Ollama — analyses vision en secondes

- La réservation GPU (driver nvidia, count all) passe de l'overlay
  `docker-compose.gpu.yml` (« prêt, non actif », mode cible v0.4) au
  compose principal : le GPU devient le mode de déploiement NORMAL —
  `docker compose up` / `make up` simple, plus d'overlay à se rappeler.
- Contexte : l'inférence vision du Qwen2.5-VL-7B en CPU pur (~6 tokens/s
  sur un 3700X) dépassait systématiquement DOCIA_LLM_TIMEOUT_SECS=180 sur
  les documents scannés (JSON long tronqué → « réponse illisible » →
  échec ×3) — les extractions IA des apps clientes (ged-am) n'aboutissaient
  jamais sur les scans.
- Mesures (scan 1 page, FA2609) : 126-145 s CPU / 87 s GPU à froid
  (chargement VRAM inclus) / 3 s GPU à chaud (OLLAMA_KEEP_ALIVE=30m).
- `docker-compose.gpu.yml` supprimé (obsolète) ; README à jour.
- **Prérequis hôte (changement)** : NVIDIA GPU + NVIDIA Container
  Toolkit/CDI — vérifié sur la prod (CDI `nvidia.com/gpu=all`, 3090 24 Go).
  Déploiement client sans GPU : rester ≤ 0.5.1 ou retirer le bloc
  `reservations.devices` du service `ollama`.

## [0.5.1] - 1 décembre 2026

### 🧹 Mineurs de revue — console admin v0.5

- **PUT settings** : upserts groupés dans UNE transaction (échec DB = aucune
  écriture partielle) + sérialisation des écritures (Mutex `settings_write`)
  — deux PUT simultanés ne peuvent plus désynchroniser le permis de
  concurrence.
- **Worker** : réconciliation des réglages enveloppée dans l'isolation
  panic par tick (parité run_once/sweep — aucune panic ne peut tuer la
  boucle silencieusement).
- **`GET /api/v1/admin/jobs`** : la réponse annonce son `limit` (100).
- **Front** : les jobs terminaux (`done`/`error`) n'affichent plus une
  « prochaine tentative » révolue (`—`) ; le message d'erreur 422 des
  Réglages pointe le motif réel (dans le message, plus « journaux API »).
- **Tests/docs** : durée moyenne des stats épinglée numériquement (120 s
  contrôlées) ; table endpoints, shape jobs et pagination du CHANGELOG
  alignés sur le code.

## [0.5.0] - 1 décembre 2026

### 🎛️ Console admin v0.5 — onglets, détail d'analyse, file de jobs, réglages à chaud

**Pour les utilisateurs** : la console Doc IA passe de 2 cartes à une
véritable console de pilotage à 4 onglets. On peut enfin voir ce que le
service a répondu (classification, champs, confidences, texte extrait, cause
des erreurs), suivre la file de traitement en temps réel, surveiller le
moteur Ollama (modèles chargés, VRAM), et **régler le moteur sans
redémarrer** : température, prompt système (avec remise à défaut),
concurrence, rétention, OCR, taille max, modèle actif, pause/reprise du
worker. Le reprocess est devenu honnête : il remplace vraiment les tâches en
attente et refuse proprement (409) un travail déjà en cours.

#### Console (frontend)
- **Onglets ARIA** (Analyses | File de jobs | Moteur | Réglages), dark mode
  automatique (tokens), drawer plein écran mobile, icônes Lucide.
- **Analyses** : liste enrichie paginée (erreur/warning en colonne, durée,
  appelant, recherche par préfixe d'id, paginée 50/page) + **détail complet** au
  clic (fini le 403 : profil de l'app appelante, classification +
  alternates + confidences, champs extraits, texte) ; chips de comptes par
  statut (source `/stats`).
- **File de jobs** : états, tentatives (n/3), backoff, comptes —
  rafraîchissement 5 s.
- **Moteur** : modèle actif + changement sans redémarrage, modèles chargés
  Ollama + VRAM (sonde `/api/ps`), pause/reprise du worker, santé socle.
- **Réglages** : 15 clés pilotables à chaud, validation en bloc (une clé
  invalide = tout refusé), badges source (défaut/env/DB) + traçabilité
  (qui/quand), prompt éditable avec remise à défaut.
- **Reprocess honnête** : actif seulement sur une analyse `pending` bloquée
  (confirmation en deux temps), désactivé + expliqué ailleurs.

#### Backend (Rust)
- **Migration 110** : table `app_settings` (overrides JSONB) +
  `analyses.requested_by` (sub du token service-account — traçabilité
  appelant).
- **`settings.rs`** : snapshot `RuntimeSettings` (15 clés, plages
  validées), overrides DB best-effort + réconciliation paresseuse en mode
  dégradé, ajustement du permis de concurrence à chaud (add/forget permits).
- **Hot-reload** : worker (pause runtime, rétention du jour), processeur
  (modèle, température, timeouts, seuils OCR/vision, prompt template),
  POST (limite de taille — plafond dur axum ~500 Mo).
- **Reprocess corrigé** : jobs `pending` REMPLACÉS + **409 `analyse_en_cours`**
  sans écriture (v0.1 empilait les jobs — le second convergeait toujours
  `fichier_source_introuvable`).
- **8 routes console admin** (rôle app admin STRICT, contrat M2M intact) :
  liste enrichie paginée, détail complet, jobs, stats, settings GET/PUT/
  DELETE, engine (tags + sonde `/api/ps` avec VRAM) ; `/api/v1/models` lit
  le snapshot (jamais un modèle mensonger après switch à chaud) ; les
  erreurs console portent aussi `detail` (affichable par le hook socle).
- **Prompt** : template éditable à placeholders `{categories}`/`{fields}`
  (validation stricte) ; la garde anti-hallucination reste INCONTOURNABLE.

#### Notes de migration
- Aucune action requise : la migration 110 s'applique au démarrage ; les
  défauts actuels (température 0.1, OCR `fra`, rétention 90 j…) restent
  actifs tant qu'aucun réglage n'est modifié dans la console.

## [0.4.1] - 1 décembre 2026

### 🩹 Parse LLM tolérant — plus de résultats perdus silencieusement

- **Bug prod (30/11)** : toute classification du modèle SANS la clé
  `alternates` (omission fréquente du LLM) faisait échouer la
  désérialisation EN BLOC → analyse « done » avec 0 catégorie, 0 champ,
  0 warning (reproduit et vérifié sur une vraie facture).
- **Fix** : `#[serde(default)]` sur tous les champs de `Suggestion`,
  `Alternate` et `FieldSuggestion` — une réponse partielle est
  désormais exploitée (les défauts inoffensifs passent la garde
  anti-hallucination normalement). Test de non-régression sur la
  réponse exacte observée en production.
## [0.4.0] - 30 novembre 2026

### 🚀 Vision qwen2.5vl:7b + GPU — analyse texte + layout systématique

- **Modèle vision baked offline** : Qwen2.5-VL-7B-Instruct Q4_K_M
  (Apache 2.0, ≈ 6 Go) + projector mmproj-F16 (≈ 1,35 Go) téléchargés au
  build (`Dockerfile.ollama`, 2 blobs, sha256 vérifiés), importés en
  `docia-llm` — aucun pull au boot, recréation hors ligne depuis
  `/models` (pattern ia-admin étendu au double FROM).
- **Vision systématique** : le processor `text-v1` joint le TEXTE ET
  l'image de la 1ʳᵉ page (`pdftoppm -r 100`) à chaque analyse PDF/image —
  le layout est décisif même sur PDF natifs (parité ged-am v2.1) ; scan
  sans couche texte → analyse par l'image seule.
- **Filet de lisibilité** : propositions vides + warning
  `texte_insuffisant` UNIQUEMENT si ni texte ni image ; whitelist formats
  image décodables par Ollama (png/jpeg/gif/bmp — tiff/webp retombent sur
  le texte seul, review I-1).
- **Chat multimodal** : `chat_json_v(system, user, images)` — champ
  `images` base64 sur le message user, absent si vide (zéro breakage) ;
  rejet 4xx de l'image → retry texte seul, 5xx/timeout → erreur sans
  retry.
- **GPU mode cible** : overlay `docker-compose.gpu.yml` (nvidia),
  mémoire ollama 12g, `OLLAMA_KEEP_ALIVE=30m` ; CPU possible (lent).
- **Contrat API inchangé** (`m2m_share.yaml` : 4 routes M2M — seule la
  description du modèle est mise à jour) ; tests du payload multimodal
  (`messages[1].images`) et du filet (fn pure `doit_appeler_llm`).
- Vérification modèle réel : `ollama show docia-llm` → architecture
  qwen2vl, Capabilities completion+vision ; classification « contrat » à
  confidence 0.95 sur l'image seule d'un PDF natif.

## [0.3.3] - 29 novembre 2026

### 🩹 Retrait du header de page dupliqué (titre + identité user)

- Depuis l'arrivée du Header global socle (0.3.0), le titre « Doc IA »
  s'affichait en double et l'identité user (sub + rôle) n'apportait
  rien — les deux sont retirés ; le Header global fait foi.
- Contenu console inchangé (gating admin conservé) ; `user` retiré du
  destructuring useAuth (devenu inutilisé). Vérifié : vite build OK,
  chaînes « non connecté » / « · admin » absentes du bundle.
## [0.3.2] - 29 novembre 2026

### 🩹 Credentials M2M persistantes — volume storage_data:/app/storage

- **Cause** : `/app/storage` vivait dans la couche container (aucun
  volume) — les credentials M2M obtenues par self-healing T1 étaient
  effacées à chaque recréation du conteneur api, et la réinscription
  anonyme était refusée 401 « Token M2M requis » (règle Hub 25/11/2026).
- **Fix** : volume nommé `storage_data` monté sur `/app/storage`
  (miroir canary-socle / ged-am), credentials et cache JWKS désormais
  persistants d'un boot à l'autre.
## [0.3.1] - 29 novembre 2026

### 🩹 Migration métier jamais appliquée — collision de version 001 avec le socle

- **Cause** : le runner socle (hub-client `database.rs`) marque les
  migrations par numéro de version seul dans `schema_migrations` — la
  `001_create_items.sql` du crate, appliquée à l'init de la base,
  faisait silencieusement sauter `001_docia_analyses.sql` (« 0
  migration(s) appliquée(s) » au boot).
- **Effet** : tables `analyses`/`jobs` jamais créées, worker en boucle
  « relation "jobs" does not exist » (toutes les 2 s en prod).
- **Fix** : migration renumérotée `100_docia_analyses.sql` (contenu SQL
  inchangé) ; contrat posé — toute migration métier doc-ia porte un
  numéro > 09x socle. Commentaire worker.rs aligné.
- **Tests** : nouveau test de non-régression
  `migration_100_applies_despite_recorded_lower_version` (tracker
  pré-ensemencé 001 → la 100 doit s'appliquer) — 2 passed sur
  PostgreSQL jetable.
## [0.3.0] - 29 novembre 2026

### ✨ Shell socle complet — Header version/dark mode/déconnexion

- `App.jsx` : Header socle (`components/Header.jsx`) en premier enfant de
  `.hub-shell` — badge version, statut Hub, dark mode persisté
  (`data-theme` + localStorage), Connexion/Déconnexion ; MessageArchive
  en flottant. Console AnalysesAdmin, gating rôle admin et header de page
  inline inchangés (une seule instance de MessageBanner).
- `main.jsx` : import du contrat CSS des composants socle
  (`@poulidor/hub-socle/styles.css`, §5.7) — corrige le rendu nu de
  MessageBanner (contrat absent de ce fork).
- `styles/index.css` : barre du header global ciblée `.hub-shell > header`
  (le header de page inline ne porte que le padding en style inline) +
  `.loading` — tokens `--hub-*` uniquement.
- Parité HUBapp_TEMPLATE_base (routes/root.jsx). Vérifié : vite build OK,
  lint-classes 0 classe fantôme.
## [0.2.0] - 29 novembre 2026

### 🧱 Socle 2.41.0 (fork template Rust)

- **Pin socle** : `APP_SOCLE_TARGET` 2.39.0 → 2.41.0 (`.env.example` + `.env`,
  clé socle uniquement) — exposé au runtime (`/api/health` → `socle_version`).
- **Re-vendor hub-client** depuis HUBsocle/rust head : écritures atomiques
  credentials + cache JWKS (tmp+rename, purge résidu), register idempotent
  (X-Hub-Register-Idempotent), surcharge HUB_CLIENT_STORAGE_DIR. Le flock
  resync (77047ad) était déjà vendored. Adaptations locales préservées :
  défaut `HUB_TRANSFERT_SLUG` (file-transfert), commentaires app ; diff
  résiduel vs HUBsocle = ces adaptations seulement.
- cargo test : 13 suites OK, 0 échec.

Historique des modifications de l'application.

Format basé sur [Keep a Changelog](https://keepachangelog.com/fr/1.0.0/),
et ce projet adhère au [Semantic Versioning](https://semver.org/lang/fr/).

---

## [0.1.0] - 23 novembre 2026

### 📣 Pour les utilisateurs
- **Ajouté** : service d'analyse documentaire **100 % local** — un PDF ou une image entre, le contenu est reconnu et l'app propose le type du document et son rangement (titre, dates) ; rien ne quitte votre infrastructure.
- **Ajouté** : console d'administration — liste des analyses, santé du modèle, ré-analyse à la demande.
- **Sécurisé** : aucune proposition n'est appliquée automatiquement (validation humaine requise côté app consommatrice) ; les catégories inventées par le modèle sont rejetées par une garde dédiée.

### ⚡ Service d'intelligence documentaire v0.1
- App fine Rust générée par INITIALISE v2 (socle 2.39.0) ; CRUD démo items retiré (remplacé par le service).
- **API M2M partagée** (`IS_SHARED`, m2m_share.yaml) : `POST /api/v1/analyses` (multipart `file` + profil piloté par l'app appelante : catégories + champs) → 202 async ; `GET /api/v1/analyses/{id}` (classification avec confiance + alternates, champs suggérés, warnings) ; `GET /api/v1/models`, `POST /api/v1/analyses/{id}/reprocess`, `GET /api/v1/admin/analyses` (console, gate composite SA ou rôle admin).
- **Pipeline `text-v1` pluggable** : PDF natif (`pdftotext`) / PDF scanné (`pdftoppm` + tesseract `fra`) / images → structuration LLM local en JSON forcé ; garde anti-hallucination (codes hors liste rejetés, classification **et** alternates ; dates ISO validées au calendrier) ; garde de lisibilité (texte insuffisant → propositions vides, jamais d'invention) ; formats non supportés → `skipped`.
- **Worker interne** (PostgreSQL, `SKIP LOCKED`) : retries 3× backoff convergents (le fichier source survit aux attempts), reset des orphelins au boot, purge rétention 90 j, concurrence bornée (semaphore, défaut 1) ; fichier source streamé par chunks (jamais complet en RAM), supprimé à l'état terminal.
- **Inférence 100 % locale** : Ollama 0.40.17 épinglé, GGUF **Qwen3-1.7B Q4_K_M** (unsloth, Apache-2.0, licence vérifiée) baked au build avec sha256 vérifié — zéro pull au boot ; aucun port publié, `cap_drop: ALL`, `no-new-privileges`, mem 6g ; overlay GPU prêt pour v1.1.
- **Sécurité** : auth socle sur toutes les routes (401/403 contract-testés byte-exact), compose durci (pass-through `DOCIA_*` complet), aucun secret ni URL externe au runtime.
- **Docs** : `docs/API.md` (contrat complet, deux familles d'erreurs, limitations v0.1 assumées : reprocess après purge → re-POST, volatilité `temp_paths` au restart) ; spec design embarquée (`docs/superpowers/specs/`).
- **Qualité** : 60 tests cargo (PostgreSQL jetable réel + wiremock JWKS, TDD RED→GREEN traçé par lot), `lint-classes` front intégré.
