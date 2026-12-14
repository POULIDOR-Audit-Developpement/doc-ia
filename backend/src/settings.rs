// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Réglages runtime doc-ia (Task 2, plan 2026-12-01-console-admin, spec
//! §5.2) — le sous-ensemble PILOTABLE de la configuration, distinct de
//! [`crate::config::Config`] (défauts boot, env uniquement, inchangé) :
//!
//! - [`RuntimeSettings`] : le snapshot mémoire (15 champs typés) ;
//! - [`CATALOG`] : le catalogue des clés pilotables (type, plage, libellé) —
//!   source unique pour la validation [`validate_value`] ET l'UI Réglages
//!   (le GET console restitue `label`) ;
//! - [`PROMPT_SYSTEM_DEFAULT`] : template système par défaut — le texte
//!   exact de l'ancien `build_prompt` (`prompt.rs` v0.4.1) avec les
//!   placeholders `{categories}` / `{fields}` aux emplacements des listes
//!   rendues. Le prompt reste ÉDITABLE (réglage `docia_prompt_system`) mais
//!   la garde anti-hallucination (`crate::validation`) s'applique toujours :
//!   éditer le prompt ne permet jamais de citer hors liste.
//!
//! Plages de validation = spec §5.2 (copiées telles quelles dans
//! [`CATALOG`]) ; un prompt sans les deux placeholders est REFUSÉ (le
//! moteur perdrait la liste fermée — voir le test
//! `template_sans_placeholder_refuse`).

use serde_json::{json, Value};

use crate::config::Config;

use std::collections::BTreeMap;
use std::sync::Arc;

// ---------------------------------------------------------------------------
// Template système par défaut — l'ancien prompt statique, placeholders mis
// à la place des listes rendues (byte-identique après rendu, cf. tests).
// ---------------------------------------------------------------------------

pub const PROMPT_SYSTEM_DEFAULT: &str = "Tu es un assistant documentaire pour la GED du parc POULIDOR : \
     tu classes des documents et tu extrait les champs demandés.\n\n\
     Catégories possibles (liste FERMÉE — n'utilise JAMAIS un code hors de cette liste, même s'il te semble pertinent) :\n{categories}\n\
     Champs à extraire :\n{fields}\n\
     Consignes :\n\
     - Réponds UNIQUEMENT en JSON valide : UN SEUL objet racine avec DEUX clés \
     \"classification\" et \"fields\", exactement ce schéma : \
     {\"classification\":[{\"code\":\"<code>\"|null,\"confidence\":<0.0-1.0>,\
     \"alternates\":[{\"code\":\"<code>\",\"confidence\":<0.0-1.0>}]}],\
     \"fields\":{\"<nom>\":{\"value\":\"<valeur>\"|null,\"confidence\":<0.0-1.0>}}} ;\n\
     - les codes (principal, alternates) viennent EXCLUSIVEMENT de la liste fermée ci-dessus ;\n\
     - si tu n'es pas certain d'une catégorie, réponds \"code\": null avec confidence ≤ 0.3 ;\n\
     - si un champ est introuvable dans le texte, réponds \"value\": null ;\n\
     - les champs de type Date sont au format YYYY-MM-DD (sinon null) ;\n\
     - n'invente jamais de contenu absent du document.\n\
     \n\
     Exemple de réponse attendue (FORMAT SEUL — ne recopie JAMAIS les \
     valeurs de l'exemple, uniquement la structure) :\n\
     {\"classification\":[{\"code\":\"contrat\",\"confidence\":0.9,\
     \"alternates\":[{\"code\":\"contrat\",\"confidence\":0.5}]}],\
     \"fields\":{\"titre\":{\"value\":\"Contrat de travail\",\"confidence\":0.8}}}\n";

// ---------------------------------------------------------------------------
// Catalogue des clés pilotables — type, plage, libellé (UI Réglages).
// ---------------------------------------------------------------------------

/// Type d'une clé pilotable (validation [`validate_value`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingKind {
    /// Entier (usize/u64/u32 selon le champ, borné par la plage).
    Int,
    /// Flottant (température).
    Float,
    /// Chaîne non vide, bornée par `max_len`.
    Str,
    /// Booléen strict (pas de coercion de chaîne).
    Bool,
}

