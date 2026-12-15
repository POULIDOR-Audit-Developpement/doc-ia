import { useAuth } from '@poulidor/hub-socle/context/AuthContext.jsx'
import LoginPrompt from '@poulidor/hub-socle/components/LoginPrompt.jsx'

// Accueil : la barre app (Header du socle) porte déjà le titre, la version
// et l'état Hub — pas de PageHeader ici (un seul en-tête, un seul h1).
// Les pages de détail/formulaires gardent leur PageHeader canonique.
export default function HomePage() {
  const { isAuthenticated } = useAuth()

  if (!isAuthenticated) {
    return <LoginPrompt />
  }

  return (
    <section className="hub-panel">
      <div className="hub-empty-state">
        <div className="hub-empty-state-icon">◆</div>
        <h2 className="hub-empty-state-title">Prêt à démarrer</h2>
        <p className="hub-empty-state-description">
          Créez vos pages dans src/routes/ et vos routes dans src/router.js —
          auth, layout et état Hub sont fournis par le socle.
        </p>
      </div>
    </section>
  )
}
