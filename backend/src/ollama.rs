// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Client Ollama + structuration de la sortie LLM (Task 5, plan
//! 2026-11-23-doc-ia-v0.1, spec §4.1) :
//!
//! - [`OllamaClient::chat_json`] : POST `{base_url}/api/chat` en JSON
//!   FORCÉ (`format: "json"` — le modèle ne peut pas dériver en prose,
//!   `stream: false`, température 0.1 pour des sorties reproductibles) ;
//!   timeout [`crate::config::Config::docia_llm_timeout_secs`] (généreux :
//!   premier appel à froid sur CPU) ; réseau/timeout/2xx illisible →
//!   [`OllamaError`] ;
//! - [`OllamaClient::list_models`] : GET `{base_url}/api/tags` (Task 9,
//!   route `/api/v1/models`) — noms des modèles installés, timeout court
//!   de sondage ;
//! - [`parse_llm_json`] : la sortie du modèle est INDOUVIÉE — un JSON non
//!   conforme donne un résultat vide (jamais de panic), et tout passe
//!   dans la garde anti-hallucination
//!   [`crate::validation::sanitize_result`] avant persistance.
//!
//! reqwest rustls (pas de native-tls) — aligné sur hub-client (contrat
//! Hub sortant, même matrice TLS).

use std::fmt;
use std::time::Duration;

use serde_json::{json, Value};

use crate::config::Config;
use crate::types::{AnalysisResult, Profile};
use crate::validation::sanitize_result;

/// Erreurs du client Ollama (réseau, timeout, statut HTTP, réponse
/// illisible) — Display français, jamais de panic.
#[derive(Debug)]
pub enum OllamaError {
    /// Serveur injoignable (connexion refusée, DNS, TLS…).
    Reseau(String),
    /// `DOCIA_LLM_TIMEOUT_SECS` dépassé (modèle à froid trop lent compris).
    Delai,
    /// Réponse HTTP hors 2xx (statut + corps pour le diagnostic).
    Statut(u16, String),
    /// Réponse 2xx mais illisible (JSON invalide, `message.content`
    /// absent ou contenu non-JSON malgré `format: "json"`).
    Reponse(String),
}

impl fmt::Display for OllamaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OllamaError::Reseau(detail) => write!(f, "Ollama injoignable : {detail}"),
            OllamaError::Delai => write!(f, "Ollama : timeout dépassé"),
            OllamaError::Statut(statut, corps) => {
                write!(f, "Ollama : statut HTTP {statut} — {}", corps.trim())
            }
            OllamaError::Reponse(detail) => write!(f, "Ollama : réponse illisible ({detail})"),
        }
    }
}

impl std::error::Error for OllamaError {}

/// Options LLM d'un appel (snapshot runtime — Task 4, spec §5.3) : le
/// modèle, le timeout, la température et la fenêtre de contexte sont lus
/// à chaque traitement.
#[derive(Debug, Clone)]
pub struct LlmOptions {
    pub model: String,
    pub timeout_secs: u64,
    pub temperature: f64,
    /// `num_ctx` Ollama (fix 0.8.1) : SANS lui, le défaut serveur (~2k
    /// tokens) rogne le prompt d'un gros document et la sortie JSON est
    /// coupée (« EOF while parsing ») → faux échecs retryables.
    pub num_ctx: u32,
}

/// Défaut `num_ctx` du chemin historique `chat_json` (fallback texte-seul
/// après 4xx vision — pas de snapshot runtime sous la main) : calé au
///-dessus du cap prompt par défaut (24 000 chars ≈ 6-7k tokens).
pub const NUM_CTX_DEFAUT: u32 = 16384;

/// Modèle chargé en mémoire Ollama (sonde `/api/ps`, Task 8) : nom + VRAM
/// occupée (octets) — l'onglet Moteur affiche le chargement réel du GPU.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedModel {
    pub name: String,
    pub size_vram: u64,
}

