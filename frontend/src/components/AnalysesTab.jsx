import { useEffect, useState } from 'react'
import { Eye, RefreshCw } from 'lucide-react'
import { useApiMutation, useApiQuery } from '@poulidor/hub-socle'
import { formatDateTime, formatDuration } from '../lib/format.js'
import AnalyseDrawer from './AnalyseDrawer.jsx'

// Onglet « Analyses » (Task 9, plan 2026-12-01-console-admin, spec §6.1) :
// strip de comptes par statut (chips = filtres), table enrichie (diagnostics,
// durée, appelant), pagination ‹ › et recherche par préfixe d'identifiant.
// Le détail complet s'ouvre dans AnalyseDrawer (clic ligne ou bouton Voir).
//
// Honnêteté reprocess (spec §6.2) : le bouton n'est actif QUE pour « pending »
// (seul cas réellement fonctionnel — débloquer une analyse collée, le
// reprocess remplace les jobs en attente). Les états terminaux sont
// désactivés avec explication : la source est purgée (option C non retenue).
// Un « running » refuserait le POST côté serveur (409 analyse_en_cours).

const LIMITE = 50

// Libellés FR des statuts (libellé pluriel dans la table, singulier badge).
const STATUT_LABELS = {
  pending: 'En attente',
  running: 'En cours',
  done: 'Terminée',
  skipped: 'Ignorée',
  error: 'Erreur',
}

// Tooltips reprocess — un seul cas actif, chaque désactivation EXPLIQUÉE
// (spec §6.2 : « Reprocess honnête »).
const TITLE_RUNNING =
  'Analyse en cours — attendre la fin (le serveur refuserait : 409)'
const TITLE_TERMINAL =
  'Source purgée — ré-analyse impossible (conservation source : option future)'

// ---------------------------------------------------------------------------
// Reprocess — bouton partagé table + drawer (export : AnalyseDrawer l'importe).
// Confirmation inline en DEUX temps pour le seul cas actif (pending) :
// « le résultat courant sera écrasé ». Les erreurs (409…) remontent au parent
// via onError → hub-alert danger.
// ---------------------------------------------------------------------------
export function ReprocessButton({ analyse, onSuccess, onError }) {
  const [confirme, setConfirme] = useState(false)
  const reprocess = useApiMutation({
    endpoint: ({ id }) => `/api/v1/analyses/${id}/reprocess`,
    method: 'POST',
    // Invalidation par PRÉFIXE : toutes les variantes du filtre + le détail.
    invalidateKeys: [['admin', 'analyses'], ['admin', 'jobs']],
    mutationOptions: {
      onSuccess: (data, payload) => {
        setConfirme(false)
        onSuccess?.(payload.id)
      },
      onError: (err) => {
        setConfirme(false)
        onError?.(err)
      },
    },
  })

  // Cas inactifs : bouton désactivé + title explicite (pas d'alert(), pas
  // d'aveuglette : l'admin sait POURQUOI il ne peut pas cliquer).
  if (analyse.status !== 'pending') {
    return (
      <button
        type="button"
        className="hub-button hub-button-secondary hub-button--sm"
        disabled
        title={analyse.status === 'running' ? TITLE_RUNNING : TITLE_TERMINAL}
      >
        <RefreshCw className="hub-icon" size={14} /> Reprocess
      </button>
    )
  }

  if (confirme) {
    return (
      <span
        style={{
          display: 'inline-flex',
          alignItems: 'center',
          gap: 'var(--hub-space-2)',
          flexWrap: 'wrap',
        }}
      >
        <span style={{ fontSize: '0.78rem', color: 'var(--hub-color-warning)' }}>
          Confirmer — le résultat courant sera écrasé
        </span>
        <button
          type="button"
          className="hub-button hub-button--sm"
          disabled={reprocess.isPending}
          onClick={() => reprocess.mutate({ id: analyse.id })}
        >
          {reprocess.isPending ? 'Envoi…' : 'Confirmer'}
        </button>
        <button
          type="button"
          className="hub-button hub-button-secondary hub-button--sm"
          disabled={reprocess.isPending}
          onClick={() => setConfirme(false)}
        >
          Annuler
        </button>
      </span>
    )
  }

  return (
    <button
      type="button"
      className="hub-button hub-button-secondary hub-button--sm"
      disabled={reprocess.isPending}
      onClick={() => setConfirme(true)}
      title="Remplace les jobs en attente par un nouveau traitement"
    >
      <RefreshCw className="hub-icon" size={14} /> Reprocess
    </button>
  )
}