/// Définition d'une clé pilotable — plages = spec §5.2, copiées telles quelles.
#[derive(Debug, Clone, Copy)]
pub struct SettingDef {
    pub key: &'static str,
    pub kind: SettingKind,
    /// Borne basse (Int/Float) — ignorée pour Str/Bool.
    pub min: f64,
    /// Borne haute (Int/Float) — ignorée pour Str/Bool.
    pub max: f64,
    /// Longueur maximale (Str) — ignorée sinon.
    pub max_len: usize,
    /// Libellé UI (restauré par le GET console, spec §6.1).
    pub label: &'static str,
}

/// Les 18 clés pilotables (spec §5.2 + plans 2026-12-14 — ordre = groupes
/// UI : analyse, moteur LLM, extraction & OCR, rétention & limites).
pub const CATALOG: &[SettingDef] = &[
    SettingDef { key: "docia_max_concurrent_analyses", kind: SettingKind::Int, min: 1.0, max: 8.0, max_len: 0, label: "Analyses simultanées max" },
    SettingDef { key: "docia_worker_enabled", kind: SettingKind::Bool, min: 0.0, max: 0.0, max_len: 0, label: "Worker activé" },
    SettingDef { key: "docia_analysis_budget_secs", kind: SettingKind::Int, min: 60.0, max: 1800.0, max_len: 0, label: "Budget d'analyse (s)" },
    SettingDef { key: "docia_prompt_max_chars", kind: SettingKind::Int, min: 1000.0, max: 200000.0, max_len: 0, label: "Texte max envoyé au LLM (caractères)" },
    SettingDef { key: "docia_llm_num_ctx", kind: SettingKind::Int, min: 512.0, max: 32768.0, max_len: 0, label: "Fenêtre de contexte LLM (num_ctx)" },
    SettingDef { key: "docia_model", kind: SettingKind::Str, min: 0.0, max: 0.0, max_len: 128, label: "Modèle Ollama actif" },
    SettingDef { key: "docia_temperature", kind: SettingKind::Float, min: 0.0, max: 1.0, max_len: 0, label: "Température LLM" },
    SettingDef { key: "docia_llm_timeout_secs", kind: SettingKind::Int, min: 10.0, max: 900.0, max_len: 0, label: "Timeout LLM (s)" },
    SettingDef { key: "docia_prompt_system", kind: SettingKind::Str, min: 0.0, max: 0.0, max_len: 10_000, label: "Prompt système (template)" },
    SettingDef { key: "docia_ocr_lang", kind: SettingKind::Str, min: 0.0, max: 0.0, max_len: 16, label: "Langue OCR" },
    SettingDef { key: "docia_ocr_dpi", kind: SettingKind::Int, min: 72.0, max: 600.0, max_len: 0, label: "DPI OCR" },
    SettingDef { key: "docia_vision_dpi", kind: SettingKind::Int, min: 72.0, max: 300.0, max_len: 0, label: "DPI vision (1re page)" },
    SettingDef { key: "docia_scan_threshold_chars", kind: SettingKind::Int, min: 0.0, max: 2000.0, max_len: 0, label: "Seuil scan OCR (caractères)" },
    SettingDef { key: "docia_text_page_timeout_secs", kind: SettingKind::Int, min: 5.0, max: 120.0, max_len: 0, label: "Timeout extraction par page (s)" },
    SettingDef { key: "docia_min_text_chars", kind: SettingKind::Int, min: 0.0, max: 10_000.0, max_len: 0, label: "Texte minimal utile (caractères)" },
    SettingDef { key: "docia_text_max_bytes", kind: SettingKind::Int, min: 100_000.0, max: 10_485_760.0, max_len: 0, label: "Texte max stocké (octets)" },
    SettingDef { key: "docia_max_file_bytes", kind: SettingKind::Int, min: 1_048_576.0, max: 524_288_000.0, max_len: 0, label: "Taille max fichier (octets)" },
    SettingDef { key: "docia_result_retention_days", kind: SettingKind::Int, min: 1.0, max: 3650.0, max_len: 0, label: "Rétention résultats (jours)" },
];

// ---------------------------------------------------------------------------
// Snapshot mémoire
// ---------------------------------------------------------------------------

