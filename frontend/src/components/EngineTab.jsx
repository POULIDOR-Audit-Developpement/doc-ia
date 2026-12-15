import { useEffect, useState } from 'react'
import { Cpu, Pause, Play } from 'lucide-react'
import { useApiMutation, useApiQuery } from '@poulidor/hub-socle'

// Onglet « Moteur » (Task 10, plan 2026-12-01-console-admin, spec §6.1) :
// CarteModele v0.1 absorbée et élargie — modèle actif + installés + CHARGÉS
// (sonde /api/ps, VRAM), joignabilité Ollama, état du worker (pause/reprise
// à chaud via PUT settings) et résumé santé socle (/api/health/detailed,
// best-effort silencieux : pas d'alerte si la route ne répond pas).
//
// Tout changement passe par PUT /api/v1/admin/settings (une clé à la fois)
// → snapshot swappé à chaud côté backend ; invalidations Task 9-10 :
// settings + engine + stats.

const OCTETS_PAR_GO = 1073741824

// Uptime socle → « 2 j 3 h » / « 5 h 12 min » / « 48 min » (pas de
// formatDuration : un uptime de « 192 min 0 s » serait illisible).
function formatUptime(secondes) {
  if (secondes === null || secondes === undefined) return '—'
  const jours = Math.floor(secondes / 86400)
  const heures = Math.floor((secondes % 86400) / 3600)
  const minutes = Math.floor((secondes % 3600) / 60)
  if (jours > 0) return `${jours} j ${heures} h`
  if (heures > 0) return `${heures} h ${minutes} min`
  return `${minutes} min`
}