// ---------------------------------------------------------------------------
// Chips comptes par statut (query stats) — chaque chip est un filtre
// actif/inactif (clic = bascule). Le compteur vient de /admin/stats,
// jamais de la page courante (il resterait juste sous les filtres).
// ---------------------------------------------------------------------------
function ChipsStatuts({ stats, statut, onChoisir }) {
  const counts = stats?.counts
  const entrees = [
    {
      value: '',
      label: 'Toutes',
      count: counts
        ? Object.values(counts).reduce((somme, n) => somme + n, 0)
        : null,
      variante: 'docia-badge-skipped',
    },
    ...Object.entries(STATUT_LABELS).map(([value, label]) => ({
      value,
      label,
      count: counts ? counts[value] : null,
      variante: `docia-badge-${value}`,
    })),
  ]
  return (
    <div
      style={{
        display: 'flex',
        flexWrap: 'wrap',
        gap: 'var(--hub-space-2)',
        marginBottom: 'var(--hub-space-3)',
      }}
    >
      {entrees.map((chip) => {
        const actif = statut === chip.value
        return (
          <button
            key={chip.value || 'toutes'}
            type="button"
            className={`category-badge ${chip.variante}`}
            onClick={() => onChoisir(chip.value)}
            style={
              actif
                ? { boxShadow: 'inset 0 0 0 1.5px currentColor', cursor: 'pointer' }
                : { cursor: 'pointer', opacity: 0.85 }
            }
            title={chip.value ? `Filtrer : ${chip.label}` : 'Voir toutes les analyses'}
          >
            {chip.label}
            {chip.count !== null && chip.count !== undefined ? ` · ${chip.count}` : ''}
          </button>
        )
      })}
    </div>
  )
}

