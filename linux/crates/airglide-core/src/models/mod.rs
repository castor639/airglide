//! Provider definitions, model profiles, the profile library and XDG persistence
//! (`Client.swift` `Provider`/`Settings`, `Models.swift`, `Preferences.swift`).

pub mod profile_setup;
pub mod store;

use chrono::{DateTime, Utc};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub use crate::actions::ActionPace;
use crate::error::UserIssue;
use crate::providers::catalog::{
    CapabilityProvenance, CatalogDiscoveryStatus, ModelCapabilities, ModelCatalog, ModelPace,
    ModelRecommendation, ModelSpec, ProbeResult,
};
pub use profile_setup::{DiscoveryState, ProbeRunState, ProfileSetup};
pub use store::{ConfigStore, KeyMemory, Preferences};

/// LLM backends. Raw values are persisted and are part of the Secret Service account name.
///
/// Swift parity: `Demo` = `.demo`, `OpenAICompatible` = `.chat`, `LocalProcess` = `.tools`
/// (the local text-only planner, e.g. `llama-server`), `Anthropic`, `Gemini`, `Custom`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ProviderKind {
    #[default]
    #[serde(rename = "Offline preview")]
    Demo,
    #[serde(rename = "OpenAI compatible")]
    OpenAICompatible,
    #[serde(
        rename = "Linux tools · Chat Completions",
        alias = "Local tools · Chat Completions",
        alias = "Mac tools · Chat Completions"
    )]
    LocalProcess,
    #[serde(rename = "Anthropic Messages")]
    Anthropic,
    #[serde(rename = "Gemini")]
    Gemini,
    #[serde(rename = "Custom JSON")]
    Custom,
}

impl ProviderKind {
    pub const ALL: [ProviderKind; 6] = [
        ProviderKind::Demo,
        ProviderKind::OpenAICompatible,
        ProviderKind::LocalProcess,
        ProviderKind::Anthropic,
        ProviderKind::Gemini,
        ProviderKind::Custom,
    ];

    pub fn raw_value(&self) -> &'static str {
        match self {
            ProviderKind::Demo => "Offline preview",
            ProviderKind::OpenAICompatible => "OpenAI compatible",
            ProviderKind::LocalProcess => "Linux tools · Chat Completions",
            ProviderKind::Anthropic => "Anthropic Messages",
            ProviderKind::Gemini => "Gemini",
            ProviderKind::Custom => "Custom JSON",
        }
    }

    pub fn default_endpoint(&self) -> &'static str {
        match self {
            ProviderKind::Demo => "",
            ProviderKind::OpenAICompatible => "https://api.openai.com/v1/chat/completions",
            ProviderKind::LocalProcess => "http://127.0.0.1:8080/v1/chat/completions",
            ProviderKind::Anthropic => "https://api.anthropic.com/v1/messages",
            ProviderKind::Gemini => {
                "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent"
            }
            ProviderKind::Custom => "http://localhost:8080/step",
        }
    }

    /// Local providers run the text-only desktop-command planner (`runTool`).
    pub fn is_local_planner(&self) -> bool {
        matches!(self, ProviderKind::LocalProcess | ProviderKind::Demo)
    }
}

fn default_template() -> String {
    r#"{"model":"$model","prompt":"$prompt","image":"$jpeg"}"#.into()
}
fn default_auth_header() -> String {
    "Authorization".into()
}
fn default_true() -> bool {
    true
}

/// One endpoint + model configuration (`Settings`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    #[serde(default)]
    pub provider: ProviderKind,
    #[serde(default)]
    pub endpoint: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub allow_actions: bool,
    /// `None` = profile saved before the option existed: screen context on.
    #[serde(default)]
    pub screen_context: Option<bool>,
    #[serde(default = "default_template")]
    pub template: String,
    #[serde(default)]
    pub response_path: String,
    #[serde(default = "default_auth_header")]
    pub auth_header: String,
    #[serde(default = "default_true")]
    pub bearer: bool,
    /// Per-profile Secret Service scope (absent only for legacy single-model setups).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_scope: Option<Uuid>,
    /// The reasoning effort saved with the model, or `None` for the provider's own default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            provider: ProviderKind::Demo,
            endpoint: String::new(),
            model: String::new(),
            allow_actions: false,
            screen_context: Some(false),
            template: default_template(),
            response_path: String::new(),
            auth_header: default_auth_header(),
            bearer: true,
            key_scope: None,
            effort: None,
        }
    }
}

const ENDPOINT_ISSUE: &str = "Use an HTTPS endpoint or HTTP on localhost.";