export default function EngineTab() {
  const engineQuery = useApiQuery({
    queryKey: ['admin', 'engine'],
    endpoint: '/api/v1/admin/engine',
    auth: true,
  })
  // Santé socle : route publique du hub-client — best-effort, jamais un
  // blocage de l'onglet (échec → la carte ne s'affiche pas, silencieux).
  const healthQuery = useApiQuery({
    queryKey: ['admin', 'health'],
    endpoint: '/api/health/detailed',
    auth: true,
  })

  const engine = engineQuery.data
  const [modeleChoisi, setModeleChoisi] = useState('')
  const [noticeModele, setNoticeModele] = useState(null)

  // Le sélecteur suit le modèle actif tant qu'aucun choix local n'est fait.
  useEffect(() => {
    if (engine?.active) setModeleChoisi(engine.active)
  }, [engine?.active])

  // Mutations settings SÉPARÉES (même contrat PUT, mêmes invalidations) :
  // les erreurs de changement de modèle ne s'affichent que sur la carte
  // Modèle, celles de pause/reprise que sur la carte Worker.
  const majModele = useApiMutation({
    endpoint: '/api/v1/admin/settings',
    method: 'PUT',
    invalidateKeys: [['admin', 'settings'], ['admin', 'engine'], ['admin', 'stats']],
    mutationOptions: {
      onSuccess: () => setNoticeModele(null),
      onError: (err) => setNoticeModele({ erreur: err }),
    },
  })
  const majWorker = useApiMutation({
    endpoint: '/api/v1/admin/settings',
    method: 'PUT',
    invalidateKeys: [['admin', 'settings'], ['admin', 'engine'], ['admin', 'stats']],
  })

  const ollamaOk = Boolean(engine?.ollama_ok)
  const installés = Array.isArray(engine?.installed) ? engine.installed : []
  const chargés = Array.isArray(engine?.loaded) ? engine.loaded : []
  const workerActif = Boolean(engine?.worker_enabled)

  const appliquerModele = () => {
    if (!modeleChoisi || modeleChoisi === engine?.active) return
    majModele.mutate({ docia_model: modeleChoisi })
  }

  return (
    <>
      {/* -------- Carte Modèle : actif, installés, chargés + VRAM -------- */}
      <section className="card">
        <h2>
          <Cpu className="hub-icon" size={18} /> Modèle d&apos;analyse
        </h2>
        {engineQuery.error && (
          <div className="hub-alert hub-alert-danger" role="alert">
            Impossible de lire l&apos;état du moteur : {engineQuery.error.message}
          </div>
        )}
        {engineQuery.isLoading && <p className="data-loading">Chargement du moteur…</p>}
        {engine && (
          <>
            {/* Circuit breaker Ollama (Task 8, plan 2026-12-14) : ouvert =
                analyses en attente SANS brûler de tentatives — l'admin voit
                POURQUOI la file attend (panne ou modèle absent) et quand
                la reprise est automatique. */}
            {engine.ollama_breaker_open && (
              <div className="hub-alert hub-alert-warning" role="status">
                {engine.ollama_breaker_reason === 'modele_absent'
                  ? `Modèle « ${engine.active} » absent d'Ollama — les analyses en attente sont mises de côté (aucune tentative brûlée). Reprise automatique dès l'installation du modèle (Réglages ou docker).`
                  : 'Ollama injoignable — les analyses en attente sont mises de côté (aucune tentative brûlée). Reprise automatique dès le retour du service.'}
              </div>
            )}
            <p style={{ display: 'flex', gap: 'var(--hub-space-2)', alignItems: 'center', flexWrap: 'wrap' }}>
              <span style={{ color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
                Actif :
              </span>
              <span className="category-badge docia-badge-running">{engine.active}</span>
              {ollamaOk ? (
                <span className="hub-badge hub-badge-success">Ollama opérationnel</span>
              ) : (
                <span className="hub-badge hub-badge-danger">Ollama injoignable</span>
              )}
            </p>

            {/* Changement de modèle — sélecteur parmi les installés (sonde
                /api/tags) ; Ollama injoignable → saisie libre AVEC
                avertissement (spec §6.2). Prise d'effet à chaud : prochaine
                analyse. */}
            <div style={{ display: 'flex', gap: 'var(--hub-space-2)', alignItems: 'flex-end', flexWrap: 'wrap', margin: 'var(--hub-space-3) 0' }}>
              <label className="hub-field" style={{ marginBottom: 0, flex: 1, minWidth: 220 }}>
                <span className="hub-label">Modèle actif (appliqué à la prochaine analyse)</span>
                {ollamaOk ? (
                  <select
                    className="hub-select"
                    value={modeleChoisi}
                    onChange={(event) => setModeleChoisi(event.target.value)}
                  >
                    {installés.length === 0 && <option value="">aucun modèle installé</option>}
                    {installés.map((nom) => (
                      <option key={nom} value={nom}>
                        {nom}
                      </option>
                    ))}
                  </select>
                ) : (
                  <input
                    className="hub-input"
                    type="text"
                    value={modeleChoisi}
                    onChange={(event) => setModeleChoisi(event.target.value)}
                    placeholder="nom du modèle (vérifiez le déploiement)"
                  />
                )}
              </label>
              <button
                type="button"
                className="hub-button hub-button--sm"
                disabled={
                  majModele.isPending ||
                  !modeleChoisi ||
                  modeleChoisi === engine.active
                }
                onClick={appliquerModele}
              >
                {majModele.isPending ? 'Application…' : 'Appliquer'}
              </button>
            </div>

            {!ollamaOk && (
              <div className="hub-alert hub-alert-warning" role="status" style={{ marginBottom: 'var(--hub-space-3)' }}>
                Ollama est injoignable : la liste des modèles installés est
                indisponible, la saisie est libre. Le service refusera les
                analyses si le nom saisi n&apos;existe pas côté Ollama.
              </div>
            )}
            {noticeModele?.erreur && (
              <div className="hub-alert hub-alert-danger" role="alert" style={{ marginBottom: 'var(--hub-space-3)' }}>
                Changement impossible : {noticeModele.erreur.message}
              </div>
            )}

            <p style={{ color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)', margin: '0 0 var(--hub-space-1)' }}>
              {installés.length} modèle{installés.length > 1 ? 's' : ''} installé{installés.length > 1 ? 's' : ''}
              {installés.length > 0 && ` : ${installés.join(', ')}`}
            </p>
            <div style={{ display: 'flex', gap: 'var(--hub-space-2)', flexWrap: 'wrap', alignItems: 'center' }}>
              <span style={{ color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
                Chargés :
              </span>
              {chargés.length === 0 ? (
                <span style={{ color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
                  aucun (chargement au premier appel LLM)
                </span>
              ) : (
                chargés.map((modele) => (
                  <span key={modele.name} className="category-badge">
                    {modele.name} · {(modele.size_vram / OCTETS_PAR_GO).toFixed(1)} Go VRAM
                  </span>
                ))
              )}
            </div>
          </>
        )}
      </section>

      {/* -------- Carte Worker : pause/reprise à chaud -------- */}
      <section className="card">
        <h2>Worker</h2>
        {engineQuery.isLoading && <p className="data-loading">Chargement de l&apos;état…</p>}
        {engine && (
          <>
            <p style={{ display: 'flex', gap: 'var(--hub-space-2)', alignItems: 'center', flexWrap: 'wrap' }}>
              {workerActif ? (
                <span className="hub-badge hub-badge-success">Worker actif</span>
              ) : (
                <span className="hub-badge hub-badge-warning">Worker en pause</span>
              )}
              <span style={{ color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
                En pause, les jobs restent « En attente » (aucun claim par tick) ;
                les analyses en vol ne sont pas interrompues et les POST M2M
                restent acceptés.
              </span>
            </p>
            {majWorker.isPending && (
              <p className="data-loading" style={{ padding: 'var(--hub-space-2)' }}>
                Modification en cours…
              </p>
            )}
            <button
              type="button"
              className="hub-button hub-button-secondary hub-button--sm"
              disabled={majWorker.isPending}
              onClick={() => majWorker.mutate({ docia_worker_enabled: !workerActif })}
              title={
                workerActif
                  ? 'Met le worker en pause (docia_worker_enabled=false, appliqué au prochain tick)'
                  : 'Reprend le traitement de la file (docia_worker_enabled=true)'
              }
            >
              {workerActif ? (
                <>
                  <Pause className="hub-icon" size={14} /> Mettre en pause
                </>
              ) : (
                <>
                  <Play className="hub-icon" size={14} /> Reprendre
                </>
              )}
            </button>
            {majWorker.error && (
              <div className="hub-alert hub-alert-danger" role="alert" style={{ marginTop: 'var(--hub-space-3)' }}>
                Modification impossible : {majWorker.error.message}
              </div>
            )}
          </>
        )}
      </section>

      {/* -------- Carte Santé socle (best-effort silencieux) -------- */}
      {healthQuery.data && (
        <section className="card">
          <h2>Santé du socle</h2>
          <p style={{ display: 'flex', gap: 'var(--hub-space-2)', alignItems: 'center', flexWrap: 'wrap' }}>
            {healthQuery.data.status === 'healthy' ? (
              <span className="hub-badge hub-badge-success">Opérationnel</span>
            ) : (
              <span className="hub-badge hub-badge-warning">Dégradé</span>
            )}
            <span className="hub-version-pill">
              v{healthQuery.data.app?.version ?? '?'}
            </span>
            <span style={{ color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
              Démarré depuis {formatUptime(healthQuery.data.uptime_seconds)}
            </span>
          </p>
        </section>
      )}
    </>
  )
}
