import { useState } from 'react'
import { RefreshCw, Cpu } from 'lucide-react'
import { useApiMutation, useApiQuery } from '@poulidor/hub-socle'
import { formatDateTime } from '../lib/format.js'

// Console admin doc-ia (Task 11, plan 2026-11-23-doc-ia-v0.1) — page UNIQUE
// de l'app v0.1 : liste des analyses (GET /api/v1/admin/analyses?status=,
// rôle app admin côté backend) + carte « Modèle » (GET /api/v1/models) et
// bouton Reprocess (POST /api/v1/analyses/{id}/reprocess → 202 : le
// résultat courant est ÉCRASÉ, spec §10). Pattern ged-am : useApiQuery /
// useApiMutation socle, queryKeys incluant le filtre statut.
//
// Limitation v0.1 (ruling E-②) : le fichier source est purgé à l'état
// terminal — un reprocess d'une analyse done/skipped/error converge
// `fichier_source_introuvable` (erreur explicite visible dans le badge).

const STATUTS = [
  { value: '', label: 'Tous les statuts' },
  { value: 'pending', label: 'En attente' },
  { value: 'running', label: 'En cours' },
  { value: 'done', label: 'Terminées' },
  { value: 'skipped', label: 'Ignorées' },
  { value: 'error', label: 'Erreurs' },
]

const STATUT_LABELS = Object.fromEntries(
  STATUTS.filter((s) => s.value).map((s) => [s.value, s.label]),
)

// Carte « Modèle » — santé du moteur : modèle actif (DOCIA_MODEL), modèles
// installés Ollama, joignabilité du service (statut, jamais une erreur HTTP
// côté backend : ollama_ok:false se lit comme un état, pas un crash).
function CarteModele() {
  const modeleQuery = useApiQuery({
    queryKey: ['admin', 'models'],
    endpoint: '/api/v1/models',
    auth: true,
  })
  const modele = modeleQuery.data

  return (
    <section className="card">
      <h2>
        <Cpu className="hub-icon" size={18} /> Modèle d&apos;analyse
      </h2>
      {modeleQuery.error && (
        <div className="hub-alert hub-alert-danger" role="alert">
          Impossible de lire l&apos;état du modèle : {modeleQuery.error.message}
        </div>
      )}
      {modeleQuery.isLoading && <p className="data-loading">Chargement du modèle…</p>}
      {modele && (
        <>
          <p style={{ display: 'flex', gap: 'var(--hub-space-2)', alignItems: 'center' }}>
            <span className="category-badge">{modele.active}</span>
            {modele.ollama_ok ? (
              <span className="hub-badge hub-badge-success">Ollama opérationnel</span>
            ) : (
              <span className="hub-badge hub-badge-danger">Ollama injoignable</span>
            )}
          </p>
          <p style={{ color: 'var(--hub-color-muted)', margin: 0 }}>
            {modele.installed.length} modèle{modele.installed.length > 1 ? 's' : ''} installé
            {modele.installed.length > 1 ? 's' : ''}
            {modele.installed.length > 0 && ` : ${modele.installed.join(', ')}`}
          </p>
        </>
      )}
    </section>
  )
}

// Console admin — liste + filtre statut + reprocess.
export default function AnalysesAdmin() {
  const [statut, setStatut] = useState('')
  const [notice, setNotice] = useState(null) // { id } du dernier reprocess réussi

  const analysesQuery = useApiQuery({
    queryKey: ['admin', 'analyses', statut],
    endpoint: '/api/v1/admin/analyses',
    params: statut ? { status: statut } : undefined,
    auth: true,
  })
  const analyses = Array.isArray(analysesQuery.data) ? analysesQuery.data : []

  // Reprocess : 202 async — l'invalidation de TOUTES les variantes du
  // filtre (préfixe ['admin','analyses']) fait converger le badge vers
  // « En attente » dès le refetch.
  const reprocess = useApiMutation({
    endpoint: ({ id }) => `/api/v1/analyses/${id}/reprocess`,
    method: 'POST',
    invalidateKeys: [['admin', 'analyses']],
    mutationOptions: {
      onSuccess: (data) => setNotice(data?.id ? { id: data.id } : null),
      onMutate: () => setNotice(null),
    },
  })

  const refaire = (analyse) => {
    setNotice(null)
    reprocess.mutate({ id: analyse.id })
  }

  return (
    <>
      <CarteModele />

      <section className="card">
        <h2>Analyses</h2>

        <div className="hub-toolbar" style={{ marginBottom: 'var(--hub-space-3)' }}>
          <label className="hub-field" style={{ marginBottom: 0 }}>
            <span className="hub-label">Filtrer par statut</span>
            <select
              className="hub-select"
              value={statut}
              onChange={(event) => setStatut(event.target.value)}
            >
              {STATUTS.map((s) => (
                <option key={s.value} value={s.value}>
                  {s.label}
                </option>
              ))}
            </select>
          </label>
          <span style={{ color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
            100 dernières analyses (v0.1).
          </span>
        </div>

        {notice && (
          <div className="hub-alert hub-alert-success" role="status">
            Analyse {notice.id.slice(0, 8)} re-soumise — le résultat courant a été écrasé.
          </div>
        )}
        {reprocess.error && (
          <div className="hub-alert hub-alert-danger" role="alert">
            {reprocess.error.message}
          </div>
        )}
        {analysesQuery.error && (
          <div className="data-error">
            <span>Impossible de charger les analyses : {analysesQuery.error.message}</span>
            <button type="button" onClick={() => analysesQuery.refetch()}>
              Réessayer
            </button>
          </div>
        )}

        {analysesQuery.isLoading ? (
          <p className="data-loading">Chargement des analyses…</p>
        ) : analyses.length === 0 ? (
          <p className="data-empty">
            Aucune analyse{statut ? ` au statut « ${STATUT_LABELS[statut] ?? statut} »` : ''}.
            Les analyses arrivent des apps consommatrices (POST M2M /api/v1/analyses).
          </p>
        ) : (
          <div className="data-table-container">
            <table className="data-table">
              <thead>
                <tr>
                  <th>ID</th>
                  <th>Statut</th>
                  <th>Processeur</th>
                  <th>Créée</th>
                  <th>Terminée</th>
                  <th>Actions</th>
                </tr>
              </thead>
              <tbody>
                {analyses.map((analyse) => (
                  <tr key={analyse.id}>
                    <td className="data-id" title={analyse.id}>
                      {analyse.id.slice(0, 8)}
                    </td>
                    <td>
                      <span className={`category-badge docia-badge-${analyse.status}`}>
                        {STATUT_LABELS[analyse.status] ?? analyse.status}
                      </span>
                    </td>
                    <td>{analyse.processor ?? '—'}</td>
                    <td className="data-date">{formatDateTime(analyse.created_at)}</td>
                    <td className="data-date">{formatDateTime(analyse.finished_at)}</td>
                    <td>
                      <div className="data-actions">
                        <button
                          type="button"
                          className="hub-button hub-button-secondary hub-button--sm"
                          onClick={() => refaire(analyse)}
                          disabled={reprocess.isPending}
                          title="Ré-analyser — le résultat courant sera écrasé (acte admin, spec §10)"
                        >
                          <RefreshCw className="hub-icon" size={14} /> Reprocess
                        </button>
                      </div>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </section>
    </>
  )
}
