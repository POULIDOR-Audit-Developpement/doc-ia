// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Types métier DOCIA (Task 2, plan 2026-11-23-doc-ia-v0.1) :
//! - profil envoyé par l'app appelante (taxonomie fermée — spec §5) ;
//! - résultat d'analyse produit par un processeur (spec §5/§6.2), objet de
//!   la garde anti-hallucination [`crate::validation::sanitize_result`] ;
//! - statuts d'une analyse, sérialisés en lowercase (colonne `status`).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Profil (entrée, POST /api/v1/analyses — multipart field `profile`)
// ---------------------------------------------------------------------------

/// Catégorie de la taxonomie de l'app appelante (liste FERMÉE : toute
/// catégorie renvoyée par le LLM hors de cette liste est rejetée).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct CategorySpec {
    pub code: String,
    pub label: String,
    pub description: Option<String>,
}

/// Type d'un champ demandé — sérialisé lowercase (`"text"` | `"date"`,
/// spec §5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldType {
    Text,
    Date,
}

/// Champ demandé (`type` est le nom JSON du spec §5).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct FieldSpec {
    pub name: String,
    #[serde(rename = "type")]
    pub ftype: FieldType,
    pub description: Option<String>,
}

/// Profil complet d'une analyse : catégories + champs + locale optionnelle.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Profile {
    pub categories: Vec<CategorySpec>,
    pub fields: Vec<FieldSpec>,
    pub locale: Option<String>,
}

// ---------------------------------------------------------------------------
// Résultat d'analyse (sortie processeur → JSONB `analyses.result`)
// ---------------------------------------------------------------------------

/// Suggestion de classification : code + confiance auto-déclarée
/// (indicative, non calibrée — spec §5) + alternatives.
///
/// `#[serde(default)]` sur TOUS les champs (v0.4.1, bug prod 30/11) :
/// un LLM omet fréquemment `alternates` (et parfois `confidence`) —
/// sans default, `from_value` échouait EN BLOC et l'analyse perdait
/// silencieusement sa classification ET tous ses champs (Observation
/// réelle : classification facture 0.9 + 6 champs remplis → résultat
/// vide). Un champ omis devient un défaut inoffensif que la garde
/// `sanitize_result` juge normalement (code "" hors liste → rejeté
/// + warning).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Suggestion {
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub confidence: f64,
    #[serde(default)]
    pub alternates: Vec<Alternate>,
}

/// Alternative de classification (2e choix du modèle) — champs
/// facultatifs (miroir [`Suggestion`], v0.4.1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Alternate {
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub confidence: f64,
}

/// Valeur suggérée pour un champ demandé — `None` = abstention du modèle
/// (ou invalidation par la garde anti-hallucination). `confidence`
/// facultative (v0.4.1 — miroir [`Suggestion`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FieldSuggestion {
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub confidence: f64,
}

/// Résultat complet d'une analyse : classification, champs suggérés,
/// warnings (du processeur ET de la garde anti-hallucination). `Default`
/// = propositions vides (cas `texte_insuffisant` : rien n'est inventé).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct AnalysisResult {
    pub classification: Vec<Suggestion>,
    pub fields: HashMap<String, FieldSuggestion>,
    pub warnings: Vec<String>,
}

// ---------------------------------------------------------------------------
// Statut d'une analyse (colonne `analyses.status`, lowercase en base)
// ---------------------------------------------------------------------------

/// Cycle de vie d'une analyse — sérialisé/désérialisé en lowercase
/// (miroir du CHECK SQL `status IN ('pending','running','done','error',
/// 'skipped','cancelled')`, migrations 100 + 120).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResultStatus {
    Pending,
    Running,
    Done,
    Error,
    Skipped,
    /// Annulée par l'utilisateur (route cancel — plan 2026-12-14) :
    /// état final à part entière, distinct de `Skipped` (format non
    /// analysable) et de `Error` (incident IA).
    Cancelled,
}

impl ResultStatus {
    /// Forme texte canonique (bind SQL, logs) — identique à la sérialisation
    /// serde lowercase.
    pub fn as_str(&self) -> &'static str {
        match self {
            ResultStatus::Pending => "pending",
            ResultStatus::Running => "running",
            ResultStatus::Done => "done",
            ResultStatus::Error => "error",
            ResultStatus::Skipped => "skipped",
            ResultStatus::Cancelled => "cancelled",
        }
    }
}
