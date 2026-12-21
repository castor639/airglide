//! Model discovery, capability inference, ranking and recommendations (`ProviderCatalog.swift`).

use std::collections::BTreeSet;
use std::time::Duration;

use chrono::{DateTime, Utc};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use super::client::Client;
use crate::error::UserIssue;
use crate::models::{ProviderKind, Settings};
use crate::re;
use crate::traits::http::{HttpRequest, HttpTransport, TransportError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum CapabilityProvenance {
    #[serde(rename = "API metadata")]
    ApiMetadata,
    #[serde(rename = "Verified probe")]
    VerifiedProbe,
    #[serde(rename = "Inferred from model family")]
    Inferred,
    #[serde(rename = "User configured")]
    UserConfigured,
    #[default]
    #[serde(rename = "Unknown")]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CapabilityValue {
    pub supported: Option<bool>,
    pub provenance: CapabilityProvenance,
    pub detail: Option<String>,
}

impl CapabilityValue {
    pub fn new(
        supported: Option<bool>,
        provenance: CapabilityProvenance,
        detail: Option<&str>,
    ) -> Self {
        Self {
            supported,
            provenance,
            detail: detail.map(str::to_string),
        }
    }

    pub fn is_supported(&self) -> bool {
        self.supported == Some(true)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ModelPace {
    #[serde(rename = "Default")]
    Standard,
    #[serde(rename = "Fastest")]
    Fastest,
    #[default]
    #[serde(rename = "Unavailable")]
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PaceCapability {
    pub available: Vec<ModelPace>,
    pub recommended: ModelPace,
    pub provenance: CapabilityProvenance,
    pub note: Option<String>,
}

impl PaceCapability {
    pub fn unavailable(note: &str) -> Self {
        Self {
            available: vec![ModelPace::Unavailable],
            recommended: ModelPace::Unavailable,
            provenance: CapabilityProvenance::Unknown,
            note: Some(note.into()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCapabilities {
    pub text: CapabilityValue,
    pub vision: CapabilityValue,
    #[serde(rename = "structuredJSON")]
    pub structured_json: CapabilityValue,
    pub tools: CapabilityValue,
    pub desktop_actions: CapabilityValue,
    pub pace: PaceCapability,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ModelAvailability {
    Available,
    Limited,
    Unverified,
    Unavailable,
}

/// One listed or configured model (Swift `ModelCandidate`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelSpec {
    pub id: String,
    pub display_name: String,
    pub provider: ProviderKind,
    pub availability: ModelAvailability,
    pub capabilities: ModelCapabilities,
    pub provenance: CapabilityProvenance,
    /// Input context window in tokens, when the listing reports it.
    pub context_window: Option<i64>,
    pub notes: Vec<String>,
    pub rank_score: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ToolKind {
    TextAssistant,
    ScreenContext,
    DesktopActions,
    /// The local desktop-command planner (Swift `macTools`).
    LocalTools,
    CustomAdapter,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DiscoveredTool {
    pub id: String,
    pub kind: ToolKind,
    pub title: String,
    pub available: bool,
    pub provenance: CapabilityProvenance,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CatalogDiscoveryStatus {
    Listed,
    EmptyCatalog,
    #[serde(rename = "noListingAPI")]
    NoListingApi,
    AccessDenied,
    RateLimited,
    ConnectionFailed,
    InvalidConfiguration,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRecommendation {
    #[serde(rename = "modelID")]
    pub model_id: String,
    pub provider: ProviderKind,
    pub screen_context: bool,
    pub allow_actions: bool,
    pub reason: String,
    pub gaps: Vec<String>,
    pub provenance: CapabilityProvenance,
    /// The reasoning effort suggested with the model, or `None` for the provider's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

impl ModelRecommendation {
    /// The settings with this model. A suggested effort fills only an effort not chosen yet.
    pub fn applied(&self, settings: &Settings) -> Settings {
        Settings {
            provider: self.provider,
            model: self.model_id.clone(),
            screen_context: Some(self.screen_context),
            allow_actions: self.allow_actions,
            effort: settings.effort.clone().or_else(|| self.effort.clone()),
            ..settings.clone()
        }
    }
}

/// The model suggested on OpenAI's own endpoint when the key lists it, with low reasoning effort,
/// which answers sooner than its default. Other endpoints, local servers included, keep the
/// provider default.
pub const OPENAI_SUGGESTION: (&str, &str, &str) = ("api.openai.com", "gpt-6-luna", "low");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProbeStatus {
    Verified,
    ReachableTextOnly,
    AccessDenied,
    ModelUnavailable,
    RateLimited,
    InvalidResponse,
    ConnectionFailed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeResult {
    pub status: ProbeStatus,
    pub provider: ProviderKind,
    pub endpoint: String,
    pub model: String,
    pub http_status: Option<u16>,
    pub latency_ms: Option<u64>,
    pub message: String,
    pub verified_structured_action: bool,
    pub provenance: CapabilityProvenance,
}

impl ProbeResult {
    pub fn is_usable(&self) -> bool {
        matches!(
            self.status,
            ProbeStatus::Verified | ProbeStatus::ReachableTextOnly
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCatalog {
    pub request_token: Uuid,
    pub provider: ProviderKind,
    pub endpoint: String,
    pub catalog_endpoint: Option<String>,
    pub status: CatalogDiscoveryStatus,
    pub candidates: Vec<ModelSpec>,
    pub tools: Vec<DiscoveredTool>,
    pub recommendation: Option<ModelRecommendation>,
    pub probe: Option<ProbeResult>,
    pub summary: String,
    pub gaps: Vec<String>,
    pub fetched_at: DateTime<Utc>,
    pub retryable: bool,
}

impl ModelCatalog {
    pub fn has_models(&self) -> bool {
        !self.candidates.is_empty()
    }

    pub fn recommended_candidate(&self) -> Option<&ModelSpec> {
        self.candidate(&self.recommendation.as_ref()?.model_id)
    }

    pub fn candidate(&self, id: &str) -> Option<&ModelSpec> {
        self.candidates.iter().find(|c| c.id == id)
    }

    pub fn error(&self) -> Option<UserIssue> {
        match self.status {
            CatalogDiscoveryStatus::Listed
            | CatalogDiscoveryStatus::EmptyCatalog
            | CatalogDiscoveryStatus::NoListingApi => None,
            _ => Some(UserIssue::new(self.summary.clone())),
        }
    }
}

/// Discovery options (`ProviderCatalog.discover` parameters).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DiscoveryOptions {
    pub probe_if_unlisted: bool,
    pub max_retries: u32,
    pub retry_delay: Duration,
}

impl Default for DiscoveryOptions {
    fn default() -> Self {
        Self {
            probe_if_unlisted: false,
            max_retries: 1,
            retry_delay: Duration::from_millis(250),
        }
    }
}

const MAX_PAGES: usize = 5;

enum FetchOutcome {
    Listed(Vec<ModelSpec>, usize),
    NoListingApi(u16),
    AccessDenied(u16),
    RateLimited,
    ConnectionFailed(String),
}

struct PageParse {
    candidates: Vec<ModelSpec>,
    raw_count: usize,
    next_cursor: Option<String>,
}

pub struct ProviderCatalog;

impl ProviderCatalog {
    /// Lists the models a key can use, ranks them and recommends one.
    pub async fn discover(
        transport: &dyn HttpTransport,
        settings: &Settings,
        key: &str,
        options: DiscoveryOptions,
    ) -> Result<ModelCatalog, UserIssue> {
        let endpoint = settings.endpoint.trim().to_string();
        let base = |status,
                    candidates,
                    recommendation,
                    probe,
                    summary: String,
                    gaps,
                    catalog_endpoint,
                    retryable| ModelCatalog {
            request_token: Uuid::new_v4(),
            provider: settings.provider,
            endpoint: endpoint.clone(),
            catalog_endpoint,
            status,
            tools: build_tools(settings.provider, None, None),
            candidates,
            recommendation,
            probe,
            summary,
            gaps,
            fetched_at: Utc::now(),
            retryable,
        };
        if settings.provider == ProviderKind::Demo {
            return Ok(base(
                CatalogDiscoveryStatus::NoListingApi,
                vec![],
                None,
                None,
                "Offline preview runs locally with no remote model catalog.".into(),
                vec!["Select a cloud or local model provider to discover remote models.".into()],
                None,
                false,
            ));
        }
        let list_url = Self::catalog_url(settings)?;
        let headers = Client::auth_headers(settings, key)?;
        let Some(list_url) = list_url else {
            let reason = if settings.provider == ProviderKind::Custom {
                "Custom JSON endpoints do not expose a standard model listing API."
            } else {
                "This provider does not expose a model listing API."
            };
            return Self::unlisted(transport, settings, key, None, reason.into(), options).await;
        };
        let outcome =
            fetch_all_pages(transport, settings.provider, &list_url, &headers, options).await;
        let catalog_endpoint = Some(list_url.to_string());
        match outcome {
            FetchOutcome::Listed(mut candidates, total) => {
                candidates.sort_by(|a, b| b.rank_score.cmp(&a.rank_score).then_with(|| a.id.to_lowercase().cmp(&b.id.to_lowercase())));
                if candidates.is_empty() {
                    let gap = if total > 0 {
                        format!("The provider returned {total} model(s), but none are compatible with Airglide chat or tool planning.")
                    } else {
                        format!("This API key returned no available models from {}.", list_url.host_str().unwrap_or("the endpoint"))
                    };
                    return Ok(base(
                        CatalogDiscoveryStatus::EmptyCatalog,
                        vec![],
                        None,
                        None,
                        "No compatible models available for this key.".into(),
                        vec![gap],
                        catalog_endpoint,
                        false,
                    ));
                }
                let host = crate::models::validate_endpoint(settings.endpoint.trim())
                    .ok()
                    .and_then(|u| u.host_str().map(str::to_lowercase));
                let recommendation =
                    make_recommendation(settings.provider, &candidates, host.as_deref());
                let recommended = recommendation.as_ref().and_then(|r| candidates.iter().find(|c| c.id == r.model_id)).cloned();
                let mut gaps = recommendation.as_ref().map(|r| r.gaps.clone()).unwrap_or_default();
                if !settings.model.is_empty() && !candidates.iter().any(|c| c.id == settings.model) {
                    gaps.push(format!("Configured model “{}” was not listed for this key.", settings.model));
                }
                let summary =
                    format!("Found {} compatible model{}.", candidates.len(), if candidates.len() == 1 { "" } else { "s" });
                let mut catalog =
                    base(CatalogDiscoveryStatus::Listed, candidates, recommendation, None, summary, gaps, catalog_endpoint, false);
                catalog.tools = build_tools(settings.provider, recommended.as_ref(), None);
                Ok(catalog)
            }
            FetchOutcome::NoListingApi(status) => {
                let reason = format!(
                    "Endpoint does not expose a model listing API (HTTP {status}). Enter a model ID and run a text probe to verify."
                );
                Self::unlisted(transport, settings, key, catalog_endpoint, reason, options).await
            }
            FetchOutcome::AccessDenied(status) => Ok(base(
                CatalogDiscoveryStatus::AccessDenied,
                vec![],
                None,
                None,
                format!("Access denied (HTTP {status}). Check your API key and account entitlement."),
                vec![format!("Provider rejected credentials (HTTP {status}); verify the key and workspace access.")],
                catalog_endpoint,
                false,
            )),
            FetchOutcome::RateLimited => Ok(base(
                CatalogDiscoveryStatus::RateLimited,
                vec![],
                None,
                None,
                "Provider rate limit reached (HTTP 429). Retry shortly.".into(),
                vec!["Model listing was rate limited; retry or enter a known model ID.".into()],
                catalog_endpoint,
                true,
            )),
            FetchOutcome::ConnectionFailed(message) => Ok(base(
                CatalogDiscoveryStatus::ConnectionFailed,
                vec![],
                None,
                None,
                message,
                vec![
                    "Could not reach the model listing endpoint. Check network access and endpoint URL, or enter a model ID manually."
                        .into(),
                ],
                catalog_endpoint,
                true,
            )),
        }
    }

    pub async fn probe(
        transport: &dyn HttpTransport,
        settings: &Settings,
        key: &str,
        timeout: Duration,
    ) -> Result<ProbeResult, UserIssue> {
        Client::new(settings.clone(), key)
            .probe(transport, timeout)
            .await
    }

    /// Listing URL derived from the request endpoint (`catalogURL(for:)`).
    pub fn catalog_url(settings: &Settings) -> Result<Option<Url>, UserIssue> {
        let with_path = |mut url: Url, path: String| -> Result<Option<Url>, UserIssue> {
            url.set_query(None);
            url.set_path(&path);
            Ok(Some(url))
        };
        let parent = |path: &str| -> String {
            match path.rfind('/') {
                Some(0) | None => String::new(),
                Some(index) => path[..index].to_string(),
            }
        };
        match settings.provider {
            ProviderKind::Demo => Ok(None),
            ProviderKind::Custom => {
                settings.validated_endpoint_url()?;
                Ok(None)
            }
            ProviderKind::OpenAICompatible | ProviderKind::LocalProcess => {
                let url = settings.validated_endpoint_url()?;
                let path = url.path().to_string();
                let new = if let Some(stem) = path.strip_suffix("/chat/completions") {
                    format!("{stem}/models")
                } else if let Some(stem) = path.strip_suffix("/completions") {
                    format!("{stem}/models")
                } else if let Some(stem) = path.strip_suffix("/responses") {
                    format!("{stem}/models")
                } else if path.ends_with("/models") {
                    path.clone()
                } else if path.ends_with("/v1") || path.ends_with("/v1/") {
                    format!("/{}/models", path.trim_matches('/'))
                } else if path.is_empty() || path == "/" {
                    "/v1/models".into()
                } else {
                    let p = parent(&path);
                    if p.is_empty() {
                        "/models".into()
                    } else {
                        format!("{p}/models")
                    }
                };
                with_path(url, new)
            }
            ProviderKind::Anthropic => {
                let url = settings.validated_endpoint_url()?;
                let path = url.path().to_string();
                let new = if let Some(stem) = path.strip_suffix("/messages") {
                    format!("{stem}/models")
                } else if path.ends_with("/models") {
                    path.clone()
                } else if path.is_empty() || path == "/" {
                    "/v1/models".into()
                } else {
                    format!("/{}/models", path.trim_matches('/'))
                };
                with_path(url, new)
            }
            ProviderKind::Gemini => {
                let url = settings.validated_endpoint_url()?;
                let path = url.path().to_string();
                let new = if let Some(index) = path.rfind("/models/") {
                    format!("{}/models", &path[..index])
                } else if path.ends_with("/models") {
                    path.clone()
                } else if path.is_empty() || path == "/" {
                    "/v1beta/models".into()
                } else {
                    format!("/{}/models", path.trim_matches('/'))
                };
                with_path(url, new)
            }
        }
    }

    async fn unlisted(
        transport: &dyn HttpTransport,
        settings: &Settings,
        key: &str,
        catalog_endpoint: Option<String>,
        reason: String,
        options: DiscoveryOptions,
    ) -> Result<ModelCatalog, UserIssue> {
        let configured = settings.model.trim().to_string();
        let custom = settings.provider == ProviderKind::Custom;
        let probe = if options.probe_if_unlisted && (!configured.is_empty() || custom) {
            Some(Self::probe(transport, settings, key, Duration::from_secs(15)).await?)
        } else {
            None
        };
        let mut candidates = vec![];
        if !configured.is_empty() || custom {
            let id = if configured.is_empty() {
                "custom-endpoint".to_string()
            } else {
                configured
            };
            candidates.push(make_unlisted_candidate(
                &id,
                settings.provider,
                probe.as_ref(),
            ));
        }
        let recommendation = candidates
            .first()
            .filter(|c| c.availability != ModelAvailability::Unavailable)
            .map(|only| {
                let tools = settings.provider == ProviderKind::LocalProcess;
                let screen = if tools {
                    false
                } else if custom {
                    settings.uses_screen()
                } else {
                    only.capabilities.vision.is_supported()
                };
                let actions = !tools
                    && if screen {
                        only.capabilities.desktop_actions.is_supported()
                    } else {
                        only.capabilities.vision.supported.is_none()
                            && probe.as_ref().is_none_or(|p| p.verified_structured_action)
                    };
                let mut gaps = only.notes.clone();
                gaps.insert(0, reason.clone());
                let verified = probe.as_ref().is_some_and(|p| p.is_usable());
                ModelRecommendation {
                    model_id: only.id.clone(),
                    provider: settings.provider,
                    screen_context: screen,
                    allow_actions: actions,
                    reason: if verified {
                        "Verified configured endpoint with a safe text probe.".into()
                    } else {
                        "Using configured model ID without remote catalog listing.".into()
                    },
                    gaps,
                    provenance: if verified {
                        CapabilityProvenance::VerifiedProbe
                    } else {
                        CapabilityProvenance::UserConfigured
                    },
                    effort: None,
                }
            });
        let mut gaps = vec![reason.clone()];
        if let Some(p) = &probe
            && !p.is_usable()
        {
            gaps.push(p.message.clone());
        }
        Ok(ModelCatalog {
            request_token: Uuid::new_v4(),
            provider: settings.provider,
            endpoint: settings.endpoint.trim().to_string(),
            catalog_endpoint,
            status: CatalogDiscoveryStatus::NoListingApi,
            tools: build_tools(settings.provider, candidates.first(), probe.as_ref()),
            candidates,
            recommendation,
            probe,
            summary: reason,
            gaps,
            fetched_at: Utc::now(),
            retryable: false,
        })
    }
}

// ---------------------------------------------------------------------------------------------
// Network and pagination
// ---------------------------------------------------------------------------------------------

enum SendStatus {
    Response(u16, Vec<u8>),
    Failed(String),
}

async fn send_with_retries(
    transport: &dyn HttpTransport,
    request: &HttpRequest,
    options: DiscoveryOptions,
) -> Result<SendStatus, UserIssue> {
    let mut attempt = 0;
    loop {
        match transport.send(request.clone()).await {
            Ok(response) => {
                let transient = response.status == 429 || (500..=599).contains(&response.status);
                if transient && attempt < options.max_retries {
                    attempt += 1;
                    tokio::time::sleep(options.retry_delay).await;
                    continue;
                }
                return Ok(SendStatus::Response(response.status, response.body));
            }
            Err(TransportError::Cancelled) => return Err(UserIssue::new("Request cancelled.")),
            Err(error) if error.is_transient() && attempt < options.max_retries => {
                attempt += 1;
                tokio::time::sleep(options.retry_delay).await;
            }
            Err(error) => {
                return Ok(SendStatus::Failed(format!(
                    "Could not reach model listing endpoint: {error}"
                )));
            }
        }
    }
}

fn paginated_url(provider: ProviderKind, base: &Url, cursor: Option<&str>) -> Url {
    let mut url = base.clone();
    {
        let mut query = url.query_pairs_mut();
        match provider {
            ProviderKind::Anthropic => {
                query.append_pair("limit", "100");
                if let Some(c) = cursor {
                    query.append_pair("after_id", c);
                }
            }
            ProviderKind::Gemini => {
                query.append_pair("pageSize", "100");
                if let Some(c) = cursor {
                    query.append_pair("pageToken", c);
                }
            }
            _ => {
                if let Some(c) = cursor {
                    query.append_pair("after", c);
                }
            }
        }
    }
    if url.query() == Some("") {
        url.set_query(None);
    }
    url
}

async fn fetch_all_pages(
    transport: &dyn HttpTransport,
    provider: ProviderKind,
    base: &Url,
    headers: &[(String, String)],
    options: DiscoveryOptions,
) -> FetchOutcome {
    let mut collected: Vec<ModelSpec> = vec![];
    let mut seen_ids = BTreeSet::new();
    let mut seen_cursors = BTreeSet::new();
    let mut total = 0;
    let mut cursor: Option<String> = None;
    for page in 0..MAX_PAGES {
        let mut request = HttpRequest::get(
            paginated_url(provider, base, cursor.as_deref()).to_string(),
            Duration::from_secs(15),
        );
        request.set_header("Accept", "application/json");
        for (name, value) in headers {
            request.set_header(name, value.clone());
        }
        let status = match send_with_retries(transport, &request, options).await {
            Ok(status) => status,
            Err(issue) => return FetchOutcome::ConnectionFailed(issue.0),
        };
        match status {
            SendStatus::Failed(message) => return FetchOutcome::ConnectionFailed(message),
            SendStatus::Response(code @ 200..=299, body) => {
                let Some(parsed) = parse_page(provider, &body) else {
                    if page == 0 {
                        return FetchOutcome::ConnectionFailed(format!(
                            "Model listing returned unreadable JSON (HTTP {code})."
                        ));
                    }
                    return FetchOutcome::Listed(collected, total);
                };
                total += parsed.raw_count;
                for candidate in parsed.candidates {
                    if seen_ids.insert(candidate.id.clone()) {
                        collected.push(candidate);
                    }
                }
                match parsed.next_cursor {
                    Some(next) if !next.is_empty() && seen_cursors.insert(next.clone()) => {
                        cursor = Some(next)
                    }
                    _ => return FetchOutcome::Listed(collected, total),
                }
            }
            SendStatus::Response(code @ (401 | 403), _) => return FetchOutcome::AccessDenied(code),
            SendStatus::Response(code @ (404 | 405 | 501), _) => {
                return FetchOutcome::NoListingApi(code);
            }
            SendStatus::Response(429, _) => return FetchOutcome::RateLimited,
            SendStatus::Response(code, _) => {
                return FetchOutcome::ConnectionFailed(format!(
                    "Model listing failed with HTTP {code}."
                ));
            }
        }
    }
    FetchOutcome::Listed(collected, total)
}

// ---------------------------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------------------------

fn str_field<'a>(item: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    item.get(key).and_then(Value::as_str)
}

fn int_field(item: &Map<String, Value>, key: &str) -> Option<i64> {
    item.get(key).and_then(Value::as_i64)
}

fn strings(value: Option<&Value>) -> Option<Vec<String>> {
    value?.as_array().map(|a| {
        a.iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect()
    })
}

fn objects(value: Option<&Value>) -> Option<Vec<Map<String, Value>>> {
    value?
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_object().cloned()).collect())
}

fn parse_page(provider: ProviderKind, data: &[u8]) -> Option<PageParse> {
    let root: Value = serde_json::from_slice(data).ok()?;
    match provider {
        ProviderKind::OpenAICompatible | ProviderKind::LocalProcess => {
            parse_openai(provider, &root)
        }
        ProviderKind::Anthropic => parse_anthropic(&root),
        ProviderKind::Gemini => parse_gemini(&root),
        ProviderKind::Custom | ProviderKind::Demo => None,
    }
}

fn parse_openai(provider: ProviderKind, root: &Value) -> Option<PageParse> {
    let (items, next) = match root {
        Value::Object(dict) => {
            let items = objects(dict.get("data")).or_else(|| objects(dict.get("models")))?;
            let next = (dict.get("has_more").and_then(Value::as_bool) == Some(true))
                .then(|| str_field(dict, "last_id").map(str::to_string))
                .flatten();
            (items, next)
        }
        Value::Array(_) => (objects(Some(root))?, None),
        _ => return None,
    };
    let mut candidates = vec![];
    for item in &items {
        let Some(id) = str_field(item, "id")
            .or_else(|| str_field(item, "name"))
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if is_non_chat_utility_model(id) {
            continue;
        }
        let display = str_field(item, "display_name")
            .or_else(|| str_field(item, "name").filter(|n| *n != id))
            .unwrap_or(id);
        let context = int_field(item, "context_window")
            .or_else(|| int_field(item, "context_length"))
            .or_else(|| int_field(item, "max_input_tokens"));
        let caps = openai_capabilities(id, provider, item);
        candidates.push(build_candidate(
            id,
            display,
            provider,
            caps,
            CapabilityProvenance::ApiMetadata,
            context,
        ));
    }
    Some(PageParse {
        candidates,
        raw_count: items.len(),
        next_cursor: next,
    })
}

fn parse_anthropic(root: &Value) -> Option<PageParse> {
    let dict = root.as_object()?;
    let items = objects(dict.get("data"))?;
    let next = (dict.get("has_more").and_then(Value::as_bool) == Some(true))
        .then(|| str_field(dict, "last_id").map(str::to_string))
        .flatten();
    let mut candidates = vec![];
    for item in &items {
        let Some(id) = str_field(item, "id").filter(|s| !s.is_empty()) else {
            continue;
        };
        let display = str_field(item, "display_name").unwrap_or(id);
        let context =
            int_field(item, "max_input_tokens").or_else(|| int_field(item, "context_window"));
        // The Models API reports each ability as {"supported": Bool}, e.g.
        // capabilities.image_input.supported. An older flat "vision" Bool still counts.
        let reported = item.get("capabilities");
        let supported = |key: &str| {
            let value = reported.and_then(|c| c.get(key))?;
            value
                .as_bool()
                .or_else(|| value.get("supported").and_then(Value::as_bool))
        };
        let vision = match supported("image_input").or_else(|| supported("vision")) {
            Some(explicit) => {
                CapabilityValue::new(Some(explicit), CapabilityProvenance::ApiMetadata, None)
            }
            // Every model this API lists takes image input, whatever its version number, unless it says otherwise.
            None => CapabilityValue::new(
                Some(true),
                CapabilityProvenance::Inferred,
                Some("Models listed by this API take image input."),
            ),
        };
        let structured = supported("structured_outputs").map(|known| {
            CapabilityValue::new(Some(known), CapabilityProvenance::ApiMetadata, None)
        });
        let caps = ModelCapabilities {
            text: CapabilityValue::new(
                Some(true),
                CapabilityProvenance::ApiMetadata,
                Some("Listed on Anthropic Messages API."),
            ),
            structured_json: structured.unwrap_or_else(|| {
                CapabilityValue::new(
                    Some(true),
                    CapabilityProvenance::Inferred,
                    Some("Anthropic Messages models support structured JSON responses."),
                )
            }),
            tools: CapabilityValue::new(
                Some(true),
                CapabilityProvenance::Inferred,
                Some("Anthropic Messages models support tool workflows."),
            ),
            desktop_actions: actions_like(&vision),
            vision,
            pace: extract_pace(item),
        };
        candidates.push(build_candidate(
            id,
            display,
            ProviderKind::Anthropic,
            caps,
            CapabilityProvenance::ApiMetadata,
            context,
        ));
    }
    Some(PageParse {
        candidates,
        raw_count: items.len(),
        next_cursor: next,
    })
}

fn actions_like(vision: &CapabilityValue) -> CapabilityValue {
    CapabilityValue::new(
        vision.supported,
        vision.provenance,
        Some(if vision.is_supported() {
            "Supports screen context and JSON desktop actions."
        } else {
            "Vision capability unverified."
        }),
    )
}

fn parse_gemini(root: &Value) -> Option<PageParse> {
    let dict = root.as_object()?;
    let items = objects(dict.get("models"))?;
    let next = str_field(dict, "nextPageToken").map(str::to_string);
    let mut candidates = vec![];
    for item in &items {
        let Some(raw) = str_field(item, "name").filter(|s| !s.is_empty()) else {
            continue;
        };
        let id = raw.strip_prefix("models/").unwrap_or(raw);
        let methods = strings(item.get("supportedGenerationMethods")).unwrap_or_default();
        if !methods.is_empty() && !methods.iter().any(|m| m == "generateContent") {
            continue;
        }
        if is_non_chat_utility_model(id) {
            continue;
        }
        let display = str_field(item, "displayName").unwrap_or(id);
        let lower = id.to_lowercase();
        let has_generate = methods.iter().any(|m| m == "generateContent");
        let vision = match strings(item.get("supportedInputModalities"))
            .or_else(|| strings(item.get("inputModalities")))
        {
            Some(modalities) => CapabilityValue::new(
                Some(
                    modalities
                        .iter()
                        .any(|m| m.to_lowercase().contains("image")),
                ),
                CapabilityProvenance::ApiMetadata,
                None,
            ),
            None if lower.starts_with("gemini-") || lower.contains("vision") => {
                CapabilityValue::new(
                    Some(true),
                    CapabilityProvenance::Inferred,
                    Some("Multimodal Gemini family supports inline image input."),
                )
            }
            None => CapabilityValue::new(
                None,
                CapabilityProvenance::Unknown,
                Some("Vision capability not reported by API."),
            ),
        };
        let caps = ModelCapabilities {
            text: if has_generate {
                CapabilityValue::new(
                    Some(true),
                    CapabilityProvenance::ApiMetadata,
                    Some("generateContent reported by Gemini API."),
                )
            } else {
                CapabilityValue::new(
                    Some(true),
                    CapabilityProvenance::Inferred,
                    Some("Listed on Gemini models endpoint."),
                )
            },
            structured_json: CapabilityValue::new(
                Some(true),
                CapabilityProvenance::Inferred,
                Some("Gemini generateContent supports JSON output."),
            ),
            tools: CapabilityValue::new(
                Some(true),
                CapabilityProvenance::Inferred,
                Some("Gemini supports tool planning."),
            ),
            desktop_actions: actions_like(&vision),
            vision,
            pace: extract_pace(item),
        };
        candidates.push(build_candidate(
            id,
            display,
            ProviderKind::Gemini,
            caps,
            CapabilityProvenance::ApiMetadata,
            int_field(item, "inputTokenLimit"),
        ));
    }
    Some(PageParse {
        candidates,
        raw_count: items.len(),
        next_cursor: next,
    })
}

// ---------------------------------------------------------------------------------------------
// Capabilities, ranking, recommendation
// ---------------------------------------------------------------------------------------------

fn is_non_chat_utility_model(id: &str) -> bool {
    let lower = id.to_lowercase();
    [
        "embedding",
        "whisper",
        "tts-",
        "dall-e",
        "moderation",
        "sora",
        "transcribe",
        "imagen",
        "veo",
        "aqa",
        "babbage",
        "davinci-002",
        "gpt-image",
        "text-search",
        "code-search",
    ]
    .iter()
    .any(|t| lower.contains(t))
}

fn infer_open_vision(lower: &str) -> Option<bool> {
    let yes = [
        "gpt-4o",
        "gpt-4.1",
        "gpt-5",
        "gpt-6",
        "pixtral",
        "llava",
        "qwen2.5-vl",
        "qwen2-vl",
        "claude-3",
        "claude-4",
        "gemini-2",
        "gemini-1.5",
    ];
    let no = [
        "gpt-3.5",
        "o1-mini",
        "o1-preview",
        "llama-3.1",
        "mistral-7b",
        "deepseek-r1",
    ];
    if yes.iter().any(|t| lower.contains(t))
        || re!(r"(^|[^a-z0-9])(o3|o4)([^0-9]|$)|(^|[^a-z])(vision|vl)([^a-z]|$)").is_match(lower)
    {
        Some(true)
    } else if no.iter().any(|t| lower.contains(t)) {
        Some(false)
    } else {
        None
    }
}

fn openai_capabilities(
    id: &str,
    provider: ProviderKind,
    item: &Map<String, Value>,
) -> ModelCapabilities {
    let lower = id.to_lowercase();
    let local = provider == ProviderKind::LocalProcess;
    let api = item.get("capabilities").and_then(Value::as_object);
    let flag = |key: &str| api.and_then(|c| c.get(key)).and_then(Value::as_bool);
    let modalities = item
        .get("architecture")
        .and_then(|a| strings(a.get("input_modalities")))
        .or_else(|| strings(item.get("modalities")))
        .or_else(|| strings(item.get("input_modalities")));
    let text = CapabilityValue::new(
        Some(true),
        CapabilityProvenance::ApiMetadata,
        Some("Listed on chat completions endpoint."),
    );
    let vision = if local {
        CapabilityValue::new(
            Some(false),
            CapabilityProvenance::ApiMetadata,
            Some("Local tools planner uses text and recent output only."),
        )
    } else if let Some(explicit) =
        flag("vision").or_else(|| item.get("vision").and_then(Value::as_bool))
    {
        CapabilityValue::new(
            Some(explicit),
            CapabilityProvenance::ApiMetadata,
            Some(if explicit {
                "Reported as vision-capable by provider."
            } else {
                "Reported as text-only by provider."
            }),
        )
    } else if let Some(modalities) = modalities {
        let image = modalities.iter().any(|m| {
            let m = m.to_lowercase();
            m.contains("image") || m.contains("vision")
        });
        CapabilityValue::new(
            Some(image),
            CapabilityProvenance::ApiMetadata,
            Some(if image {
                "Image input reported in model modalities."
            } else {
                "Only non-image modalities reported."
            }),
        )
    } else if let Some(inferred) = infer_open_vision(&lower) {
        CapabilityValue::new(
            Some(inferred),
            CapabilityProvenance::Inferred,
            Some(if inferred {
                "Inferred vision support from model family."
            } else {
                "Inferred text-only model family."
            }),
        )
    } else {
        CapabilityValue::new(
            None,
            CapabilityProvenance::Unknown,
            Some("Provider did not report vision metadata; verify with screen context or probe."),
        )
    };
    let json = match flag("structured_outputs").or_else(|| flag("json_mode")) {
        Some(explicit) => {
            CapabilityValue::new(Some(explicit), CapabilityProvenance::ApiMetadata, None)
        }
        None => CapabilityValue::new(
            Some(true),
            CapabilityProvenance::Inferred,
            Some("Chat completions models support JSON replies."),
        ),
    };
    let tools = if local {
        CapabilityValue::new(
            Some(true),
            CapabilityProvenance::ApiMetadata,
            Some("Local tools planner endpoint."),
        )
    } else {
        match flag("tools").or_else(|| flag("function_calling")) {
            Some(explicit) => {
                CapabilityValue::new(Some(explicit), CapabilityProvenance::ApiMetadata, None)
            }
            None => CapabilityValue::new(
                Some(true),
                CapabilityProvenance::Inferred,
                Some("Inferred tool/JSON planning compatibility."),
            ),
        }
    };
    let actions = if local {
        CapabilityValue::new(
            Some(false),
            CapabilityProvenance::ApiMetadata,
            Some("Uses the local tools planner instead of vision desktop actions."),
        )
    } else if vision.is_supported() && json.is_supported() {
        CapabilityValue::new(
            Some(true),
            vision.provenance,
            Some("Supports screen context and JSON actions when desktop permissions are granted."),
        )
    } else if vision.supported == Some(false) {
        CapabilityValue::new(
            Some(false),
            vision.provenance,
            Some("Text-only model; vision-guided desktop actions are unavailable."),
        )
    } else {
        CapabilityValue::new(
            None,
            CapabilityProvenance::Unknown,
            Some("Vision support unverified; test before enabling desktop actions."),
        )
    };
    ModelCapabilities {
        text,
        vision,
        structured_json: json,
        tools,
        desktop_actions: actions,
        pace: extract_pace(item),
    }
}

fn extract_pace(item: &Map<String, Value>) -> PaceCapability {
    match strings(item.get("speed_tiers")).filter(|t| !t.is_empty()) {
        Some(tiers) => {
            let mut available = vec![ModelPace::Standard];
            if tiers.iter().any(|t| {
                let t = t.to_lowercase();
                t.contains("fast") || t.contains("priority")
            }) {
                available.push(ModelPace::Fastest);
            }
            PaceCapability {
                available,
                recommended: ModelPace::Standard,
                provenance: CapabilityProvenance::ApiMetadata,
                note: Some(
                    "Model speed tiers reported by provider; action pace is configured separately."
                        .into(),
                ),
            }
        }
        None => PaceCapability::unavailable(
            "Provider does not expose model speed tiers; action speed is independent.",
        ),
    }
}

fn make_unlisted_candidate(
    id: &str,
    provider: ProviderKind,
    probe: Option<&ProbeResult>,
) -> ModelSpec {
    let mut notes = vec![];
    let (availability, provenance) = match probe {
        Some(probe) => {
            let availability = match probe.status {
                ProbeStatus::Verified => ModelAvailability::Available,
                ProbeStatus::ReachableTextOnly => {
                    notes.push("Probe succeeded with text, but did not return a strict Airglide JSON action.".into());
                    ModelAvailability::Limited
                }
                ProbeStatus::AccessDenied | ProbeStatus::ModelUnavailable => {
                    notes.push(probe.message.clone());
                    ModelAvailability::Unavailable
                }
                _ => {
                    notes.push(probe.message.clone());
                    ModelAvailability::Unverified
                }
            };
            (availability, CapabilityProvenance::VerifiedProbe)
        }
        None => {
            notes.push("Run a safe text probe to verify endpoint connectivity.".into());
            (
                ModelAvailability::Unverified,
                CapabilityProvenance::UserConfigured,
            )
        }
    };
    let local = provider == ProviderKind::LocalProcess;
    let usable = probe.map(|p| p.is_usable());
    let capabilities = ModelCapabilities {
        text: CapabilityValue::new(usable, provenance, None),
        vision: if local {
            CapabilityValue::new(
                Some(false),
                CapabilityProvenance::UserConfigured,
                Some("Local tools planner uses text only."),
            )
        } else {
            CapabilityValue::new(
                None,
                CapabilityProvenance::Unknown,
                Some("Vision capability is unverified without a listing API."),
            )
        },
        structured_json: CapabilityValue::new(
            probe.map(|p| p.verified_structured_action),
            provenance,
            None,
        ),
        tools: CapabilityValue::new(if local { Some(true) } else { usable }, provenance, None),
        desktop_actions: CapabilityValue::new(
            if local { Some(false) } else { None },
            if local {
                CapabilityProvenance::UserConfigured
            } else {
                CapabilityProvenance::Unknown
            },
            None,
        ),
        pace: PaceCapability::unavailable("Model speed tiers unavailable for unlisted endpoints."),
    };
    let rank_score = score(id, provider, &capabilities, None, availability);
    ModelSpec {
        id: id.into(),
        display_name: id.into(),
        provider,
        availability,
        capabilities,
        provenance,
        context_window: None,
        notes,
        rank_score,
    }
}

fn build_candidate(
    id: &str,
    display: &str,
    provider: ProviderKind,
    capabilities: ModelCapabilities,
    provenance: CapabilityProvenance,
    context_window: Option<i64>,
) -> ModelSpec {
    let local = provider == ProviderKind::LocalProcess;
    let availability = if !local && capabilities.vision.supported == Some(false) {
        ModelAvailability::Limited
    } else {
        ModelAvailability::Available
    };
    let mut notes = vec![];
    if !local && capabilities.vision.supported == Some(false) {
        notes.push(
            "Text-only model; screen context and vision desktop actions are unavailable.".into(),
        );
    } else if !local && capabilities.vision.supported.is_none() {
        notes.push(
            "Vision support was not reported by the provider; test screen context if needed."
                .into(),
        );
    }
    let rank_score = score(id, provider, &capabilities, context_window, availability);
    ModelSpec {
        id: id.into(),
        display_name: display.into(),
        provider,
        availability,
        capabilities,
        provenance,
        context_window,
        notes,
        rank_score,
    }
}

/// Ranking used to order candidates and pick the recommendation.
pub fn score(
    id: &str,
    provider: ProviderKind,
    caps: &ModelCapabilities,
    context: Option<i64>,
    availability: ModelAvailability,
) -> i64 {
    let mut total = match availability {
        ModelAvailability::Available => 400,
        ModelAvailability::Limited => 200,
        ModelAvailability::Unverified => 100,
        ModelAvailability::Unavailable => -500,
    };
    if provider == ProviderKind::LocalProcess {
        if caps.tools.is_supported() {
            total += 150;
        }
        if caps.structured_json.is_supported() {
            total += 100;
        }
    } else {
        if caps.vision.is_supported() {
            total += 250;
        }
        if caps.desktop_actions.is_supported() {
            total += 150;
        }
        if caps.structured_json.is_supported() {
            total += 80;
        }
    }
    let lower = id.to_lowercase();
    let has = |tokens: &[&str]| tokens.iter().any(|t| lower.contains(t));
    total += if has(&["gpt-6", "gpt-5"]) {
        140
    } else if has(&["gpt-4.1", "gpt-4o"]) {
        120
    } else if has(&["claude-opus-4", "claude-sonnet-4", "claude-4"]) {
        135
    } else if has(&["claude-3-7", "claude-3-5"]) {
        120
    } else if has(&["gemini-2.5", "gemini-3", "gemini-4"]) {
        130
    } else if has(&["gemini-2.0", "gemini-1.5-pro"]) {
        110
    } else if has(&["o4", "o3"]) {
        115
    } else {
        0
    };
    if has(&["mini", "nano", "haiku", "flash-lite"]) {
        total -= 15;
    }
    if has(&["preview", "exp", "beta"]) {
        total -= 5;
    }
    if context.is_some_and(|c| c >= 128_000) {
        total += 20;
    }
    total
}

fn make_recommendation(
    provider: ProviderKind,
    candidates: &[ModelSpec],
    host: Option<&str>,
) -> Option<ModelRecommendation> {
    let available = |c: &&ModelSpec| c.availability != ModelAvailability::Unavailable;
    let (openai, suggested_model, suggested_effort) = OPENAI_SUGGESTION;
    let suggested = matches!(
        provider,
        ProviderKind::OpenAICompatible | ProviderKind::LocalProcess
    ) && host == Some(openai);
    let suggested = suggested
        .then(|| {
            candidates
                .iter()
                .filter(available)
                .find(|c| c.id == suggested_model)
        })
        .flatten();
    let best = suggested.or_else(|| candidates.iter().find(available))?;
    let local = provider == ProviderKind::LocalProcess;
    let screen = !local && best.capabilities.vision.is_supported();
    // Sight unknown is not "cannot act": actions run through Desktop Control without screen context.
    let actions = !local
        && if screen {
            best.capabilities.desktop_actions.is_supported()
        } else {
            best.capabilities.vision.supported.is_none()
        };
    let mut gaps = best.notes.clone();
    if !local && !screen {
        gaps.push("Recommended for text-only use because no vision-capable model was available for this key.".into());
    }
    let reason = if local {
        "Recommended for local tools JSON planning."
    } else if screen && actions {
        "Recommended for screen context and desktop guidance."
    } else if actions {
        "Best available model for this key. It can act through Desktop Control without screen context."
    } else {
        "Best available model for this key (text assistant)."
    };
    Some(ModelRecommendation {
        model_id: best.id.clone(),
        provider,
        screen_context: screen,
        allow_actions: actions,
        reason: reason.into(),
        gaps,
        provenance: if best.capabilities.vision.provenance == CapabilityProvenance::ApiMetadata {
            CapabilityProvenance::ApiMetadata
        } else {
            best.provenance
        },
        effort: suggested.map(|_| suggested_effort.to_string()),
    })
}

fn tool(
    id: &str,
    kind: ToolKind,
    title: &str,
    available: bool,
    provenance: CapabilityProvenance,
    detail: &str,
) -> DiscoveredTool {
    DiscoveredTool {
        id: id.into(),
        kind,
        title: title.into(),
        available,
        provenance,
        detail: detail.into(),
    }
}

fn build_tools(
    provider: ProviderKind,
    selected: Option<&ModelSpec>,
    probe: Option<&ProbeResult>,
) -> Vec<DiscoveredTool> {
    match provider {
        ProviderKind::Demo => vec![tool(
            "text-assistant",
            ToolKind::TextAssistant,
            "Offline Preview",
            true,
            CapabilityProvenance::UserConfigured,
            "Runs local simulated preview without remote inference.",
        )],
        ProviderKind::LocalProcess => vec![
            tool(
                "local-tools",
                ToolKind::LocalTools,
                "Local Tools Planner",
                selected.is_none_or(|s| s.availability != ModelAvailability::Unavailable)
                    && probe.is_none_or(|p| p.is_usable()),
                selected
                    .map(|s| s.provenance)
                    .unwrap_or(CapabilityProvenance::UserConfigured),
                "Plans local desktop commands from text and recent tool output.",
            ),
            tool(
                "screen-context",
                ToolKind::ScreenContext,
                "Screen Context",
                false,
                CapabilityProvenance::ApiMetadata,
                "Not used by the text-only local tools planner.",
            ),
        ],
        ProviderKind::Custom => {
            let verified = probe.is_some_and(|p| p.is_usable());
            vec![
                tool(
                    "custom-adapter",
                    ToolKind::CustomAdapter,
                    "Custom JSON Adapter",
                    probe.is_none() || verified,
                    if probe.is_some() {
                        CapabilityProvenance::VerifiedProbe
                    } else {
                        CapabilityProvenance::UserConfigured
                    },
                    if verified {
                        "Custom endpoint verified with safe text probe."
                    } else {
                        "Uses user-defined JSON request template and response path."
                    },
                ),
                tool(
                    "screen-context",
                    ToolKind::ScreenContext,
                    "Screen Context",
                    true,
                    CapabilityProvenance::UserConfigured,
                    "Sends $jpeg or $dataURL when enabled in your JSON template and screen capture is allowed.",
                ),
            ]
        }
        _ => {
            let vision = selected.is_some_and(|s| s.capabilities.vision.is_supported());
            let actions = selected.is_some_and(|s| s.capabilities.desktop_actions.is_supported());
            vec![
                tool(
                    "text-assistant",
                    ToolKind::TextAssistant,
                    "Text Assistant",
                    selected.is_some_and(|s| s.availability != ModelAvailability::Unavailable),
                    selected.map(|s| s.provenance).unwrap_or_default(),
                    if selected.is_some() {
                        "Ready for text replies and styled bubbles."
                    } else {
                        "Select or discover a compatible model."
                    },
                ),
                tool(
                    "screen-context",
                    ToolKind::ScreenContext,
                    "Screen Context",
                    vision,
                    selected
                        .map(|s| s.capabilities.vision.provenance)
                        .unwrap_or_default(),
                    if vision {
                        "Model supports image input; requires screen capture permission."
                    } else {
                        "Selected model is text-only or vision support is unverified."
                    },
                ),
                tool(
                    "desktop-actions",
                    ToolKind::DesktopActions,
                    "Desktop Actions",
                    actions,
                    selected
                        .map(|s| s.capabilities.desktop_actions.provenance)
                        .unwrap_or_default(),
                    if actions {
                        "Supports guided and approved clicks, scrolling and typing with desktop control permission."
                    } else {
                        "Requires a vision-capable model with structured JSON support."
                    },
                ),
            ]
        }
    }
}
