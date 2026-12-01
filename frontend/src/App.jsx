import { useEffect, useRef, useState } from 'react'
import { ClipboardList, Cpu, ListTree, Settings2 } from 'lucide-react'
import { useAuth, useConfig } from '@poulidor/hub-socle'
import { LoginPrompt, MessageBanner, MessageArchive } from '@poulidor/hub-socle'
import Header from '@poulidor/hub-socle/components/Header.jsx'
import AnalysesTab from './components/AnalysesTab'
import JobsTab from './components/JobsTab'
import EngineTab from './components/EngineTab'

// Shell Doc IA — console admin à onglets (Task 9, plan
// 2026-12-01-console-admin, spec §6.1, option A validée sur maquette).
// Navigation SANS routeur (convention parc) : tablist ARIA
// (rôles tab/tabpanel, aria-selected, navigation ← →), un seul panneau
// MONTÉ à la fois — l'onglet File de jobs ne pollue (refetchInterval 5 s)
// que quand il est actif.
//
// Rôle (socle useAuth.hasMinRole, hiérarchie viewer<user<manager<admin) :
// la console appelle des routes gated rôle app admin côté backend
// (/api/v1/admin/*) — les onglets ne sont donc rendus qu'aux admins ;
// le backend re-vérifie (fail-closed).

const ONGLETS = [
  { id: 'analyses', label: 'Analyses', icone: ClipboardList, composant: AnalysesTab },
  { id: 'jobs', label: 'File de jobs', icone: ListTree, composant: JobsTab },
  { id: 'engine', label: 'Moteur', icone: Cpu, composant: EngineTab },
  // Task 11 : le panneau Réglages arrive avec son commit — onglet affiché
  // mais désactivé en attendant (jamais de panneau vide).
  { id: 'settings', label: 'Réglages', icone: Settings2, composant: null },
]

function App() {
  const config = useConfig()
  const { isAuthenticated, hasMinRole } = useAuth()
  const isAdmin = isAuthenticated && Boolean(hasMinRole?.('admin'))

  const [onglet, setOnglet] = useState('analyses')
  const refsOnglets = useRef([])

  // Navigation clavier de la tablist (← →) : focus + sélection déplacés
  // ensemble, onglets désactivés sautés (pattern WAI-ARIA).
  const auClavier = (event) => {
    if (event.key !== 'ArrowRight' && event.key !== 'ArrowLeft') return
    event.preventDefault()
    const actifs = ONGLETS.filter((o) => o.composant)
    const index = actifs.findIndex((o) => o.id === onglet)
    const suivant = actifs[(index + (event.key === 'ArrowRight' ? 1 : actifs.length - 1)) % actifs.length]
    setOnglet(suivant.id)
    const position = ONGLETS.findIndex((o) => o.id === suivant.id)
    refsOnglets.current[position]?.focus()
  }

  // Thème (contrat root.jsx du template HUBapp_TEMPLATE_base) : l'attribut
  // data-theme sur <html> pilote le dark mode des tokens --hub-* HUBCSS.
  const [theme, setTheme] = useState(() => localStorage.getItem('theme') || 'light')
  useEffect(() => {
    document.documentElement.setAttribute('data-theme', theme)
    localStorage.setItem('theme', theme)
  }, [theme])
  const toggleTheme = () => setTheme((prev) => (prev === 'dark' ? 'light' : 'dark'))

  if (!config.loaded) {
    return (
      <div className="loading">
        <p>Chargement de la configuration…</p>
      </div>
    )
  }

  const ongletActif = ONGLETS.find((o) => o.id === onglet) ?? ONGLETS[0]

  return (
    <div className="hub-shell">
      <Header theme={theme} toggleTheme={toggleTheme} />
      <MessageBanner />
      <main className="hub-container">
        {!isAuthenticated ? (
          <LoginPrompt />
        ) : isAdmin ? (
          <>
            {/* Tablist — styles inline only : aucune nouvelle classe CSS
                hors .docia-drawer (contrainte Task 9) ; l'état sélectionné
                reprend la recette .hub-segmented (surface + texte pleins). */}
            <div
              className="hub-segmented"
              role="tablist"
              aria-label="Console admin Doc IA"
              onKeyDown={auClavier}
              style={{ flexWrap: 'wrap', marginTop: 'var(--hub-space-4)' }}
            >
              {ONGLETS.map(({ id, label, icone: Icone, composant }, index) => {
                const selectionne = ongletActif.id === id
                return (
                  <button
                    key={id}
                    ref={(node) => {
                      refsOnglets.current[index] = node
                    }}
                    type="button"
                    role="tab"
                    id={`onglet-${id}`}
                    aria-selected={selectionne}
                    aria-controls={`panneau-${id}`}
                    disabled={!composant}
                    tabIndex={selectionne ? 0 : -1}
                    onClick={() => composant && setOnglet(id)}
                    style={
                      selectionne
                        ? { background: 'var(--hub-color-surface)', color: 'var(--hub-color-text)' }
                        : undefined
                    }
                  >
                    <Icone className="hub-icon" size={16} /> {label}
                  </button>
                )
              })}
            </div>

            {/* Un seul panneau monté : le polling 5 s de la file de jobs
                ne vit QUE quand son onglet est actif (spec §2 anti-objectifs). */}
            {ongletActif.composant && (
              <div
                role="tabpanel"
                id={`panneau-${ongletActif.id}`}
                aria-labelledby={`onglet-${ongletActif.id}`}
                tabIndex={0}
              >
                <ongletActif.composant />
              </div>
            )}
            {!ongletActif.composant && (
              <div
                role="tabpanel"
                id={`panneau-${ongletActif.id}`}
                aria-labelledby={`onglet-${ongletActif.id}`}
                tabIndex={0}
                className="data-loading"
              >
                Onglet en cours de livraison (Task 11 du plan console admin).
              </div>
            )}
          </>
        ) : (
          <div className="card">
            <h2>Accès réservé</h2>
            <p style={{ color: 'var(--hub-color-muted)' }}>
              La console doc-ia est réservée aux administrateurs de l&apos;application
              (rôle app admin). Contactez un administrateur du Hub pour l&apos;obtenir.
            </p>
          </div>
        )}
      </main>

      {/* Messagerie Hub (SSE) — flottants, null si non authentifié */}
      <MessageArchive />
    </div>
  )
}

export default App