/// Réglages runtime actifs (snapshot lisible sans lock — voir
/// [`crate::state::AppState::settings_snapshot`]). `Clone` : chaque
/// tick/handler clone SA copie, jamais de guard across `.await`.
#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeSettings {
    pub docia_max_concurrent_analyses: usize,
    /// Budget wall-clock d'UN passage du pipeline (extraction + LLM +
    /// éventuel retry conditionnel timeout) — dépassé → `Fatal`
    /// `budget_depasse` (plan 2026-12-14, design §C ; défaut 450 s :
    /// l'arithmétique cold-start tient dedans, les extractions OCR
    /// interminables sont coupées).
    pub docia_analysis_budget_secs: u64,
    /// Cap du texte envoyé au LLM (fix 0.8.1) : au-delà, le texte est
    /// tronqué pour le PROMPT seul (le texte persisté reste complet) —
    /// sans cap, la sortie JSON du modèle est tronquée sur les gros docs.
    pub docia_prompt_max_chars: usize,
    /// `num_ctx` Ollama : calé AU-DESSUS du cap prompt (24k chars ≈ 6-7k
    /// tokens + système + image vision « rentrent » dans 16384).
    pub docia_llm_num_ctx: u32,
    pub docia_result_retention_days: u64,
    pub docia_llm_timeout_secs: u64,
    pub docia_text_page_timeout_secs: u64,
    pub docia_min_text_chars: usize,
    pub docia_text_max_bytes: usize,
    pub docia_max_file_bytes: u64,
    pub docia_model: String,
    /// Codé en dur à 0.1 jusqu'ici (`ollama.rs` v0.4.1) — pilotable en v0.5.
    pub docia_temperature: f64,
    /// Template avec `{categories}`/`{fields}` (défaut [`PROMPT_SYSTEM_DEFAULT`]).
    pub docia_prompt_system: String,
    /// Constante "fra" jusqu'ici (`extraction.rs` v0.4.1) — pilotable en v0.5.
    pub docia_ocr_lang: String,
    /// Constante 300 dpi jusqu'ici (`extraction.rs` v0.4.1).
    pub docia_ocr_dpi: u32,
    /// Constante 100 dpi jusqu'ici (`extraction.rs` v0.4.1).
    pub docia_vision_dpi: u32,
    /// Constante 20 caractères jusqu'ici (`extraction.rs` v0.4.1).
    pub docia_scan_threshold_chars: usize,
    /// Env `DOCIA_WORKER_ENABLED` reste l'interrupteur MAÎTRE au boot ;
    /// ce flag est la pause/reprise RUNTIME (tick du worker).
    pub docia_worker_enabled: bool,
}

impl RuntimeSettings {
    /// Snapshot par défaut depuis la config boot (env) — les clés nouvelles
    /// (température, OCR…) ont leur défaut codé ici, MIROR des constantes
    /// déplacées (`extraction.rs`/`ollama.rs` v0.4.1).
    pub fn from_config(cfg: &Config) -> RuntimeSettings {
        RuntimeSettings {
            docia_max_concurrent_analyses: cfg.docia_max_concurrent_analyses,
            // Clé nouvelle (plan 2026-12-14) : défaut codé, pas d'env —
            // miroir des autres clés nouvelles (temperature, worker_enabled).
            docia_analysis_budget_secs: 450,
            docia_prompt_max_chars: 24_000,
            docia_llm_num_ctx: 16_384,
            docia_result_retention_days: cfg.docia_result_retention_days,
            docia_llm_timeout_secs: cfg.docia_llm_timeout_secs,
            docia_text_page_timeout_secs: cfg.docia_text_page_timeout_secs,
            docia_min_text_chars: cfg.docia_min_text_chars,
            docia_text_max_bytes: cfg.docia_text_max_bytes,
            docia_max_file_bytes: cfg.docia_max_file_bytes,
            docia_model: cfg.docia_model.clone(),
            docia_temperature: 0.1,
            docia_prompt_system: PROMPT_SYSTEM_DEFAULT.to_string(),
            docia_ocr_lang: "fra".to_string(),
            docia_ocr_dpi: 300,
            docia_vision_dpi: 100,
            docia_scan_threshold_chars: 20,
            docia_worker_enabled: true,
        }
    }

