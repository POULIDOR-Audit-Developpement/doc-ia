# Conception — Portage de doc-ia vers FastAPI (reconstruction sur template à jour)

- **Date** : 2026-12-15
- **Statut** : soumis à validation (process brainstorming — non approuvé tant que le partenaire n'a pas validé)
- **Remplace** : implémentation Rust 0.8.1 (spec fondatrice conservée : `2026-11-23-doc-ia-design.md`)
- **Décision partenaire** : reconstruire à partir du template FastAPI à jour plutôt que convertir l'existant en place ; base vide ; interruption de service acceptée pendant le portage.

---

## 1. Intention et pourquoi

`doc-ia` est le service d'intelligence documentaire **partagé** du parc POULIDOR
(`IS_SHARED=true`) : il reçoit un PDF/image en M2M, en extrait le texte
(poppler + OCR tesseract), interroge un LLM vision **local** (conteneur Ollama
GPU, Qwen2.5-VL) et renvoie une classification avec confidences, champs
extraits et warnings — le consommateur (`ged-am`) restant dans la boucle de
validation.

**Pourquoi reconstruire en Python** : la charge est **IO-bound** — le process
backend ne fait aucun calcul lourd (extraction PDF/OCR en sous-processus,
inférence déléguée en HTTP au conteneur Ollama). Le Rust n'apporte donc aucun
gain mesurable, tandis que son coût est réel : maintenance du vendor
`hub-client` (10 073 lignes embarquées, re-sync à chaque release socle),
absence de pytest/coverage Docker, pas de `make dev`, builds multi-stage
lents. Le portage aligne l'app sur le socle canonique Python et sur les
critères officiels du parc (« en cas de doute : Python »). Aucune motivation
de performance n'a jamais justifié le choix Rust initial (spec §2.2 : seule
la cohérence de stack avec ged-am).

## 2. Objectifs / non-objectifs / anti-objectifs

### Objectifs

- **Parité fonctionnelle exacte** : les 5 endpoints M2M partagés
  (`backend/m2m_share.yaml`), les routes console admin, le pipeline worker —
  comportement identique, contrat byte-exact (messages 401/403 inclus).
- **Porter le cahier de recette** : les ~120 tests doc-ia Rust deviennent des
  tests pytest décrivant le même comportement.
- **Frontend recopié quasi tel quel** (mêmes routes API, mêmes conventions
  `@poulidor/hub-socle` + HUBCSS).
- **Suite de contrat verte** : `HUBsocle/tests/contract/` doit passer contre
  le nouveau backend comme contre l'ancien.
- **ged-am fonctionne sans modification** après bascule (même slug, même
  discovery, même contrat).

### Non-objectifs

- Aucune nouvelle fonctionnalité, aucun changement d'API, aucun travail perf.
- Pas de migration de données : **base vide** au démarrage (l'app est un
  service de traitement, l'historique des analyses n'a pas vocation à être
  conservé — décision partenaire 15/12/2026).
- Pas de modification de ged-am ni d'aucune autre app.

### Anti-objectifs (échecs même si « ça marche »)

