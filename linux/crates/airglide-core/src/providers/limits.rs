//! Rate-limit headers, error classification, secret sanitizing and usage thresholds
//! (`ProviderLimits.swift`).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::error::UserIssue;
use crate::models::ProviderKind;
use crate::planning::review::ExecutionOutcome;
use crate::re;
use crate::traits::http::{HttpResponse, TransportError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum AllowanceBucket {
    #[serde(rename = "5-hour allowance")]
    FiveHour,
    #[serde(rename = "Weekly allowance")]
    Weekly,
    #[serde(rename = "Request limit")]
    Requests,
    #[serde(rename = "Token limit")]
    Tokens,
}

impl AllowanceBucket {
    pub fn raw_value(&self) -> &'static str {
        match self {
            AllowanceBucket::FiveHour => "5-hour allowance",
            AllowanceBucket::Weekly => "Weekly allowance",
            AllowanceBucket::Requests => "Request limit",
            AllowanceBucket::Tokens => "Token limit",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CreditState {
    #[default]
    Unknown,
    None,
    Available,
    UsingCredits,
    Exhausted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MetadataProvenance {
    ProviderHeaders,
    ProviderErrorBody,
    UsageEndpoint,
    LocalEstimate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TransportFailureKind {
    Offline,
    Timeout,
    TlsOrHost,
    Cancelled,
    Authentication,
    ServerError,
    MalformedResponse,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransportFailure {
    pub kind: TransportFailureKind,
    pub status_code: Option<u16>,
    pub message: String,
    pub retryable: bool,
}

/// Usage data from one response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderLimitMetadata {
    pub provider: ProviderKind,
    pub status_code: u16,
    pub retry_after_seconds: Option<f64>,
    pub requests_limit: Option<i64>,
    pub requests_remaining: Option<i64>,
    pub requests_reset: Option<String>,
    pub tokens_limit: Option<i64>,
    pub tokens_remaining: Option<i64>,
    pub tokens_reset: Option<String>,
    pub error_code: Option<String>,
    pub sanitized_message: String,
    pub provenance: MetadataProvenance,
}

fn usage_percent(limit: Option<i64>, remaining: Option<i64>) -> Option<i64> {
    let limit = limit.filter(|l| *l > 0)?;
    let remaining = remaining?;
    let used = limit - limit.min(remaining.max(0));
    Some((used as f64 / limit as f64 * 100.0).floor() as i64)
}

impl ProviderLimitMetadata {
    pub fn request_usage_percent(&self) -> Option<i64> {
        usage_percent(self.requests_limit, self.requests_remaining)
    }

    pub fn token_usage_percent(&self) -> Option<i64> {
        usage_percent(self.tokens_limit, self.tokens_remaining)
    }

    /// The fuller of the request and token buckets (requests win ties).
    pub fn highest_reported_usage(&self) -> Option<(AllowanceBucket, i64)> {
        let mut best: Option<(AllowanceBucket, i64)> = None;
        for candidate in [
            self.request_usage_percent()
                .map(|p| (AllowanceBucket::Requests, p)),
            self.token_usage_percent()
                .map(|p| (AllowanceBucket::Tokens, p)),
        ]
        .into_iter()
        .flatten()
        {
            if best.is_none_or(|(_, percent)| candidate.1 > percent) {
                best = Some(candidate);
            }
        }
        best
    }

    pub fn is_quota_exhausted_code(&self) -> bool {
        self.error_code
            .as_deref()
            .map(str::to_lowercase)
            .is_some_and(|code| {
                [
                    "insufficient_quota",
                    "billing_hard_limit_reached",
                    "quota_exceeded",
                    "out_of_usage",
                    "credit_balance_too_low",
                ]
                .contains(&code.as_str())
            })
    }

    pub fn is_rate_limit_code(&self) -> bool {
        self.error_code
            .as_deref()
            .map(str::to_lowercase)
            .is_some_and(|code| {
                [
                    "rate_limit_exceeded",
                    "rate_limit_error",
                    "resource_exhausted",
                    "too_many_requests",
                    "tokens_exceeded",
                ]
                .contains(&code.as_str())
            })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProviderLimitKind {
    RateLimited,
    QuotaExhausted,
    ThresholdPaused,
    UsingCreditsWarning,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderLimitState {
    pub kind: ProviderLimitKind,
    pub bucket: Option<AllowanceBucket>,
    pub usage_percent: Option<i64>,
    pub credit_state: CreditState,
    pub retry_after_seconds: Option<f64>,
    pub message: String,
    pub metadata: Option<ProviderLimitMetadata>,
    pub can_resume_with_continue: bool,
}

/// Strips control characters, credentials and e-mail addresses from provider text.
pub fn sanitize(raw: &str, max_length: usize) -> String {
    let text = re!(r"[\r\n\t]+").replace_all(raw, " ");
    let mut text: String = text
        .chars()
        .filter(|c| !crate::text::is_control_or_format(*c))
        .collect();
    let patterns: [(&regex::Regex, &str); 6] = [
        (
            re!(r"(?i)\bbearer\s+[A-Za-z0-9._\-~+/]+=*"),
            "Bearer [redacted]",
        ),
        (
            re!(r"\bsk-(?:proj-|ant-|live-|test-)?[A-Za-z0-9_\-]{12,}"),
            "[redacted-key]",
        ),
        (re!(r"\bAIza[0-9A-Za-z\-_]{20,}"), "[redacted-key]"),
        (
            re!(
                r#"(?i)\b(?:api[_-]?key|x-api-key|x-goog-api-key|authorization|token|secret)\s*[:=]\s*[^\s,;"']+"#
            ),
            "[redacted-credential]",
        ),
        (
            re!(r"(?i)https?://[^/\s:@]+:[^/\s@]+@"),
            "https://[redacted]@",
        ),
        (
            re!(r"\b[A-Za-z0-9._%+\-]+@[A-Za-z0-9.\-]+\.[A-Za-z]{2,}\b"),
            "[redacted-email]",
        ),
    ];
    for (pattern, replacement) in patterns {
        text = pattern.replace_all(&text, replacement).into_owned();
    }
    let text = crate::text::collapse_whitespace(&text);
    if text.chars().count() > max_length {
        let cut: String = text.chars().take(max_length).collect();
        return format!("{}…", cut.trim());
    }
    text
}

fn int_header(headers: &HashMap<String, String>, keys: &[&str]) -> Option<i64> {
    keys.iter()
        .find_map(|k| headers.get(*k).and_then(|v| v.trim().parse::<i64>().ok()))
}

fn string_header(headers: &HashMap<String, String>, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| {
        headers
            .get(*k)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    })
}

fn parse_retry_after(raw: Option<&String>, now: DateTime<Utc>) -> Option<f64> {
    let value = raw?.trim();
    if value.is_empty() {
        return None;
    }
    if let Ok(seconds) = value.parse::<f64>() {
        return Some(seconds.max(0.0));
    }
    let date = DateTime::parse_from_rfc2822(value).ok()?;
    Some(((date.with_timezone(&Utc) - now).num_milliseconds() as f64 / 1000.0).max(0.0))
}

fn parse_error_body(data: &[u8]) -> (Option<String>, Option<String>) {
    let Ok(serde_json::Value::Object(root)) = serde_json::from_slice::<serde_json::Value>(data)
    else {
        return (None, None);
    };
    let text = |v: Option<&serde_json::Value>| v.and_then(|v| v.as_str()).map(str::to_string);
    if let Some(serde_json::Value::Object(error)) = root.get("error") {
        let code = text(error.get("code"))
            .or_else(|| text(error.get("type")))
            .or_else(|| text(error.get("status")));
        return (code, text(error.get("message")));
    }
    (
        text(root.get("code")).or_else(|| text(root.get("type"))),
        text(root.get("message")).or_else(|| text(root.get("detail"))),
    )
}

/// `ProviderLimitParser.extractMetadata` (headers must already be lowercased).
pub fn extract_metadata(
    response: &HttpResponse,
    data: &[u8],
    provider: ProviderKind,
    now: DateTime<Utc>,
) -> ProviderLimitMetadata {
    let h = &response.headers;
    let retry_after = parse_retry_after(h.get("retry-after"), now);
    let requests_limit = int_header(
        h,
        &[
            "x-ratelimit-limit-requests",
            "anthropic-ratelimit-requests-limit",
            "x-ratelimit-limit",
        ],
    );
    let requests_remaining = int_header(
        h,
        &[
            "x-ratelimit-remaining-requests",
            "anthropic-ratelimit-requests-remaining",
            "x-ratelimit-remaining",
        ],
    );
    let requests_reset = string_header(
        h,
        &[
            "x-ratelimit-reset-requests",
            "anthropic-ratelimit-requests-reset",
            "x-ratelimit-reset",
        ],
    );
    let tokens_limit = int_header(
        h,
        &[
            "x-ratelimit-limit-tokens",
            "anthropic-ratelimit-tokens-limit",
        ],
    );
    let tokens_remaining = int_header(
        h,
        &[
            "x-ratelimit-remaining-tokens",
            "anthropic-ratelimit-tokens-remaining",
        ],
    );
    let tokens_reset = string_header(
        h,
        &[
            "x-ratelimit-reset-tokens",
            "anthropic-ratelimit-tokens-reset",
        ],
    );
    let (code, message) = parse_error_body(data);
    let has_headers = requests_limit.is_some()
        || requests_remaining.is_some()
        || tokens_limit.is_some()
        || tokens_remaining.is_some()
        || retry_after.is_some();
    ProviderLimitMetadata {
        provider,
        status_code: response.status,
        retry_after_seconds: retry_after,
        requests_limit,
        requests_remaining,
        requests_reset,
        tokens_limit,
        tokens_remaining,
        tokens_reset,
        error_code: code.map(|c| sanitize(&c, 64)),
        sanitized_message: sanitize(message.as_deref().unwrap_or(""), 220),
        provenance: if has_headers {
            MetadataProvenance::ProviderHeaders
        } else {
            MetadataProvenance::ProviderErrorBody
        },
    }
}

/// `ProviderLimitParser.classify(response:)`.
pub fn classify_response(
    response: &HttpResponse,
    provider: ProviderKind,
    now: DateTime<Utc>,
) -> ExecutionOutcome {
    let status = response.status;
    if (200..=299).contains(&status) {
        return ExecutionOutcome::Success(format!("HTTP {status}"));
    }
    let name = provider.raw_value();
    let metadata = extract_metadata(response, &response.body, provider, now);
    let detail = |empty: String, with: String| {
        if metadata.sanitized_message.is_empty() {
            empty
        } else {
            with
        }
    };
    if status == 402 || metadata.is_quota_exhausted_code() {
        let message = detail(
            format!("{name} quota exhausted. Add credits or wait for reset."),
            format!("{name} quota exhausted: {}", metadata.sanitized_message),
        );
        return ExecutionOutcome::ProviderQuota(ProviderLimitState {
            kind: ProviderLimitKind::QuotaExhausted,
            bucket: metadata.highest_reported_usage().map(|(b, _)| b),
            usage_percent: Some(100),
            credit_state: CreditState::Exhausted,
            retry_after_seconds: metadata.retry_after_seconds,
            message,
            metadata: Some(metadata),
            can_resume_with_continue: false,
        });
    }
    if status == 429 || metadata.is_rate_limit_code() {
        let hint = match (
            metadata.retry_after_seconds,
            metadata
                .requests_reset
                .clone()
                .or(metadata.tokens_reset.clone()),
        ) {
            (Some(wait), _) if wait > 0.0 => format!(" Retry after {}s.", wait.ceil() as i64),
            (_, Some(reset)) if !reset.is_empty() => {
                format!(" Resets in {}.", sanitize(&reset, 40))
            }
            _ => " Wait briefly before retrying.".into(),
        };
        let message = detail(
            format!("{name} rate limit reached (HTTP {status}).{hint}"),
            format!(
                "{name} rate limit reached: {}.{hint}",
                metadata.sanitized_message
            ),
        );
        let usage = metadata.highest_reported_usage();
        return ExecutionOutcome::ProviderQuota(ProviderLimitState {
            kind: ProviderLimitKind::RateLimited,
            bucket: Some(usage.map(|(b, _)| b).unwrap_or(AllowanceBucket::Requests)),
            usage_percent: usage.map(|(_, p)| p),
            credit_state: CreditState::Unknown,
            retry_after_seconds: metadata.retry_after_seconds,
            message,
            metadata: Some(metadata),
            can_resume_with_continue: true,
        });
    }
    if status == 401 || status == 403 {
        return ExecutionOutcome::TransportFailure(TransportFailure {
            kind: TransportFailureKind::Authentication,
            status_code: Some(status),
            message: format!(
                "{name} rejected credentials (HTTP {status}). Check your API key and permissions in Manage Models."
            ),
            retryable: false,
        });
    }
    if (500..=599).contains(&status) {
        let message = detail(
            format!("{name} server error (HTTP {status}). Try again shortly."),
            format!(
                "{name} server error (HTTP {status}): {}",
                metadata.sanitized_message
            ),
        );
        return ExecutionOutcome::TransportFailure(TransportFailure {
            kind: TransportFailureKind::ServerError,
            status_code: Some(status),
            message,
            retryable: true,
        });
    }
    let message = detail(
        format!("{name} returned HTTP {status}. Check endpoint, model and key."),
        format!(
            "{name} returned HTTP {status}: {}",
            metadata.sanitized_message
        ),
    );
    ExecutionOutcome::TransportFailure(TransportFailure {
        kind: TransportFailureKind::Unknown,
        status_code: Some(status),
        message,
        retryable: false,
    })
}

/// `ProviderLimitParser.classify(error:)`.
pub fn classify_error(error: &TransportError, provider: ProviderKind) -> ExecutionOutcome {
    let name = provider.raw_value();
    let failure = |kind, message: String, retryable| {
        ExecutionOutcome::TransportFailure(TransportFailure {
            kind,
            status_code: None,
            message,
            retryable,
        })
    };
    match error {
        TransportError::Cancelled => failure(
            TransportFailureKind::Cancelled,
            "Request cancelled.".into(),
            true,
        ),
        // Requests wait 60 seconds for an answer. A local server can still be loading its model.
        TransportError::Timeout => failure(
            TransportFailureKind::Timeout,
            format!(
                "{name} took longer than a minute to answer. Try a faster model, or try again once a local model has loaded."
            ),
            true,
        ),
        TransportError::Offline => failure(
            TransportFailureKind::Offline,
            format!("No network connection while contacting {name}."),
            true,
        ),
        TransportError::TlsOrHost(detail) => {
            let detail = detail.to_lowercase();
            failure(
                TransportFailureKind::TlsOrHost,
                if detail.contains("dns") || detail.contains("lookup") {
                    format!("Could not reach {name}. Check the endpoint URL.")
                } else if detail.contains("connection refused") {
                    format!(
                        "Could not reach {name}. Check that its server is running and the endpoint URL is right."
                    )
                } else {
                    format!("Could not reach {name} securely. Check the endpoint URL.")
                },
                false,
            )
        }
        TransportError::Other(detail) => {
            failure(TransportFailureKind::Unknown, sanitize(detail, 220), true)
        }
    }
}

/// The user-facing error for an outcome (`userIssue(from:)`).
pub fn user_issue(outcome: &ExecutionOutcome) -> Option<UserIssue> {
    match outcome {
        ExecutionOutcome::Success(_) => None,
        ExecutionOutcome::MissingConsent { detail, .. } => Some(UserIssue::new(detail.clone())),
        ExecutionOutcome::AutomaticBlock { detail, .. } => Some(UserIssue::new(detail.clone())),
        ExecutionOutcome::ReviewPending(request) => {
            Some(UserIssue::new(format!("Review pending: {}", request.title)))
        }
        ExecutionOutcome::ProviderQuota(state) => Some(UserIssue::new(state.message.clone())),
        ExecutionOutcome::TransportFailure(failure) => {
            Some(UserIssue::new(failure.message.clone()))
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Usage thresholds
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AllowanceSnapshot {
    pub bucket: AllowanceBucket,
    pub usage_percent: i64,
    pub credit_state: CreditState,
    pub reset_at: Option<DateTime<Utc>>,
    pub provenance: MetadataProvenance,
}

impl AllowanceSnapshot {
    pub fn new(bucket: AllowanceBucket, usage_percent: i64, credit_state: CreditState) -> Self {
        Self {
            bucket,
            usage_percent: usage_percent.clamp(0, 100),
            credit_state,
            reset_at: None,
            provenance: MetadataProvenance::ProviderHeaders,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageNotice {
    pub bucket: AllowanceBucket,
    pub threshold_percent: i64,
    pub message: String,
    pub fade_after_seconds: f64,
    pub is_warning: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PausedWorkState {
    pub bucket: AllowanceBucket,
    pub usage_percent: i64,
    pub credit_state: CreditState,
    pub preserved_draft: String,
    pub was_listening: bool,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UsageRecoveryAction {
    ContinueWork,
    ResumeVoice,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum UsageRecoveryOutcome {
    Resumed {
        draft: String,
        resume_listening: bool,
    },
    BlockedOutOfUsage {
        message: String,
    },
    NotPaused,
}

/// Per-worker usage notices and the one-time pause at 50 % (`UsageAllowanceTracker`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct UsageAllowanceTracker {
    pub active_pause: Option<PausedWorkState>,
    pub active_notice: Option<UsageNotice>,
    pub last_metadata: Option<ProviderLimitMetadata>,
    pub snapshots: BTreeMap<AllowanceBucket, AllowanceSnapshot>,
    pub session_ended_out_of_usage: bool,
    prompted: BTreeSet<AllowanceBucket>,
    notified: BTreeMap<AllowanceBucket, BTreeSet<i64>>,
}

impl UsageAllowanceTracker {
    pub const PRE_PAUSE_THRESHOLDS: [i64; 4] = [10, 20, 30, 40];
    pub const POST_PAUSE_THRESHOLDS: [i64; 4] = [60, 70, 80, 90];
    pub const NOTICE_FADE_SECONDS: f64 = 20.0;

    fn notice(
        bucket: AllowanceBucket,
        threshold: i64,
        message: String,
        warning: bool,
    ) -> UsageNotice {
        UsageNotice {
            bucket,
            threshold_percent: threshold,
            message,
            fade_after_seconds: Self::NOTICE_FADE_SECONDS,
            is_warning: warning,
        }
    }

    pub fn ingest(
        &mut self,
        metadata: ProviderLimitMetadata,
        current_draft: &str,
        is_listening: bool,
        credit_state: CreditState,
    ) -> Option<ProviderLimitState> {
        let exhausted = metadata.is_quota_exhausted_code() || metadata.status_code == 402;
        let usage = metadata.highest_reported_usage();
        let provenance = metadata.provenance;
        self.last_metadata = Some(metadata);
        if exhausted {
            let bucket = usage.map(|(b, _)| b).unwrap_or(AllowanceBucket::Requests);
            let snapshot = AllowanceSnapshot {
                provenance,
                ..AllowanceSnapshot::new(bucket, 100, CreditState::Exhausted)
            };
            return self.record(snapshot, current_draft, is_listening);
        }
        let (bucket, percent) = usage?;
        let snapshot = AllowanceSnapshot {
            provenance,
            ..AllowanceSnapshot::new(bucket, percent, credit_state)
        };
        self.record(snapshot, current_draft, is_listening)
    }

    pub fn record(
        &mut self,
        snapshot: AllowanceSnapshot,
        current_draft: &str,
        is_listening: bool,
    ) -> Option<ProviderLimitState> {
        let bucket = snapshot.bucket;
        let percent = snapshot.usage_percent;
        let credit = snapshot.credit_state;
        self.snapshots.insert(bucket, snapshot);
        let state = |kind, usage, credit_state, message: String, resume| ProviderLimitState {
            kind,
            bucket: Some(bucket),
            usage_percent: Some(usage),
            credit_state,
            retry_after_seconds: None,
            message,
            metadata: self.last_metadata.clone(),
            can_resume_with_continue: resume,
        };
        if percent >= 100 {
            match credit {
                CreditState::None | CreditState::Exhausted => {
                    self.session_ended_out_of_usage = true;
                    self.active_pause = None;
                    let message = format!(
                        "Out of usage for {}. Retry after reset or add credits.",
                        bucket.raw_value()
                    );
                    self.active_notice = Some(Self::notice(bucket, 100, message.clone(), true));
                    return Some(state(
                        ProviderLimitKind::QuotaExhausted,
                        100,
                        credit,
                        message,
                        false,
                    ));
                }
                CreditState::Available | CreditState::UsingCredits => {
                    let warning =
                        format!("Limit reached for {} · Using credits.", bucket.raw_value());
                    self.active_notice = Some(Self::notice(bucket, 100, warning.clone(), true));
                    if self.prompted.insert(bucket) {
                        let message = format!(
                            "{warning} Choose Continue or press Return to keep working, or Ctrl+D for voice."
                        );
                        self.active_pause = Some(PausedWorkState {
                            bucket,
                            usage_percent: 100,
                            credit_state: CreditState::UsingCredits,
                            preserved_draft: current_draft.into(),
                            was_listening: is_listening,
                            message: message.clone(),
                        });
                        return Some(state(
                            ProviderLimitKind::ThresholdPaused,
                            100,
                            CreditState::UsingCredits,
                            message,
                            true,
                        ));
                    }
                    return Some(state(
                        ProviderLimitKind::UsingCreditsWarning,
                        100,
                        CreditState::UsingCredits,
                        warning,
                        true,
                    ));
                }
                CreditState::Unknown => {
                    let message = format!(
                        "{} reached 100%. Wait for reset or check provider credits.",
                        bucket.raw_value()
                    );
                    self.active_notice = Some(Self::notice(bucket, 100, message.clone(), true));
                    return Some(state(
                        ProviderLimitKind::QuotaExhausted,
                        100,
                        CreditState::Unknown,
                        message,
                        false,
                    ));
                }
            }
        }
        if percent >= 50 && self.prompted.insert(bucket) {
            let message = format!(
                "{} reached {percent}%. Work and listening paused. Press Continue or Return to resume with your draft, or Ctrl+D for voice.",
                bucket.raw_value()
            );
            self.active_pause = Some(PausedWorkState {
                bucket,
                usage_percent: percent,
                credit_state: credit,
                preserved_draft: current_draft.into(),
                was_listening: is_listening,
                message: message.clone(),
            });
            return Some(state(
                ProviderLimitKind::ThresholdPaused,
                percent,
                credit,
                message,
                true,
            ));
        }
        let thresholds = if self.prompted.contains(&bucket) {
            Self::POST_PAUSE_THRESHOLDS
        } else {
            Self::PRE_PAUSE_THRESHOLDS
        };
        if let Some(hit) = thresholds.iter().rev().find(|t| percent >= **t).copied()
            && self.notified.entry(bucket).or_default().insert(hit)
        {
            self.active_notice = Some(Self::notice(
                bucket,
                hit,
                format!("{} at {hit}%.", bucket.raw_value()),
                false,
            ));
        }
        None
    }

    pub fn recover(&mut self, action: UsageRecoveryAction) -> UsageRecoveryOutcome {
        if self.session_ended_out_of_usage {
            return UsageRecoveryOutcome::BlockedOutOfUsage {
                message: "Out of usage. Retry after allowance resets or add credits.".into(),
            };
        }
        let Some(pause) = self.active_pause.take() else {
            return UsageRecoveryOutcome::NotPaused;
        };
        UsageRecoveryOutcome::Resumed {
            draft: pause.preserved_draft,
            resume_listening: action == UsageRecoveryAction::ResumeVoice,
        }
    }

    pub fn record_reset(&mut self, bucket: AllowanceBucket) {
        self.prompted.remove(&bucket);
        self.notified.insert(bucket, BTreeSet::new());
        if self
            .active_pause
            .as_ref()
            .is_some_and(|p| p.bucket == bucket)
        {
            self.active_pause = None;
        }
        if self
            .snapshots
            .get(&bucket)
            .is_some_and(|s| s.usage_percent == 100)
        {
            self.session_ended_out_of_usage = false;
        }
        let credit = self
            .snapshots
            .get(&bucket)
            .map(|s| s.credit_state)
            .unwrap_or_default();
        self.snapshots.insert(
            bucket,
            AllowanceSnapshot {
                provenance: MetadataProvenance::UsageEndpoint,
                ..AllowanceSnapshot::new(bucket, 0, credit)
            },
        );
    }

    pub fn clear_notice(&mut self) {
        self.active_notice = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(status: u16, headers: &[(&str, &str)], body: &str) -> HttpResponse {
        let mut r = HttpResponse::new(status, body.as_bytes().to_vec());
        for (k, v) in headers {
            r = r.with_header(k, v);
        }
        r
    }

    #[test]
    fn sanitizer_redacts_secrets() {
        let text = sanitize(
            "Bearer abc.def-ghi sk-proj-ABCDEFGHIJKLMNOP AIzaSyA1234567890123456789 api_key=xyz https://u:p@host.test me@example.com\nok",
            220,
        );
        assert!(!text.contains("abc.def"));
        assert!(!text.contains("ABCDEFGHIJKLMNOP"));
        assert!(!text.contains("AIzaSyA"));
        assert!(!text.contains("xyz"));
        assert!(!text.contains("u:p@"));
        assert!(!text.contains("me@example.com"));
        assert!(text.ends_with("ok"));
        let long = sanitize(&"a".repeat(300), 220);
        assert_eq!(long.chars().count(), 221);
        assert!(long.ends_with('…'));
    }

    #[test]
    fn classifies_quota_rate_auth_and_server() {
        let now = Utc::now();
        let quota = classify_response(
            &response(
                429,
                &[],
                r#"{"error":{"code":"insufficient_quota","message":"You exceeded your quota"}}"#,
            ),
            ProviderKind::OpenAICompatible,
            now,
        );
        match quota {
            ExecutionOutcome::ProviderQuota(state) => {
                assert_eq!(state.kind, ProviderLimitKind::QuotaExhausted);
                assert!(!state.can_resume_with_continue);
            }
            other => panic!("unexpected {other:?}"),
        }
        let rate = classify_response(
            &response(
                429,
                &[
                    ("retry-after", "2.5"),
                    ("x-ratelimit-limit-requests", "100"),
                    ("x-ratelimit-remaining-requests", "40"),
                ],
                "",
            ),
            ProviderKind::Anthropic,
            now,
        );
        match rate {
            ExecutionOutcome::ProviderQuota(state) => {
                assert_eq!(state.kind, ProviderLimitKind::RateLimited);
                assert_eq!(state.usage_percent, Some(60));
                assert!(
                    state.message.ends_with("Retry after 3s."),
                    "{}",
                    state.message
                );
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(matches!(
            classify_response(&response(403, &[], ""), ProviderKind::Gemini, now),
            ExecutionOutcome::TransportFailure(TransportFailure {
                kind: TransportFailureKind::Authentication,
                ..
            })
        ));
        assert!(matches!(
            classify_response(&response(503, &[], ""), ProviderKind::Gemini, now),
            ExecutionOutcome::TransportFailure(TransportFailure {
                kind: TransportFailureKind::ServerError,
                retryable: true,
                ..
            })
        ));
        assert_eq!(
            user_issue(&classify_error(
                &TransportError::Timeout,
                ProviderKind::Gemini
            ))
            .unwrap()
            .0,
            "Gemini took longer than a minute to answer. Try a faster model, or try again once a local model has loaded."
        );
    }

    #[test]
    fn retry_after_http_date() {
        let now = DateTime::parse_from_rfc2822("Wed, 21 Oct 2015 07:28:00 GMT")
            .unwrap()
            .with_timezone(&Utc);
        let meta = extract_metadata(
            &response(429, &[("retry-after", "Wed, 21 Oct 2015 07:28:30 GMT")], ""),
            &[],
            ProviderKind::OpenAICompatible,
            now,
        );
        assert_eq!(meta.retry_after_seconds, Some(30.0));
        assert_eq!(meta.provenance, MetadataProvenance::ProviderHeaders);
    }

    #[test]
    fn allowance_thresholds_pause_once_and_reset() {
        let mut tracker = UsageAllowanceTracker::default();
        assert!(
            tracker
                .record(
                    AllowanceSnapshot::new(AllowanceBucket::Requests, 22, CreditState::Unknown),
                    "",
                    false
                )
                .is_none()
        );
        assert_eq!(
            tracker.active_notice.as_ref().unwrap().threshold_percent,
            20
        );
        let paused = tracker
            .record(
                AllowanceSnapshot::new(AllowanceBucket::Requests, 55, CreditState::Unknown),
                "draft",
                true,
            )
            .unwrap();
        assert_eq!(paused.kind, ProviderLimitKind::ThresholdPaused);
        assert!(
            tracker
                .record(
                    AllowanceSnapshot::new(AllowanceBucket::Requests, 65, CreditState::Unknown),
                    "",
                    false
                )
                .is_none()
        );
        assert_eq!(
            tracker.active_notice.as_ref().unwrap().threshold_percent,
            60
        );
        assert_eq!(
            tracker.recover(UsageRecoveryAction::ResumeVoice),
            UsageRecoveryOutcome::Resumed {
                draft: "draft".into(),
                resume_listening: true
            }
        );
        assert_eq!(
            tracker.recover(UsageRecoveryAction::ContinueWork),
            UsageRecoveryOutcome::NotPaused
        );
        let out = tracker
            .record(
                AllowanceSnapshot::new(AllowanceBucket::Tokens, 100, CreditState::Exhausted),
                "",
                false,
            )
            .unwrap();
        assert_eq!(out.kind, ProviderLimitKind::QuotaExhausted);
        assert!(matches!(
            tracker.recover(UsageRecoveryAction::ContinueWork),
            UsageRecoveryOutcome::BlockedOutOfUsage { .. }
        ));
        tracker.record_reset(AllowanceBucket::Tokens);
        assert!(!tracker.session_ended_out_of_usage);
        let credits = tracker.record(
            AllowanceSnapshot::new(AllowanceBucket::Tokens, 100, CreditState::UsingCredits),
            "",
            false,
        );
        assert_eq!(credits.unwrap().kind, ProviderLimitKind::ThresholdPaused);
    }
}