    /// Valeur d'une clé pilotable en JSON (None = clé inconnue du CATALOG).
    pub fn get_json(&self, key: &str) -> Option<Value> {
        match key {
            "docia_max_concurrent_analyses" => Some(json!(self.docia_max_concurrent_analyses)),
            "docia_worker_enabled" => Some(json!(self.docia_worker_enabled)),
            "docia_analysis_budget_secs" => Some(json!(self.docia_analysis_budget_secs)),
            "docia_prompt_max_chars" => Some(json!(self.docia_prompt_max_chars)),
            "docia_llm_num_ctx" => Some(json!(self.docia_llm_num_ctx)),
            "docia_model" => Some(json!(self.docia_model)),
            "docia_temperature" => Some(json!(self.docia_temperature)),
            "docia_llm_timeout_secs" => Some(json!(self.docia_llm_timeout_secs)),
            "docia_prompt_system" => Some(json!(self.docia_prompt_system)),
            "docia_ocr_lang" => Some(json!(self.docia_ocr_lang)),
            "docia_ocr_dpi" => Some(json!(self.docia_ocr_dpi)),
            "docia_vision_dpi" => Some(json!(self.docia_vision_dpi)),
            "docia_scan_threshold_chars" => Some(json!(self.docia_scan_threshold_chars)),
            "docia_text_page_timeout_secs" => Some(json!(self.docia_text_page_timeout_secs)),
            "docia_min_text_chars" => Some(json!(self.docia_min_text_chars)),
            "docia_text_max_bytes" => Some(json!(self.docia_text_max_bytes)),
            "docia_max_file_bytes" => Some(json!(self.docia_max_file_bytes)),
            "docia_result_retention_days" => Some(json!(self.docia_result_retention_days)),
            _ => None,
        }
    }