- Toute divergence du contrat M2M (formats, statuts, messages d'erreur).
- Perte d'une sémantique fine du worker/pipeline : annulation en vol d'un
  appel LLM, circuit breaker Ollama, 413 early-abort, budget wall-clock,
  réglages à chaud, permis de concurrence ajustables sans redémarrage.
- Livrer une app « template démo » non nettoyée (le CRUD démo `items` ne doit
  pas exister dans la nouvelle app).

## 3. Contraintes

- **Slug inchangé** : `doc-ia` (identité Hub, audience JWT, discovery par
  ged-am). `IS_SHARED=true`. `depends.yaml` : doc-ia EXPOSE, n'appelle
  personne (état actuel).
- **`create_app.sh` refuse un slug existant** → l'app Rust est **archivée
  avant** le scaffold (repo git conservé intact, conteneurs stoppés) ; elle
  reste la source de vérité comportementale lisible pendant tout le portage.
- **Template courant** : `HUBapp_TEMPLATE_base` à jour, scaffold via
  `bash scripts/create_app.sh doc-ia` (chemin Python, mode `--clean` :
  INITIALISE retire le contenu de démo).
- **Version** : série neuve, premier release **1.0.0** ; le CHANGELOG de la
  nouvelle app note le portage depuis Rust 0.8.1.
- **Infra conservée** : compose avec postgres, conteneur **ollama GPU**
  (Qwen2.5-VL-7B-Instruct), nginx ; image backend avec `poppler-utils`,
  `tesseract-ocr`, `tesseract-ocr-fra`.
- **Règles parc** : `agent-isolation-git` (worktree) pour l'implémentation,
  `release-on-main` au premier push, `verify-feature` après chaque brique.
- Interruption de service acceptable pendant le portage (usage backend-only,
  décidé par le partenaire).

## 4. Approches envisagées

1. **Archive + recréation directe sous `doc-ia`** — ✅ **CHOISI**. Export
   coffre par précaution (non restauré), archivage du repo Rust, scaffold
   neuf sous le même slug, portage, recette, redémarrage. Un seul slug, pas
   de manipulation fragile, ged-am retrouve le même service. Trade-off :
   doc-ia indisponible pendant le portage — acceptable (backend-only, rien
   stocké de spécial).
2. **Développement côte à côte (`doc-ia-py`) puis bascule** — écarté : le
   renommage de slug en fin de course est fragile (audience JWT, hub-app.yaml,
   re-register, discovery ged-am), deux apps vivantes en parallèle pendant
   tout le portage, aucun besoin de continuité qui le justifierait.
3. **Conversion en place du repo Rust** — écarté par décision explicite du
   partenaire : repartir du template à jour plutôt que modifier l'existant.

## 5. Décisions prises avec le partenaire

| Décision | Valeur |
|---|---|
| Stratégie | Option 1 : archive du repo Rust + recréation directe sous `doc-ia` |
| Données | Base vide, aucun restore (backup coffre fait par précaution uniquement) |
| Disponibilité | Interruption acceptée pendant le portage |
| Version | Série neuve, premier release 1.0.0 |
| Périmètre | Parité stricte : endpoints, worker, console admin, frontend |
| CRUD démo `items` | **Non monté** dans la nouvelle app (parité app Rust) ; suite de contrat jouée **hors `test_contract_items.py`** (skip attendu, posture apps Rust documentée dans `HUBsocle/docs/REFERENCE-APP-FINE.md` §9) — *arbitrage builder, issue du builder check* |
| 413 early-abort | Parité **handler-level** requise (202 `{"id":…}` sur acceptation ; rejet sans lire la suite du flux) — la parité « filaire » n'est PAS un critère : vérifié dans `APPS/ged-am/backend/src/docia.rs` l.125-129, ged-am traite tout non-202 (413 JSON, reset connexion, timeout) identiquement → `None` → job sauté, corps jamais lu — *arbitrage builder, issue du builder check* |

## 6. Comportement à préserver (annexe de recette)

Le repo Rust archivé reste lisible pendant tout le portage. Sources de
vérité, dans l'ordre :

1. **Contrat API** : `docs/API.md` + `backend/m2m_share.yaml` (liste et
   formes exactes des endpoints partagés).
2. **Spec fondatrice** : `docs/superpowers/specs/2026-11-23-doc-ia-design.md`.
3. **CHANGELOG.md** : mesures prod à ne pas perdre — 0.6.0 (mesures GPU),
   0.8.0 (worker), **0.8.1 (cap prompt + `num_ctx` : JSON tronqué sur un doc
   de 43 354 caractères)**.
4. **Code** : `backend/src/{analyses,admin,worker,processor,ollama,extraction,validation,settings}.rs`.
5. **Tests Rust** `backend/tests/` (à porter) : ~120 tests doc-ia ; les ~147
   tests `hub-client` ne se portent PAS (le socle Python les remplace).

### Endpoints métier (contrat fixe — re-vérifier dans `m2m_share.yaml`/`docs/API.md`)

- `POST /api/v1/analyses` — upload multipart **streamé chunk par chunk vers
  le disque**, rejet 413 avec early-abort **sans lire la suite** du corps ;
  limites applicables à chaud (snapshot des settings au démarrage du
  traitement). Parité attendue au niveau handler (ged-am, seul consommateur,
  ne lit jamais le corps d'un non-202 — cf. §5).
- `GET /api/v1/analyses` (liste) et `GET /api/v1/analyses/{id}` — statuts,
  confidences, champs extraits, warnings.
- `GET /api/v1/models` — modèles disponibles côté Ollama.
- `POST /api/v1/analyses/{id}/reprocess` et `POST /api/v1/analyses/{id}/cancel`.
- Console admin : `GET/PUT/DELETE /api/v1/admin/{analyses,jobs,stats,settings,engine}`
  (gating rôle admin).
- Socle (santé, JWKS, M2M discovery, outbox, backup) : fourni par le socle
  Python, rien à réécrire.

### Pipeline (`processor.rs`, `TextV1::process`)

1. Upload → sniff magic bytes → stockage disque.
2. Extraction texte : `pdftotext` ; OCR `tesseract` page par page (timeout
   30 s/page) si nécessaire.
3. Vision : rasterisation de la 1ʳᵉ page (`pdftoppm`) → Ollama `POST
   /api/chat` (`format:"json"`, `stream:false`).
4. Fusion texte + vision → prompt LLM **avec cap de longueur + `num_ctx`**
   (correctif 0.8.1, à préserver tel quel).
5. Validation anti-hallucination (`validation.rs`) : confidences, champs
   extraits (titre, dates), warnings.
6. Réponse structurée ; la validation finale reste côté ged-am
   (human-in-the-loop).

### Worker (`worker.rs`)

- File PostgreSQL : `SELECT … FOR UPDATE SKIP LOCKED`, retries bornés,
  **budget wall-clock** par analyse.
- Concurrence : **permis ajustables à chaud** (semaphore piloté par les
  settings) ; **annulation en vol de l'appel LLM en cours** — en Python,
  l'équivalent doit réellement couper la requête httpx en vol (annulation de
  la tâche, pas seulement abandon du résultat).
- **Circuit breaker Ollama** (cold-start) avec retries conditionnels.
- Isolation de panic par tick → en Python : isolation d'exception par tâche
  (un crash d'une analyse n'abat pas le worker).

### Settings à chaud

- Réglages rechargés **sans redémarrage** : permis de concurrence, timeouts,
  limites d'upload (cf. `settings.rs` — comportement exact à lire).

### Hors périmètre (à ne PAS porter)

- `items.rs` (CRUD démo du template, non monté) — absent via `--clean`.
- La crate `hub-client` — remplacée intégralement par le socle Python.

## 7. Frontend

- Recopier `frontend/src` (shell `App.jsx` à onglets, `AnalysesTab`,
  `JobsTab`, `EngineTab`, `SettingsTab`, `AnalyseDrawer`) dans la nouvelle
  app ; les routes appelées sont identiques.
- `MessageBanner`/`MessageArchive`, `AuthContext`, gating
  `hasMinRole('admin')`, tokens HUBCSS : déjà fournis par
  `@poulidor/hub-socle` — attendus identiques dans le template Python.
- Conventions : `useApiQuery`/`useApiMutation`, queryKeys incluant les
  filtres, réglages du template (skill `frontend-crud-page`).

## 8. Vérification / recette

1. **Portage pytest** des ~120 tests doc-ia (harness à imaginer en Python :
   Postgres réel jetable comme `backend/tests/common/`, mock HTTP d'Ollama à
   la place de wiremock).
2. **Suite de contrat** `HUBsocle/tests/contract/` (`make test-contract`,
   `CONTRACT_BASE_URL`) — doit passer **hors `test_contract_items.py`**
   (skip attendu : l'app ne monte pas le CRUD démo, cf. §5), comme pour
   l'app Rust.
3. **Cycle `verify-feature`** après chaque brique (boot, tests, API, logs).
4. **E2E manuel** : POST d'un PDF réel avec un token M2M → résultat conforme
   (classification + champs + warnings), reprocess et cancel opérationnels.
5. **Test d'intégration ged-am** après bascule : discovery par slug, appel
   M2M, polling des résultats. En cas de souci d'enregistrement (bootstrap
   token, pending), skill `strict-app-diagnostics`.

## 9. Laissé au builder

- Layout des modules Python (routers/services/schemas/models), orchestration
  asyncio (annulation réelle des requêtes en vol, isolation par tâche),
  choix de libs (httpx, SQLAlchemy async ou psycopg, pydantic-settings),
  harness pytest.
- Dockerfile backend Python et compose (hérités du template ; ajouter
  poppler/tesseract et le service ollama GPU identiques à l'existant).
- Mécanique exacte d'archivage (emplacement de l'archive hors `APPS/doc-ia`,
  commit final du repo Rust, sauvegarde coffre préalable par précaution).
- Ordre des briques et découpage du plan d'implémentation.

## 10. Séquence de bascule (checklist)

1. Backup coffre de l'app existante (précaution, non destiné à être restauré).
2. Archivage du repo Rust (hors `APPS/doc-ia`, repo et historique conservés)
   + stop des conteneurs ; l'entrée Hub du slug `doc-ia` reste déclarée.
3. `bash scripts/create_app.sh doc-ia` (Python, `--clean`) depuis la racine
   méta-repo → `make sync-env && make up` → `make health` (scaffold propre
   AVANT tout code métier).
4. Copier le présent spec dans `docs/superpowers/specs/` de la nouvelle app.
5. Portage métier + tests + frontend (plan d'implémentation séparé, écrit
   après approbation de ce document).
6. Recette : suite de contrat + E2E + ged-am.
7. Premier release **1.0.0** via le gate `release-on-main` (bump + CHANGELOG).
