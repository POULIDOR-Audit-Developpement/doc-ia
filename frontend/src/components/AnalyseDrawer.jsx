import { useEffect, useState } from 'react'
import { X } from 'lucide-react'
import { useApiQuery } from '@poulidor/hub-socle'
import { formatDateTime, formatDuration } from '../lib/format.js'
import { ReprocessButton, CancelButton } from './AnalysesTab.jsx'

// Drawer de détail d'analyse (Task 9, plan 2026-12-01-console-admin, spec
// §6.1) : panneau latéral .docia-drawer — méta, classification (badge +
// confidences ×100 + alternates), champs extraits, warnings, texte extrait.
// C'est la LÉVÉE du 403 v0.1 : l'admin voit enfin ce que le service répond
// aux apps consommatrices (le GET M2M reste gated service-account, inchangé).
//
// Le drawer n'a AUCUNE animation (apparition sèche) ; Échap ou « Fermer »
// referment. Le même gating reprocess que la table s'applique.

const STATUT_LABELS = {
  pending: 'En attente',
  running: 'En cours',
  done: 'Terminée',
  skipped: 'Ignorée',
  error: 'Erreur',
  cancelled: 'Annulée',
}

// Confidence 0..1 → « 87 % » (×100, arrondi ; absent → null).
const enPourcent = (confidence) =>
  confidence === null || confidence === undefined
    ? null
    : `${Math.round(confidence * 100)} %`

// Valeur de champ extraite — scalaires affichés nus, objets/tableaux en JSON.
const enTexte = (valeur) => {
  if (valeur === null || valeur === undefined || valeur === '') return '—'
  return typeof valeur === 'string' ? valeur : JSON.stringify(valeur)
}

// Titre de section du drawer (inline : aucune nouvelle classe hors
// .docia-drawer — contrainte styles, spec §6.2).
const styleSection = {
  fontSize: 'var(--hub-font-size-sm)',
  color: 'var(--hub-color-muted)',
  textTransform: 'uppercase',
  letterSpacing: '0.5px',
  margin: 'var(--hub-space-4) 0 var(--hub-space-2)',
}

function Ligne({ label, children }) {
  return (
    <div style={{ display: 'flex', gap: 'var(--hub-space-2)', alignItems: 'baseline' }}>
      <span
        style={{
          minWidth: 110,
          color: 'var(--hub-color-muted)',
          fontSize: 'var(--hub-font-size-sm)',
          flexShrink: 0,
        }}
      >
        {label}
      </span>
      <span>{children}</span>
    </div>
  )
}

