import { useEffect, useRef, useState } from 'react'
import { RotateCcw } from 'lucide-react'
import { useApiMutation, useApiQuery } from '@poulidor/hub-socle'
import { formatDateTime } from '../lib/format.js'

// Onglet « Réglages vivants » (Task 11, plan 2026-12-01-console-admin, spec
// §5.2/§6.1) : les 15 clés pilotables, groupées, avec badges de source
// (défaut / env / DB) et traçabilité (par qui, quand). Enregistrer envoie un
// PUT du DIFF uniquement (validation backend en bloc : une clé invalide = tout
// refusé) ; le snapshot est swappé à chaud côté serveur — aucune app ne
// redémarre. Les labels viennent du GET (CATALOG backend), pas codés en dur.
//
// Honnêteté (spec §5.3/§6.2) : hausse de docia_max_file_bytes au-delà du
// plafond dur compose → redéploiement requis ; le prompt éditable reste un
// template {categories}/{fields} et la garde sanitize_result reste active
// côté backend, quel que soit le prompt.

// ---- Configuration front des champs (plages = spec §5.2, miroir du CATALOG)
// ---- HTML min/max/maxLength en 1re barrière, re-validation backend derrière.
const CHAMPS = {
  docia_max_concurrent_analyses: { groupe: 'Analyse', type: 'number', min: 1, max: 8 },
  docia_worker_enabled: { groupe: 'Analyse', type: 'bool' },
  docia_result_retention_days: { groupe: 'Analyse', type: 'number', min: 1, max: 3650 },
  docia_model: { groupe: 'Moteur LLM', type: 'string', maxLen: 128 },
  docia_temperature: { groupe: 'Moteur LLM', type: 'float', min: 0, max: 1, step: 0.05 },
  docia_llm_timeout_secs: { groupe: 'Moteur LLM', type: 'number', min: 10, max: 900 },
  docia_prompt_system: { groupe: 'Moteur LLM', type: 'prompt', maxLen: 10000, plein: true },
  docia_ocr_lang: { groupe: 'Extraction & OCR', type: 'string', maxLen: 16 },
  docia_ocr_dpi: { groupe: 'Extraction & OCR', type: 'number', min: 72, max: 600 },
  docia_vision_dpi: { groupe: 'Extraction & OCR', type: 'number', min: 72, max: 300 },
  docia_scan_threshold_chars: { groupe: 'Extraction & OCR', type: 'number', min: 0, max: 2000 },
  docia_text_page_timeout_secs: { groupe: 'Extraction & OCR', type: 'number', min: 5, max: 120 },
  docia_min_text_chars: { groupe: 'Extraction & OCR', type: 'number', min: 0, max: 10000 },
  docia_max_file_bytes: { groupe: 'Limites', type: 'number', min: 1048576, max: 524288000, plein: true },
  docia_text_max_bytes: { groupe: 'Limites', type: 'number', min: 100000, max: 10485760 },
}

const GROUPES = ['Analyse', 'Moteur LLM', 'Extraction & OCR', 'Limites']

const SOURCES = {
  default: { texte: 'défaut', variante: 'docia-badge-skipped' },
  env: { texte: 'env', variante: 'docia-badge-running' },
  db: { texte: 'DB', variante: 'docia-badge-done' },
}

// Valeur de formulaire (string/bool) → valeur PUT typée. null = invalide.
const normalise = (def, brut) => {
  if (def.type === 'bool') return Boolean(brut)
  if (def.type === 'number' || def.type === 'float') {
    const n = Number(brut)
    return Number.isFinite(n) ? n : null
  }
  return brut
}

// Validation miroir du backend (settings.rs::validate_value) — permet
// d'afficher les raisons PAR CLÉ avant même le PUT (contrat : refus en bloc).
const valider = (def, brut) => {
  if (def.type === 'bool') return null
  const valeur = normalise(def, brut)
  if (def.type === 'number' || def.type === 'float') {
    if (valeur === null) return 'valeur requise (nombre)'
    if (valeur < def.min || valeur > def.max) return `hors plage (${def.min}–${def.max})`
    return null
  }
  if (typeof brut !== 'string' || !brut.trim()) return 'valeur requise'
  if (def.maxLen && [...brut].length > def.maxLen) return `max ${def.maxLen} caractères`
  if (def.type === 'prompt') {
    if (!brut.includes('{categories}') || !brut.includes('{fields}')) {
      return 'le template doit contenir {categories} ET {fields}'
    }
  }
  return null
}

