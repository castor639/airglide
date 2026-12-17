//! `--timings` (Windows `Core/Timings.cs`): how long each request takes and what its model
//! requests cost, one line per mark and a summary line per request, in the same format as the
//! Windows app. Durations come from a clock that never goes back, and every line also carries
//! its UTC wall time. Keys and headers are never written. Words (what was typed or heard, and
//! the reply) are written only with `--timings-text`; otherwise only their lengths are.

use std::collections::HashMap;
use std::future::Future;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde_json::Value;
use uuid::Uuid;

use crate::models::{ProviderKind, Settings};

/// The tokens one model response cost, as its provider reports them. A count the provider left
/// out is `None`. OpenAI-compatible servers count cached tokens inside the input and reasoning
/// inside the output. Anthropic counts cache reads and writes apart from its input. Gemini counts
/// cached tokens inside the prompt and thoughts apart from the candidates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelUsage {
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cached: Option<u64>,
    pub cache_write: Option<u64>,
    pub thinking: Option<u64>,
    pub cached_in_input: bool,
    pub thinking_in_output: bool,
}

impl ModelUsage {
    /// The counts in a response body, or `None` when the provider reports none. A Custom JSON
    /// reply is never read: its fields mean whatever the server says they mean.
    pub fn read(kind: ProviderKind, body: &[u8]) -> Option<Self> {
        let root: Value =
            serde_json::from_slice(body.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(body)).ok()?;
        let count = |node: &Value, path: &[&str]| {
            path.iter()
                .try_fold(node, |node, key| node.get(key))
                .and_then(Value::as_u64)
        };
        match kind {
            ProviderKind::OpenAICompatible | ProviderKind::LocalProcess => {
                let usage = root.get("usage").filter(|u| u.is_object())?;
                Some(Self {
                    input: count(usage, &["prompt_tokens"]),
                    output: count(usage, &["completion_tokens"]),
                    cached: count(usage, &["prompt_tokens_details", "cached_tokens"]),
                    cache_write: None,
                    thinking: count(usage, &["completion_tokens_details", "reasoning_tokens"]),
                    cached_in_input: true,
                    thinking_in_output: true,
                })
            }
            ProviderKind::Anthropic => {
                let usage = root.get("usage").filter(|u| u.is_object())?;
                Some(Self {
                    input: count(usage, &["input_tokens"]),
                    output: count(usage, &["output_tokens"]),
                    cached: count(usage, &["cache_read_input_tokens"]),
                    cache_write: count(usage, &["cache_creation_input_tokens"]),
                    thinking: None,
                    cached_in_input: false,
                    thinking_in_output: true,
                })
            }
            ProviderKind::Gemini => {
                let usage = root.get("usageMetadata").filter(|u| u.is_object())?;
                Some(Self {
                    input: count(usage, &["promptTokenCount"]),
                    output: count(usage, &["candidatesTokenCount"]),
                    cached: count(usage, &["cachedContentTokenCount"]),
                    cache_write: None,
                    thinking: count(usage, &["thoughtsTokenCount"]),
                    cached_in_input: true,
                    thinking_in_output: false,
                })
            }
            ProviderKind::Custom | ProviderKind::Demo => None,
        }
    }
}

#[derive(Debug, Clone)]
struct ModelCall {
    provider: String,
    model: String,
    status: u16,
    http: Duration,
    sent: usize,
    received: usize,
    jpeg: usize,
    usage: Option<ModelUsage>,
    failure: Option<String>,
}

// Where a request's clock starts: the end of speech, typed text being sent, or a queued request
// or a rule starting by itself.
const SPEECH_END: &str = "speech_end";
const SENT: &str = "sent";
const START: &str = "start";

#[derive(Debug, Default)]
struct Request {
    id: u32,
    origin: &'static str,
    at: Option<Instant>,
    worker: Option<Uuid>,
    transcript: Option<Instant>,
    task: Option<Instant>,
    plan: Option<Instant>,
    review: Option<Instant>,
    asking: Option<Instant>,
    action: Option<Instant>,
    end: Option<Instant>,
    route: Option<&'static str>,
    action_kind: Option<String>,
    outcome: Option<String>,
    reviews: u32,
    approvals: u32,
    actions: u32,
    waited: Duration,
    calls: Vec<ModelCall>,
}

#[derive(Debug)]
struct Hearing {
    ended: Instant,
    at: Instant,
    recogniser: String,
    decode: Duration,
    raw: String,
}

#[derive(Default)]
struct State {
    requests: HashMap<u32, Request>,
    working: HashMap<Uuid, u32>,
    heard: Option<Hearing>,
    mic_on: Option<(Instant, String)>,
    /// The quiet the last spoken words needed before they were judged, and whether it was the
    /// shorter command pause.
    pause: Option<(Duration, bool)>,
    count: u32,
    visible: bool,
    broken: bool,
}

