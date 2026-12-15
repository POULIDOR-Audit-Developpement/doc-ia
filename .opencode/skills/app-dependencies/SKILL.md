---
name: app-dependencies
description: Use when an app calls another app via M2M and you need to declare the dependency (depends.yaml at app root) or instrument report_sync so the Hub dashboard reflects inter-app activity. Triggers on: "déclarer une dépendance inter-apps", "depends.yaml", "report_sync", "mon app appelle une autre app", "instrumenter une synchro".
argument-hint: 'What dependency operation is needed (write depends.yaml, instrument report_sync after M2M)'
---

# Déclarer et instrumenter les dépendances inter-apps

## When to Use

- "Mon app appelle une autre app en M2M"
- "Je veux déclarer mes dépendances"
- "Où appeler `report_sync` ?"
- "Je veux ajouter une synchro vers une nouvelle app"

## Le fichier `depends.yaml`

À la racine de l'app : `APPS/X/depends.yaml` (voyage avec git).

### Syntaxe minimale

```yaml
depends_on:
  - slug: APP_EXEMPLE
    note: "Catalogue articles"
  - slug: APP_EXEMPLE_E
```

### Règles

- `slug` obligatoire, pattern `^[a-z0-9-]+$`, slug **prod** (sans `-ws`)
- `note` optionnel (libre)
- Fichier optionnel : une app sans `depends.yaml` = autonome
- Pas d'auto-dépendance (slug != moi-même)

### Tolérance

- YAML cassé → warning, app traitée comme autonome
- Slug cible inconnu dans le parc → warning, dep ignorée

## Instrumenter `report_sync`

`hub_client.report_sync(target_slug)` signale au hub qu'une synchro vient de se faire.
Met à jour `last_sync_at` dans la table hub `app_dependencies`.

### Où l'appeler

**Après** un M2M réussi, jamais avant. Pattern recommandé :

```python
result = await hub_client.call_discovered_service("APP_EXEMPLE", "/api/articles")
if result.get("status_code") == 200:
    await hub_client.report_sync("APP_EXEMPLE")
```

### Règles

- **Best-effort** : `report_sync` ne lève jamais. Ne pas wrapper dans un try/except
  qui masquerait une erreur métier — l'appel est déjà sécurisé en interne.
- **Pas automatique** : le `hub_client` ne sait pas si l'appel métier a réussi. C'est
  au dev de décider quand reporter.
- Si tu n'appelles jamais `report_sync`, `last_sync_at` reste NULL. Ce n'est pas une
  erreur — le dashboard affichera "jamais synchro (non instrumenté)".

## Dépendances et atelier

Depuis l'isolation M2M **AN-2** (10/09/2026), le Hub ne montre à un appelant que
les apps de **son propre contexte** : un atelier ne voit **que les ateliers** —
un appel M2M d'une app atelier vers une prod est refusé (403 « Cross-workshop »).
Conséquence : une app mise en atelier **seule** ne peut plus joindre ses
dépendances — ses appels M2M échouent.

D'où le **montage groupé automatique** : `./hubctl atelier X` monte désormais la
**bulle** de X — ses dépendances **ET** ses consommateurs **directs** (contacts
à 1 saut, sans expansion transitive : sur ce parc, la bulle transitive de l'app
centrale de l'inventaire monterait la quasi-totalité du parc), lus sur disque
(`depends.yaml`, racine ou variante `backend/`). Le cycle complet
(récap et confirmation, garde de capacité, manifeste des groupes
`APPS/.workshop-groups.json`, fermeture groupée, `--solo` pour l'ancien montage
mono-app) est documenté dans le skill parc `app-workshop-mover` (§ « Atelier
groupé »).

Une dépendance **appelée mais non déclarée** dans `depends.yaml` n'est pas dans
la bulle : son appel échoue en atelier. C'est le **signal voulu** pour compléter
le YAML — pas pour chercher un contournement réseau. La vue ateliers du Hub
liste ces deps non montées (`missing_deps`) pour chaque atelier actif.

## Anti-patterns

| Erreur | Conséquence |
|---|---|
| Déclarer une dep sans l'appeler en code | `last_sync_at` reste NULL ; la déclaration ne reflète rien de réel |
| Oublier `report_sync` après un M2M | Pas de visibilité dashboard sur l'activité |
| Cycle A→B→A dans les YAML | Aucune résolution automatique côté hubctl — le graphe du dashboard devient incohérent |
| Référencer un slug `-ws` dans `depends.yaml` | Toujours référencer le slug **prod**. Le hub résout les deux. |
| Wrapper `report_sync` dans un try/except métier | Masque les vraies erreurs. Laisse-le best-effort. |

## Quick Reference

| Ressource | Emplacement |
|---|---|
| Fichier deps | `APPS/X/depends.yaml` |
| Endpoint hub push | `POST /api/apps/dependencies` (service account) |
| Endpoint hub sync | `POST /api/apps/sync-report` (service account) |
| Endpoint hub graphe | `GET /api/apps/dependencies` (admin) |
| Table hub | `app_dependencies` |
| Méthode template | `hub_client.report_sync(target_slug)` |