// Clés où le formulaire diffère du serveur (le PUT n'envoie QUE celles-ci).
const clesModifiees = (form, settings) =>
  Object.entries(CHAMPS)
    .filter(([cle, def]) => normalise(def, form?.[cle]) !== settings?.[cle]?.value)
    .map(([cle]) => cle)

export default function SettingsTab() {
  const settingsQuery = useApiQuery({
    queryKey: ['admin', 'settings'],
    endpoint: '/api/v1/admin/settings',
    auth: true,
  })
  const settings = settingsQuery.data?.settings ?? null

  // Formulaire : valeurs BRUTES d'inputs (strings) + bool. Synchronisé au
  // chargement, après « Remettre à défaut », et quand le serveur rejoint le
  // formulaire (post-PUT) ; une édition en cours (diff non vide) n'est JAMAIS
  // écrasée par un refetch incident (focus…).
  const [form, setForm] = useState(null)
  const resetDemande = useRef(false)
  const [notice, setNotice] = useState(null) // { texte } succès
  const [erreursLocales, setErreursLocales] = useState([]) // [{cle, raison}]

  // Synchronisation UNIQUEMENT à l'initialisation et après « Remettre à
  // défaut » : une édition en cours (diff non vide) n'est jamais écrasée par
  // un refetch incident (focus…). Après un PUT réussi, le formulaire a déjà
  // les valeurs persistées — inutile de réécrire l'état (identité d'objet).
  // `form` est lu dans la closure : l'effet est recréé à chaque rendu, donc
  // la valeur lue à l'exécution est toujours la plus récente.
  useEffect(() => {
    const settings = settingsQuery.data?.settings
    if (!settings) return
    if (form === null || resetDemande.current) {
      resetDemande.current = false
      setForm(
        Object.fromEntries(
          Object.entries(CHAMPS).map(([cle, def]) => [
            cle,
            def.type === 'bool'
              ? Boolean(settings[cle]?.value)
              : String(settings[cle]?.value ?? ''),
          ]),
        ),
      )
    }
  }, [settingsQuery.data]) // eslint-disable-line react-hooks/exhaustive-deps

  // PUT du DIFF (une seule requête : validation backend en bloc, atomique).
  const enregistrer = useApiMutation({
    endpoint: '/api/v1/admin/settings',
    method: 'PUT',
    invalidateKeys: [['admin', 'settings'], ['admin', 'engine'], ['admin', 'stats']],
    mutationOptions: {
      onSuccess: (data) => {
        setErreursLocales([])
        setNotice({
          texte: `${data?.updated?.length ?? 0} réglage${
            (data?.updated?.length ?? 0) > 1 ? 's' : ''
          } enregistré${(data?.updated?.length ?? 0) > 1 ? 's' : ''} — appliqué à chaud (prochain tick / prochaine analyse).`,
        })
      },
      onError: () => setNotice(null),
    },
  })

  // « Remettre à défaut » du prompt : DELETE l'override DB → retour à la
  // valeur d'env/boot. Le formulaire suit le serveur (resetDemande).
  const remettrePrompt = useApiMutation({
    endpoint: '/api/v1/admin/settings/docia_prompt_system',
    method: 'DELETE',
    invalidateKeys: [['admin', 'settings'], ['admin', 'engine'], ['admin', 'stats']],
    mutationOptions: {
      onMutate: () => {
        resetDemande.current = true
        setNotice(null)
      },
      onSuccess: () => setNotice({ texte: 'Prompt système remis au défaut.' }),
      onError: () => {
        resetDemande.current = false
      },
    },
  })

  if (settingsQuery.isLoading || !form || !settings) {
    return (
      <section className="card">
        <h2>Réglages</h2>
        {settingsQuery.error ? (
          <div className="data-error">
            <span>Impossible de charger les réglages : {settingsQuery.error.message}</span>
            <button type="button" onClick={() => settingsQuery.refetch()}>
              Réessayer
            </button>
          </div>
        ) : (
          <p className="data-loading">Chargement des réglages…</p>
        )}
      </section>
    )
  }

  const modifiees = clesModifiees(form, settings)

  const envoie = () => {
    setNotice(null)
    // 1. Validation locale : raisons PAR CLÉ affichées avant le réseau.
    const defaillantes = modifiees
      .map((cle) => ({ cle, raison: valider(CHAMPS[cle], form[cle]) }))
      .filter((entree) => entree.raison)
    if (defaillantes.length > 0) {
      setErreursLocales(defaillantes)
      return
    }
    setErreursLocales([])
    // 2. PUT typé, clés modifiées uniquement (diff — jamais tout le formulaire).
    const corps = Object.fromEntries(
      modifiees.map((cle) => [cle, normalise(CHAMPS[cle], form[cle])]),
    )
    enregistrer.mutate(corps)
  }

  const champErreur = (cle) =>
    erreursLocales.find((entree) => entree.cle === cle)?.raison ?? null

  // Édition d'un champ : on efface son erreur de validation locale (elle se
  // réévaluera au prochain « Enregistrer »).
  const majChamp = (cle, valeur) => {
    setForm((precedent) => ({ ...precedent, [cle]: valeur }))
    setErreursLocales((precedentes) => precedentes.filter((e) => e.cle !== cle))
  }

  const rendreChamp = (cle) => {
    const def = CHAMPS[cle]
    const info = settings[cle] ?? {}
    const source = SOURCES[info.source] ?? SOURCES.default
    const erreurLocale = champErreur(cle)
    return (
      <div
        key={cle}
        className="hub-field"
        style={def.plein ? { gridColumn: '1 / -1' } : undefined}
      >
        <span className="hub-label" style={{ display: 'flex', gap: 'var(--hub-space-2)', alignItems: 'center', flexWrap: 'wrap' }}>
          {info.label ?? cle}
          <span className={`category-badge ${source.variante}`} title={`Source : ${info.source}`}>
            {source.texte}
          </span>
        </span>

        {def.type === 'bool' ? (
          <label className="hub-switch">
            <input
              type="checkbox"
              checked={Boolean(form[cle])}
              onChange={(event) => majChamp(cle, event.target.checked)}
            />
            <span style={{ color: 'var(--hub-color-text)', textTransform: 'none', fontWeight: 'var(--hub-font-weight-normal)' }}>
              {Boolean(form[cle]) ? 'Activé' : 'Désactivé'}
            </span>
          </label>
        ) : def.type === 'prompt' ? (
          <>
            <textarea
              className="hub-input"
              style={{
                fontFamily: 'var(--hub-font-mono)',
                fontSize: '0.8rem',
                minHeight: 180,
                padding: 'var(--hub-space-2)',
              }}
              value={form[cle]}
              maxLength={def.maxLen}
              onChange={(event) => majChamp(cle, event.target.value)}
            />
            <span style={{ color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
              {[...form[cle]].length.toLocaleString('fr-FR')} / {def.maxLen.toLocaleString('fr-FR')} caractères ·
              placeholders requis : {'{categories}'} et {'{fields}'}
            </span>
            <button
              type="button"
              className="hub-button hub-button-secondary hub-button--sm"
              disabled={remettrePrompt.isPending}
              onClick={() => remettrePrompt.mutate()}
              title="Supprime l'override DB — retour à la valeur d'env/boot"
            >
              <RotateCcw className="hub-icon" size={14} /> Remettre à défaut
            </button>
            <span style={{ color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
              La garde anti-hallucination reste active : les codes hors liste sont
              toujours rejetés, quel que soit le prompt.
            </span>
          </>
        ) : (
          <input
            className="hub-input"
            type={def.type === 'string' ? 'text' : 'number'}
            value={form[cle]}
            maxLength={def.maxLen || undefined}
            min={def.min}
            max={def.max}
            step={def.step}
            onChange={(event) => majChamp(cle, event.target.value)}
          />
        )}

        {/* Traçabilité (spec §5.5) + notes d'honnêteté + erreur locale. */}
        {info.source === 'db' && info.updated_by && (
          <span style={{ color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
            Modifié par {info.updated_by} le {formatDateTime(info.updated_at)}
          </span>
        )}
        {cle === 'docia_max_file_bytes' && (
          <span style={{ color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
            Hausse au-delà du plafond dur (~500 Mo) : redéploiement requis.
          </span>
        )}
        {erreurLocale && (
          <span style={{ color: 'var(--hub-color-danger)', fontSize: 'var(--hub-font-size-sm)' }}>
            {erreurLocale}
          </span>
        )}
      </div>
    )
  }

  return (
    <section className="card">
      <h2>Réglages</h2>

      <p style={{ color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
        Valeurs effectives du moteur. Source «&nbsp;défaut&nbsp;» = valeur code,
        «&nbsp;env&nbsp;» = lue de l&apos;environnement au boot, «&nbsp;DB&nbsp;» =
        override persistant (appliqué à chaud, sans redémarrage).
      </p>

      {notice && (
        <div className="hub-alert hub-alert-success" role="status">
          {notice.texte}
        </div>
      )}
      {erreursLocales.length > 0 && (
        <div className="hub-alert hub-alert-danger" role="alert">
          <div>
            Réglages invalides (rien n&apos;a été envoyé) :
            <ul style={{ margin: 'var(--hub-space-2) 0 0', paddingLeft: 'var(--hub-space-4)' }}>
              {erreursLocales.map(({ cle, raison }) => (
                <li key={cle}>
                  <strong>{settings[cle]?.label ?? cle}</strong> : {raison}
                </li>
              ))}
            </ul>
          </div>
        </div>
      )}
      {enregistrer.error && (
        <div className="hub-alert hub-alert-danger" role="alert">
          <div>
            Le serveur a refusé l&apos;enregistrement ({enregistrer.error.message}).
            La validation est en bloc : aucune clé n&apos;a été écrite. Corrigez les
            valeurs signalées puis réessayez — le motif précis par clé figure
            — le motif précis figure dans le message d&apos;erreur ci-dessus.
          </div>
        </div>
      )}
      {remettrePrompt.error && (
        <div className="hub-alert hub-alert-danger" role="alert">
          Remise au défaut impossible : {remettrePrompt.error.message}
        </div>
      )}

      {GROUPES.map((groupe) => (
        <div key={groupe}>
          <h3
            style={{
              fontSize: 'var(--hub-font-size-sm)',
              color: 'var(--hub-color-muted)',
              textTransform: 'uppercase',
              letterSpacing: '0.5px',
              margin: 'var(--hub-space-4) 0 var(--hub-space-2)',
            }}
          >
            {groupe}
          </h3>
          <div
            style={{
              display: 'grid',
              gridTemplateColumns: 'repeat(auto-fit, minmax(260px, 1fr))',
              gap: 'var(--hub-space-4)',
              alignItems: 'start',
            }}
          >
            {Object.entries(CHAMPS)
              .filter(([, def]) => def.groupe === groupe)
              .map(([cle]) => rendreChamp(cle))}
          </div>
        </div>
      ))}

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
        <button
          type="button"
          className="hub-button"
          disabled={modifiees.length === 0 || enregistrer.isPending}
          onClick={envoie}
          title="N'envoie que les champs modifiés (le serveur valide en bloc)"
        >
          {enregistrer.isPending
            ? 'Enregistrement…'
            : `Enregistrer${
                modifiees.length > 0 ? ` (${modifiees.length} modifié${modifiees.length > 1 ? 's' : ''})` : ''
              }`}
        </button>
        {modifiees.length > 0 && (
          <span style={{ color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
            {modifiees.map((cle) => settings[cle]?.label ?? cle).join(' · ')}
          </span>
        )}
      </div>
    </section>
  )
}
