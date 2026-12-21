//! Ported `ProviderDiscoveryTests`, `Adapters` and `Models` behaviour against a fixture transport.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;

use super::*;
use crate::actions::Action;
use crate::models::{ModelLibrary, ProviderKind, ProviderProfile, Settings};
use crate::presentation::reply::Reply;
use crate::providers::client::DesktopPlan;
use crate::traits::desktop::MemoryVault;
use crate::traits::http::{HttpRequest, HttpResponse, HttpTransport, TransportError};

type Handler =
    Box<dyn Fn(&HttpRequest, usize) -> Result<HttpResponse, TransportError> + Send + Sync>;

struct Fixture {
    handler: Handler,
    requests: Mutex<Vec<HttpRequest>>,
}

impl Fixture {
    fn new(
        handler: impl Fn(&HttpRequest, usize) -> Result<HttpResponse, TransportError>
        + Send
        + Sync
        + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            handler: Box::new(handler),
            requests: Mutex::new(vec![]),
        })
    }

    fn ok(status: u16, body: &str) -> Arc<Self> {
        let body = body.to_string();
        Self::new(move |_, _| Ok(HttpResponse::new(status, body.clone().into_bytes())))
    }

    fn count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }

    fn last(&self) -> HttpRequest {
        self.requests.lock().unwrap().last().cloned().unwrap()
    }
}

#[async_trait]
impl HttpTransport for Fixture {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        let index = {
            let mut requests = self.requests.lock().unwrap();
            requests.push(request.clone());
            requests.len()
        };
        (self.handler)(&request, index)
    }
}

fn no_retry() -> DiscoveryOptions {
    DiscoveryOptions {
        max_retries: 0,
        ..Default::default()
    }
}

fn settings(provider: ProviderKind) -> Settings {
    Settings::new(provider, provider.default_endpoint(), "")
}

#[tokio::test]
async fn open_ai_discovery_provenance_and_recommendation() {
    let fixture = Fixture::new(|request, _| {
        assert_eq!(request.url, "https://api.openai.com/v1/models");
        assert_eq!(
            request.header("Authorization"),
            Some("Bearer dummy-openai-key")
        );
        Ok(HttpResponse::new(
            200,
            r#"{"data":[{"id":"text-embedding-3-large"},{"id":"whisper-1"},{"id":"o1-mini"},
            {"id":"gpt-4o-mini","context_window":128000},
            {"id":"gpt-4.1","context_window":1000000,"capabilities":{"vision":true,"structured_outputs":true},"speed_tiers":["default","fastest"]}]}"#,
        ))
    });
    let catalog = ProviderCatalog::discover(
        fixture.as_ref(),
        &settings(ProviderKind::OpenAICompatible),
        "dummy-openai-key",
        no_retry(),
    )
    .await
    .unwrap();
    assert_eq!(catalog.status, CatalogDiscoveryStatus::Listed);
    assert!(catalog.error().is_none());
    assert_eq!(
        catalog
            .candidates
            .iter()
            .map(|c| c.id.as_str())
            .collect::<Vec<_>>(),
        ["gpt-4.1", "gpt-4o-mini", "o1-mini"]
    );
    let rec = catalog.recommendation.clone().unwrap();
    assert_eq!(rec.model_id, "gpt-4.1");
    assert!(rec.screen_context && rec.allow_actions);
    let flagship = catalog.candidate("gpt-4.1").unwrap();
    assert_eq!(
        flagship.capabilities.vision.provenance,
        CapabilityProvenance::ApiMetadata
    );
    assert_eq!(
        flagship.capabilities.pace.available,
        vec![ModelPace::Standard, ModelPace::Fastest]
    );
    let mini = catalog.candidate("gpt-4o-mini").unwrap();
    assert_eq!(
        mini.capabilities.vision.provenance,
        CapabilityProvenance::Inferred
    );
    assert_eq!(
        mini.capabilities.pace.available,
        vec![ModelPace::Unavailable]
    );
    let text_only = catalog.candidate("o1-mini").unwrap();
    assert_eq!(text_only.availability, ModelAvailability::Limited);
    assert_eq!(
        text_only.capabilities.desktop_actions.supported,
        Some(false)
    );
    let screen = catalog
        .tools
        .iter()
        .find(|t| t.kind == catalog::ToolKind::ScreenContext)
        .unwrap();
    assert!(screen.available);
    assert_eq!(screen.provenance, CapabilityProvenance::ApiMetadata);
}

#[tokio::test]
async fn anthropic_pagination_and_gemini_filtering() {
    let fixture = Fixture::new(|request, _| {
        assert_eq!(request.header("x-api-key"), Some("dummy-anthropic-key"));
        assert_eq!(request.header("anthropic-version"), Some("2023-06-01"));
        let body = if request.url.contains("after_id=claude-3-5-haiku") {
            r#"{"data":[{"id":"claude-sonnet-4-20250514","display_name":"Claude Sonnet 4","max_input_tokens":200000}],"has_more":false}"#
        } else {
            r#"{"data":[{"id":"claude-3-5-haiku","display_name":"Claude 3.5 Haiku"}],"has_more":true,"last_id":"claude-3-5-haiku"}"#
        };
        Ok(HttpResponse::new(200, body))
    });
    let catalog = ProviderCatalog::discover(
        fixture.as_ref(),
        &settings(ProviderKind::Anthropic),
        "dummy-anthropic-key",
        no_retry(),
    )
    .await
    .unwrap();
    assert_eq!(catalog.candidates.len(), 2);
    assert_eq!(
        catalog.recommended_candidate().unwrap().display_name,
        "Claude Sonnet 4"
    );
    assert_eq!(
        catalog
            .recommended_candidate()
            .unwrap()
            .capabilities
            .vision
            .provenance,
        CapabilityProvenance::Inferred
    );

    let fixture = Fixture::new(|request, _| {
        assert!(
            request
                .url
                .starts_with("https://generativelanguage.googleapis.com/v1beta/models?")
        );
        assert_eq!(request.header("x-goog-api-key"), Some("dummy-gemini-key"));
        let body = if request.url.contains("pageToken=p2") {
            r#"{"models":[{"name":"models/gemini-2.5-pro","displayName":"Gemini 2.5 Pro","inputTokenLimit":1048576,"supportedGenerationMethods":["generateContent"]}]}"#
        } else {
            r#"{"models":[{"name":"models/embedding-001","supportedGenerationMethods":["embedContent"]},
               {"name":"models/gemini-2.0-flash","displayName":"Gemini 2.0 Flash","supportedGenerationMethods":["generateContent"]}],"nextPageToken":"p2"}"#
        };
        Ok(HttpResponse::new(200, body))
    });
    let catalog = ProviderCatalog::discover(
        fixture.as_ref(),
        &settings(ProviderKind::Gemini),
        "dummy-gemini-key",
        no_retry(),
    )
    .await
    .unwrap();
    assert_eq!(
        catalog
            .candidates
            .iter()
            .map(|c| c.id.as_str())
            .collect::<Vec<_>>(),
        ["gemini-2.5-pro", "gemini-2.0-flash"]
    );
    assert_eq!(
        catalog
            .recommended_candidate()
            .unwrap()
            .capabilities
            .text
            .provenance,
        CapabilityProvenance::ApiMetadata
    );
}