/// `addingPercentEncoding(withAllowedCharacters: .alphanumerics)`.
// shortcut: non-ASCII letters are percent-encoded too (Swift keeps them raw); only matters
// for non-ASCII model ids, which no provider uses today.
pub fn percent_encode_alphanumerics(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// `https` anywhere, `http` only on loopback; no credentials or fragment in the URL.
pub fn validate_endpoint(source: &str) -> Result<Url, UserIssue> {
    let issue = || UserIssue::new(ENDPOINT_ISSUE);
    let url = Url::parse(source).map_err(|_| issue())?;
    let host = url.host_str().filter(|h| !h.is_empty()).ok_or_else(issue)?;
    let loopback = ["localhost", "127.0.0.1", "[::1]"].contains(&host);
    let scheme_ok = url.scheme() == "https" || (url.scheme() == "http" && loopback);
    if !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || !scheme_ok
    {
        return Err(issue());
    }
    Ok(url)
}

impl Settings {
    /// The efforts Manage Models offers. None is not offered: replies without reasoning were often unusable.
    pub const EFFORT_LEVELS: [&'static str; 3] = ["low", "medium", "high"];

    /// Whether requests can carry a reasoning effort: OpenAI compatible and local tools as
    /// `reasoning_effort`, Messages as `output_config.effort`.
    pub fn takes_effort(&self) -> bool {
        matches!(
            self.provider,
            ProviderKind::OpenAICompatible | ProviderKind::LocalProcess | ProviderKind::Anthropic
        )
    }

    /// The saved effort when this provider takes one and it is one of the offered levels.
    pub fn saved_effort(&self) -> Option<&str> {
        self.effort
            .as_deref()
            .filter(|e| self.takes_effort() && Self::EFFORT_LEVELS.contains(e))
    }

    pub fn new(
        provider: ProviderKind,
        endpoint: impl Into<String>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            provider,
            endpoint: endpoint.into(),
            model: model.into(),
            ..Self::default()
        }
    }

    /// A provider's defaults with a fresh key scope (new profiles).
    pub fn for_provider(provider: ProviderKind) -> Self {
        Self {
            key_scope: Some(Uuid::new_v4()),
            ..Self::new(provider, provider.default_endpoint(), "")
        }
    }

    pub fn uses_screen(&self) -> bool {
        self.screen_context.unwrap_or(true)
    }

    /// Endpoint with `{model}` filled (placeholder when the model is empty).
    pub fn validated_endpoint_url(&self) -> Result<Url, UserIssue> {
        let token = if self.model.is_empty() {
            "model"
        } else {
            self.model.as_str()
        };
        validate_endpoint(
            &self
                .endpoint
                .trim()
                .replace("{model}", &percent_encode_alphanumerics(token)),
        )
    }

    /// Request URL; also requires a model except for custom adapters.
    pub fn url(&self) -> Result<Url, UserIssue> {
        let url = validate_endpoint(
            &self
                .endpoint
                .replace("{model}", &percent_encode_alphanumerics(&self.model)),
        )?;
        if self.model.is_empty() && self.provider != ProviderKind::Custom {
            return Err(UserIssue::new("Enter a model ID."));
        }
        Ok(url)
    }

    /// Secret Service account: `"<SCOPE> <provider raw value> <url>"`.
    pub fn account(&self) -> Result<String, UserIssue> {
        let prefix = self
            .key_scope
            .map(|scope| format!("{} ", scope.as_hyphenated().to_string().to_uppercase()))
            .unwrap_or_default();
        Ok(format!(
            "{prefix}{} {}",
            self.provider.raw_value(),
            self.url()?
        ))
    }

    pub fn is_local_endpoint(&self) -> bool {
        Url::parse(self.endpoint.trim())
            .ok()
            .and_then(|u| {
                u.host_str()
                    .map(|h| ["localhost", "127.0.0.1", "[::1]"].contains(&h))
            })
            .unwrap_or(false)
    }

    /// `--local`: the llama.cpp server planner, not persisted.
    pub fn local_launch() -> Self {
        Self::new(
            ProviderKind::LocalProcess,
            ProviderKind::LocalProcess.default_endpoint(),
            "local",
        )
    }
}

/// Endpoint check result for settings forms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EndpointValidation {
    Valid { url: String, local: bool },
    Invalid(String),
}

impl EndpointValidation {
    pub fn check(settings: &Settings) -> Self {
        match settings.validated_endpoint_url() {
            Ok(url) => EndpointValidation::Valid {
                url: url.to_string(),
                local: settings.is_local_endpoint(),
            },
            Err(issue) => EndpointValidation::Invalid(issue.0),
        }
    }
}