export default function AnalyseDrawer({ id, onClose }) {
  const detailQuery = useApiQuery({
    queryKey: ['admin', 'analyses', id],
    endpoint: `/api/v1/admin/analyses/${id}`,
    auth: true,
  })
  const [notice, setNotice] = useState(null)
  const [noticeCancel, setNoticeCancel] = useState(null)
  const [erreur, setErreur] = useState(null)

  // Échap referme le drawer (a11y clavier — aucune animation, fermeture sèche).
  useEffect(() => {
    const onTouche = (event) => {
      if (event.key === 'Escape') onClose()
    }
    window.addEventListener('keydown', onTouche)
    return () => window.removeEventListener('keydown', onTouche)
  }, [onClose])

  const detail = detailQuery.data
  const result = detail?.result ?? null
  const classification = Array.isArray(result?.classification)
    ? result.classification
    : []
  const champs =
    result?.fields && typeof result.fields === 'object' ? Object.entries(result.fields) : []
  const warnings = Array.isArray(result?.warnings) ? result.warnings : []

  return (
    <aside className="docia-drawer" role="dialog" aria-label={`Analyse ${id.slice(0, 8)}`}>
      <div
        style={{
          display: 'flex',
          alignItems: 'center',
          justifyContent: 'space-between',
          gap: 'var(--hub-space-2)',
          borderBottom: '1px solid var(--hub-color-border)',
          paddingBottom: 'var(--hub-space-2)',
        }}
      >
        <h2 style={{ margin: 0, fontSize: 'var(--hub-font-size-lg)' }}>
          Analyse <span style={{ fontFamily: 'var(--hub-font-mono)' }}>{id.slice(0, 8)}</span>
        </h2>
        <button
          type="button"
          className="hub-button hub-button-secondary hub-button--sm"
          onClick={onClose}
          autoFocus
        >
          <X className="hub-icon" size={14} /> Fermer
        </button>
      </div>

      {detailQuery.isLoading && <p className="data-loading">Chargement de l&apos;analyse…</p>}
      {detailQuery.error && (
        <div className="data-error" style={{ marginTop: 'var(--hub-space-3)' }}>
          <span>Impossible de charger le détail : {detailQuery.error.message}</span>
          <button type="button" onClick={() => detailQuery.refetch()}>
            Réessayer
          </button>
        </div>
      )}

      {detail && (
        <>
          {/* Reprocess : même gating que la table (spec §6.2) + notices. */}
          {notice && (
            <div className="hub-alert hub-alert-success" role="status" style={{ marginTop: 'var(--hub-space-3)' }}>
              Analyse re-soumise — le résultat courant a été écrasé.
            </div>
          )}
          {noticeCancel && (
            <div className="hub-alert hub-alert-success" role="status" style={{ marginTop: 'var(--hub-space-3)' }}>
              {noticeCancel.immediate
                ? 'Analyse annulée.'
                : 'Annulation demandée — l&apos;analyse converge « Annulée ».'}
            </div>
          )}
          {erreur && (
            <div className="hub-alert hub-alert-danger" role="alert" style={{ marginTop: 'var(--hub-space-3)' }}>
              Opération impossible ({erreur.message}). Si l&apos;analyse vient de
              démarrer ou vient de finir, attendez la fin — le serveur refuse
              reprocess et cancel en course (409).
            </div>
          )}
          {detail.error && (
            <div className="hub-alert hub-alert-danger" role="alert" style={{ marginTop: 'var(--hub-space-3)' }}>
              {detail.error}
            </div>
          )}

          <h3 style={styleSection}>Méta</h3>
          <div style={{ display: 'grid', gap: 'var(--hub-space-1)' }}>
            <Ligne label="Statut">
              <span className={`category-badge docia-badge-${detail.status}`}>
                {STATUT_LABELS[detail.status] ?? detail.status}
              </span>
            </Ligne>
            <Ligne label="Appelant">{detail.requested_by ?? '—'}</Ligne>
            <Ligne label="Processeur">{detail.processor ?? '—'}</Ligne>
            <Ligne label="Créée">{formatDateTime(detail.created_at)}</Ligne>
            <Ligne label="Terminée">{formatDateTime(detail.finished_at)}</Ligne>
            <Ligne label="Durée">{formatDuration(detail.duration_secs)}</Ligne>
            <Ligne label="ID">
              <span
                style={{ fontFamily: 'var(--hub-font-mono)', fontSize: '0.8rem', wordBreak: 'break-all' }}
              >
                {detail.id}
              </span>
            </Ligne>
          </div>

          <h3 style={styleSection}>Classification</h3>
          {!result ? (
            <p className="data-empty" style={{ padding: 'var(--hub-space-3)' }}>
              Pas encore de résultat (analyse en attente, en cours ou en erreur).
            </p>
          ) : classification.length === 0 ? (
            <p style={{ color: 'var(--hub-color-muted)', margin: 0 }}>—</p>
          ) : (
            <div style={{ display: 'grid', gap: 'var(--hub-space-2)' }}>
              {/* Choix principal : code + confidence ×100. */}
              <div style={{ display: 'flex', gap: 'var(--hub-space-2)', alignItems: 'center', flexWrap: 'wrap' }}>
                <span className="category-badge">{classification[0].code}</span>
                {enPourcent(classification[0].confidence) && (
                  <span style={{ fontSize: 'var(--hub-font-size-sm)' }}>
                    {enPourcent(classification[0].confidence)}
                  </span>
                )}
              </div>
              {/* Alternates : candidats secondaires, teinte atténuée. */}
              {classification[0].alternates?.length > 0 && (
                <div style={{ display: 'flex', gap: 'var(--hub-space-2)', alignItems: 'center', flexWrap: 'wrap' }}>
                  <span style={{ color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
                    Alternatives :
                  </span>
                  {classification[0].alternates.map((alt) => (
                    <span key={alt.code} className="category-badge docia-badge-skipped">
                      {alt.code}
                      {enPourcent(alt.confidence) ? ` · ${enPourcent(alt.confidence)}` : ''}
                    </span>
                  ))}
                </div>
              )}
            </div>
          )}

          <h3 style={styleSection}>Champs extraits</h3>
          {!result || champs.length === 0 ? (
            <p style={{ color: 'var(--hub-color-muted)', margin: 0 }}>
              {!result ? '—' : 'Aucun champ extrait pour ce document.'}
            </p>
          ) : (
            <div className="data-table-container" style={{ margin: 0 }}>
              <table className="data-table">
                <tbody>
                  {champs.map(([nom, contenu]) => (
                    <tr key={nom}>
                      <td style={{ color: 'var(--hub-color-muted)', width: '40%' }}>{nom}</td>
                      <td>
                        {enTexte(contenu?.value)}
                        {contenu?.confidence !== null &&
                          contenu?.confidence !== undefined && (
                            <span style={{ color: 'var(--hub-color-muted)', fontSize: '0.78rem' }}>
                              {' '}
                              ({Math.round(contenu.confidence * 100)} %)
                            </span>
                          )}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}

          <h3 style={styleSection}>Warnings</h3>
          {warnings.length === 0 ? (
            <p style={{ color: 'var(--hub-color-muted)', margin: 0 }}>Aucun.</p>
          ) : (
            <ul style={{ paddingLeft: 'var(--hub-space-4)', margin: 0 }}>
              {warnings.map((w, index) => (
                <li key={index} style={{ fontSize: 'var(--hub-font-size-sm)' }}>
                  {enTexte(w)}
                </li>
              ))}
            </ul>
          )}

          <h3 style={styleSection}>Texte extrait</h3>
          {!result || !result.text ? (
            <p style={{ color: 'var(--hub-color-muted)', margin: 0 }}>—</p>
          ) : (
            <div
              style={{
                maxHeight: 240,
                overflowY: 'auto',
                fontFamily: 'var(--hub-font-mono)',
                fontSize: '0.78rem',
                whiteSpace: 'pre-wrap',
                wordBreak: 'break-word',
                background: 'var(--hub-color-surface-muted)',
                border: '1px solid var(--hub-color-border)',
                borderRadius: 'var(--radius-hub-sm)',
                padding: 'var(--hub-space-2)',
              }}
            >
              {result.text}
            </div>
          )}

          <div
            style={{
              display: 'flex',
              gap: 'var(--hub-space-2)',
              alignItems: 'center',
              marginTop: 'var(--hub-space-4)',
              borderTop: '1px solid var(--hub-color-border)',
              paddingTop: 'var(--hub-space-3)',
            }}
          >
            <ReprocessButton
              analyse={detail}
              onSuccess={() => {
                setErreur(null)
                setNotice(true)
              }}
              onError={(err) => {
                setNotice(null)
                setErreur(err)
              }}
            />
            <CancelButton
              analyse={detail}
              onSuccess={() => {
                setErreur(null)
                setNoticeCancel({ immediate: detail.status === 'pending' })
                // Le statut devient « cancelled » : rafraîchir le détail.
                detailQuery.refetch()
              }}
              onError={(err) => {
                setNotice(null)
                setNoticeCancel(false)
                setErreur(err)
              }}
            />
            <button
              type="button"
              className="hub-button hub-button-secondary hub-button--sm"
              onClick={onClose}
            >
              Fermer
            </button>
          </div>
        </>
      )}
    </aside>
  )
}