/// One `--timings` recording. [`active`] is the recorder of this run.
pub struct Timings {
    state: Mutex<State>,
    writer: Mutex<Box<dyn Write + Send>>,
    opened: Instant,
    wall: DateTime<Utc>,
    process: Option<Duration>,
    /// True when words are written, not only their lengths.
    pub text: bool,
}

static ACTIVE: RwLock<Option<Arc<Timings>>> = RwLock::new(None);

tokio::task_local! {
    /// The submitted request whose handling runs in this flow.
    static SUBMITTED: u32;
    /// The assistant whose task runs in this flow, so a model request made anywhere in it is
    /// counted for its request.
    static WORKER: Uuid;
}

/// The recorder of this run, or `None` when Airglide runs without `--timings`.
pub fn active() -> Option<Arc<Timings>> {
    ACTIVE.read().unwrap_or_else(|p| p.into_inner()).clone()
}

/// Replaces the recorder of this run and returns the one before (checks record into their own).
pub fn set_active(timings: Option<Arc<Timings>>) -> Option<Arc<Timings>> {
    std::mem::replace(
        &mut *ACTIVE.write().unwrap_or_else(|p| p.into_inner()),
        timings,
    )
}

/// What `--timings [file]` and `--timings-text` ask for: the file, the default one when none
/// follows the flag, and whether words are written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    pub file: PathBuf,
    pub text: bool,
}

impl Options {
    pub fn new(file: Option<Option<PathBuf>>, text: bool) -> Option<Self> {
        if file.is_none() && !text {
            return None;
        }
        Some(Self {
            file: file.flatten().unwrap_or_else(default_file),
            text,
        })
    }
}

/// `$XDG_DATA_HOME/airglide/timings.log`.
pub fn default_file() -> PathBuf {
    directories::BaseDirs::new()
        .map(|b| b.data_dir().join("airglide"))
        .unwrap_or_else(std::env::temp_dir)
        .join("timings.log")
}

impl Timings {
    /// The recorder the launch options ask for, appending to its file.
    pub fn open(options: &Options) -> std::io::Result<Self> {
        let path = std::path::absolute(&options.file)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        Ok(Self::new(
            Box::new(file),
            options.text,
            since_process_start(),
        ))
    }

