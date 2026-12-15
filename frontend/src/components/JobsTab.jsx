import { useApiQuery } from '@poulidor/hub-socle'
import { formatDateTime } from '../lib/format.js'

// Onglet « File de jobs » (Task 10, plan 2026-12-01-console-admin, spec
// §6.1) : cœur asynchrone du service enfin visible — états, tentatives,
// backoff. Lecture seule : la resoumission d'un job passe par le reprocess
// de l'analyse (onglet Analyses), jamais directement ici.
//
// SEUL polling de la console : refetchInterval 5 s, actif uniquement quand
// l'onglet est monté (le composant n'existe que si l'onglet est actif,
// cf. App.jsx) — anti-objectif « polling agressif » respecté (spec §2).

const MAX_ATTEMPTS = 3 // worker.rs::MAX_ATTEMPTS — affichage « n/3 »

const ETATS = {
  pending: { label: 'En attente', variante: 'docia-badge-pending' },
  running: { label: 'En cours', variante: 'docia-badge-running' },
  done: { label: 'Terminé', variante: 'docia-badge-done' },
  error: { label: 'Erreur', variante: 'docia-badge-error' },
  cancelled: { label: 'Annulé', variante: 'docia-badge-cancelled' },
}

export default function JobsTab() {
  const jobsQuery = useApiQuery({
    queryKey: ['admin', 'jobs'],
    endpoint: '/api/v1/admin/jobs',
    auth: true,
    refetchInterval: 5000,
  })
  const page = jobsQuery.data
  const jobs = Array.isArray(page?.items) ? page.items : []
  const counts = page?.counts

  return (
    <section className="card">
      <h2>File de jobs</h2>

      {/* Comptes par état (GROUP BY serveur) — badges statiques, ce ne sont
          pas des filtres : la liste est la file d'attente ordinale. */}
      <div
        style={{
          display: 'flex',
          flexWrap: 'wrap',
          gap: 'var(--hub-space-2)',
          marginBottom: 'var(--hub-space-3)',
        }}
      >
        {Object.entries(ETATS).map(([etat, { label, variante }]) => (
          <span key={etat} className={`category-badge ${variante}`}>
            {label} · {counts ? counts[etat] : '…'}
          </span>
        ))}
        <span style={{ color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)', alignSelf: 'center' }}>
          Rafraîchi toutes les 5 s.
        </span>
      </div>

      {jobsQuery.error && (
        <div className="data-error">
          <span>Impossible de charger la file : {jobsQuery.error.message}</span>
          <button type="button" onClick={() => jobsQuery.refetch()}>
            Réessayer
          </button>
        </div>
      )}

      {jobsQuery.isLoading ? (
        <p className="data-loading">Chargement de la file…</p>
      ) : jobs.length === 0 ? (
        <p className="data-empty">
          Aucun job dans la file. Les jobs apparaissent à chaque POST
          M2M /api/v1/analyses (un job = une analyse à traiter).
        </p>
      ) : (
        <div className="data-table-container">
          <table className="data-table">
            <thead>
              <tr>
                <th>Job</th>
                <th>Analyse</th>
                <th>État</th>
                <th>Tentatives</th>
                <th>Prochaine tentative</th>
                <th>Mise à jour</th>
              </tr>
            </thead>
            <tbody>
              {jobs.map((job) => {
                const etat = ETATS[job.state] ?? { label: job.state, variante: '' }
                return (
                  <tr key={job.id}>
                    <td className="data-id" title={job.id}>
                      {job.id.slice(0, 8)}
                    </td>
                    <td className="data-id" title={job.analysis_id}>
                      {job.analysis_id.slice(0, 8)}
                    </td>
                    <td>
                      <span className={`category-badge ${etat.variante}`.trim()}>
                        {etat.label}
                      </span>
                    </td>
                    <td>
                      {job.attempts}/{MAX_ATTEMPTS}
                    </td>
                    {/* Backoff : attempts × 10 s — null si état terminal ou
                        job en vol (pas de re-planification prévue). */}
                    <td className="data-date">
                      {["done", "error"].includes(job.state)
                        ? "—"
                        : formatDateTime(job.next_attempt_at)}
                    </td>
                    <td className="data-date">{formatDateTime(job.updated_at)}</td>
                  </tr>
                )
              })}
            </tbody>
          </table>
        </div>
      )}
    </section>
  )
}