/// Discovery result remembered on a profile (`ProfileDiscoverySnapshot`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileDiscoverySnapshot {
    pub status: CatalogDiscoveryStatus,
    pub capabilities: Option<ModelCapabilities>,
    pub provenance: CapabilityProvenance,
    pub pace: ModelPace,
    pub last_probe: Option<ProbeResult>,
    #[serde(default)]
    pub gaps: Vec<String>,
    pub updated_at: DateTime<Utc>,
}

/// A saved model profile (Swift `ModelProfile`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderProfile {
    pub id: Uuid,
    #[serde(default)]
    pub name: String,
    pub settings: Settings,
    #[serde(default)]
    pub discovery: Option<ProfileDiscoverySnapshot>,
}

impl Default for ProviderProfile {
    fn default() -> Self {
        Self::new(Settings::for_provider(ProviderKind::OpenAICompatible))
    }
}

impl ProviderProfile {
    pub fn new(settings: Settings) -> Self {
        Self {
            id: Uuid::new_v4(),
            name: String::new(),
            settings,
            discovery: None,
        }
    }

    pub fn title(&self) -> String {
        if !self.name.is_empty() {
            return self.name.clone();
        }
        if self.settings.model.is_empty() {
            self.settings.provider.raw_value().into()
        } else {
            self.settings.model.clone()
        }
    }

    pub fn apply_recommendation(
        &mut self,
        recommendation: &ModelRecommendation,
        catalog: Option<&ModelCatalog>,
    ) {
        self.settings = recommendation.applied(&self.settings);
        let candidate = catalog.and_then(|c| c.candidate(&recommendation.model_id));
        self.discovery = Some(ProfileDiscoverySnapshot {
            status: catalog
                .map(|c| c.status)
                .unwrap_or(CatalogDiscoveryStatus::Listed),
            capabilities: candidate.map(|c| c.capabilities.clone()),
            provenance: recommendation.provenance,
            pace: candidate
                .map(|c| c.capabilities.pace.recommended)
                .unwrap_or(ModelPace::Unavailable),
            last_probe: catalog
                .and_then(|c| c.probe.clone())
                .or_else(|| self.discovery.as_ref().and_then(|d| d.last_probe.clone())),
            gaps: recommendation.gaps.clone(),
            updated_at: catalog.map(|c| c.fetched_at).unwrap_or_else(Utc::now),
        });
    }

    pub fn apply_candidate(&mut self, candidate: &ModelSpec, catalog: Option<&ModelCatalog>) {
        self.settings.provider = candidate.provider;
        self.settings.model = candidate.id.clone();
        if candidate.provider == ProviderKind::LocalProcess {
            self.settings.screen_context = Some(false);
            self.settings.allow_actions = false;
        } else {
            let vision = &candidate.capabilities.vision;
            self.settings.screen_context = Some(vision.is_supported());
            // Actions run through Desktop Control without sight. A model whose sight is unknown may
            // act unless its test request found no action; screenshots stay off until it is known to read them.
            let probe = catalog
                .and_then(|c| c.probe.as_ref())
                .or_else(|| self.discovery.as_ref().and_then(|d| d.last_probe.as_ref()));
            self.settings.allow_actions = match vision.supported {
                None => probe.is_none_or(|p| p.verified_structured_action),
                Some(_) => {
                    vision.is_supported() && candidate.capabilities.desktop_actions.is_supported()
                }
            };
        }
        self.discovery = Some(ProfileDiscoverySnapshot {
            status: catalog
                .map(|c| c.status)
                .unwrap_or(CatalogDiscoveryStatus::Listed),
            capabilities: Some(candidate.capabilities.clone()),
            provenance: candidate.provenance,
            pace: candidate.capabilities.pace.recommended,
            last_probe: catalog
                .and_then(|c| c.probe.clone())
                .or_else(|| self.discovery.as_ref().and_then(|d| d.last_probe.clone())),
            gaps: candidate.notes.clone(),
            updated_at: catalog.map(|c| c.fetched_at).unwrap_or_else(Utc::now),
        });
    }

    pub fn record_probe(&mut self, result: &ProbeResult) {
        let mut current = self.discovery.clone().unwrap_or(ProfileDiscoverySnapshot {
            status: CatalogDiscoveryStatus::NoListingApi,
            capabilities: None,
            provenance: result.provenance,
            pace: ModelPace::Unavailable,
            last_probe: Some(result.clone()),
            gaps: if result.is_usable() {
                vec![]
            } else {
                vec![result.message.clone()]
            },
            updated_at: Utc::now(),
        });
        current.last_probe = Some(result.clone());
        if result.is_usable() {
            current.provenance = CapabilityProvenance::VerifiedProbe;
        }
        current.updated_at = Utc::now();
        self.discovery = Some(current);
    }
}

