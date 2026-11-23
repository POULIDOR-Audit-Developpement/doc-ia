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