// ---------------------------------------------------------------------------
// Onglet Analyses — liste paginée + recherche + drawer de détail.
// ---------------------------------------------------------------------------
export default function AnalysesTab() {
  const [statut, setStatut] = useState('')
  const [qSaisie, setQSaisie] = useState('')
  const [q, setQ] = useState('')
  const [offset, setOffset] = useState(0)
  const [drawerId, setDrawerId] = useState(null)
  const [notice, setNotice] = useState(null) // id du dernier reprocess réussi
  const [erreur, setErreur] = useState(null)

  // Recherche par préfixe d'id — debounce simple (400 ms) : on ne frappe pas
  // la base à chaque frappe, on ne poll pas (interdit hors onglet Jobs).
  useEffect(() => {
    const minuteur = setTimeout(() => setQ(qSaisie.trim()), 400)
    return () => clearTimeout(minuteur)
  }, [qSaisie])

  // Un changement de filtre repart du début de la liste.
  useEffect(() => {
    setOffset(0)
  }, [statut, q])

  const analysesQuery = useApiQuery({
    queryKey: ['admin', 'analyses', { status: statut, q, offset }],
    endpoint: '/api/v1/admin/analyses',
    params: {
      status: statut || undefined,
      q: q || undefined,
      limit: LIMITE,
      offset,
    },
    auth: true,
  })
  const statsQuery = useApiQuery({
    queryKey: ['admin', 'stats'],
    endpoint: '/api/v1/admin/stats',
    auth: true,
  })

  const page = analysesQuery.data
  const analyses = Array.isArray(page?.items) ? page.items : []
  const total = page?.total ?? 0

  return (
    <section className="card">
      <h2>Analyses</h2>

      <ChipsStatuts
        stats={statsQuery.data}
        statut={statut}
        onChoisir={(valeur) => setStatut(valeur)}
      />

      <div className="hub-toolbar" style={{ marginBottom: 'var(--hub-space-3)' }}>
        <label className="hub-field" style={{ marginBottom: 0, flex: 1, maxWidth: 320 }}>
          <span className="hub-label">Recherche par préfixe d&apos;identifiant</span>
          <input
            className="hub-input"
            type="search"
            value={qSaisie}
            onChange={(event) => setQSaisie(event.target.value)}
            placeholder="ex. ab12cd34"
          />
        </label>
        <span style={{ color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
          {total} analyse{total > 1 ? 's' : ''}
          {(statut || q) && ' (filtres actifs)'} · {LIMITE} par page
        </span>
      </div>

      {notice && (
        <div className="hub-alert hub-alert-success" role="status">
          Analyse {notice.slice(0, 8)} re-soumise — le résultat courant a été écrasé.
        </div>
      )}
      {erreur && (
        <div className="hub-alert hub-alert-danger" role="alert">
          Reprocess impossible ({erreur.message}). Si l&apos;analyse vient de
          démarrer, attendez la fin — le serveur refuse le reprocess en course (409).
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
          Aucune analyse
          {statut ? ` au statut « ${STATUT_LABELS[statut] ?? statut} »` : ''}
          {q ? ` d'identifiant préfixé « ${q} »` : ''}. Les analyses arrivent des
          apps consommatrices (POST M2M /api/v1/analyses).
        </p>
      ) : (
        <div className="data-table-container">
          <table className="data-table">
            <thead>
              <tr>
                <th>ID</th>
                <th>Statut</th>
                <th>Appelant</th>
                <th>Durée</th>
                <th>Diagnostics</th>
                <th>Créée</th>
                <th>Actions</th>
              </tr>
            </thead>
            <tbody>
              {analyses.map((analyse) => (
                <tr
                  key={analyse.id}
                  onClick={() => setDrawerId(analyse.id)}
                  style={{ cursor: 'pointer' }}
                >
                  <td className="data-id" title={analyse.id}>
                    {analyse.id.slice(0, 8)}
                  </td>
                  <td>
                    <span className={`category-badge docia-badge-${analyse.status}`}>
                      {STATUT_LABELS[analyse.status] ?? analyse.status}
                    </span>
                  </td>
                  <td>{analyse.requested_by ?? '—'}</td>
                  <td className="data-date">{formatDuration(analyse.duration_secs)}</td>
                  <td>
                    {analyse.error ? (
                      <span
                        className="category-badge docia-badge-error"
                        title={analyse.error}
                      >
                        Erreur
                      </span>
                    ) : analyse.warning ? (
                      <span
                        className="category-badge docia-badge-skipped"
                        title={analyse.warning}
                      >
                        Avertissement
                      </span>
                    ) : (
                      '—'
                    )}
                  </td>
                  <td className="data-date">{formatDateTime(analyse.created_at)}</td>
                  <td onClick={(event) => event.stopPropagation()}>
                    <div className="data-actions">
                      <button
                        type="button"
                        className="hub-button hub-button-secondary hub-button--sm"
                        onClick={() => setDrawerId(analyse.id)}
                        title="Ouvrir le détail complet (classification, champs, texte)"
                      >
                        <Eye className="hub-icon" size={14} /> Voir
                      </button>
                      <ReprocessButton
                        analyse={analyse}
                        onSuccess={(id) => {
                          setErreur(null)
                          setNotice(id)
                        }}
                        onError={(err) => {
                          setNotice(null)
                          setErreur(err)
                        }}
                      />
                    </div>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}

      {/* Pagination offset/limit — ‹ › bornés par le total côté serveur. */}
      <div
        style={{
          display: 'flex',
          alignItems: 'center',
          gap: 'var(--hub-space-2)',
          justifyContent: 'flex-end',
        }}
      >
        <button
          type="button"
          className="hub-button hub-button-secondary hub-button--sm"
          disabled={offset <= 0 || analysesQuery.isLoading}
          onClick={() => setOffset(Math.max(0, offset - LIMITE))}
          title="Page précédente"
        >
          ‹
        </button>
        <span style={{ color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
          {total === 0
            ? 'Aucune analyse'
            : `${offset + 1}–${offset + analyses.length} sur ${total}`}
        </span>
        <button
          type="button"
          className="hub-button hub-button-secondary hub-button--sm"
          disabled={offset + LIMITE >= total || analysesQuery.isLoading}
          onClick={() => setOffset(offset + LIMITE)}
          title="Page suivante"
        >
          ›
        </button>
      </div>

      {drawerId && (
        <AnalyseDrawer id={drawerId} onClose={() => setDrawerId(null)} />
      )}
    </section>
  )
}