/// Parse le payload `/api/ps` d'Ollama (`{"models":[{"name","size_vram"}]}`)
/// — fonction pure, unit-testable sans serveur. Champs absents/non numériques
/// → entrée sautée (jamais de panic).
pub fn parse_loaded(enveloppe: &Value) -> Vec<LoadedModel> {
    enveloppe
        .get("models")
        .and_then(Value::as_array)
        .map(|models| {
            models
                .iter()
                .filter_map(|modele| {
                    let name = modele.get("name")?.as_str()?.to_string();
                    let size_vram = modele.get("size_vram")?.as_u64()?;
                    Some(LoadedModel { name, size_vram })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Client HTTP du service Ollama (réseau interne compose).
#[derive(Debug, Clone)]
pub struct OllamaClient {
    /// URL de base (défaut `http://ollama:11434`, spec §4.1).
    pub base_url: String,
    /// Modèle actif (défaut `docia-llm`, swappable sans code).
    pub model: String,
    /// Timeout des appels (`DOCIA_LLM_TIMEOUT_SECS`).
    pub timeout: Duration,
}

impl OllamaClient {
    pub fn new(base_url: String, model: String, timeout: Duration) -> OllamaClient {
        OllamaClient {
            base_url,
            model,
            timeout,
        }
    }

    /// Constructeur depuis la config DOCIA — appelé UNE SEULE FOIS à la
    /// construction du processeur [`crate::processor::TextV1`] (jamais par
    /// appel d'analyse, ruling 4 du dispatch Lot D).
    pub fn from_cfg(cfg: &Config) -> OllamaClient {
        OllamaClient::new(
            cfg.docia_ollama_url.clone(),
            cfg.docia_model.clone(),
            Duration::from_secs(cfg.docia_llm_timeout_secs),
        )
    }

    /// POST `/api/chat` en JSON forcé ; retourne le `message.content`
    /// du modèle PARSE en JSON (le contrat `format: "json"` d'Ollama
    /// garantit un contenu JSON — s'il ne l'est pas, c'est une erreur
    /// gardée [`OllamaError::Reponse`], jamais une panic). Options par
    /// défaut dérivées du client (compat tests : modèle/timeout du boot,
    /// température 0.1).
    pub async fn chat_json(&self, system: &str, user: &str) -> Result<Value, OllamaError> {
        self.chat_json_v(
            system,
            user,
            &[],
            &LlmOptions {
                model: self.model.clone(),
                timeout_secs: self.timeout.as_secs(),
                temperature: 0.1,
                num_ctx: NUM_CTX_DEFAUT,
            },
        )
        .await
    }

    /// Chat multimodal (v0.4, design 2026-11-30-docia-branchement-ged
    /// §4.2) : `images` = base64 DÉJÀ ENCODÉS, portés par le message user
    /// (contrat `/api/chat` d'Ollama : champ `images` au niveau du
    /// message). Vide → champ ABSENT du payload (contrat texte seul
    /// inchangé, zéro breakage des appels existants). `opts` = snapshot
    /// runtime (Task 4, plan 2026-12-01-console-admin) : modèle, timeout
    /// et température lus À CHAQUE appel (hot-reload) — plus de
    /// température littérale 0.1 (ancien `ollama.rs` v0.4.1).
    pub async fn chat_json_v(
        &self,
        system: &str,
        user: &str,
        images: &[String],
        opts: &LlmOptions,
    ) -> Result<Value, OllamaError> {
        let url = format!("{}/api/chat", self.base_url.trim_end_matches('/'));
        let mut message_user = json!({"role": "user", "content": user});
        if !images.is_empty() {
            message_user["images"] = json!(images);
        }
        let corps = json!({
            "model": opts.model,
            "messages": [
                {"role": "system", "content": system},
                message_user,
            ],
            // JSON forcé : sortie contrainte au schéma du prompt (spec §4.1).
            // num_ctx explicite (fix 0.8.1) : le défaut serveur (~2k) rogne
            // le prompt des gros documents → sortie JSON tronquée.
            "stream": false,
            "format": "json",
            "options": {"temperature": opts.temperature, "num_ctx": opts.num_ctx},
        });
        let http = reqwest::Client::builder()
            .no_proxy() // trafic interne compose — JAMAIS de proxy d'env
            .timeout(Duration::from_secs(opts.timeout_secs))
            .build()
            .map_err(|err| OllamaError::Reseau(err.to_string()))?;
        let reponse = http
            .post(&url)
            .json(&corps)
            .send()
            .await
            .map_err(|err| {
                if err.is_timeout() {
                    OllamaError::Delai
                } else {
                    OllamaError::Reseau(err.to_string())
                }
            })?;
        let statut = reponse.status();
        if !statut.is_success() {
            let corps = reponse.text().await.unwrap_or_default();
            return Err(OllamaError::Statut(statut.as_u16(), corps));
        }
        let enveloppe: Value = reponse
            .json()
            .await
            .map_err(|err| OllamaError::Reponse(err.to_string()))?;
        let contenu = enveloppe
            .get("message")
            .and_then(|message| message.get("content"))
            .and_then(|content| content.as_str())
            .ok_or_else(|| {
                OllamaError::Reponse(format!("champ message.content absent : {enveloppe}"))
            })?;
        serde_json::from_str(contenu)
            .map_err(|err| OllamaError::Reponse(format!("contenu non-JSON : {err}")))
    }

    /// GET `/api/ps` — modèles CHARGÉS en mémoire Ollama + VRAM (Task 8,
    /// plan 2026-12-01-console-admin, spec §5.4 onglet Moteur). Timeout
    /// COURT de sondage (miroir [`Self::list_models`]) ; toute erreur
    /// remonte en [`OllamaError`] : la route la traduit en `loaded: []`
    /// (statut, jamais une erreur HTTP).
    pub async fn list_loaded(&self) -> Result<Vec<LoadedModel>, OllamaError> {
        const SONDAGE_TIMEOUT: Duration = Duration::from_secs(5);
        let url = format!("{}/api/ps", self.base_url.trim_end_matches('/'));
        let http = reqwest::Client::builder()
            .no_proxy() // trafic interne compose — JAMAIS de proxy d'env
            .timeout(SONDAGE_TIMEOUT)
            .build()
            .map_err(|err| OllamaError::Reseau(err.to_string()))?;
        let reponse = http.get(&url).send().await.map_err(|err| {
            if err.is_timeout() {
                OllamaError::Delai
            } else {
                OllamaError::Reseau(err.to_string())
            }
        })?;
        let statut = reponse.status();
        if !statut.is_success() {
            let corps = reponse.text().await.unwrap_or_default();
            return Err(OllamaError::Statut(statut.as_u16(), corps));
        }
        let enveloppe: Value = reponse
            .json()
            .await
            .map_err(|err| OllamaError::Reponse(err.to_string()))?;
        Ok(parse_loaded(&enveloppe))
    }

    /// GET `/api/tags` — noms des modèles installés côté Ollama (route
    /// `/api/v1/models`, Task 9). Timeout COURT dédié au sondage : une
    /// santé ne doit jamais bloquer [`Self::timeout`] (le LLM, lui, attend
    /// le chargement à froid — spec §4.2). Toute erreur (réseau, timeout,
    /// statut, JSON) remonte en [`OllamaError`] : la route la traduit en
    /// `ollama_ok:false` (statut, PAS d'erreur HTTP).
    pub async fn list_models(&self) -> Result<Vec<String>, OllamaError> {
        const SONDAGE_TIMEOUT: Duration = Duration::from_secs(5);
        let url = format!("{}/api/tags", self.base_url.trim_end_matches('/'));
        let http = reqwest::Client::builder()
            .no_proxy() // trafic interne compose — JAMAIS de proxy d'env
            .timeout(SONDAGE_TIMEOUT)
            .build()
            .map_err(|err| OllamaError::Reseau(err.to_string()))?;
        let reponse = http.get(&url).send().await.map_err(|err| {
            if err.is_timeout() {
                OllamaError::Delai
            } else {
                OllamaError::Reseau(err.to_string())
            }
        })?;
        let statut = reponse.status();
        if !statut.is_success() {
            let corps = reponse.text().await.unwrap_or_default();
            return Err(OllamaError::Statut(statut.as_u16(), corps));
        }
        let enveloppe: Value = reponse
            .json()
            .await
            .map_err(|err| OllamaError::Reponse(err.to_string()))?;
        enveloppe
            .get("models")
            .and_then(Value::as_array)
            .map(|models| {
                models
                    .iter()
                    .filter_map(|modele| {
                        modele.get("name").and_then(Value::as_str).map(str::to_string)
                    })
                    .collect()
            })
            .ok_or_else(|| {
                OllamaError::Reponse(format!("réponse sans tableau 'models' : {enveloppe}"))
            })
    }
}

/// Le modèle actif est-il dans la liste chargée (`/api/ps`) ? Ollama
/// retourne des noms TAGGUÉS (`docia-llm:latest`) alors que le réglage
/// actif est souvent sans tag (`docia-llm`, alias compose) — comparaison
/// stricte OU sur la partie sans tag. Partagé : retry conditionnel
/// timeout (processor.rs) et sonde du breaker (worker.rs), plan 2026-12-14.
pub fn modele_present(loaded: &[LoadedModel], actif: &str) -> bool {
    loaded
        .iter()
        .any(|m| m.name == actif || m.name.split(':').next() == Some(actif))
}

/// Variante noms simples (`/api/tags`, sonde du breaker — Task 6, plan
/// 2026-12-14) : même règle de tag (`docia-llm` ≡ `docia-llm:latest`).
pub fn nom_present(installed: &[String], actif: &str) -> bool {
    installed
        .iter()
        .any(|n| n == actif || n.split(':').next() == Some(actif))
}

/// Parse la sortie LLM en [`AnalysisResult`] — parse GARDÉ : un JSON non
/// conforme au schéma attendu ne casse rien (`unwrap_or_default`, résultat
/// vide = aucune proposition) et le résultat passe systématiquement dans
/// la garde anti-hallucination (`sanitize_result`) : codes hors liste
/// rejetés + warnings, seuls les champs demandés survivent, dates non ISO
/// invalidées.
pub fn parse_llm_json(valeur: Value, profile: &Profile) -> AnalysisResult {
    // Le LLM peut omettre des clés (typiquement `warnings`, absent du
    // prompt-réponse attendu) : on ne lui fait JAMAIS confiance pour la
    // FORME non plus — clés absentes → défauts vides avant désérialisation
    // (sinon from_value échouerait en bloc et perdrait des propositions
    // valides ; un LLM honnête mais bavard ne doit pas être pénalisé).
    let mut valeur = valeur;
    if let Some(objet) = valeur.as_object_mut() {
        objet
            .entry("classification".to_string())
            .or_insert_with(|| Value::Array(Vec::new()));
        objet
            .entry("fields".to_string())
            .or_insert_with(|| json!({}));
        objet
            .entry("warnings".to_string())
            .or_insert_with(|| Value::Array(Vec::new()));
    }
    let resultat: AnalysisResult = serde_json::from_value(valeur).unwrap_or_default();
    sanitize_result(resultat, profile)
}