    /// Affecte une clé après validation ([`validate_value`]) — refus =
    /// AUCUNE mutation (atomicité par clé ; l'atomicité du PUT en bloc est
    /// le fait de la route, Task 8).
    pub fn set_json(&mut self, key: &str, value: &Value) -> Result<(), String> {
        let norm = validate_value(key, value)?;
        match key {
            "docia_max_concurrent_analyses" => {
                self.docia_max_concurrent_analyses = norm.as_u64().unwrap_or(1) as usize
            }
            "docia_worker_enabled" => self.docia_worker_enabled = norm.as_bool().unwrap_or(true),
            "docia_analysis_budget_secs" => {
                self.docia_analysis_budget_secs = norm.as_u64().unwrap_or(450)
            }
            "docia_prompt_max_chars" => {
                self.docia_prompt_max_chars = norm.as_u64().unwrap_or(24_000) as usize
            }
            "docia_llm_num_ctx" => self.docia_llm_num_ctx = norm.as_u64().unwrap_or(16_384) as u32,
            "docia_model" => self.docia_model = norm.as_str().unwrap_or_default().to_string(),
            "docia_temperature" => self.docia_temperature = norm.as_f64().unwrap_or(0.1),
            "docia_llm_timeout_secs" => self.docia_llm_timeout_secs = norm.as_u64().unwrap_or(180),
            "docia_prompt_system" => {
                self.docia_prompt_system = norm.as_str().unwrap_or_default().to_string()
            }
            "docia_ocr_lang" => self.docia_ocr_lang = norm.as_str().unwrap_or("fra").to_string(),
            "docia_ocr_dpi" => self.docia_ocr_dpi = norm.as_u64().unwrap_or(300) as u32,
            "docia_vision_dpi" => self.docia_vision_dpi = norm.as_u64().unwrap_or(100) as u32,
            "docia_scan_threshold_chars" => {
                self.docia_scan_threshold_chars = norm.as_u64().unwrap_or(20) as usize
            }
            "docia_text_page_timeout_secs" => {
                self.docia_text_page_timeout_secs = norm.as_u64().unwrap_or(30)
            }
            "docia_min_text_chars" => self.docia_min_text_chars = norm.as_u64().unwrap_or(200) as usize,
            "docia_text_max_bytes" => {
                self.docia_text_max_bytes = norm.as_u64().unwrap_or(2_097_152) as usize
            }
            "docia_max_file_bytes" => self.docia_max_file_bytes = norm.as_u64().unwrap_or(52_428_800),
            "docia_result_retention_days" => {
                self.docia_result_retention_days = norm.as_u64().unwrap_or(90)
            }
            _ => return Err(format!("clé inconnue : {key}")),
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Persistance + snapshot (Task 3, plan 2026-12-01-console-admin, spec §5.2)
// — table `app_settings` (migration 110) : overrides au-dessus des défauts
// env. Source de vérité = cfg boot + rows DB ; `apply_db_overrides`
// RECONSTRUIT toujours le snapshot complet (idempotent).
// ---------------------------------------------------------------------------

/// Upsert d'un override (PUT settings, Task 8 — la validation a déjà eu
/// lieu ; `updated_by` = sub du token admin). `E` générique (pool OU
/// transaction) : M-1 (revue mineurs) — les upserts d'un PUT passent dans
/// UNE transaction (échec DB = PUT sans aucune écriture partielle).
pub async fn upsert_setting<'e, E>(
    conn: E,
    key: &str,
    value: &Value,
    updated_by: &str,
) -> Result<(), sqlx::Error>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    sqlx::query(
        "INSERT INTO app_settings (key, value, updated_by) VALUES ($1, $2::jsonb, $3) \
         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, \
         updated_by = EXCLUDED.updated_by, updated_at = NOW()",
    )
    .bind(key)
    .bind(value)
    .bind(updated_by)
    .execute(conn)
    .await
    .map(|_| ())
}

/// Suppression d'un override (reset « remettre à défaut » — le défaut env
/// reprend la main au prochain rebuild du snapshot).
pub async fn delete_setting(pool: &sqlx::PgPool, key: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM app_settings WHERE key = $1")
        .bind(key)
        .execute(pool)
        .await
        .map(|_| ())
}

/// Rebuild COMPLET du snapshot depuis la cfg boot + overrides DB (idempotent
/// — aucune dérive incrémentale). Retourne le nombre d'overrides appliqués.
/// Une row illisible/hors plage (ne doit pas arriver : le PUT valide) est
/// sautée avec un log warn — jamais de blocage du moteur.
/// Ruling Task 8 : l'ajustement du SEMAPHORE est fait ICI (diff contre
/// l'ANCIENNE cible du snapshot, la seule qui reflète les permis actuels) —
/// au boot ancien==nouveau (diff nul), au PUT le diff est exact, et aucun
/// appelant ne peut oublier l'ajustement.
pub async fn apply_db_overrides(state: &Arc<crate::state::AppState>) -> Result<usize, sqlx::Error> {
    let ancien = state.settings_snapshot();
    let rows: Vec<(String, Value)> =
        sqlx::query_as("SELECT key, value FROM app_settings ORDER BY key")
            .fetch_all(state.pool())
            .await?;
    let mut snapshot = RuntimeSettings::from_config(&state.cfg);
    let mut appliques = 0usize;
    for (key, value) in rows {
        match snapshot.set_json(&key, &value) {
            Ok(()) => appliques += 1,
            Err(err) => tracing::warn!(
                "⚠️ Override DB ignoré ({key}) : {err} — le défaut boot s'applique"
            ),
        }
    }
    let ancienne_cible = ancien.docia_max_concurrent_analyses.max(1);
    let nouvelle_cible = snapshot.docia_max_concurrent_analyses.max(1);
    if nouvelle_cible > ancienne_cible {
        state.semaphore.add_permits(nouvelle_cible - ancienne_cible);
    } else if nouvelle_cible < ancienne_cible {
        state.semaphore.forget_permits(ancienne_cible - nouvelle_cible);
    }
    if nouvelle_cible != ancienne_cible {
        tracing::info!(
            "⚙️ Concurrence : {ancienne_cible} → {nouvelle_cible} analyse(s) simultanée(s)"
        );
    }
    state.store_settings(snapshot);
    Ok(appliques)
}

/// Réconciliation paresseuse (spec §5.2) : no-op si le flag est bas ;
/// sinon retente `apply_db_overrides` — succès → flag baissé + `info!`,
/// échec (DB encore absente) → warn, flag RESTE levé (retenté au prochain
/// tick du worker / GET settings, jusqu'à convergence).
pub async fn reconcile_if_degraded(state: &Arc<crate::state::AppState>) {
    use std::sync::atomic::Ordering;
    if !state.settings_degraded.load(Ordering::Relaxed) {
        return;
    }
    match apply_db_overrides(state).await {
        Ok(n) => {
            state.settings_degraded.store(false, Ordering::Relaxed);
            tracing::info!(
                "🧰 Réglages runtime réconciliés avec la DB ({n} override(s)) — mode dégradé levé"
            );
        }
        Err(err) => {
            tracing::warn!(
                "⚠️ Réconciliation des réglages impossible (DB injoignable ?) — flag maintenu : {err}"
            );
        }
    }
}

/// Shape du GET `/api/v1/admin/settings` (spec §5.4 + ruling pré-flight :
/// `label` par clé, consommé par l'UI Réglages) :
/// `{"settings": {<key> : {value, source, label, updated_by?, updated_at?}},
///   "defaults": {<key> : value}}`.
/// `source` : `"db"` (row présente — la valeur DB EST celle du snapshot
/// après apply), `"env"` (diffère du défaut code : lue de l'env au boot),
/// `"default"` (égale au défaut code).
pub async fn read_settings_state(
    pool: &sqlx::PgPool,
    cfg: &Config,
) -> Result<Value, sqlx::Error> {
    // Défauts CODE (env vide) — la base de comparaison pour "default"/"env".
    let defaults = RuntimeSettings::from_config(&Config::from_map(&BTreeMap::new()));
    let snapshot = RuntimeSettings::from_config(cfg);
    let rows: Vec<(String, Value, String, chrono::DateTime<chrono::Utc>)> =
        sqlx::query_as(
            "SELECT key, value, updated_by, updated_at FROM app_settings ORDER BY key",
        )
        .fetch_all(pool)
        .await?;
    let mut overrides: std::collections::HashMap<&str, (&Value, &str, chrono::DateTime<chrono::Utc>)> =
        std::collections::HashMap::new();
    for (key, value, updated_by, updated_at) in &rows {
        overrides.insert(key.as_str(), (value, updated_by.as_str(), *updated_at));
    }

    let mut settings = serde_json::Map::new();
    let mut defaults_map = serde_json::Map::new();
    for def in CATALOG {
        let default_value = defaults.get_json(def.key).unwrap_or(Value::Null);
        let valeur_snapshot = snapshot.get_json(def.key).unwrap_or(Value::Null);
        let (valeur, source) = match overrides.get(def.key) {
            Some((v, _, _)) => ((*v).clone(), "db"),
            None if valeur_snapshot == default_value => (valeur_snapshot, "default"),
            None => (valeur_snapshot, "env"),
        };
        let mut entry = serde_json::Map::new();
        entry.insert("value".into(), valeur);
        entry.insert("source".into(), json!(source));
        entry.insert("label".into(), json!(def.label));
        if let Some((_, updated_by, updated_at)) = overrides.get(def.key) {
            entry.insert("updated_by".into(), json!(updated_by));
            entry.insert("updated_at".into(), json!(updated_at.to_rfc3339()));
        }
        settings.insert(def.key.to_string(), Value::Object(entry));
        defaults_map.insert(def.key.to_string(), default_value);
    }
    Ok(json!({ "settings": Value::Object(settings), "defaults": Value::Object(defaults_map) }))
}

// ---------------------------------------------------------------------------
// Validation — plages du CATALOG, coerce JSON → valeur normalisée.
// ---------------------------------------------------------------------------

/// Valide ET normalise une valeur pour une clé du [`CATALOG`] :
/// - clé inconnue → Err ;
/// - Int : JSON entier dans `[min, max]` ;
/// - Float : JSON flottant fini dans `[min, max]` ;
/// - Str : JSON chaîne non vide, `chars().count() <= max_len` ; pour le
///   prompt (`docia_prompt_system`) : `{categories}` ET `{fields}` requis ;
/// - Bool : JSON booléen STRICT (pas de coercion "oui"/1).
///
/// Retourne la valeur normalisée (type JSON conservé).
pub fn validate_value(key: &str, value: &Value) -> Result<Value, String> {
    let def = CATALOG
        .iter()
        .find(|d| d.key == key)
        .ok_or_else(|| format!("clé inconnue : {key}"))?;
    match def.kind {
        SettingKind::Int => {
            let v = value
                .as_i64()
                .ok_or_else(|| format!("{key} : entier attendu"))?;
            if (v as f64) < def.min || (v as f64) > def.max {
                return Err(format!("{key} : hors plage [{}, {}]", def.min, def.max));
            }
            Ok(json!(v))
        }
        SettingKind::Float => {
            let v = value
                .as_f64()
                .ok_or_else(|| format!("{key} : nombre attendu"))?;
            if !v.is_finite() || v < def.min || v > def.max {
                return Err(format!("{key} : hors plage [{}, {}]", def.min, def.max));
            }
            Ok(json!(v))
        }
        SettingKind::Str => {
            let v = value
                .as_str()
                .ok_or_else(|| format!("{key} : chaîne attendue"))?;
            if v.is_empty() {
                return Err(format!("{key} : chaîne vide refusée"));
            }
            if v.chars().count() > def.max_len {
                return Err(format!("{key} : {} caractères max", def.max_len));
            }
            if key == "docia_prompt_system"
                && (!v.contains("{categories}") || !v.contains("{fields}"))
            {
                return Err(format!(
                    "{key} : le template doit contenir {{categories}} et {{fields}}"
                ));
            }
            Ok(json!(v))
        }
        SettingKind::Bool => {
            let v = value
                .as_bool()
                .ok_or_else(|| format!("{key} : booléen attendu"))?;
            Ok(json!(v))
        }
    }
}
