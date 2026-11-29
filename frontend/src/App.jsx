import { useEffect, useState } from 'react'
import { useAuth, useConfig } from '@poulidor/hub-socle'
import { LoginPrompt, MessageBanner, MessageArchive } from '@poulidor/hub-socle'
import Header from '@poulidor/hub-socle/components/Header.jsx'
import AnalysesAdmin from './components/AnalysesAdmin'

// Shell Doc IA — console admin UNIQUE de l'app v0.1 (Task 11, plan
// 2026-11-23-doc-ia-v0.1). Navigation SANS routeur (convention parc, spec §6
// ged-am) : une seule page, pas d'onglets à une entrée.
//
// Rôle (socle useAuth.hasMinRole, hiérarchie viewer<user<manager<admin) :
// la console appelle des routes gated rôle app admin côté backend
// (/api/v1/admin/analyses, models/reprocess) — l'onglet n'est donc rendu
// qu'aux admins ; le backend re-vérifie (fail-closed).

function App() {
  const config = useConfig()
  const { isAuthenticated, user, hasMinRole } = useAuth()
  const isAdmin = isAuthenticated && Boolean(hasMinRole?.('admin'))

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

  return (
    <div className="hub-shell">
      <Header theme={theme} toggleTheme={toggleTheme} />
      <MessageBanner />
      <main className="hub-container">
        <header style={{ padding: 'var(--hub-space-5) 0 var(--hub-space-2)' }}>
          <div
            style={{
              display: 'flex',
              alignItems: 'baseline',
              justifyContent: 'space-between',
              gap: 'var(--hub-space-4)',
              flexWrap: 'wrap',
            }}
          >
            <h1 style={{ margin: 0, fontSize: 'var(--hub-font-size-2xl)' }}>Doc IA</h1>
            <span style={{ color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
              {isAuthenticated ? `${user?.sub}${isAdmin ? ' · admin' : ''}` : 'non connecté'}
            </span>
          </div>
        </header>

        {!isAuthenticated ? (
          <LoginPrompt />
        ) : isAdmin ? (
          <AnalysesAdmin />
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