/// Saved profiles plus the selected one (`ModelLibrary`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ModelLibrary {
    #[serde(default)]
    pub profiles: Vec<ProviderProfile>,
    #[serde(default)]
    pub selected: Option<Uuid>,
}

impl ModelLibrary {
    pub fn active(&self) -> Option<&ProviderProfile> {
        self.profiles.iter().find(|p| Some(p.id) == self.selected)
    }

    pub fn profile(&self, id: Uuid) -> Option<&ProviderProfile> {
        self.profiles.iter().find(|p| p.id == id)
    }

    /// Selects (and inserts or replaces) a profile; `None` selects the offline preview.
    pub fn use_profile(&mut self, profile: Option<ProviderProfile>) {
        self.selected = profile.as_ref().map(|p| p.id);
        let Some(profile) = profile else { return };
        match self.profiles.iter_mut().find(|p| p.id == profile.id) {
            Some(existing) => *existing = profile,
            None => self.profiles.push(profile),
        }
    }

    pub fn update(&mut self, profile: ProviderProfile) {
        if let Some(existing) = self.profiles.iter_mut().find(|p| p.id == profile.id) {
            *existing = profile;
        }
    }

    pub fn remove(&mut self, id: Uuid) {
        self.profiles.retain(|p| p.id != id);
        if self.selected == Some(id) {
            self.selected = None;
        }
    }

    /// First run: a model must be configured before LLM requests (`needsModelSetup`).
    pub fn needs_model_setup(&self) -> bool {
        self.active().is_none()
    }

    /// Settings in effect (offline preview when nothing is selected).
    pub fn active_settings(&self) -> Settings {
        self.active()
            .map(|p| p.settings.clone())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_restrictions() {
        for endpoint in [
            "http://remote.example/api",
            "file:///test",
            "https://user:pass@host.test",
            "https://h.test/#frag",
        ] {
            assert!(
                Settings::new(ProviderKind::Custom, endpoint, "")
                    .url()
                    .is_err(),
                "{endpoint}"
            );
        }
        assert!(
            Settings::new(ProviderKind::Custom, "http://[::1]:8080/step", "")
                .url()
                .is_ok()
        );
        assert!(
            Settings::new(ProviderKind::Custom, "http://localhost:8080/step", "")
                .url()
                .is_ok()
        );
        assert_eq!(
            Settings::new(
                ProviderKind::OpenAICompatible,
                "https://api.openai.com/v1/chat/completions",
                ""
            )
            .url()
            .unwrap_err()
            .0,
            "Enter a model ID."
        );
        let gemini = Settings::new(
            ProviderKind::Gemini,
            ProviderKind::Gemini.default_endpoint(),
            "gemini-2.5-flash",
        );
        assert!(
            gemini
                .url()
                .unwrap()
                .path()
                .ends_with("/gemini%2D2%2E5%2Dflash:generateContent")
        );
        assert!(matches!(
            EndpointValidation::check(&Settings::local_launch()),
            EndpointValidation::Valid { local: true, .. }
        ));
    }

    #[test]
    fn legacy_settings_and_accounts() {
        let legacy: Settings = serde_json::from_str(
            r#"{"provider":"OpenAI compatible","endpoint":"https://example.com/chat","model":"first","allowActions":false,"template":"{}","responsePath":"","authHeader":"Authorization","bearer":true}"#,
        )
        .unwrap();
        assert!(legacy.uses_screen());
        assert_eq!(
            legacy.account().unwrap(),
            "OpenAI compatible https://example.com/chat"
        );
        let mac: Settings =
            serde_json::from_str(r#"{"provider":"Mac tools · Chat Completions"}"#).unwrap();
        assert_eq!(mac.provider, ProviderKind::LocalProcess);
        assert!(!ProviderProfile::default().settings.uses_screen());
    }

    #[test]
    fn library_switch_and_removal() {
        let mut library = ModelLibrary::default();
        let mut first = ProviderProfile::default();
        first.settings.model = "first".into();
        let mut second = ProviderProfile::default();
        second.settings.model = "second".into();
        assert_ne!(
            first.settings.account().unwrap(),
            second.settings.account().unwrap()
        );
        library.use_profile(Some(first.clone()));
        library.use_profile(Some(second.clone()));
        assert_eq!(library.active(), Some(&second));
        library.use_profile(Some(first.clone()));
        assert_eq!(library.profiles.len(), 2);
        library.remove(first.id);
        assert!(library.active().is_none());
        assert!(library.needs_model_setup());
        assert_eq!(library.profiles, vec![second]);
        let json = serde_json::to_string(&library).unwrap();
        assert_eq!(
            serde_json::from_str::<ModelLibrary>(&json).unwrap(),
            library
        );
    }
}
