//! ElevenLabs text-to-speech client (`ElevenLabs.swift`): same endpoints, headers, status
//! mapping and retry rules. Requests go through [`HttpTransport`], which never follows
//! redirects, so the API key cannot be forwarded to another host.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use airglide_core::traits::{HttpRequest, HttpResponse, HttpTransport, TransportError};
use airglide_core::voice::preferences::VoiceSettings;
use serde::{Deserialize, Serialize};

pub const BASE_URL: &str = "https://api.elevenlabs.io";

/// Optional `voice_settings` block of the synthesis request. Left out of the body when unset,
/// which keeps the request byte-identical to the macOS app.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct VoiceTuning {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stability: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub similarity_boost: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub style: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed: Option<f32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Voice {
    pub voice_id: String,
    pub name: String,
}

#[derive(Deserialize)]
struct Page {
    voices: Vec<Voice>,
    next_page_token: Option<String>,
}

/// A user-facing failure; `retryable` mirrors the Swift `TransportError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeechError {
    pub message: String,
    pub retryable: bool,
}

impl SpeechError {
    fn fatal(message: &str) -> Self {
        Self {
            message: message.into(),
            retryable: false,
        }
    }

    fn retryable(message: &str) -> Self {
        Self {
            message: message.into(),
            retryable: true,
        }
    }
}

impl fmt::Display for SpeechError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SpeechError {}

fn percent_encode(value: &str) -> String {
    value.bytes().fold(String::new(), |mut out, b| {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
        out
    })
}

#[derive(Clone)]
pub struct ElevenLabs {
    key: String,
    transport: Arc<dyn HttpTransport>,
    base_url: String,
    tuning: Option<VoiceTuning>,
    /// One retry after this pause for 429 / 5xx / empty audio (`SpeechOutput.swift`: 250 ms).
    pub retry_delay: Duration,
}

impl ElevenLabs {
    pub fn new(key: &str, transport: Arc<dyn HttpTransport>) -> Result<Self, SpeechError> {
        if key.is_empty() || !key.chars().all(|c| c.is_ascii() && !c.is_whitespace()) {
            return Err(SpeechError::fatal(
                "Enter your ElevenLabs API key in Voice settings.",
            ));
        }
        Ok(Self {
            key: key.into(),
            transport,
            base_url: BASE_URL.into(),
            tuning: None,
            retry_delay: Duration::from_millis(250),
        })
    }

    pub fn with_tuning(mut self, tuning: Option<VoiceTuning>) -> Self {
        self.tuning = tuning;
        self
    }

    pub fn with_base_url(mut self, base_url: &str) -> Self {
        self.base_url = base_url.trim_end_matches('/').into();
        self
    }