    pub fn new(writer: Box<dyn Write + Send>, text: bool, process: Option<Duration>) -> Self {
        let timings = Self {
            state: Mutex::default(),
            writer: Mutex::new(writer),
            opened: Instant::now(),
            wall: Utc::now(),
            process,
            text,
        };
        let os = std::fs::read_to_string("/proc/sys/kernel/osrelease")
            .map(|release| format!("Linux {}", release.trim()))
            .unwrap_or_else(|_| "Linux".into());
        let cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
        let since = process.map_or(String::new(), |since| {
            format!(" ms_since_process_start={}", ms(since))
        });
        let fields = format!(
            "version={} os={} cpus={cpus} text={}{since}",
            value(env!("CARGO_PKG_VERSION")),
            value(&os),
            if text { "on" } else { "off" }
        );
        let mut state = timings.lock();
        timings.line(&mut state, timings.opened, None, "session_start", &fields);
        drop(state);
        timings
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The recogniser returned the words of one finished utterance; `decode` is how long it
    /// took. A spoken request submitted next is the one they started.
    pub fn heard(&self, recogniser: &str, decode: Duration, words: &str) {
        let now = Instant::now();
        let mut state = self.lock();
        if let Some(unused) = state.heard.take() {
            let fields = format!(
                "recogniser={} chars={} ms_since_speech_end={}{}",
                value(&unused.recogniser),
                unused.raw.chars().count(),
                ms(unused.at - unused.ended),
                self.words("heard", &unused.raw)
            );
            self.line(&mut state, unused.at, None, "heard_not_run", &fields);
        }
        state.heard = Some(Hearing {
            ended: now.checked_sub(decode).unwrap_or(now),
            at: now,
            recogniser: recogniser.into(),
            decode,
            raw: words.into(),
        });
    }

    /// The listener judged spoken words after `pause` of quiet; `command` when it was the shorter
    /// command pause. The next spoken request records it.
    pub fn speech_ended(&self, pause: Duration, command: bool) {
        self.lock().pause = Some((pause, command));
    }

    fn submit(&self, input: &str, spoken: bool) -> u32 {
        let now = Instant::now();
        let mut state = self.lock();
        let heard = if spoken { state.heard.take() } else { None };
        let pause =
            state
                .pause
                .take()
                .filter(|_| spoken)
                .map_or(String::new(), |(pause, command)| {
                    format!(
                        " pause={} pause_ms={}",
                        if command { "command" } else { "normal" },
                        ms(pause)
                    )
                });
        match heard {
            Some(words) => {
                let id = state.new_request(SPEECH_END, words.ended);
                self.line(
                    &mut state,
                    words.ended,
                    Some(id),
                    "speech_end",
                    &format!("recogniser={}", value(&words.recogniser)),
                );
                state.requests.get_mut(&id).expect("new request").transcript = Some(words.at);
                let fields = format!(
                    "recogniser={} chars={} decode_ms={}{pause}{}{}",
                    value(&words.recogniser),
                    input.chars().count(),
                    ms(words.decode),
                    self.words("heard", &words.raw),
                    if words.raw != input {
                        self.words("text", input)
                    } else {
                        String::new()
                    }
                );
                self.line(&mut state, words.at, Some(id), "transcript", &fields);
                id
            }
            None => {
                let id = state.new_request(SENT, now);
                let fields = format!(
                    "chars={}{}{pause}{}",
                    input.chars().count(),
                    if spoken { " spoken=true" } else { "" },
                    self.words("text", input)
                );
                self.line(&mut state, now, Some(id), "sent", &fields);
                id
            }
        }
    }

    fn close(&self, id: u32) {
        let mut state = self.lock();
        if state.requests.get(&id).is_some_and(|r| r.worker.is_none()) {
            self.finish(&mut state, id, Instant::now(), "no_task", None);
        }
    }

    fn begin(&self, worker: Uuid, submitted: Option<u32>) {
        let now = Instant::now();
        let mut state = self.lock();
        if let Some(earlier) = state.working.remove(&worker) {
            self.finish(&mut state, earlier, now, "superseded", None);
        }
        let id = match submitted.filter(|id| {
            state
                .requests
                .get(id)
                .is_some_and(|r| r.worker.is_none() && r.end.is_none())
        }) {
            Some(id) => id,
            None => {
                let id = state.new_request(START, now);
                self.line(&mut state, now, Some(id), "start", "");
                id
            }
        };
        let request = state.requests.get_mut(&id).expect("request");
        request.worker = Some(worker);
        request.task = Some(now);
        state.working.insert(worker, id);
        self.line(&mut state, now, Some(id), "task", "");
    }

    #[allow(clippy::too_many_arguments)]
    fn model(
        &self,
        worker: Uuid,
        settings: &Settings,
        status: u16,
        from: Instant,
        sent: usize,
        body: &[u8],
        jpeg: usize,
        failure: Option<&str>,
    ) {
        let usage = failure
            .is_none()
            .then(|| ModelUsage::read(settings.provider, body))
            .flatten();
        let now = Instant::now();
        let mut state = self.lock();
        let Some(&id) = state.working.get(&worker) else {
            return;
        };
        let call = ModelCall {
            provider: provider(settings.provider),
            model: settings.model.clone(),
            status,
            http: now - from,
            sent,
            received: body.len(),
            jpeg,
            usage,
            failure: failure.map(str::to_string),
        };
        let who = format!(
            "provider={} model={}",
            value(&call.provider),
            value(&call.model)
        );
        // The host only, never the path or query.
        let host = settings
            .url()
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .map(|h| format!(" host={}", value(&h)))
            .unwrap_or_default();
        let request = state.requests.get_mut(&id).expect("request");
        request.calls.push(call.clone());
        let fields = format!(
            "call={} {who}{host} status={} http_ms={} request_bytes={} response_bytes={} jpeg_bytes={} {}",
            request.calls.len(),
            call.failure.clone().unwrap_or_else(|| status.to_string()),
            ms(call.http),
            call.sent,
            call.received,
            call.jpeg,
            tokens(call.usage.as_ref())
        );
        let first = request.route.is_none();
        if first {
            request.route = Some("model");
            request.plan = Some(now);
        }
        self.line(&mut state, now, Some(id), "model_call", &fields);
        if first {
            let fields = format!("route=model {who} http_ms={}", ms(call.http));
            self.line(&mut state, now, Some(id), "plan", &fields);
        }
    }

    fn with_worker(&self, worker: Uuid, then: impl FnOnce(&Self, &mut State, u32, Instant)) {
        let now = Instant::now();
        let mut state = self.lock();
        if let Some(&id) = state.working.get(&worker) {
            then(self, &mut state, id, now);
        }
    }

    // An offline request is understood when its task starts: no model is asked.
    fn planned(&self, state: &mut State, id: u32, now: Instant) {
        let request = state.requests.get_mut(&id).expect("request");
        if request.route.is_some() {
            return;
        }
        request.route = Some("offline");
        let at = *request.plan.insert(request.task.unwrap_or(now));
        self.line(state, at, Some(id), "plan", "route=offline");
    }

    fn finish(&self, state: &mut State, id: u32, now: Instant, outcome: &str, words: Option<&str>) {
        let Some(request) = state.requests.get_mut(&id) else {
            return;
        };
        if request.end.is_some() {
            return;
        }
        request.end = Some(now);
        request.outcome = Some(outcome.into());
        if let Some(worker) = request.worker
            && state.working.get(&worker) == Some(&id)
        {
            state.working.remove(&worker);
        }
        let mut fields = if outcome == "reply" {
            format!("chars={}", words.map_or(0, |w| w.chars().count()))
        } else {
            format!("outcome={outcome}")
        };
        if let Some(words) = words {
            fields += &self.words("text", words);
        }
        let mark = if outcome == "reply" { "reply" } else { "end" };
        self.line(state, now, Some(id), mark, &fields);
        let request = state.requests.remove(&id).expect("request");
        let summary = format!("{} {}", self.stamp(now), summary(&request));
        self.write(state, &summary);
    }

    fn words(&self, key: &str, words: &str) -> String {
        if self.text {
            format!(" {key}={}", serde_json::Value::from(words))
        } else {
            String::new()
        }
    }

    fn line(&self, state: &mut State, at: Instant, id: Option<u32>, mark: &str, fields: &str) {
        let mut line = self.stamp(at);
        let request = id.and_then(|id| state.requests.get(&id));
        if let Some(request) = request {
            line += &format!(" req={}", request.id);
        }
        line += &format!(" mark={mark}");
        if let Some(request) = request {
            let since = at.saturating_duration_since(request.at.unwrap_or(at));
            line += &format!(" ms_since_{}={}", request.origin, ms(since));
        }
        if !fields.is_empty() {
            line += " ";
            line += fields;
        }
        self.write(state, &line);
    }

    // A file that cannot be written any more stops the recording, never the app.
    fn write(&self, state: &mut State, line: &str) {
        if state.broken {
            return;
        }
        let mut writer = self.writer.lock().unwrap_or_else(|p| p.into_inner());
        if writeln!(writer, "{line}")
            .and_then(|()| writer.flush())
            .is_err()
        {
            state.broken = true;
        }
    }

    fn stamp(&self, at: Instant) -> String {
        let offset = at.saturating_duration_since(self.opened);
        let wall = self.wall + chrono::Duration::from_std(offset).unwrap_or_default();
        wall.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
    }

    /// A stage inside an assistant's task, such as a screen capture or a read of the front
    /// window's controls, as one line of its request.
    pub fn stage(&self, worker: Uuid, mark: &str, fields: &str) {
        self.with_worker(worker, |t, state, id, now| {
            t.line(state, now, Some(id), mark, fields);
        });
    }

    /// A review is on screen. Each one is a line; the summary keeps the first.
    pub fn review(&self, worker: Uuid) {
        self.with_worker(worker, |t, state, id, now| {
            t.planned(state, id, now);
            let request = state.requests.get_mut(&id).expect("request");
            request.reviews += 1;
            request.asking = Some(now);
            request.review.get_or_insert(now);
            let fields = format!("n={}", request.reviews);
            t.line(state, now, Some(id), "review", &fields);
        });
    }

    /// The person allowed the review once. The wait is their time, not Airglide's.
    pub fn approved(&self, worker: Uuid) {
        self.with_worker(worker, |t, state, id, now| {
            let request = state.requests.get_mut(&id).expect("request");
            let wait = request
                .asking
                .take()
                .map_or(Duration::ZERO, |asked| now - asked);
            request.approvals += 1;
            request.waited += wait;
            let fields = format!("n={} wait_ms={}", request.approvals, ms(wait));
            t.line(state, now, Some(id), "approved", &fields);
        });
    }

    /// An action starts on the desktop: a press, input, an app opening, an edit or a local tool.
    pub fn action(&self, worker: Uuid, kind: &str) {
        self.with_worker(worker, |t, state, id, now| {
            t.planned(state, id, now);
            let request = state.requests.get_mut(&id).expect("request");
            request.actions += 1;
            if request.action.is_none() {
                request.action = Some(now);
                request.action_kind = Some(kind.into());
            }
            let fields = format!("n={} kind={}", request.actions, value(kind));
            t.line(state, now, Some(id), "action", &fields);
        });
    }

    /// An assistant's task ended: `reply`, `no_reply`, `error` or `stopped`.
    pub fn end(&self, worker: Uuid, outcome: &str, words: Option<&str>) {
        self.with_worker(worker, |t, state, id, now| {
            if matches!(outcome, "reply" | "no_reply") {
                t.planned(state, id, now);
            }
            t.finish(state, id, now, outcome, words);
        });
    }

    /// Listening was switched on.
    pub fn mic_on(&self, recogniser: &str) {
        let now = Instant::now();
        let mut state = self.lock();
        state.heard = None;
        state.mic_on = Some((now, recogniser.into()));
        self.line(
            &mut state,
            now,
            None,
            "mic_on",
            &format!("recogniser={}", value(recogniser)),
        );
    }

    /// The microphone delivers audio.
    pub fn listening(&self) {
        let now = Instant::now();
        let mut state = self.lock();
        if let Some((from, recogniser)) = state.mic_on.take() {
            let fields = format!(
                "ms_since_mic_on={} recogniser={}",
                ms(now - from),
                value(&recogniser)
            );
            self.line(&mut state, now, None, "listening", &fields);
        }
    }

    /// Opening the microphone failed. The screen says it in plain words; the detail is kept here.
    pub fn microphone_failed(&self, detail: &str) {
        let mut state = self.lock();
        self.line(
            &mut state,
            Instant::now(),
            None,
            "mic_error",
            &format!("detail={}", value(detail)),
        );
    }

    /// The first frame of the mark is on screen.
    pub fn visible(&self) {
        let now = Instant::now();
        let mut state = self.lock();
        if std::mem::replace(&mut state.visible, true) {
            return;
        }
        let fields = self.process.map_or(String::new(), |since| {
            format!("ms_since_process_start={}", ms(since + (now - self.opened)))
        });
        self.line(&mut state, now, None, "visible", &fields);
    }
}

impl State {
    fn new_request(&mut self, origin: &'static str, at: Instant) -> u32 {
        self.count += 1;
        let id = self.count;
        self.requests.insert(
            id,
            Request {
                id,
                origin,
                at: Some(at),
                ..Request::default()
            },
        );
        id
    }
}

// ---------------------------------------------------------------------------------------------
// Hooks the session, the model client and speech call. Each is a no-op without `--timings`.
// ---------------------------------------------------------------------------------------------

/// Times a submitted request. Its handling runs inside, so an assistant it starts is counted
/// for it; a request that starts no task closes as `no_task`.
pub async fn submitted<F: Future>(input: &str, spoken: bool, handling: F) -> F::Output {
    let Some(timings) = active() else {
        return handling.await;
    };
    let id = timings.submit(input, spoken);
    let output = SUBMITTED.scope(id, handling).await;
    timings.close(id);
    output
}

/// An assistant starts the task of the request being submitted, or of a queued request or a rule.
pub fn begin(worker: Uuid) {
    if let Some(timings) = active() {
        timings.begin(worker, SUBMITTED.try_with(|id| *id).ok());
    }
}

/// Runs an assistant's task so its model requests are counted for its request.
pub async fn task<F: Future>(worker: Uuid, work: F) -> F::Output {
    WORKER.scope(worker, work).await
}

/// The clock reading a model request starts at, or `None` when no timed request waits for it.
pub fn started() -> Option<Instant> {
    (active().is_some() && WORKER.try_with(|_| ()).is_ok()).then(Instant::now)
}

/// A model response arrived (or `failure` says why none did). Only sizes, timing and the
/// provider's token counts are kept.
pub fn exchange(
    settings: &Settings,
    started: Option<Instant>,
    sent: usize,
    jpeg: usize,
    status: u16,
    body: &[u8],
    failure: Option<&str>,
) {
    let (Some(from), Some(timings), Ok(worker)) = (started, active(), WORKER.try_with(|w| *w))
    else {
        return;
    };
    timings.model(worker, settings, status, from, sent, body, jpeg, failure);
}

/// A stage of the task under way: `capture` (a screen capture), `scan` (a read of the front
/// window's controls) or `key_read` (a read from the Secret Service), with what it measured.
pub fn stage(mark: &str, fields: impl FnOnce() -> String) {
    if let (Some(timings), Ok(worker)) = (active(), WORKER.try_with(|w| *w)) {
        timings.stage(worker, mark, &fields());
    }
}

/// A review is on screen.
pub fn review(worker: Uuid) {
    if let Some(timings) = active() {
        timings.review(worker);
    }
}

/// The person allowed the review once.
pub fn approved(worker: Uuid) {
    if let Some(timings) = active() {
        timings.approved(worker);
    }
}

/// An action starts on the desktop.
pub fn action(worker: Uuid, kind: &str) {
    if let Some(timings) = active() {
        timings.action(worker, kind);
    }
}

/// An assistant's task ended: `reply`, `no_reply`, `error` or `stopped`.
pub fn end(worker: Uuid, outcome: &str, words: Option<&str>) {
    if let Some(timings) = active() {
        timings.end(worker, outcome, words);
    }
}

/// Stopping the session stops every request still open.
pub fn stopped() {
    if let Some(timings) = active() {
        let now = Instant::now();
        let mut state = timings.lock();
        let open: Vec<u32> = state.working.values().copied().collect();
        for id in open {
            timings.finish(&mut state, id, now, "stopped", None);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Formatting
// ---------------------------------------------------------------------------------------------

/// One line a person can paste into a report. Every time after the first counts from the same start.
fn summary(request: &Request) -> String {
    let start = request.at.expect("request start");
    let mut parts: Vec<String> = vec![];
    let add = |parts: &mut Vec<String>, name: &str, at: Instant, detail: &str| {
        let origin = if parts.is_empty() { request.origin } else { "" };
        parts.push(format!(
            "{origin}→{name} {} ms{detail}",
            ms(at.saturating_duration_since(start))
        ));
    };
    if let Some(at) = request.transcript {
        add(&mut parts, "transcript", at, "");
    }
    if let Some(at) = request.plan {
        add(&mut parts, "plan", at, &format!(" ({})", detail(request)));
    }
    if let Some(at) = request.review {
        add(&mut parts, "first review", at, "");
    }
    if request.approvals > 0 {
        let over = if request.approvals > 1 {
            format!(" over {} approvals", request.approvals)
        } else {
            String::new()
        };
        parts.push(format!("approval wait {} ms{over}", ms(request.waited)));
    }
    if let Some(at) = request.action {
        let kind = request
            .action_kind
            .as_ref()
            .map_or(String::new(), |k| format!(" ({k})"));
        add(&mut parts, "first action", at, &kind);
    }
    let end = request.end.expect("finished request");
    match request.outcome.as_deref() {
        Some("reply") => add(&mut parts, "reply", end, ""),
        Some("error") => add(&mut parts, "error", end, ""),
        Some("no_reply") => add(&mut parts, "done", end, " (no reply)"),
        Some("no_task") => add(&mut parts, "handled", end, ", no task started"),
        other => add(&mut parts, other.unwrap_or("end"), end, ""),
    }
    format!("req={} {}", request.id, parts.join(", "))
}

fn detail(request: &Request) -> String {
    let calls = &request.calls;
    let Some(first) = calls.first() else {
        return request.route.unwrap_or("offline").into();
    };
    let mut parts = vec![
        format!(
            "{}{}",
            if request.route == Some("offline") {
                "offline, then "
            } else {
                ""
            },
            format!("{} {}", first.provider, first.model).trim()
        ),
        if calls.len() == 1 {
            "1 call".into()
        } else {
            format!("{} calls", calls.len())
        },
    ];
    let mut failed: Vec<String> = vec![];
    for call in calls
        .iter()
        .filter(|c| c.failure.is_none() && !(200..=299).contains(&c.status))
    {
        if !failed.contains(&call.status.to_string()) {
            failed.push(call.status.to_string());
        }
    }
    if !failed.is_empty() {
        parts.push(format!("HTTP {}", failed.join("/")));
    }
    let mut failures: Vec<&str> = vec![];
    for failure in calls.iter().filter_map(|c| c.failure.as_deref()) {
        if !failures.contains(&failure) {
            failures.push(failure);
        }
    }
    parts.extend(failures.iter().map(|f| f.to_string()));
    let reported: Vec<&ModelUsage> = calls.iter().filter_map(|c| c.usage.as_ref()).collect();
    if let Some(rules) = reported.first() {
        let sum = |field: fn(&ModelUsage) -> Option<u64>| {
            let values: Vec<u64> = reported.iter().filter_map(|u| field(u)).collect();
            (!values.is_empty()).then(|| values.iter().sum::<u64>())
        };
        let (input, output, cached, written, thinking) = (
            sum(|u| u.input),
            sum(|u| u.output),
            sum(|u| u.cached).unwrap_or(0),
            sum(|u| u.cache_write).unwrap_or(0),
            sum(|u| u.thinking).unwrap_or(0),
        );
        if let Some(input) = input {
            let note = if cached > 0 && rules.cached_in_input {
                format!(" ({cached} cached)")
            } else {
                String::new()
            };
            parts.push(format!("in {input} tok{note}"));
        }
        if let Some(output) = output {
            let note = if thinking > 0 && rules.thinking_in_output {
                format!(" ({thinking} thinking)")
            } else {
                String::new()
            };
            parts.push(format!("out {output} tok{note}"));
        }
        if cached > 0 && !rules.cached_in_input {
            parts.push(format!("cache read {cached} tok"));
        }
        if written > 0 {
            parts.push(format!("cache write {written} tok"));
        }
        if thinking > 0 && !rules.thinking_in_output {
            parts.push(format!("thinking {thinking} tok"));
        }
        if reported.len() < calls.len() {
            parts.push(format!(
                "tokens reported by {} of {} calls",
                reported.len(),
                calls.len()
            ));
        }
    } else {
        parts.push("tokens not reported".into());
    }
    parts.push(format!(
        "http {} ms",
        ms(calls.iter().map(|c| c.http).sum())
    ));
    let jpeg: usize = calls.iter().map(|c| c.jpeg).sum();
    let incl = if jpeg > 0 {
        format!(" incl. JPEG {}", kb(jpeg))
    } else {
        String::new()
    };
    parts.push(format!(
        "sent {}{incl}",
        kb(calls.iter().map(|c| c.sent).sum())
    ));
    parts.push(format!(
        "received {}",
        kb(calls.iter().map(|c| c.received).sum())
    ));
    parts.join(", ")
}

fn tokens(usage: Option<&ModelUsage>) -> String {
    let Some(usage) = usage else {
        return "tokens=not_reported".into();
    };
    [
        ("in_tok", usage.input),
        ("out_tok", usage.output),
        ("cached_tok", usage.cached),
        ("cache_write_tok", usage.cache_write),
        ("thinking_tok", usage.thinking),
    ]
    .iter()
    .filter_map(|(name, count)| count.map(|c| format!("{name}={c}")))
    .collect::<Vec<_>>()
    .join(" ")
}

/// The provider named in the lines.
pub fn provider(kind: ProviderKind) -> String {
    match kind {
        ProviderKind::OpenAICompatible => "openai-compatible",
        ProviderKind::LocalProcess => "linux-tools",
        ProviderKind::Anthropic => "anthropic",
        ProviderKind::Gemini => "gemini",
        ProviderKind::Custom => "custom-json",
        ProviderKind::Demo => "offline-preview",
    }
    .into()
}

fn ms(span: Duration) -> u128 {
    (span.as_micros() + 500) / 1000
}

fn kb(bytes: usize) -> String {
    format!("{:.1} KB", bytes as f64 / 1024.0)
}

// Plain names stay as they are; anything with spaces or quotes is written as a JSON string.
fn value(text: &str) -> String {
    if !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._:/+-@".contains(c))
    {
        text.into()
    } else {
        serde_json::Value::from(text).to_string()
    }
}

/// Milliseconds since the kernel started this process (`/proc/self/stat` field 22).
fn since_process_start() -> Option<Duration> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    // The command name may hold spaces; the fields after it are plain numbers.
    let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    let started: f64 = fields.get(19)?.parse().ok()?;
    let uptime: f64 = std::fs::read_to_string("/proc/uptime")
        .ok()?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    // shortcut: assumes USER_HZ = 100, which every mainstream Linux build uses; read sysconf if one does not.
    let ticks_per_second = 100.0;
    Some(Duration::from_secs_f64(
        (uptime - started / ticks_per_second).max(0.0),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Default)]
    struct Lines(Arc<Mutex<Vec<u8>>>);

    impl Write for Lines {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Lines {
        fn text(&self) -> String {
            String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
        }
    }

    fn mark(line: &str) -> &str {
        line.split(' ')
            .find_map(|f| f.strip_prefix("mark="))
            .unwrap_or("")
    }

    // TimingsTests: capture, scan, key-read and connection marks tell each stage apart.
    #[test]
    fn stages_and_the_host_are_marked_in_their_request() {
        let lines = Lines::default();
        let timings = Timings::new(Box::new(lines.clone()), false, None);
        let worker = Uuid::new_v4();
        let settings = Settings::new(
            ProviderKind::OpenAICompatible,
            "https://models.example.invalid/v1/chat/completions?key=secret",
            "fixture",
        );
        let id = timings.submit("look here", false);
        timings.begin(worker, Some(id));
        timings.stage(
            worker,
            "capture",
            "capture_ms=12 width=1600 height=900 jpeg_bytes=2048",
        );
        timings.stage(worker, "scan", "scan_ms=5 controls=3");
        timings.model(
            worker,
            &settings,
            200,
            Instant::now(),
            900,
            b"{}",
            2048,
            None,
        );
        timings.end(worker, "reply", Some("ok"));
        timings.close(id);
        let text = lines.text();
        assert!(
            text.contains(" req=1 mark=capture ms_since_sent="),
            "{text}"
        );
        assert!(text.contains("capture_ms=12 width=1600 height=900 jpeg_bytes=2048"));
        assert!(text.contains(" req=1 mark=scan ") && text.contains("scan_ms=5 controls=3"));
        assert!(
            text.contains("host=models.example.invalid status=200"),
            "{text}"
        );
        assert!(!text.contains("secret") && !text.contains("/v1/chat"));
    }

    #[test]
    fn a_timed_request_writes_each_mark_in_order_and_a_summary() {
        let lines = Lines::default();
        let timings = Timings::new(
            Box::new(lines.clone()),
            false,
            Some(Duration::from_millis(40)),
        );
        let worker = Uuid::new_v4();
        let settings = Settings::new(
            ProviderKind::OpenAICompatible,
            "http://127.0.0.1:1/v1",
            "fixture",
        );
        let id = timings.submit("look here", false);
        timings.begin(worker, Some(id));
        let body = br#"{"usage":{"prompt_tokens":12,"completion_tokens":3,"prompt_tokens_details":{"cached_tokens":4}}}"#;
        timings.model(worker, &settings, 200, Instant::now(), 900, body, 512, None);
        timings.review(worker);
        timings.approved(worker);
        timings.action(worker, "click");
        timings.end(worker, "reply", Some("A fixture reply"));
        timings.close(id);
        let id = timings.submit("stop listening", false);
        timings.close(id);
        timings.visible();

        let text = lines.text();
        let marks: Vec<&str> = text.lines().map(mark).collect();
        assert_eq!(
            marks,
            [
                "session_start",
                "sent",
                "task",
                "model_call",
                "plan",
                "review",
                "approved",
                "action",
                "reply",
                "",
                "sent",
                "end",
                "",
                "visible"
            ],
            "{text}"
        );
        let lines: Vec<&str> = text.lines().collect();
        // A stamp is UTC with milliseconds.
        assert_eq!(lines[0].find(' '), Some(24), "{}", lines[0]);
        assert!(lines[0][..24].ends_with('Z'));
        assert!(
            lines[0].contains(" mark=session_start version=")
                && lines[0].contains(" text=off ms_since_process_start=40"),
            "{}",
            lines[0]
        );
        assert!(
            lines[1].ends_with(" req=1 mark=sent ms_since_sent=0 chars=9"),
            "{}",
            lines[1]
        );
        assert!(
            !text.contains("look here"),
            "words stay out without --timings-text"
        );
        assert!(
            lines[3].contains(" mark=model_call ms_since_sent=")
                && lines[3].contains(
                    " call=1 provider=openai-compatible model=fixture host=127.0.0.1 status=200 http_ms="
                )
        );
        assert!(lines[3].ends_with(" request_bytes=900 response_bytes=96 jpeg_bytes=512 in_tok=12 out_tok=3 cached_tok=4"), "{}", lines[3]);
        assert!(
            lines[4].contains(" route=model provider=openai-compatible model=fixture http_ms=")
        );
        assert!(lines[7].ends_with(" n=1 kind=click"));
        assert!(lines[8].ends_with(" chars=15"));
        assert!(
            lines[9].contains(" req=1 sent→plan ")
                && lines[9].contains(
                    " (openai-compatible fixture, 1 call, in 12 tok (4 cached), out 3 tok, http "
                ),
            "{}",
            lines[9]
        );
        assert!(
            lines[9]
                .contains(" ms, sent 0.9 KB incl. JPEG 0.5 KB, received 0.1 KB), →first review ")
                && lines[9].contains(", approval wait ")
                && lines[9].contains(" ms (click), →reply "),
            "{}",
            lines[9]
        );
        assert!(lines[11].ends_with("outcome=no_task"));
        assert!(
            lines[12].contains(" req=2 sent→handled ")
                && lines[12].ends_with(" ms, no task started")
        );
        assert!(lines[13].contains(" mark=visible ms_since_process_start="));
    }

    #[test]
    fn spoken_requests_say_which_pause_applied() {
        let lines = Lines::default();
        let timings = Timings::new(Box::new(lines.clone()), false, None);
        timings.speech_ended(Duration::from_millis(400), true);
        timings.submit("scroll down", true);
        timings.speech_ended(Duration::from_millis(800), false);
        timings.submit("scroll down", true);
        // A typed request had no pause, and a pause is used by one spoken request only.
        timings.speech_ended(Duration::from_millis(800), false);
        timings.submit("scroll down", false);
        timings.submit("scroll down", true);
        let text = lines.text();
        let sent: Vec<&str> = text.lines().filter(|l| mark(l) == "sent").collect();
        assert!(
            sent[0].ends_with(" chars=11 spoken=true pause=command pause_ms=400"),
            "{text}"
        );
        assert!(
            sent[1].ends_with(" chars=11 spoken=true pause=normal pause_ms=800"),
            "{text}"
        );
        assert!(sent[2].ends_with(" chars=11"), "{text}");
        assert!(sent[3].ends_with(" chars=11 spoken=true"), "{text}");
    }

    #[test]
    fn words_appear_only_with_timings_text_and_values_are_quoted() {
        let lines = Lines::default();
        let timings = Timings::new(Box::new(lines.clone()), true, None);
        timings.heard(
            "whisper:base.en",
            Duration::from_millis(300),
            "Can you hear me",
        );
        let id = timings.submit("Can you hear me?", true);
        timings.close(id);
        let text = lines.text();
        assert!(
            text.contains("mark=speech_end ms_since_speech_end=0 recogniser=whisper:base.en"),
            "{text}"
        );
        assert!(text.contains("mark=transcript ms_since_speech_end=300 recogniser=whisper:base.en chars=16 decode_ms=300 heard=\"Can you hear me\" text=\"Can you hear me?\""), "{text}");
        assert!(
            text.contains("speech_end→transcript 300 ms, →handled "),
            "{text}"
        );
        assert_eq!(value("Linux 7.3"), "\"Linux 7.3\"");
        assert_eq!(value("gpt-4.1:mini"), "gpt-4.1:mini");
    }

    #[test]
    fn options_follow_the_windows_flags() {
        assert_eq!(Options::new(None, false), None);
        assert_eq!(
            Options::new(Some(None), false).unwrap().file,
            default_file()
        );
        let named = Options::new(Some(Some("/t/x.log".into())), true).unwrap();
        assert!(named.text && named.file == std::path::Path::new("/t/x.log"));
        assert!(since_process_start().is_some());
    }

    #[test]
    fn usage_is_read_per_provider() {
        let anthropic = ModelUsage::read(
            ProviderKind::Anthropic,
            br#"{"usage":{"input_tokens":5,"output_tokens":2,"cache_read_input_tokens":9}}"#,
        )
        .unwrap();
        assert_eq!(
            (anthropic.input, anthropic.cached, anthropic.cached_in_input),
            (Some(5), Some(9), false)
        );
        let gemini = ModelUsage::read(
            ProviderKind::Gemini,
            br#"{"usageMetadata":{"promptTokenCount":7,"thoughtsTokenCount":3}}"#,
        )
        .unwrap();
        assert_eq!(
            (gemini.input, gemini.thinking, gemini.thinking_in_output),
            (Some(7), Some(3), false)
        );
        assert_eq!(
            ModelUsage::read(ProviderKind::Custom, br#"{"usage":{}}"#),
            None
        );
        assert_eq!(tokens(None), "tokens=not_reported");
    }
}