#[tokio::test]
async fn key_with_limited_models_and_empty_compatible_catalog() {
    let fixture = Fixture::ok(200, r#"{"data":[{"id":"o1-mini"}]}"#);
    let limited = ProviderCatalog::discover(
        fixture.as_ref(),
        &settings(ProviderKind::OpenAICompatible),
        "k",
        no_retry(),
    )
    .await
    .unwrap();
    let rec = limited.recommendation.clone().unwrap();
    assert_eq!(rec.model_id, "o1-mini");
    assert!(!rec.screen_context && !rec.allow_actions);
    assert!(!limited.gaps.is_empty());
    let fixture = Fixture::ok(200, r#"{"data":[{"id":"text-embedding-3-small"}]}"#);
    let empty = ProviderCatalog::discover(
        fixture.as_ref(),
        &settings(ProviderKind::OpenAICompatible),
        "k",
        no_retry(),
    )
    .await
    .unwrap();
    assert_eq!(empty.status, CatalogDiscoveryStatus::EmptyCatalog);
    assert!(empty.recommendation.is_none());
    assert!(empty.gaps[0].contains("compatible"));
}

#[tokio::test]
async fn provider_with_no_listing_api_and_safe_probe() {
    let fixture = Fixture::new(|request, _| {
        if request.url.ends_with("/models") {
            return Ok(HttpResponse::new(404, r#"{"error":"not found"}"#));
        }
        assert!(!request.body_text().contains("image_url"));
        assert!(
            request.header("Authorization").is_none(),
            "loopback servers get no key"
        );
        Ok(HttpResponse::new(
            200,
            r#"{"choices":[{"finish_reason":"stop","message":{"content":"{\"action\":\"done\",\"message\":\"ok\"}"}}]}"#,
        ))
    });
    let local = Settings::new(
        ProviderKind::OpenAICompatible,
        "http://127.0.0.1:8090/v1/chat/completions",
        "local-vision",
    );
    let options = DiscoveryOptions {
        probe_if_unlisted: true,
        ..no_retry()
    };
    let catalog = ProviderCatalog::discover(fixture.as_ref(), &local, "", options)
        .await
        .unwrap();
    assert_eq!(catalog.status, CatalogDiscoveryStatus::NoListingApi);
    assert!(catalog.error().is_none());
    assert_eq!(
        catalog.probe.as_ref().unwrap().status,
        ProbeStatus::Verified
    );
    let rec = catalog.recommendation.unwrap();
    assert_eq!(rec.model_id, "local-vision");
    assert_eq!(rec.provenance, CapabilityProvenance::VerifiedProbe);
}

#[tokio::test]
async fn custom_tool_endpoint_discovery_and_no_listing_fallback() {
    let fixture = Fixture::new(|request, _| {
        assert_eq!(request.url, "http://127.0.0.1:9090/v1/models");
        Ok(HttpResponse::new(
            200,
            r#"{"data":[{"id":"qwen-tools-7b"}]}"#,
        ))
    });
    let tools = Settings::new(
        ProviderKind::LocalProcess,
        "http://127.0.0.1:9090/v1/chat/completions",
        "",
    );
    let listed = ProviderCatalog::discover(fixture.as_ref(), &tools, "", no_retry())
        .await
        .unwrap();
    let rec = listed.recommendation.clone().unwrap();
    assert_eq!(rec.model_id, "qwen-tools-7b");
    assert!(!rec.screen_context && !rec.allow_actions);
    assert!(
        listed
            .tools
            .iter()
            .any(|t| t.kind == catalog::ToolKind::LocalTools && t.available)
    );
    assert!(
        listed
            .tools
            .iter()
            .any(|t| t.kind == catalog::ToolKind::ScreenContext && !t.available)
    );

    let fixture = Fixture::new(|request, _| {
        assert_eq!(request.url, "http://127.0.0.1:9091/step");
        Ok(HttpResponse::new(
            200,
            r#"{"out":{"action":{"action":"done","message":"ok"}}}"#,
        ))
    });
    let mut custom = Settings::new(
        ProviderKind::Custom,
        "http://127.0.0.1:9091/step",
        "my-tool",
    );
    custom.response_path = "out.action".into();
    let options = DiscoveryOptions {
        probe_if_unlisted: true,
        ..no_retry()
    };
    let catalog = ProviderCatalog::discover(fixture.as_ref(), &custom, "", options)
        .await
        .unwrap();
    assert_eq!(catalog.status, CatalogDiscoveryStatus::NoListingApi);
    assert_eq!(catalog.probe.unwrap().status, ProbeStatus::Verified);
    assert!(
        catalog
            .tools
            .iter()
            .any(|t| t.kind == catalog::ToolKind::CustomAdapter && t.available)
    );
}

#[tokio::test]
async fn denied_access_distinct_from_connection_failure_and_key_not_leaked() {
    let secret = "sk-fixture-secret-never-log-12345";
    let fixture = Fixture::ok(401, r#"{"error":"unauthorized"}"#);
    let options = DiscoveryOptions {
        max_retries: 2,
        retry_delay: Duration::from_millis(1),
        ..Default::default()
    };
    let denied = ProviderCatalog::discover(
        fixture.as_ref(),
        &settings(ProviderKind::OpenAICompatible),
        secret,
        options,
    )
    .await
    .unwrap();
    assert_eq!(denied.status, CatalogDiscoveryStatus::AccessDenied);
    assert!(!denied.retryable && denied.error().is_some());
    assert_eq!(fixture.count(), 1);
    assert!(!denied.summary.contains(secret) && !denied.gaps.concat().contains(secret));

    let fixture = Fixture::ok(503, "");
    let failed = ProviderCatalog::discover(
        fixture.as_ref(),
        &settings(ProviderKind::OpenAICompatible),
        secret,
        no_retry(),
    )
    .await
    .unwrap();
    assert_eq!(failed.status, CatalogDiscoveryStatus::ConnectionFailed);
    assert!(failed.retryable);
}

#[tokio::test]
async fn retries_on_transient_failure_succeeds() {
    let fixture = Fixture::new(|_, index| {
        Ok(if index == 1 {
            HttpResponse::new(503, "")
        } else {
            HttpResponse::new(200, r#"{"data":[{"id":"gpt-4o"}]}"#)
        })
    });
    let options = DiscoveryOptions {
        max_retries: 2,
        retry_delay: Duration::from_millis(1),
        ..Default::default()
    };
    let retried = ProviderCatalog::discover(
        fixture.as_ref(),
        &settings(ProviderKind::OpenAICompatible),
        "k",
        options,
    )
    .await
    .unwrap();
    assert_eq!(retried.status, CatalogDiscoveryStatus::Listed);
    assert_eq!(fixture.count(), 2);
    assert_eq!(
        retried.recommendation.map(|r| r.model_id).as_deref(),
        Some("gpt-4o")
    );
}

#[tokio::test]
async fn safe_text_probe_classifications() {
    let client = Client::new(
        Settings::new(
            ProviderKind::OpenAICompatible,
            ProviderKind::OpenAICompatible.default_endpoint(),
            "gpt-4o",
        ),
        "k",
    );
    let cases = [
        (
            200,
            r#"{"choices":[{"finish_reason":"stop","message":{"content":"{\"action\":\"done\",\"message\":\"ok\"}"}}]}"#,
            ProbeStatus::Verified,
        ),
        (
            200,
            r#"{"choices":[{"finish_reason":"stop","message":{"content":"Hello there"}}]}"#,
            ProbeStatus::ReachableTextOnly,
        ),
        (403, "", ProbeStatus::AccessDenied),
        (404, "", ProbeStatus::ModelUnavailable),
        (429, "", ProbeStatus::RateLimited),
        (500, "", ProbeStatus::ConnectionFailed),
    ];
    for (status, body, expected) in cases {
        let fixture = Fixture::ok(status, body);
        let result = client
            .probe(fixture.as_ref(), Duration::from_secs(15))
            .await
            .unwrap();
        assert_eq!(result.status, expected, "{status} {body}");
        assert!(!fixture.last().body_text().contains("image_url"));
    }
    let fixture = Fixture::new(|_, _| Err(TransportError::Offline));
    assert_eq!(
        client
            .probe(fixture.as_ref(), Duration::ZERO)
            .await
            .unwrap()
            .status,
        ProbeStatus::ConnectionFailed
    );
}

fn adapter(provider: ProviderKind) -> Client {
    Client::new(
        Settings::new(provider, provider.default_endpoint(), "vision"),
        "example",
    )
}

fn check(provider: ProviderKind, payload: Value, auth: &str, image_marker: &str) {
    let frame = [1u8, 2, 3];
    let client = adapter(provider);
    let request = client.request("read this", &frame).unwrap();
    assert!(request.header(auth).is_some(), "{provider:?} {auth}");
    let wire = request.body_text();
    assert!(wire.contains(image_marker), "{wire}");
    assert!(wire.contains("AQID"));
    assert!(wire.contains("read this"));
    let action = client
        .decode(&serde_json::to_vec(&payload).unwrap())
        .unwrap();
    assert_eq!(action, Action::point(0.5, 0.2, Some("Here")));
}

const OUTPUT: &str = r#"{"action":"point","x":0.5,"y":0.2,"message":"Here"}"#;

#[test]
fn provider_adapters_round_trip() {
    check(
        ProviderKind::OpenAICompatible,
        serde_json::json!({"choices":[{"message":{"content": OUTPUT}}]}),
        "Authorization",
        "image_url",
    );
    check(
        ProviderKind::Anthropic,
        serde_json::json!({"content":[{"type":"thinking","text":"ignore"},{"type":"text","text": OUTPUT}]}),
        "x-api-key",
        "media_type",
    );
    check(
        ProviderKind::Gemini,
        serde_json::json!({"candidates":[{"content":{"parts":[{"text": OUTPUT}]}}]}),
        "x-goog-api-key",
        "inlineData",
    );
    let gemini = adapter(ProviderKind::Gemini)
        .request("read", &[1, 2, 3])
        .unwrap();
    assert!(gemini.url.ends_with("/vision:generateContent"));
    let anthropic = adapter(ProviderKind::Anthropic)
        .request("read", &[])
        .unwrap();
    assert_eq!(anthropic.header("anthropic-version"), Some("2023-06-01"));
}

#[test]
fn custom_template_and_response_path() {
    let mut config = Settings::new(ProviderKind::Custom, "http://127.0.0.1:1234/step", "");
    config.response_path = "results.0.actionObject".into();
    config.template = r#"{"parts":["$prompt",{"input":"$jpeg"}]}"#.into();
    let client = Client::new(config, "");
    let prompt = "\"$jpeg\" \n新";
    let request = client.request(prompt, &[1, 2, 3]).unwrap();
    let body: Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(body["parts"][0], prompt);
    assert_eq!(body["parts"][1]["input"], "AQID");
    assert!(request.header("Authorization").is_none());
    let response = format!(r#"{{"results":[{{"actionObject":{OUTPUT}}}]}}"#);
    assert_eq!(
        client
            .decode(response.as_bytes())
            .unwrap()
            .message
            .as_deref(),
        Some("Here")
    );
    assert!(client.decode(b"{}").is_err());
}

#[test]
fn invalid_responses_and_fences() {
    let chat = adapter(ProviderKind::OpenAICompatible);
    let truncated =
        serde_json::json!({"choices":[{"finish_reason":"length","message":{"content": OUTPUT}}]});
    assert!(
        chat.decode(&serde_json::to_vec(&truncated).unwrap())
            .is_err()
    );
    let custom = adapter(ProviderKind::Custom);
    assert!(custom.decode(br#"{"action":"other"}"#).is_err());
    assert!(
        custom
            .decode(br#"{"action":"click","x":44,"y":32}"#)
            .is_err()
    );
    assert!(custom.decode(b"null").is_err());
    let fenced = serde_json::json!({"choices":[{"finish_reason":"stop","message":{"content": format!("```json\n{OUTPUT}\n```")}}]});
    assert_eq!(
        chat.decode(&serde_json::to_vec(&fenced).unwrap())
            .unwrap()
            .message
            .as_deref(),
        Some("Here")
    );
}

#[test]
fn text_only_requests_never_carry_images() {
    let prompt = Client::instruction("Hello", &[], &[], true, None, "Private window", false);
    assert!(!prompt.contains("Private window"));
    assert!(!prompt.contains("propose one click"));
    for provider in [
        ProviderKind::OpenAICompatible,
        ProviderKind::Anthropic,
        ProviderKind::Gemini,
        ProviderKind::Custom,
    ] {
        let wire = adapter(provider).request(&prompt, &[]).unwrap().body_text();
        assert!(wire.contains("Hello"));
        for marker in [
            "image_url",
            "media_type",
            "inlineData",
            "base64,",
            "input_image",
            "\"images\"",
        ] {
            assert!(!wire.contains(marker), "{provider:?} {marker}");
        }
    }
    let tools = adapter(ProviderKind::LocalProcess)
        .request("Summarize", &[1, 2, 3])
        .unwrap()
        .body_text();
    assert!(
        tools.contains("Summarize")
            && !tools.contains("image_url")
            && tools.contains("json_object")
    );
    let with_reply = Client::instruction(
        "x",
        &["a".into()],
        &[Action::click(0.1, 0.2)],
        true,
        Some(&Reply::new("Hi")),
        "Front app: kitty",
        true,
    );
    assert!(with_reply.contains("Linux desktop"));
    assert!(with_reply.contains(r#"Current reply (data): {"style":{},"text":"Hi"}"#));
    assert!(
        with_reply.contains(r#"Already executed this turn: [{"action":"click","x":0.1,"y":0.2}]"#)
    );
}

#[test]
fn switch_routes_to_selected_model() {
    let mut library = ModelLibrary::default();
    let mut primary = ProviderProfile::default();
    primary.settings.model = "first".into();
    let mut alternative = ProviderProfile::default();
    alternative.settings.model = "second".into();
    for profile in [&primary, &alternative, &primary] {
        library.use_profile(Some(profile.clone()));
        let request = Client::new(library.active_settings(), "")
            .request("Hello", &[])
            .unwrap();
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        assert_eq!(body["model"], profile.settings.model.as_str());
    }
    let before = primary.settings.account().unwrap();
    primary.settings.endpoint = "https://example.org/other".into();
    library.use_profile(Some(primary.clone()));
    assert_eq!(library.profiles.len(), 2);
    assert_ne!(before, primary.settings.account().unwrap());
}

struct Recorder(Mutex<Vec<ProviderLimitMetadata>>);

#[async_trait]
impl UsageObserver for Recorder {
    async fn observe(
        &self,
        metadata: ProviderLimitMetadata,
    ) -> Result<(), crate::error::UserIssue> {
        self.0.lock().unwrap().push(metadata);
        Ok(())
    }
}

#[tokio::test]
async fn usage_is_reported_before_errors_and_plans_decode() {
    let recorder = Arc::new(Recorder(Mutex::new(vec![])));
    let client = Client::new(
        Settings::new(
            ProviderKind::LocalProcess,
            ProviderKind::LocalProcess.default_endpoint(),
            "local",
        ),
        "",
    )
    .with_usage(recorder.clone());
    let fixture = Fixture::new(|_, _| {
        Ok(HttpResponse::new(
            429,
            r#"{"error":{"code":"rate_limit_exceeded","message":"slow down"}}"#,
        )
        .with_header("retry-after", "4"))
    });
    let error = client
        .plan(fixture.as_ref(), "chart it", "", false)
        .await
        .unwrap_err();
    assert!(
        error
            .0
            .contains("rate limit reached: slow down. Retry after 4s."),
        "{}",
        error.0
    );
    assert_eq!(recorder.0.lock().unwrap()[0].retry_after_seconds, Some(4.0));

    let fixture = Fixture::ok(
        200,
        r#"{"choices":[{"finish_reason":"stop","message":{"content":"{\"action\":\"bar\",\"title\":\"Visitors\",\"labels\":[\"Mon\"],\"values\":[4]}"}}]}"#,
    );
    let command = client
        .plan(fixture.as_ref(), "chart it", "", false)
        .await
        .unwrap();
    assert_eq!(command.title.as_deref(), Some("Visitors"));
    assert!(fixture.last().body_text().contains("Last output: "));
}

#[tokio::test]
async fn api_keys_come_only_from_the_secret_service() {
    let vault = MemoryVault::new();
    let official = Settings::new(
        ProviderKind::OpenAICompatible,
        ProviderKind::OpenAICompatible.default_endpoint(),
        "gpt-5",
    );
    assert_eq!(resolve_api_key(&official, &vault).await.unwrap(), "");
    use crate::traits::desktop::SecretVault;
    vault
        .write(&official.account().unwrap(), "sk-vault")
        .await
        .unwrap();
    assert_eq!(
        resolve_api_key(&official, &vault).await.unwrap(),
        "sk-vault"
    );
}

// ModelReplyTests.testModelsMayPressOnlyShortcutsFromTheList
#[test]
fn models_may_press_only_shortcuts_from_the_list() {
    let acting = Client::instruction("close this tab", &[], &[], true, None, "", true);
    assert!(acting.contains(r#"{"action":"key","text":"ctrl+w"}"#));
    assert!(acting.contains("ctrl+t (new tab)"));
    assert!(acting.contains("press it instead of explaining how"));
    let guiding = Client::instruction("close this tab", &[], &[], false, None, "", true);
    assert!(!guiding.contains("ctrl+t (new tab)"));

    let Ok(DesktopPlan::Shortcut(shortcut)) =
        Client::desktop_plan(br#"{"action":"key","text":"Control-T"}"#)
    else {
        panic!("Expected a shortcut");
    };
    assert_eq!(shortcut.text, "ctrl+t");
    for refused in [
        r#"{"action":"key","text":"ctrl+shift+t"}"#,
        r#"{"action":"key"}"#,
        r#"{"action":"key","text":"ctrl+alt+escape"}"#,
    ] {
        assert!(
            Client::desktop_plan(refused.as_bytes()).is_err(),
            "{refused}"
        );
    }
    assert!(matches!(
        Client::desktop_plan(br#"{"action":"answer","text":"4"}"#),
        Ok(DesktopPlan::Command(_))
    ));
}

// ModelWaitTests.testTheClientSaysWhenItsRequestLeavesAndWhenItEnds
#[tokio::test]
async fn the_client_says_when_its_request_leaves_and_when_it_ends() {
    let events = Arc::new(Mutex::new(Vec::<bool>::new()));
    let seen = events.clone();
    let settings = Settings::new(
        ProviderKind::OpenAICompatible,
        "https://fixture.invalid/v1/chat/completions",
        "gpt-6-luna",
    );
    let mut client = Client::new(settings, "fixture-key");
    client.on_wait = Some(Arc::new(move |waiting| seen.lock().unwrap().push(waiting)));
    let fixture = Fixture::new(|_, index| {
        match index {
        1 => Ok(HttpResponse::new(
            200,
            br#"{"choices":[{"finish_reason":"stop","message":{"content":"{\"action\":\"done\",\"message\":\"ok\"}"}}]}"#.to_vec(),
        )),
        2 => Ok(HttpResponse::new(500, vec![])),
        _ => Err(TransportError::Offline),
    }
    });
    for _ in 0..3 {
        let _ = client
            .next(fixture.as_ref(), "hello", &[], &[], &[], None, "")
            .await;
    }
    assert_eq!(
        *events.lock().unwrap(),
        [true, false, true, false, true, false]
    );
}

// ReasoningEffortTests
fn unique(host: &str) -> String {
    format!(
        "https://{host}-{}.invalid/v1/chat/completions",
        &uuid::Uuid::new_v4().to_string()[..8]
    )
}

fn json_body(request: &HttpRequest) -> Value {
    serde_json::from_slice(&request.body).unwrap()
}

fn with_effort(provider: ProviderKind, endpoint: &str, model: &str, effort: &str) -> Settings {
    Settings {
        effort: Some(effort.into()),
        ..Settings::new(provider, endpoint, model)
    }
}

#[test]
fn a_saved_effort_goes_out_only_with_providers_that_take_it() {
    let request =
        |settings: Settings| json_body(&Client::new(settings, "").request("Hello", &[]).unwrap());
    let chat = with_effort(
        ProviderKind::OpenAICompatible,
        &unique("effort"),
        "gpt-6-luna",
        "low",
    );
    assert_eq!(request(chat)["reasoning_effort"], "low");
    let tools = with_effort(
        ProviderKind::LocalProcess,
        "http://127.0.0.1:8080/v1/chat/completions",
        &format!("effort-tools-{}", uuid::Uuid::new_v4()),
        "medium",
    );
    let tools = request(tools);
    assert_eq!(tools["reasoning_effort"], "medium");
    assert_eq!(tools["max_tokens"], 640);
    let messages = request(with_effort(
        ProviderKind::Anthropic,
        &unique("messages"),
        "messages-model",
        "high",
    ));
    assert_eq!(messages["output_config"]["effort"], "high");
    assert!(messages.get("reasoning_effort").is_none());
    for settings in [
        with_effort(
            ProviderKind::Gemini,
            ProviderKind::Gemini.default_endpoint(),
            "gemini-model",
            "low",
        ),
        with_effort(
            ProviderKind::Custom,
            "https://custom.invalid/step",
            "",
            "low",
        ),
    ] {
        let body = Client::new(settings.clone(), "")
            .request("Hello", &[])
            .unwrap()
            .body;
        assert!(
            !String::from_utf8(body).unwrap().contains("effort"),
            "{:?}",
            settings.provider
        );
    }
    // The provider's default, and a value Manage Models never offers, send nothing.
    for effort in [None, Some("none"), Some("max")] {
        let settings = Settings {
            effort: effort.map(str::to_string),
            ..Settings::new(
                ProviderKind::OpenAICompatible,
                unique("effort"),
                "gpt-6-luna",
            )
        };
        assert!(request(settings).get("reasoning_effort").is_none());
    }
    assert_eq!(Settings::EFFORT_LEVELS, ["low", "medium", "high"]);
    assert!(!settings(ProviderKind::Gemini).takes_effort());
    assert!(settings(ProviderKind::LocalProcess).takes_effort());
}

#[tokio::test]
async fn a_refused_effort_is_sent_once_more_without_it_and_remembered_for_the_session() {
    let answer = r#"{"choices":[{"finish_reason":"stop","message":{"content":"{\"action\":\"done\",\"message\":\"ok\"}"}}]}"#;
    let refusal = r#"{"error":{"message":"Unrecognized request argument supplied: reasoning_effort","type":"invalid_request_error","param":"reasoning_effort"}}"#;
    let chat = with_effort(
        ProviderKind::OpenAICompatible,
        &unique("effort"),
        "gpt-6-luna",
        "low",
    );
    let fixture = Fixture::new(move |_, index| {
        Ok(if index == 1 {
            HttpResponse::new(400, refusal.as_bytes().to_vec())
        } else {
            HttpResponse::new(200, answer.as_bytes().to_vec())
        })
    });
    for _ in 0..2 {
        let step = Client::new(chat.clone(), "fixture-key")
            .next(fixture.as_ref(), "Hello", &[], &[], &[], None, "")
            .await
            .unwrap();
        assert_eq!(step.message.as_deref(), Some("ok"));
    }
    let bodies: Vec<Value> = fixture
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(json_body)
        .collect();
    assert_eq!(bodies.len(), 3);
    assert_eq!(bodies[0]["reasoning_effort"], "low");
    assert!(bodies[1].get("reasoning_effort").is_none());
    assert!(
        bodies[2].get("reasoning_effort").is_none(),
        "the refusal was not remembered"
    );

    // The Messages provider names its field in the message.
    let messages = with_effort(
        ProviderKind::Anthropic,
        &unique("messages"),
        "messages-model",
        "low",
    );
    let fixture = Fixture::new(|_, index| {
        Ok(if index == 1 {
            HttpResponse::new(
                400,
                br#"{"type":"error","error":{"type":"invalid_request_error","message":"output_config: Extra inputs are not permitted"}}"#.to_vec(),
            )
        } else {
            HttpResponse::new(
                200,
                br#"{"type":"message","stop_reason":"end_turn","content":[{"type":"text","text":"{\"action\":\"done\",\"message\":\"ok\"}"}]}"#.to_vec(),
            )
        })
    });
    Client::new(messages, "fixture-key")
        .next(fixture.as_ref(), "Hello", &[], &[], &[], None, "")
        .await
        .unwrap();
    let bodies: Vec<Value> = fixture
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(json_body)
        .collect();
    assert_eq!(bodies.len(), 2);
    assert!(bodies[0].get("output_config").is_some());
    assert!(bodies[1].get("output_config").is_none());
    assert_eq!(bodies[1]["max_tokens"], 1024);

    // Any other bad request is not sent again.
    let other = with_effort(
        ProviderKind::OpenAICompatible,
        &unique("effort"),
        "gpt-6-luna",
        "low",
    );
    let fixture = Fixture::ok(
        400,
        r#"{"error":{"message":"Invalid value for messages","param":"messages"}}"#,
    );
    assert!(
        Client::new(other, "fixture-key")
            .next(fixture.as_ref(), "Hello", &[], &[], &[], None, "")
            .await
            .is_err()
    );
    assert_eq!(fixture.count(), 1);
}

#[test]
fn the_saved_effort_survives_a_relaunch() {
    let saved = with_effort(
        ProviderKind::OpenAICompatible,
        ProviderKind::OpenAICompatible.default_endpoint(),
        "gpt-6-luna",
        "low",
    );
    let mut stored = serde_json::to_value(&saved).unwrap();
    assert_eq!(
        serde_json::from_value::<Settings>(stored.clone())
            .unwrap()
            .effort
            .as_deref(),
        Some("low")
    );
    // A model saved before the setting existed reads as the provider default.
    stored.as_object_mut().unwrap().remove("effort");
    let older: Settings = serde_json::from_value(stored).unwrap();
    assert_eq!(older.effort, None);
    assert_eq!(older.model, "gpt-6-luna");
}

#[test]
fn the_suggestion_fills_only_what_is_not_chosen() {
    let rec = ModelRecommendation {
        model_id: "gpt-6-luna".into(),
        provider: ProviderKind::OpenAICompatible,
        screen_context: true,
        allow_actions: true,
        reason: "Suggested".into(),
        gaps: vec![],
        provenance: CapabilityProvenance::Inferred,
        effort: Some("low".into()),
    };
    let chosen = with_effort(
        ProviderKind::OpenAICompatible,
        ProviderKind::OpenAICompatible.default_endpoint(),
        "gpt-6.1-terra",
        "high",
    );
    assert_eq!(rec.applied(&chosen).effort.as_deref(), Some("high"));
    assert_eq!(
        rec.applied(&settings(ProviderKind::OpenAICompatible))
            .effort
            .as_deref(),
        Some("low")
    );
}

#[tokio::test]
async fn open_ais_endpoint_suggests_gpt_6_luna_with_low_effort() {
    let listing = |models: &'static [&'static str]| {
        Fixture::new(move |_, _| {
            let data: Vec<Value> = models
                .iter()
                .map(|id| {
                    if *id == "gpt-6-luna" {
                        serde_json::json!({"id": id})
                    } else {
                        serde_json::json!({"id": id, "context_window": 1_000_000})
                    }
                })
                .collect();
            Ok(HttpResponse::new(
                200,
                serde_json::to_vec(&serde_json::json!({ "data": data })).unwrap(),
            ))
        })
    };
    let discover = |settings: Settings, models: &'static [&'static str]| async move {
        ProviderCatalog::discover(
            listing(models).as_ref(),
            &settings,
            "fixture-key",
            no_retry(),
        )
        .await
        .unwrap()
        .recommendation
        .unwrap()
    };
    let all: &[&str] = &["gpt-4.1", "gpt-6.1-terra", "gpt-6-luna"];
    let openai = settings(ProviderKind::OpenAICompatible);
    let proxy = Settings::new(
        ProviderKind::OpenAICompatible,
        "https://proxy.invalid/v1/chat/completions",
        "",
    );
    // gpt-6.1-terra ranks above it, so the pick is the suggestion, not the ranking.
    assert_eq!(discover(proxy.clone(), all).await.model_id, "gpt-6.1-terra");
    let listed = discover(openai.clone(), all).await;
    assert_eq!(listed.model_id, "gpt-6-luna");
    assert_eq!(listed.effort.as_deref(), Some("low"));
    // A key that does not list it gets the usual pick, at the provider's default effort.
    let unlisted = discover(openai, &["gpt-4.1", "gpt-6.1-terra"]).await;
    assert_ne!(unlisted.model_id, "gpt-6-luna");
    assert_eq!(unlisted.effort, None);
    // Other endpoints keep the provider default.
    assert_eq!(discover(proxy, &["gpt-6-luna"]).await.effort, None);
}

// ModelReplyTests, HonestRepliesTests, SightlessActingTests, AppForwardTests,
// ChatCompletionFieldsTests, RequestFailureMessagesTests and ModelAbilityTests: fixture replies
// in the shapes chat, reasoning and local models return. None comes from a live model.

use super::client::ChatCompletionFields;
use super::model_reply::{
    DesktopRequest, ModelReply, ModelReplyIssue, ModelReplyKind, PICTURES_REFUSED,
};
use crate::actions::ActionKind;
use crate::planning::PlannerCapabilities;

fn chat(content: &str) -> Vec<u8> {
    chat_finish(content, "stop")
}

fn chat_finish(content: &str, finish: &str) -> Vec<u8> {
    serde_json::to_vec(
        &serde_json::json!({"choices":[{"finish_reason": finish, "message":{"content": content}}]}),
    )
    .unwrap()
}

fn kind<T>(result: Result<T, crate::error::UserIssue>) -> Option<ModelReplyKind> {
    result.err().and_then(|issue| ModelReplyIssue::kind(&issue))
}

fn fixture_chat(allow_actions: bool, screen: bool) -> Client {
    let mut settings = Settings::new(
        ProviderKind::OpenAICompatible,
        "https://fixture.invalid/v1/chat/completions",
        "fixture",
    );
    settings.allow_actions = allow_actions;
    settings.screen_context = Some(screen);
    Client::new(settings, "fixture-key")
}

/// Answers requests in order, then HTTP 500.
fn replies(answers: Vec<(u16, Vec<u8>)>) -> Arc<Fixture> {
    Fixture::new(move |_, index| {
        Ok(answers
            .get(index - 1)
            .map(|(status, body)| HttpResponse::new(*status, body.clone()))
            .unwrap_or_else(|| HttpResponse::new(500, vec![])))
    })
}

fn bodies(fixture: &Fixture) -> Vec<String> {
    fixture
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(|r| r.body_text())
        .collect()
}

#[test]
fn recovers_the_action_from_reasoning_fences_and_sentences() {
    let close = Action::key("return");
    let adapter = fixture_chat(false, false);
    for reply in [
        r#"{"action":"key","text":"return"}"#,
        "```json\n{\"action\":\"key\",\"text\":\"return\"}\n```",
        "Sure.\n```\n{\"action\":\"key\",\"text\":\"return\"}\n```\nDone.",
        "<think>The user wants Return. {not json} I will press it.</think>\n{\"action\":\"key\",\"text\":\"return\"}",
        "Pressing Return now: {\"action\":\"key\",\"text\":\"return\"} Hope that helps!",
    ] {
        assert_eq!(adapter.decode(&chat(reply)).unwrap(), close, "{reply}");
    }
    // Braces inside the message do not cut the object short.
    let braces = "Done: {\"action\":\"done\",\"message\":\"Closed {tab}\"}";
    assert_eq!(
        adapter.decode(&chat(braces)).unwrap().message.as_deref(),
        Some("Closed {tab}")
    );
    assert_eq!(
        ModelReply::object("<thinking>plan</thinking> {\"action\":\"done\"}").as_deref(),
        Some(r#"{"action":"done"}"#)
    );
}

#[test]
fn prose_refusals_and_broken_replies_are_never_read_as_actions() {
    let adapter = fixture_chat(false, false);
    for (reply, expected) in [
        (
            "To close a tab, press Ctrl+W. You can also click the x on the tab.",
            ModelReplyKind::Words,
        ),
        (
            "I can't control your computer, but you can press Ctrl+W.",
            ModelReplyKind::Words,
        ),
        ("{\"action\":\"key\",\"text\":\"ct", ModelReplyKind::Invalid),
        ("{\"action\":\"close_tab\"}", ModelReplyKind::Invalid),
        (
            "{\"action\":\"key\",\"text\":\"ctrl+alt+escape\"}",
            ModelReplyKind::Invalid,
        ),
        (
            "{\"action\":\"click\",\"x\":44,\"y\":32}",
            ModelReplyKind::Invalid,
        ),
        (
            "{\"action\":\"done\"} or {\"action\":\"key\",\"text\":\"return\"}",
            ModelReplyKind::Invalid,
        ),
        (
            "<think>The user wants to close a tab and I am still",
            ModelReplyKind::Invalid,
        ),
        ("", ModelReplyKind::Invalid),
    ] {
        assert_eq!(
            kind(adapter.decode(&chat(reply))),
            Some(expected),
            "{reply}"
        );
    }
    assert_eq!(
        kind(adapter.decode(&chat_finish(
            r#"{"action":"key","text":"return"}"#,
            "length"
        ))),
        Some(ModelReplyKind::CutOff)
    );
    let refusal = serde_json::json!({"choices":[{"finish_reason":"stop","message":{"content":null,"refusal":"I can't help with that."}}]});
    assert_eq!(
        kind(adapter.decode(&serde_json::to_vec(&refusal).unwrap())),
        Some(ModelReplyKind::Declined)
    );
    // A done that refuses or explains how counts as words only when the request asked Airglide to act.
    let how_to = chat(r#"{"action":"done","message":"To close a tab, press Ctrl+W."}"#);
    assert_eq!(
        kind(adapter.decode_step(&how_to, true, false)),
        Some(ModelReplyKind::Words)
    );
    assert_eq!(
        adapter.decode(&how_to).unwrap().message.as_deref(),
        Some("To close a tab, press Ctrl+W.")
    );
    assert_eq!(
        adapter
            .decode_step(&chat(r#"{"action":"done","message":"Paris"}"#), true, false)
            .unwrap()
            .message
            .as_deref(),
        Some("Paris")
    );
}

#[test]
fn provider_stop_reasons_say_what_happened() {
    let messages = adapter(ProviderKind::Anthropic);
    let stop = |reason: &str| {
        serde_json::to_vec(&serde_json::json!({"stop_reason": reason, "content":[{"type":"thinking","thinking":"Let me"}]}))
            .unwrap()
    };
    assert_eq!(
        kind(messages.decode(&stop("max_tokens"))),
        Some(ModelReplyKind::CutOff)
    );
    assert_eq!(
        kind(messages.decode(&stop("refusal"))),
        Some(ModelReplyKind::Declined)
    );
    let cut = messages.decode(&stop("max_tokens")).unwrap_err().0;
    assert_eq!(
        cut,
        format!(
            "This model’s reply was cut off before it chose an action. {}",
            ModelReplyIssue::ADVICE
        )
    );
    assert!(!cut.contains("response path"));
    assert_eq!(
        messages.decode(&stop("refusal")).unwrap_err().0,
        format!(
            "This model declined to choose an action. {}",
            ModelReplyIssue::ADVICE
        )
    );
    let gemini = adapter(ProviderKind::Gemini);
    let candidate = |reason: &str| {
        serde_json::to_vec(&serde_json::json!({"candidates":[{"finishReason": reason, "content":{"parts":[{"text":"{"}]}}]}))
            .unwrap()
    };
    assert_eq!(
        kind(gemini.decode(&candidate("MAX_TOKENS"))),
        Some(ModelReplyKind::CutOff)
    );
    assert_eq!(
        kind(gemini.decode(&candidate("SAFETY"))),
        Some(ModelReplyKind::Declined)
    );
    assert_eq!(
        kind(gemini.decode(br#"{"promptFeedback":{"blockReason":"SAFETY"}}"#)),
        Some(ModelReplyKind::Declined)
    );
    assert_eq!(
        ModelReplyIssue::issue(ModelReplyKind::Words).0,
        "This model answered in words instead of an action, so Airglide can’t act on it. \
Pick a model that passes Test request in Manage Models, or say a built-in command like “close this tab”."
    );
}

#[tokio::test]
async fn asks_once_more_stricter_then_says_it_plainly() {
    let client = fixture_chat(false, true);
    let fixture = replies(vec![
        (200, chat("To close a tab, press Ctrl+W.")),
        (200, chat(r#"{"action":"key","text":"return"}"#)),
    ]);
    let action = client
        .next(fixture.as_ref(), "press return", &[1], &[], &[], None, "")
        .await
        .unwrap();
    assert_eq!(action, Action::key("return"));
    let sent = bodies(&fixture);
    assert_eq!(sent.len(), 2);
    assert!(!sent[0].contains("Your last reply could not be used"));
    assert!(sent[1].contains("Your last reply could not be used"));
    assert!(sent[1].contains("Allowed actions: point, highlight, done"));

    let fixture = replies(vec![
        (200, chat("I can't control your computer.")),
        (200, chat("Sorry, I still can't.")),
    ]);
    let prose = client
        .next(fixture.as_ref(), "press return", &[], &[], &[], None, "")
        .await;
    assert_eq!(kind(prose), Some(ModelReplyKind::Words));
    assert_eq!(fixture.count(), 2);

    // A failed request is not asked again.
    let fixture = replies(vec![
        (500, b"{}".to_vec()),
        (200, chat(r#"{"action":"done"}"#)),
    ]);
    let failed = client
        .next(fixture.as_ref(), "hello", &[], &[], &[], None, "")
        .await;
    assert!(failed.is_err());
    assert_eq!(kind(failed), None, "a server error is no model reply");
    assert_eq!(fixture.count(), 1);

    // A first reply that already works asks nothing more.
    let fixture = replies(vec![(200, chat(r#"{"action":"done","message":"Hi"}"#))]);
    client
        .next(fixture.as_ref(), "hello", &[], &[], &[], None, "")
        .await
        .unwrap();
    assert_eq!(fixture.count(), 1);
}

#[tokio::test]
async fn mac_tools_plan_asks_once_more_when_it_explains_instead_of_acting() {
    let planner = Client::new(
        Settings::new(
            ProviderKind::LocalProcess,
            "http://127.0.0.1:8080/v1/chat/completions",
            format!("plan-{}", uuid::Uuid::new_v4()),
        ),
        "",
    );
    let how_to = chat(r#"{"action":"answer","text":"To close a tab in Firefox, press Ctrl+W."}"#);
    let fixture = replies(vec![(200, how_to.clone()), (200, how_to)]);
    let explained = planner
        .plan_step(fixture.as_ref(), "close the firefox tab", "", true)
        .await;
    assert_eq!(kind(explained), Some(ModelReplyKind::Words));
    let sent = bodies(&fixture);
    assert_eq!(sent.len(), 2);
    assert!(sent[1].contains("Your last reply could not be used"));

    // A question still gets its answer, and a prose reply is asked again before it fails.
    let fixture = replies(vec![
        (200, chat("<think>easy</think> The answer is 4.")),
        (200, chat(r#"{"action":"answer","text":"4"}"#)),
    ]);
    let Ok(DesktopPlan::Command(answer)) = planner
        .plan_step(fixture.as_ref(), "what is two plus two", "", false)
        .await
    else {
        panic!("Expected the answer tool");
    };
    assert_eq!(answer.text.as_deref(), Some("4"));
    assert_eq!(fixture.count(), 2);

    // A refused shortcut is asked again too.
    let fixture = replies(vec![
        (200, chat(r#"{"action":"key","text":"ctrl+alt+escape"}"#)),
        (200, chat(r#"{"action":"key","text":"ctrl+w"}"#)),
    ]);
    let Ok(DesktopPlan::Shortcut(close)) = planner
        .plan_step(fixture.as_ref(), "close the firefox tab", "", true)
        .await
    else {
        panic!("Expected a shortcut");
    };
    assert_eq!(close.text, "ctrl+w");
    assert_eq!(fixture.count(), 2);
}

#[test]
fn only_requests_to_act_count_as_acting() {
    for request in [
        "close the chrome tab",
        "can you click the blue button",
        "type hello world",
        "scroll down",
        "move the mouse to the top left",
        "double click the icon",
        "open the file menu",
        "go back",
    ] {
        assert!(DesktopRequest::asks_to_act(request), "{request}");
    }
    for request in [
        "what is the capital of france",
        "how do i close a tab",
        "tell me a joke",
        "open notes",
        "where is the save button",
        "explain this error",
        "move on",
    ] {
        assert!(!DesktopRequest::asks_to_act(request), "{request}");
    }
}

fn caps(actions: bool, accessibility: bool, screen: bool, capture: bool) -> PlannerCapabilities {
    PlannerCapabilities {
        uses_screen: screen,
        allow_actions: actions,
        screen_permission_granted: capture,
        accessibility_granted: accessibility,
        ..PlannerCapabilities::default()
    }
}

#[test]
fn requests_to_act_name_the_missing_switch_or_permission() {
    assert_eq!(caps(true, true, true, true).acting_blocker(), None);
    assert_eq!(
        caps(false, true, true, true).acting_blocker(),
        Some(
            "Turn on “Allow desktop actions” for this model in Manage Models so Airglide can act."
        )
    );
    assert_eq!(
        caps(true, false, true, true).acting_blocker(),
        Some("Airglide needs Desktop Control to act. Enable it in Airglide → Permissions.")
    );
    assert_eq!(
        caps(false, false, true, true).acting_blocker(),
        Some(
            "Turn on “Allow desktop actions” for this model in Manage Models and enable Desktop Control in Airglide → Permissions so Airglide can act."
        )
    );
    assert_eq!(caps(true, true, true, true).sight_blocker(), None);
    assert!(
        caps(true, true, false, true)
            .sight_blocker()
            .unwrap()
            .contains("Use screen context")
    );
    assert!(
        caps(true, true, true, false)
            .sight_blocker()
            .unwrap()
            .contains("Screen Capture")
    );
}

// HonestRepliesTests
#[test]
fn claimed_actions_are_recognised() {
    for claim in [
        "Calculator opened. Result of 2 + 2 is 4.",
        "I've closed the tab.",
        "Done, I clicked Save.",
        "Opened Firefox for you.",
        "I have typed your message",
        "The file was saved.",
    ] {
        assert!(ModelReply::claims_action(claim), "{claim}");
    }
    for answer in [
        "Paris",
        "4",
        "The store opened in 1990 and is still there.",
        "To close a tab, press Ctrl+W.",
        "You can open Firefox from the app launcher.",
        "Yes, I can hear you",
    ] {
        assert!(!ModelReply::claims_action(answer), "{answer}");
    }
}

#[tokio::test]
async fn a_model_that_cannot_act_never_reports_an_action_as_done() {
    // Text only and actions off: a claim is asked again, then reported plainly, never shown as the answer.
    let text_only = fixture_chat(false, false);
    let claim = chat(r#"{"action":"done","message":"Calculator opened. Result of 2 + 2 is 4."}"#);
    let fixture = replies(vec![(200, claim.clone()), (200, claim)]);
    let claimed = text_only
        .next(
            fixture.as_ref(),
            "open calculator and add 2 and 2",
            &[],
            &[],
            &[],
            None,
            "",
        )
        .await
        .unwrap_err();
    assert_eq!(
        ModelReplyIssue::kind(&claimed),
        Some(ModelReplyKind::Claimed)
    );
    assert_eq!(
        claimed.0,
        format!(
            "This model said it did something, but Airglide did not do it, so nothing changed. {}",
            ModelReplyIssue::ADVICE
        )
    );
    let sent = bodies(&fixture);
    assert_eq!(sent.len(), 2);
    assert!(sent[0].contains("never say that you did"));

    // A plain answer is still an answer.
    let fixture = replies(vec![(
        200,
        chat(r#"{"action":"done","message":"2 + 2 is 4."}"#),
    )]);
    let answer = text_only
        .next(fixture.as_ref(), "what is 2 and 2", &[], &[], &[], None, "")
        .await
        .unwrap();
    assert_eq!(answer.message.as_deref(), Some("2 + 2 is 4."));

    // After Airglide acted for this request, the model may report what happened.
    let reported = fixture_chat(true, false)
        .decode_step(
            &chat(r#"{"action":"done","message":"I've closed the tab."}"#),
            true,
            false,
        )
        .unwrap();
    assert_eq!(reported.message.as_deref(), Some("I've closed the tab."));

    // A local tools answer only talks.
    assert_eq!(
        kind(Client::desktop_plan(
            br#"{"action":"answer","text":"Calculator opened."}"#
        )),
        Some(ModelReplyKind::Claimed)
    );
    let guide = Client::instruction("click save", &[], &[], false, None, "", true);
    assert!(
        guide.contains("You cannot click, type or change anything, so never say that you did.")
    );
}

#[tokio::test]
async fn a_picture_refusal_is_recognised_only_for_pictures() {
    let refusals = [
        r#"{"error":{"message":"Invalid content type. image_url is only supported by certain models.","type":"invalid_request_error","param":"messages","code":null}}"#,
        r#"{"message":"This model does not support multimodal input"}"#,
        r#"{"detail":"Vision input is not supported for this model"}"#,
    ];
    let seeing = fixture_chat(true, true);
    let ask = |jpeg: &'static [u8], prompt: &'static str| NextStep {
        prompt,
        jpeg,
        ..NextStep::default()
    };
    for body in refusals {
        let fixture = replies(vec![(400, body.as_bytes().to_vec())]);
        let refused = seeing
            .next_once(fixture.as_ref(), &ask(&[0xFF, 0xD8], "click save"))
            .await
            .unwrap_err();
        assert_eq!(refused.0, PICTURES_REFUSED, "{body}");
        assert_eq!(fixture.count(), 1, "A refused picture is not sent again");
    }
    // The same answer to a request without a picture, or another 400, stays the provider's message.
    let fixture = replies(vec![(400, refusals[0].as_bytes().to_vec())]);
    let plain = seeing
        .next_once(fixture.as_ref(), &ask(&[], "hello"))
        .await
        .unwrap_err();
    assert_ne!(plain.0, PICTURES_REFUSED);
    let fixture = replies(vec![(
        400,
        br#"{"error":{"message":"This model's maximum context length is 8192 tokens."}}"#.to_vec(),
    )]);
    let context = seeing
        .next_once(fixture.as_ref(), &ask(&[0xFF], "hello"))
        .await
        .unwrap_err();
    assert_ne!(context.0, PICTURES_REFUSED);
    assert_eq!(
        PICTURES_REFUSED,
        "This model can’t read pictures. Turn off “Use screen context” for it in Manage Models."
    );
    assert!(crate::session::Session::PICTURES_REFUSED_CONTROLS.starts_with(
        "This model can’t read pictures, so Airglide is working from the list of controls instead."
    ));
}

// SightlessActingTests
#[test]
fn text_only_models_act_on_listed_controls_keys_and_typing() {
    let blind = Client::instruction_without_sight(
        "close this tab",
        &[],
        &[],
        true,
        None,
        "Front app: Firefox\n1 push button \"Reload\"",
        false,
        true,
    );
    assert!(blind.contains("without seeing it"));
    assert!(blind.contains(r#"{"action":"click","control":2}"#));
    assert!(blind.contains(r#"{"action":"type","text":"hello"}"#));
    assert!(blind.contains("ctrl+w (close tab or window)"));
    assert!(blind.contains("Front app: Firefox"));
    assert!(
        blind.contains("You cannot point, highlight, click at a position or scroll by pixels.")
    );
    assert!(!blind.contains("Coordinates are fractions"));
    assert!(!blind.contains("You are a text assistant"));
    // With actions off the model only answers, and no window or control names leave the computer.
    let answer_only = Client::instruction_without_sight(
        "close this tab",
        &[],
        &[],
        false,
        None,
        "Private window",
        false,
        true,
    );
    assert!(answer_only.contains("You are a text assistant"));
    assert!(!answer_only.contains("Private window"));
}

#[test]
fn a_place_on_the_screen_is_refused_without_a_picture() {
    let no_screen = caps(true, true, false, false);
    for step in [
        Action::click(0.5, 0.5),
        Action::scroll(0.5, 0.5, -400),
        Action::point(0.2, 0.2, None),
    ] {
        assert_eq!(
            no_screen.blind_step(step).unwrap_err().0,
            "That needs a place on the screen. Turn on “Use screen context” in Manage Models for a model that can see images."
        );
    }
    assert_eq!(
        caps(true, true, true, false)
            .blind_step(Action::click(0.1, 0.1))
            .unwrap_err()
            .0,
        "That needs a place on the screen. Enable Screen Capture in Airglide → Permissions."
    );
    for step in [
        Action::click_control(2),
        Action::key("ctrl+w"),
        Action::type_text("hello"),
        Action::done("Done"),
    ] {
        assert_eq!(no_screen.blind_step(step.clone()).unwrap(), step);
    }
    assert_eq!(no_screen.acting_blocker(), None);
}

#[tokio::test]
async fn the_stricter_ask_without_sight_names_only_the_actions_it_allows() {
    let client = fixture_chat(true, false);
    let fixture = replies(vec![(200, chat(r#"{"action":"click","control":1}"#))]);
    let step = client
        .next_once(
            fixture.as_ref(),
            &NextStep {
                prompt: "press reload",
                workspace: "1 push button \"Reload\"",
                without_sight: true,
                strict: true,
                ..NextStep::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(step, Action::click_control(1));
    let sent = bodies(&fixture);
    assert!(
        sent[0].contains("Allowed actions: click with a listed control ID, type, key, open, done")
    );
    assert!(!sent[0].contains("image_url"));
}

// AppForwardTests
#[test]
fn the_acting_instructions_offer_the_open_action_instead_of_asking_the_user() {
    let seeing = Client::instruction("close the chrome tab", &[], &[], true, None, "", true);
    let blind = Client::instruction_without_sight(
        "close the chrome tab",
        &[],
        &[],
        true,
        None,
        "",
        false,
        true,
    );
    for text in [&seeing, &blind] {
        assert!(text.contains("switch to it first with"));
        assert!(text.contains(r#"{"action":"open","text":"Calculator"} (an app name only)"#));
        assert!(!text.contains("ask the user to bring it forward"));
    }
    assert!(seeing.contains("Never guess a target."));
    let guide = Client::instruction("close the chrome tab", &[], &[], false, None, "", true);
    assert!(!guide.contains(r#""action":"open""#));
}

#[test]
fn the_open_action_takes_only_a_short_app_name() {
    let open = |text: &str| Action {
        text: Some(text.into()),
        ..Action::new(ActionKind::Open)
    };
    assert_eq!(
        open("Google Chrome").validated().unwrap().text.as_deref(),
        Some("Google Chrome")
    );
    assert_eq!(open("Notes").label(), "Open Notes");
    assert!(!open("Notes").needs_input());
    for refused in [
        "".to_string(),
        "/usr/share/applications/firefox.desktop".into(),
        "https://example.com".into(),
        "www.example.com".into(),
        "file:///etc".into(),
        "../etc".into(),
        "rm -rf ~".into(),
        "a; ls".into(),
        "`ls`".into(),
        "a".repeat(61),
    ] {
        assert!(open(&refused).validated().is_err(), "{refused}");
    }
    let client = fixture_chat(true, true);
    assert_eq!(
        client
            .decode(&chat(r#"{"action":"open","text":"Calculator"}"#))
            .unwrap(),
        open("Calculator")
    );
}

#[test]
fn a_request_that_names_its_app_is_read_for_that_app() {
    let apps = ["chrome", "firefox", "notes", "google chrome"];
    let is_app = |name: &str| apps.contains(&name.to_lowercase().as_str());
    assert_eq!(
        DesktopRequest::named_app("scroll down in Chrome", is_app).as_deref(),
        Some("Chrome")
    );
    assert_eq!(
        DesktopRequest::named_app("search for cats on Firefox.", is_app).as_deref(),
        Some("Firefox")
    );
    assert_eq!(
        DesktopRequest::named_app("add milk in the Notes app", is_app).as_deref(),
        Some("Notes")
    );
    assert_eq!(
        DesktopRequest::named_app("meet me in the morning", is_app),
        None
    );
    assert_eq!(DesktopRequest::named_app("scroll down", is_app), None);
}

// Adapters.testPlannerOpensAppsInsteadOfWritingADocument
#[test]
fn planner_opens_apps_instead_of_writing_a_document() {
    use crate::tools::DesktopCommandKind;
    assert!(crate::tools::DesktopCommand::INSTRUCTIONS.contains(r#""action":"open""#));
    let Ok(DesktopPlan::Command(command)) =
        Client::desktop_plan(br#"{"action":"open","text":"Calculator"}"#)
    else {
        panic!("Expected the open tool");
    };
    assert_eq!(command.action, DesktopCommandKind::Open);
    assert_eq!(command.action.progress(), "Opening app");
}

// ChatCompletionFieldsTests
const TOKENS_REFUSAL: &str = r#"{"error":{"message":"Unsupported parameter: 'max_tokens' is not supported with this model. Use 'max_completion_tokens' instead.","type":"invalid_request_error","param":"max_tokens","code":"unsupported_parameter"}}"#;
const TEMPERATURE_REFUSAL: &str = r#"{"error":{"message":"Unsupported value: 'temperature' does not support 0 with this model. Only the default (1) value is supported.","type":"invalid_request_error","param":"temperature","code":"unsupported_value"}}"#;
const UNKNOWN_MODEL: &str = r#"{"error":{"message":"The model 'fixture' does not exist or you do not have access to it.","type":"invalid_request_error","param":"model","code":"model_not_found"}}"#;
const DONE: &str = r#"{"choices":[{"finish_reason":"stop","message":{"content":"{\"action\":\"done\",\"message\":\"ok\"}"}}]}"#;
const CUT_OFF: &str =
    r#"{"choices":[{"finish_reason":"length","message":{"content":"{\"action\":\"do"}}]}"#;

fn tools_client(provider: ProviderKind, endpoint: &str, model: &str) -> Client {
    Client::new(Settings::new(provider, endpoint, model), "")
}

fn fresh_model() -> String {
    format!("fixture-{}", uuid::Uuid::new_v4())
}

const TOOLS_ENDPOINT: &str = "https://models.example.invalid/v1/chat/completions";

async fn ask(
    client: &Client,
    fixture: &Fixture,
) -> Result<Option<String>, crate::error::UserIssue> {
    client
        .next(fixture, "Hello", &[], &[], &[], None, "")
        .await
        .map(|a| a.message)
}

fn answers(list: &[(u16, &str)]) -> Arc<Fixture> {
    replies(
        list.iter()
            .map(|(s, b)| (*s, b.as_bytes().to_vec()))
            .collect(),
    )
}

#[tokio::test]
async fn refused_token_limit_is_sent_again_once_and_remembered() {
    let model = fresh_model();
    let fixture = answers(&[(400, TOKENS_REFUSAL), (200, DONE)]);
    let tools = tools_client(ProviderKind::LocalProcess, TOOLS_ENDPOINT, &model);
    assert_eq!(ask(&tools, &fixture).await.unwrap().as_deref(), Some("ok"));
    let sent: Vec<Value> = fixture
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(json_body)
        .collect();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0]["max_tokens"], 640);
    assert_eq!(sent[0]["temperature"], 0);
    assert!(sent[1].get("max_tokens").is_none());
    assert_eq!(
        sent[1]["max_completion_tokens"],
        ChatCompletionFields::COMPLETION_TOKENS
    );
    assert_eq!(sent[1]["temperature"], 0);

    // Later requests to the same endpoint and model go out adjusted at once, from any client.
    let fixture = answers(&[(200, DONE)]);
    let again = tools_client(ProviderKind::LocalProcess, TOOLS_ENDPOINT, &model);
    assert_eq!(ask(&again, &fixture).await.unwrap().as_deref(), Some("ok"));
    let sent = json_body(&fixture.last());
    assert_eq!(fixture.count(), 1);
    assert!(sent.get("max_tokens").is_none());
    assert_eq!(
        sent["max_completion_tokens"],
        ChatCompletionFields::COMPLETION_TOKENS
    );

    // Another model on the same endpoint starts as before.
    let fixture = answers(&[(200, DONE)]);
    let other = tools_client(
        ProviderKind::LocalProcess,
        TOOLS_ENDPOINT,
        &format!("{model}-other"),
    );
    ask(&other, &fixture).await.unwrap();
    assert_eq!(json_body(&fixture.last())["max_tokens"], 640);
}

#[tokio::test]
async fn temperature_and_token_limit_are_each_dropped_once() {
    let fixture = answers(&[
        (400, TOKENS_REFUSAL),
        (400, TEMPERATURE_REFUSAL),
        (200, DONE),
    ]);
    let tools = tools_client(ProviderKind::LocalProcess, TOOLS_ENDPOINT, &fresh_model());
    assert_eq!(ask(&tools, &fixture).await.unwrap().as_deref(), Some("ok"));
    assert_eq!(fixture.count(), 3);
    let last = json_body(&fixture.last());
    assert!(last.get("max_tokens").is_none());
    assert!(last.get("temperature").is_none());
    assert_eq!(
        last["max_completion_tokens"],
        ChatCompletionFields::COMPLETION_TOKENS
    );
    assert_eq!(last["response_format"]["type"], "json_object");

    // The same refusal after its field is gone is not followed again.
    let fixture = answers(&[(400, TOKENS_REFUSAL), (400, TOKENS_REFUSAL), (200, DONE)]);
    let tools = tools_client(ProviderKind::LocalProcess, TOOLS_ENDPOINT, &fresh_model());
    let message = ask(&tools, &fixture).await.unwrap_err().0;
    assert_eq!(fixture.count(), 2);
    assert!(message.contains("HTTP 400"), "{message}");
    assert!(message.contains("max_completion_tokens"), "{message}");
}

#[tokio::test]
async fn other_bad_requests_are_not_sent_again() {
    for body in [
        UNKNOWN_MODEL,
        "",
        r#"{"error":{"message":"Invalid 'messages': empty array.","param":"messages"}}"#,
    ] {
        let fixture = answers(&[(400, body), (200, DONE)]);
        let tools = tools_client(ProviderKind::LocalProcess, TOOLS_ENDPOINT, &fresh_model());
        assert!(ask(&tools, &fixture).await.is_err(), "{body}");
        assert_eq!(fixture.count(), 1, "{body}");
    }
    for status in [401, 404, 422, 500] {
        let fixture = answers(&[(status, TOKENS_REFUSAL), (200, DONE)]);
        let tools = tools_client(ProviderKind::LocalProcess, TOOLS_ENDPOINT, &fresh_model());
        let _ = ask(&tools, &fixture).await;
        assert_eq!(fixture.count(), 1, "{status}");
    }
    // OpenAI compatible requests never send these fields, so they are never adjusted.
    let fixture = answers(&[(400, TOKENS_REFUSAL), (200, DONE)]);
    let chat = tools_client(
        ProviderKind::OpenAICompatible,
        TOOLS_ENDPOINT,
        &fresh_model(),
    );
    let _ = ask(&chat, &fixture).await;
    assert_eq!(fixture.count(), 1);
    let sent = json_body(&fixture.last());
    assert!(sent.get("max_tokens").is_none() && sent.get("temperature").is_none());
}

#[tokio::test]
async fn local_endpoints_keep_token_limit_and_temperature() {
    for endpoint in [
        ProviderKind::LocalProcess.default_endpoint(),
        "http://localhost:1234/v1/chat/completions",
    ] {
        let fixture = answers(&[(200, DONE)]);
        let tools = tools_client(ProviderKind::LocalProcess, endpoint, &fresh_model());
        assert_eq!(ask(&tools, &fixture).await.unwrap().as_deref(), Some("ok"));
        let body = json_body(&fixture.last());
        assert_eq!(body["max_tokens"], 640, "{endpoint}");
        assert_eq!(body["temperature"], 0, "{endpoint}");
        assert!(body.get("max_completion_tokens").is_none(), "{endpoint}");
    }
}

#[tokio::test]
async fn open_ai_host_starts_adjusted() {
    const OPENAI: &str = "https://api.openai.com/v1/chat/completions";
    let request = tools_client(ProviderKind::LocalProcess, OPENAI, "gpt-test")
        .request("Test", &[])
        .unwrap();
    let body = json_body(&request);
    let mut keys: Vec<&String> = body.as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            "max_completion_tokens",
            "messages",
            "model",
            "response_format"
        ]
    );
    assert_eq!(
        body["max_completion_tokens"],
        ChatCompletionFields::COMPLETION_TOKENS
    );

    let fixture = answers(&[(200, DONE)]);
    let tools = tools_client(ProviderKind::LocalProcess, OPENAI, &fresh_model());
    assert_eq!(ask(&tools, &fixture).await.unwrap().as_deref(), Some("ok"));
    assert_eq!(fixture.count(), 1);
    let sent = json_body(&fixture.last());
    assert!(sent.get("max_tokens").is_none() && sent.get("temperature").is_none());
}

#[tokio::test]
async fn reply_cut_off_at_the_limit_gets_a_plain_message() {
    let fixture = answers(&[(200, CUT_OFF)]);
    let tools = tools_client(
        ProviderKind::LocalProcess,
        "https://api.openai.com/v1/chat/completions",
        &fresh_model(),
    );
    assert_eq!(
        ask(&tools, &fixture).await.unwrap_err().0,
        "The model’s reply was cut off at its length limit. Try again or choose another model."
    );
    assert_eq!(fixture.count(), 1);
}

#[tokio::test]
async fn connection_check_adjusts_the_same_way() {
    let fixture = answers(&[(400, TOKENS_REFUSAL), (200, DONE)]);
    let result = tools_client(ProviderKind::LocalProcess, TOOLS_ENDPOINT, &fresh_model())
        .probe(fixture.as_ref(), Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(result.status, ProbeStatus::Verified);
    assert_eq!(fixture.count(), 2);
    assert_eq!(
        json_body(&fixture.last())["max_completion_tokens"],
        ChatCompletionFields::COMPLETION_TOKENS
    );
}

// RequestFailureMessagesTests
const TIMEOUT_MESSAGE: &str = "OpenAI compatible took longer than a minute to answer. Try a faster model, or try again once a local model has loaded.";

#[test]
fn timeout_says_the_model_took_too_long() {
    use super::limits::{classify_error, user_issue};
    assert_eq!(
        user_issue(&classify_error(
            &TransportError::Timeout,
            ProviderKind::OpenAICompatible
        ))
        .unwrap()
        .0,
        TIMEOUT_MESSAGE
    );
    // The message names the limit every model request waits for an answer.
    for provider in [
        ProviderKind::OpenAICompatible,
        ProviderKind::LocalProcess,
        ProviderKind::Gemini,
        ProviderKind::Custom,
    ] {
        let settings = Settings::new(provider, provider.default_endpoint(), "test-model");
        assert_eq!(
            Client::new(settings, "")
                .request("Test", &[])
                .unwrap()
                .timeout,
            Duration::from_secs(60)
        );
    }
}

#[tokio::test]
async fn timed_out_request_shows_the_timeout_message() {
    let fixture = Fixture::new(|_, _| Err(TransportError::Timeout));
    let client = tools_client(
        ProviderKind::OpenAICompatible,
        ProviderKind::OpenAICompatible.default_endpoint(),
        "test-model",
    );
    assert_eq!(ask(&client, &fixture).await.unwrap_err().0, TIMEOUT_MESSAGE);
}

#[test]
fn connection_failures_keep_their_own_wording() {
    use super::limits::{classify_error, user_issue};
    let message = |error: TransportError| {
        user_issue(&classify_error(&error, ProviderKind::OpenAICompatible))
            .unwrap()
            .0
    };
    let host = "Could not reach OpenAI compatible. Check the endpoint URL.";
    let refused = "Could not reach OpenAI compatible. Check that its server is running and the endpoint URL is right.";
    let secure = "Could not reach OpenAI compatible securely. Check the endpoint URL.";
    for (detail, expected) in [
        (
            "error sending request: client error (Connect): dns error: failed to lookup address information",
            host,
        ),
        (
            "error sending request: client error (Connect): tcp connect error: Connection refused (os error 111)",
            refused,
        ),
        (
            "error sending request: client error (Connect): invalid peer certificate: UnknownIssuer",
            secure,
        ),
    ] {
        assert_eq!(
            message(TransportError::TlsOrHost(detail.into())),
            expected,
            "{detail}"
        );
    }
    assert_eq!(
        message(TransportError::Offline),
        "No network connection while contacting OpenAI compatible."
    );
    assert_eq!(message(TransportError::Cancelled), "Request cancelled.");
}

// ModelAbilityTests
#[test]
fn profile_defaults_do_not_decide_ability_from_the_name_alone() {
    use crate::providers::catalog::{
        ModelAvailability, ModelCapabilities, ModelSpec, PaceCapability,
    };
    let known = |v: Option<bool>| {
        CapabilityValue::new(
            v,
            if v.is_none() {
                CapabilityProvenance::Unknown
            } else {
                CapabilityProvenance::Inferred
            },
            None,
        )
    };
    let candidate = |vision: Option<bool>, actions: Option<bool>| ModelSpec {
        id: "fixture".into(),
        display_name: "Fixture".into(),
        provider: ProviderKind::OpenAICompatible,
        availability: ModelAvailability::Available,
        capabilities: ModelCapabilities {
            text: known(Some(true)),
            vision: known(vision),
            structured_json: known(Some(true)),
            tools: known(Some(true)),
            desktop_actions: known(actions),
            pace: PaceCapability::unavailable(""),
        },
        provenance: CapabilityProvenance::ApiMetadata,
        context_window: None,
        notes: vec![],
        rank_score: 50,
    };
    let mut seeing = ProviderProfile::default();
    seeing.apply_candidate(&candidate(Some(true), Some(true)), None);
    assert!(seeing.settings.uses_screen() && seeing.settings.allow_actions);

    let mut text_only = ProviderProfile::default();
    text_only.apply_candidate(&candidate(Some(false), Some(false)), None);
    assert!(!text_only.settings.uses_screen() && !text_only.settings.allow_actions);

    // Unknown sight: no screenshots, but actions on, since they work through Desktop Control.
    let mut unknown = ProviderProfile::default();
    unknown.apply_candidate(&candidate(None, None), None);
    assert!(!unknown.settings.uses_screen());
    assert!(unknown.settings.allow_actions);

    // A test request that found no action wins over the guess.
    let mut probed = ProviderProfile::default();
    probed.record_probe(&ProbeResult {
        status: ProbeStatus::ReachableTextOnly,
        provider: ProviderKind::OpenAICompatible,
        endpoint: String::new(),
        model: "fixture".into(),
        http_status: Some(200),
        latency_ms: Some(1),
        message: String::new(),
        verified_structured_action: false,
        provenance: CapabilityProvenance::VerifiedProbe,
    });
    probed.apply_candidate(&candidate(None, None), None);
    assert!(!probed.settings.allow_actions);

    use crate::models::profile_setup::ProfileSetup;
    assert!(ProfileSetup::actions_note(false).contains("can only answer"));
    assert!(ProfileSetup::actions_note(true).contains("even without screen context"));
}

#[tokio::test]
async fn local_model_names_that_say_nothing_about_sight_stay_unknown_but_may_act() {
    let local = Settings::new(
        ProviderKind::OpenAICompatible,
        "http://127.0.0.1:11434/v1/chat/completions",
        "",
    );
    let listing = r#"{"data":[{"id":"qwen2.5:7b-instruct"},{"id":"qwen2.5-vl-7b"},{"id":"o3-mini"},{"id":"marvlous-7b"},{"id":"pro3-chat"},{"id":"television-13b"}]}"#;
    let catalog =
        ProviderCatalog::discover(Fixture::ok(200, listing).as_ref(), &local, "", no_retry())
            .await
            .unwrap();
    let sight = |id: &str| {
        catalog
            .candidates
            .iter()
            .find(|c| c.id == id)
            .unwrap()
            .capabilities
            .vision
            .supported
    };
    assert_eq!(sight("qwen2.5:7b-instruct"), None);
    assert_eq!(sight("qwen2.5-vl-7b"), Some(true));
    assert_eq!(sight("o3-mini"), Some(true));
    for loose in ["marvlous-7b", "pro3-chat", "television-13b"] {
        assert_eq!(sight(loose), None, "{loose}");
    }
    let only = ProviderCatalog::discover(
        Fixture::ok(200, r#"{"data":[{"id":"qwen2.5:7b-instruct"}]}"#).as_ref(),
        &local,
        "",
        no_retry(),
    )
    .await
    .unwrap()
    .recommendation
    .unwrap();
    assert_eq!(only.model_id, "qwen2.5:7b-instruct");
    assert!(!only.screen_context);
    assert!(only.allow_actions);
}

#[tokio::test]
async fn messages_models_read_the_nested_ability_tree_and_any_version_takes_images() {
    let listing = r#"{"data":[
      {"id":"fixture-sonnet-5-5","display_name":"Fixture Sonnet","max_input_tokens":200000,"max_tokens":64000,
       "capabilities":{"image_input":{"supported":true},"structured_outputs":{"supported":true},
                       "effort":{"supported":true,"low":{"supported":true}}}},
      {"id":"fixture-text-5","display_name":"Fixture Text","capabilities":{"image_input":{"supported":false},"structured_outputs":{"supported":false}}},
      {"id":"fixture-opus-5","display_name":"Fixture Opus"},
      {"id":"fixture-flat","display_name":"Fixture Flat","capabilities":{"vision":false}}
    ],"has_more":false}"#;
    let catalog = ProviderCatalog::discover(
        Fixture::ok(200, listing).as_ref(),
        &settings(ProviderKind::Anthropic),
        "fixture-key",
        no_retry(),
    )
    .await
    .unwrap();
    let caps = |id: &str| {
        catalog
            .candidates
            .iter()
            .find(|c| c.id == id)
            .unwrap()
            .capabilities
            .clone()
    };
    let nested = caps("fixture-sonnet-5-5");
    assert_eq!(nested.vision.supported, Some(true));
    assert_eq!(nested.vision.provenance, CapabilityProvenance::ApiMetadata);
    assert_eq!(nested.structured_json.supported, Some(true));
    assert_eq!(
        nested.structured_json.provenance,
        CapabilityProvenance::ApiMetadata
    );
    let text = caps("fixture-text-5");
    assert_eq!(text.vision.supported, Some(false));
    assert_eq!(text.structured_json.supported, Some(false));
    assert_eq!(caps("fixture-opus-5").vision.supported, Some(true));
    assert_eq!(caps("fixture-flat").vision.supported, Some(false));
}

#[tokio::test]
async fn gemini_names_of_any_version_take_images() {
    let listing = r#"{"models":[{"name":"models/gemini-9.0-pro","supportedGenerationMethods":["generateContent"]},
               {"name":"models/gemini-text","supportedGenerationMethods":["generateContent"],"supportedInputModalities":["text"]}]}"#;
    let catalog = ProviderCatalog::discover(
        Fixture::ok(200, listing).as_ref(),
        &settings(ProviderKind::Gemini),
        "fixture-key",
        no_retry(),
    )
    .await
    .unwrap();
    let sight = |id: &str| {
        catalog
            .candidates
            .iter()
            .find(|c| c.id == id)
            .unwrap()
            .capabilities
            .vision
            .supported
    };
    assert_eq!(sight("gemini-9.0-pro"), Some(true));
    assert_eq!(sight("gemini-text"), Some(false));
}