    /// `POST /v1/text-to-speech/{voice}?output_format=mp3_44100_128`.
    pub fn speech_request(
        &self,
        text: &str,
        settings: &VoiceSettings,
    ) -> Result<HttpRequest, SpeechError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(SpeechError::fatal("There is no text selected to speak."));
        }
        let settings = settings.normalized();
        if !settings.has_valid_voice_id() {
            return Err(SpeechError::fatal("Enter an ElevenLabs voice ID."));
        }
        if settings.model.is_empty()
            || !settings
                .model
                .chars()
                .all(|c| c.is_ascii() && !c.is_whitespace())
        {
            return Err(SpeechError::fatal("Select an ElevenLabs speech model."));
        }
        let mut body = serde_json::json!({ "text": text, "model_id": settings.model });
        if let Some(tuning) = &self.tuning {
            body["voice_settings"] = serde_json::to_value(tuning).unwrap_or_default();
        }
        let url = format!(
            "{}/v1/text-to-speech/{}?output_format=mp3_44100_128",
            self.base_url, settings.voice_id
        );
        let mut request =
            HttpRequest::post(url, body.to_string().into_bytes(), Duration::from_secs(30));
        request.set_header("xi-api-key", &self.key);
        request.set_header("Content-Type", "application/json");
        request.set_header("Accept", "audio/mpeg");
        Ok(request)
    }

    /// `GET /v2/voices?page_size=100[&next_page_token=…]`.
    pub fn voices_request(&self, page_token: Option<&str>) -> HttpRequest {
        let mut url = format!("{}/v2/voices?page_size=100", self.base_url);
        if let Some(token) = page_token {
            url.push_str(&format!("&next_page_token={}", percent_encode(token)));
        }
        let mut request = HttpRequest::get(url, Duration::from_secs(20));
        request.set_header("xi-api-key", &self.key);
        request
    }

    /// All voices of the account, sorted by name; a repeated page token ends the loop.
    pub async fn voices(&self) -> Result<Vec<Voice>, SpeechError> {
        let mut voices = vec![];
        let mut seen = std::collections::HashSet::new();
        let mut next: Option<String> = None;
        loop {
            let body = self.fetch(self.voices_request(next.as_deref()), 0).await?;
            let page: Page = serde_json::from_slice(&body)
                .map_err(|_| SpeechError::fatal("ElevenLabs couldn’t complete the request."))?;
            voices.extend(page.voices);
            match page
                .next_page_token
                .filter(|t| !t.is_empty() && seen.insert(t.clone()))
            {
                Some(token) => next = Some(token),
                None => break,
            }
        }
        voices.sort_by_key(|v| v.name.to_lowercase());
        Ok(voices)
    }

    /// MP3 audio for `text`; `retries` extra attempts for retryable failures.
    pub async fn audio(
        &self,
        text: &str,
        settings: &VoiceSettings,
        retries: u32,
    ) -> Result<Vec<u8>, SpeechError> {
        self.fetch(self.speech_request(text, settings)?, retries)
            .await
    }

    async fn fetch(&self, request: HttpRequest, retries: u32) -> Result<Vec<u8>, SpeechError> {
        let mut attempt = 0;
        loop {
            let error = match self.transport.send(request.clone()).await {
                Ok(response) => match classify(&response) {
                    Ok(()) => return Ok(response.body),
                    Err(error) => error,
                },
                Err(TransportError::Cancelled) => {
                    return Err(SpeechError::fatal("Request cancelled."));
                }
                Err(error) if error.is_transient() => SpeechError::retryable(
                    "Could not reach ElevenLabs. Check the network connection.",
                ),
                Err(_) => SpeechError::fatal("ElevenLabs couldn’t complete the request."),
            };
            if !error.retryable || attempt >= retries {
                return Err(error);
            }
            attempt += 1;
            tokio::time::sleep(self.retry_delay).await;
        }
    }
}

