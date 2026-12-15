// Helpers de formatage (dates FR) — port du lib/format.js ged-am (référence
// du parc), sous-ensemble utilisé par la console doc-ia. Aucune dépendance :
// Intl + helpers ISO. Les horodatages backend arrivent en rfc3339.

const dateTimeFmt = new Intl.DateTimeFormat('fr-FR', {
  dateStyle: 'short',
  timeStyle: 'short',
})

/// Horodatage rfc3339 → « 23/11/2026 14:05 » (null/absent → « — »).
export function formatDateTime(value) {
  if (!value) return '—'
  const date = new Date(value)
  return Number.isNaN(date.getTime()) ? '—' : dateTimeFmt.format(date)
}

const secondsFmt = new Intl.NumberFormat('fr-FR', {
  minimumFractionDigits: 1,
  maximumFractionDigits: 1,
})

/// Durée en secondes → format lisible FR, cohérent avec formatDateTime :
/// < 10 s → « 8,4 s » (une décimale, utile pour les appels LLM rapides) ;
/// 10–59 s → « 45 s » ; ≥ 1 min → « 2 min 5 s ». null/undefined/non
/// numérique → « — » (analyses non terminées : duration_secs absent).
export function formatDuration(secs) {
  if (secs === null || secs === undefined) return '—'
  const s = Number(secs)
  if (Number.isNaN(s)) return '—'
  if (s < 10) return `${secondsFmt.format(s)} s`
  const minutes = Math.floor(s / 60)
  if (minutes === 0) return `${Math.round(s)} s`
  const restes = Math.round(s - minutes * 60)
  // Retenue : 119,7 s → « 2 min 0 s » (jamais « 1 min 60 s »).
  if (restes === 60) return `${minutes + 1} min 0 s`
  return `${minutes} min ${restes} s`
}