fn classify(response: &HttpResponse) -> Result<(), SpeechError> {
    match response.status {
        200 if response.body.is_empty() => {
            Err(SpeechError::retryable("ElevenLabs returned empty audio."))
        }
        200 => Ok(()),
        401 | 403 => Err(SpeechError::fatal(
            "Check the ElevenLabs key, permissions and available credits.",
        )),
        404 | 422 => Err(SpeechError::fatal(
            "Check the ElevenLabs voice ID and speech model.",
        )),
        429 => Err(SpeechError::retryable(
            "ElevenLabs rate limit reached. Try again shortly.",
        )),
        500..=599 => Err(SpeechError::retryable(
            "ElevenLabs is temporarily unavailable. Try again shortly.",
        )),
        _ => Err(SpeechError::fatal(
            "ElevenLabs couldn’t complete the request.",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakeTransport;

    fn client(transport: &Arc<FakeTransport>) -> ElevenLabs {
        let mut client = ElevenLabs::new("sk-test", transport.clone()).unwrap();
        client.retry_delay = Duration::ZERO;
        client
    }

    #[test]
    fn speech_request_matches_the_swift_contract() {
        let request = client(&FakeTransport::new(vec![]))
            .speech_request("  Hello there  ", &VoiceSettings::default())
            .unwrap();
        assert_eq!(
            request.url,
            "https://api.elevenlabs.io/v1/text-to-speech/JBFqnCBsd6RMkjVDRZzb?output_format=mp3_44100_128"
        );
        assert_eq!(request.header("XI-API-KEY"), Some("sk-test"));
        assert_eq!(request.header("content-type"), Some("application/json"));
        assert_eq!(request.header("accept"), Some("audio/mpeg"));
        assert_eq!(request.timeout, Duration::from_secs(30));
        let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
        assert_eq!(
            body,
            serde_json::json!({ "text": "Hello there", "model_id": "eleven_flash_v2_5" })
        );
    }

    #[test]
    fn tuning_adds_voice_settings_and_nothing_else() {
        let tuning = VoiceTuning {
            stability: Some(0.4),
            speed: Some(1.1),
            ..Default::default()
        };
        let request = client(&FakeTransport::new(vec![]))
            .with_tuning(Some(tuning))
            .speech_request("Hi", &VoiceSettings::default())
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
        assert_eq!(
            body["voice_settings"],
            serde_json::json!({ "stability": 0.4f32, "speed": 1.1f32 })
        );
    }

    #[test]
    fn rejects_bad_input_before_any_request() {
        let transport = FakeTransport::new(vec![]);
        let client = client(&transport);
        let message = |r: Result<HttpRequest, SpeechError>| r.unwrap_err().message;
        assert_eq!(
            message(client.speech_request("   ", &VoiceSettings::default())),
            "There is no text selected to speak."
        );
        let traversal = VoiceSettings {
            voice_id: "../x".into(),
            ..Default::default()
        };
        assert_eq!(
            message(client.speech_request("hi", &traversal)),
            "Enter an ElevenLabs voice ID."
        );
        let no_model = VoiceSettings {
            model: " ".into(),
            ..Default::default()
        };
        assert_eq!(
            message(client.speech_request("hi", &no_model)),
            "Select an ElevenLabs speech model."
        );
        assert!(ElevenLabs::new("bad key\n", transport.clone()).is_err());
        assert!(ElevenLabs::new("", transport).is_err());
    }

    #[tokio::test]
    async fn voices_follow_pages_sorted_with_a_loop_guard() {
        let page = |json: &str| Ok(HttpResponse::new(200, json.as_bytes().to_vec()));
        let transport = FakeTransport::new(vec![
            page(
                r#"{"voices":[{"voice_id":"b","name":"zed","labels":{}}],"next_page_token":"t/1 2"}"#,
            ),
            page(r#"{"voices":[{"voice_id":"a","name":"Anna"}],"next_page_token":"t/1 2"}"#),
        ]);
        let voices = client(&transport).voices().await.unwrap();
        assert_eq!(
            voices.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(),
            ["Anna", "zed"]
        );
        let urls: Vec<String> = transport.requests().into_iter().map(|r| r.url).collect();
        assert_eq!(urls[0], "https://api.elevenlabs.io/v2/voices?page_size=100");
        assert_eq!(
            urls[1],
            "https://api.elevenlabs.io/v2/voices?page_size=100&next_page_token=t%2F1%202"
        );
        assert_eq!(urls.len(), 2, "the repeated token stops the loop");
    }

    #[tokio::test]
    async fn eleven_labs_retries_transient_rate_limit_and_does_not_retry_denied_access() {
        let transport = FakeTransport::new(vec![
            Ok(HttpResponse::new(429, vec![])),
            Ok(HttpResponse::new(200, b"ok-audio".to_vec())),
        ]);
        assert_eq!(
            client(&transport)
                .audio("Hello", &VoiceSettings::default(), 1)
                .await
                .unwrap(),
            b"ok-audio"
        );
        assert_eq!(transport.requests().len(), 2);

        let denied = FakeTransport::new(vec![
            Ok(HttpResponse::new(401, vec![])),
            Ok(HttpResponse::new(200, b"should-not-retry".to_vec())),
        ]);
        let error = client(&denied)
            .audio("Hello", &VoiceSettings::default(), 2)
            .await
            .unwrap_err();
        assert!(error.message.contains("key"));
        assert_eq!(denied.requests().len(), 1);

        let missing = FakeTransport::new(vec![Ok(HttpResponse::new(404, vec![]))]);
        let error = client(&missing)
            .audio("Hello", &VoiceSettings::default(), 2)
            .await
            .unwrap_err();
        assert!(error.message.contains("voice ID"), "{}", error.message);
        assert_eq!(missing.requests().len(), 1);
    }

    #[tokio::test]
    async fn status_codes_map_to_the_swift_messages() {
        for (status, body, message, retryable) in [
            (
                401,
                vec![],
                "Check the ElevenLabs key, permissions and available credits.",
                false,
            ),
            (
                422,
                vec![],
                "Check the ElevenLabs voice ID and speech model.",
                false,
            ),
            (
                503,
                vec![],
                "ElevenLabs is temporarily unavailable. Try again shortly.",
                true,
            ),
            (200, vec![], "ElevenLabs returned empty audio.", true),
            (
                302,
                vec![],
                "ElevenLabs couldn’t complete the request.",
                false,
            ),
        ] {
            let transport = FakeTransport::new(vec![Ok(HttpResponse::new(status, body))]);
            let error = client(&transport)
                .audio("hi", &VoiceSettings::default(), 0)
                .await
                .unwrap_err();
            assert_eq!(
                (error.message.as_str(), error.retryable),
                (message, retryable),
                "status {status}"
            );
        }
        let offline = FakeTransport::new(vec![
            Err(TransportError::Offline),
            Err(TransportError::Offline),
        ]);
        let error = client(&offline)
            .audio("hi", &VoiceSettings::default(), 1)
            .await
            .unwrap_err();
        assert!(
            error.retryable && offline.requests().len() == 2,
            "transient transport errors are retried"
        );
    }
}
