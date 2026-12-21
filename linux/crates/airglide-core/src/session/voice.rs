//! Listening and speaking (`Session.toggleMic` … `gateMicrophone`): one dictation stream per
//! listening session, endpointing at pauses, and the microphone gate while replies are spoken.

use std::time::Duration;

use tokio::task::AbortHandle;
use tokio::time::Instant;

use super::{BoxFuture, STOP_LISTENING, Session, plain};
use crate::actions::screen_context::{NamedClick, TargetIntent, TargetQuery};
use crate::actions::topology::DisplayRequest;
use crate::presentation::reply::Reply;
use crate::rules::RuleDirective;
use crate::timings;
use crate::tools::DesktopCommand;
use crate::traits::{DictationEvent, UiEvent};
use crate::voice::channel::{
    HostPlaybackGate, HostPlaybackState, PlaybackDecision, SpeechErrorPolicy, TranscriptDecision,
    TranscriptDeduplicator,
};
use crate::voice::endpoint::{
    EndpointOutcome, SoundFloor, TaskCompleteness, VoiceEndpoint, is_number_word,
};
use crate::voice::interruption::Interruption;
use crate::voice::preferences::{SpeechItem, SpeechSource, toggle_output};
use crate::workers::{Assignment, TaskListQuery};

#[derive(Default)]
pub(crate) struct VoiceState {
    pub endpoint: VoiceEndpoint,
    pub room: SoundFloor,
    /// The words a hold last moved into the command field. A later hold may replace them while
    /// the field still holds exactly them; it never replaces what the user typed.
    pub voice_draft: String,
    pub last_level: Option<Instant>,
    /// Bumped on every start/stop so events of an old stream are ignored.
    pub turn: u64,
    pub task: Option<AbortHandle>,
    pub silence: Option<AbortHandle>,
    pub errors: SpeechErrorPolicy,
    /// Repeated partials and finals said twice are heard once (`TranscriptDeduplicator`).
    pub dedup: TranscriptDeduplicator,
    /// Audio another app or Airglide plays is not a command (`HostPlaybackGate`).
    pub playback: HostPlaybackGate,
    /// Speech right after a typed request belongs to it, not to a new one (`typedGuardUntil`).
    pub typed_guard_until: Option<Instant>,
    /// BCP-47 recognition locale (`None` = automatic).
    pub locale: Option<String>,
}

impl VoiceState {
    pub fn cancel_endpoint(&mut self) {
        if let Some(silence) = self.silence.take() {
            silence.abort();
        }
        self.endpoint.cancel();
    }
}

/// `typedSwitchGuard`.
const TYPED_SWITCH_GUARD: Duration = Duration::from_millis(350);

const SESSION_COMMANDS: [&str; 13] = [
    "stop",
    "disconnect",
    "emergency stop",
    "停止",
    "取消",
    "read that aloud",
    "read it aloud",
    "read last reply",
    "listen in mandarin",
    "listen in english",
    "用英语听",
    "用中文听",
    "go ahead and take control",
];

impl Session {
    pub fn listening(&self) -> bool {
        self.state().listening
    }

    pub async fn toggle_mic(&self) {
        if self.listening() {
            self.stop_voice();
            return;
        }
        if self.state().previewing {
            self.end_preview();
        }
        self.silence_reply();
        {
            let mut s = self.state();
            s.status.clear();
            s.listening = true;
            s.compact = true;
            s.voice.errors.record_success();
        }
        // Read the installed apps now, so no spoken app request waits on the disk.
        self.inner.deps.launcher.refresh_if_stale();
        if let (Some(timings), Some(engine)) = (timings::active(), &self.inner.deps.dictation) {
            timings.mic_on(engine.name());
        }
        self.emit(UiEvent::FocusBar(false));
        self.publish();
        self.start_dictation(false).await;
    }

    /// Typed input while listening: what is heard in the next 350 ms is dropped (`notifyTypedInput`).
    pub(crate) async fn notify_typed_input(&self, text: &str) {
        if text.trim().is_empty() || !self.listening() {
            return;
        }
        {
            let mut s = self.state();
            s.voice.typed_guard_until = Some(Instant::now() + TYPED_SWITCH_GUARD);
            s.voice.dedup.discard_partial();
        }
        if let Some(engine) = self.inner.deps.dictation.clone() {
            engine.discard_partial().await;
        }
    }

    /// Audio another app plays (`setHostPlayback`): while it plays, and for a short tail after it,
    /// the microphone hears nothing; listening resumes by itself once the tail has passed.
    pub async fn set_host_playback(&self, state: HostPlaybackState) {
        let (gated, was_gated, tail) = {
            let mut s = self.state();
            let now = Instant::now();
            let was_gated = s.voice.playback.is_audio_gated(now);
            let active = state.active;
            s.voice.playback.update(state, now);
            let gated = s.voice.playback.is_audio_gated(now);
            if gated && s.listening {
                s.voice.dedup.discard_partial();
                s.voice.cancel_endpoint();
            }
            (
                gated,
                was_gated,
                (!active).then_some(s.voice.playback.tail_guard),
            )
        };
        if gated {
            if let Some(engine) = self.inner.deps.dictation.clone() {
                engine.discard_partial().await;
            }
            self.sync_microphone().await;
            if let Some(tail) = tail {
                let this = self.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(tail).await;
                    this.sync_microphone().await;
                });
            }
        } else if was_gated {
            self.sync_microphone().await;
        }
    }

    /// Mutes the recognizer while Airglide speaks or other audio plays, and only then.
    async fn sync_microphone(&self) {
        let muted = {
            let s = self.state();
            if !s.listening {
                return;
            }
            s.narration.echo.is_speaking() || s.voice.playback.is_audio_gated(Instant::now())
        };
        if muted {
            self.emit(UiEvent::Meter(0.0));
        }
        if let Some(engine) = self.inner.deps.dictation.clone() {
            engine.set_muted(muted).await;
        }
    }

    /// A transcript passes the typed-input guard, the playback gate and the deduplicator before it
    /// is heard (`LocalSpeech.decodeUtterance`).
    pub(crate) fn transcript(&self, text: &str, is_final: bool) {
        let heard = {
            let mut s = self.state();
            let now = Instant::now();
            if s.voice.typed_guard_until.is_some_and(|until| now < until) {
                if is_final {
                    s.voice.dedup.discard_partial();
                }
                return;
            }
            let trimmed = text.trim();
            if !trimmed.is_empty()
                && matches!(
                    s.voice.playback.evaluate(trimmed, now),
                    PlaybackDecision::SuppressEcho | PlaybackDecision::SuppressHostPlayback
                )
            {
                if is_final {
                    s.voice.dedup.discard_partial();
                }
                return;
            }
            let decision = s.voice.dedup.accept(text, is_final, now);
            if is_final {
                s.voice.dedup.begin_turn(); // each utterance is its own turn
            }
            match decision {
                TranscriptDecision::Emit { text, is_final } => {
                    s.voice.errors.record_success();
                    Some((text, is_final))
                }
                TranscriptDecision::Ignore => None,
            }
        };
        if let Some((text, is_final)) = heard {
            self.heard(&text, is_final);
        }
    }

    /// Starts (or restarts) the recognition stream for the current listening session. A restart
    /// follows a stream that ended, as when the input device changed.
    fn start_dictation(&self, restart: bool) -> BoxFuture {
        let this = self.clone();
        Box::pin(async move {
            let Some(engine) = this.inner.deps.dictation.clone() else {
                this.voice_error(
                    "No speech recognizer is available. Choose a Whisper model in Voice settings.",
                );
                return;
            };
            let (turn, locale) = {
                let mut s = this.state();
                if !s.listening || s.speaking() {
                    return;
                }
                s.voice.turn += 1;
                if let Some(task) = s.voice.task.take() {
                    task.abort();
                }
                s.voice.endpoint.new_transcript();
                s.voice.dedup.begin_turn();
                (s.voice.turn, s.voice.locale.clone())
            };
            if restart && !engine.has_microphone().await {
                this.voice_error("Microphone disconnected. Reconnect a mic and tap to retry.");
                return;
            }
            let mut events = match engine.start(locale.as_deref()).await {
                Ok(events) => {
                    if let Some(timings) = timings::active() {
                        timings.listening();
                    }
                    events
                }
                Err(_) if restart => {
                    this.voice_error("Audio input changed. Tap the mic to retry.");
                    return;
                }
                Err(error) => {
                    if let Some(timings) = timings::active() {
                        timings.microphone_failed(&error.to_string());
                    }
                    this.voice_error(&error.to_string());
                    return;
                }
            };
            this.sync_microphone().await;
            let reader = this.clone();
            let task = tokio::spawn(async move {
                let mut retry = None;
                while let Some(event) = events.recv().await {
                    if reader.state().voice.turn != turn {
                        return;
                    }
                    match event {
                        DictationEvent::Transcript(transcript) => {
                            reader.transcript(&transcript.text, transcript.is_final);
                        }
                        DictationEvent::Level { level, .. } => {
                            reader.update_level(f64::from(level))
                        }
                        DictationEvent::Error {
                            message,
                            recoverable,
                        } => {
                            let delay = if recoverable {
                                reader.state().voice.errors.next_retry_delay()
                            } else {
                                None
                            };
                            match delay {
                                Some(delay) => {
                                    retry = Some(delay);
                                    break;
                                }
                                None if recoverable => {
                                    reader.voice_error("Speech recognition paused after repeated errors. Tap the mic to retry.");
                                    return;
                                }
                                None => {
                                    reader.voice_error(&message);
                                    return;
                                }
                            }
                        }
                        DictationEvent::Ended => break,
                    }
                }
                // The recognizer ended its stream: keep listening with a new one, open words kept.
                tokio::time::sleep(retry.unwrap_or(Duration::from_millis(150))).await;
                let again = {
                    let s = reader.state();
                    s.listening && !s.speaking() && s.voice.turn == turn
                };
                if again {
                    reader.start_dictation(retry.is_none()).await;
                }
            });
            let mut s = this.state();
            if s.voice.turn == turn {
                s.voice.task = Some(task.abort_handle());
            } else {
                task.abort();
            }
        })
    }

    pub(crate) fn update_level(&self, input: f64) {
        let level = {
            let mut s = self.state();
            let now = Instant::now();
            let elapsed = s
                .voice
                .last_level
                .map(|last| now.duration_since(last).as_secs_f64())
                .unwrap_or(0.0);
            s.voice.last_level = Some(now);
            if s.voice.room.hears(input, elapsed) {
                s.voice.endpoint.heard_sound(now);
            }
            let previous = s.meter;
            let next = previous + (input - previous) * if input > previous { 0.48 } else { 0.16 };
            if (next - previous).abs() <= 0.002 {
                return;
            }
            s.meter = next;
            next
        };
        self.emit(UiEvent::Meter(level));
    }

    pub(crate) fn heard(&self, words: &str, is_final: bool) {
        {
            let s = self.state();
            if !s.listening || s.speaking() || words.trim().is_empty() {
                return;
            }
        }
        self.collect(words, Instant::now(), is_final);
    }

    /// Adds words to the open request and judges them at the next pause.
    fn collect(&self, words: &str, now: Instant, is_final: bool) {
        let tools = self.inner.deps.tools.clone();
        let finished = {
            let mut s = self.state();
            let opening = !s.voice.endpoint.is_open();
            if opening {
                self.inner.deps.launcher.refresh_if_stale();
            }
            let current = s.team.current().id;
            if !s
                .voice
                .endpoint
                .hear_with(words, now, is_final, |t| ends_as_said(&*tools, current, t))
            {
                return;
            }
            let text = s.voice.endpoint.text();
            // "Stop listening" acts at once, also when said after words that wait for the rest.
            let stop = [Some(text.clone()), s.voice.endpoint.after_held()]
                .into_iter()
                .flatten()
                .find(|t| STOP_LISTENING.contains(&plain(t).as_str()));
            if stop.is_some() {
                s.voice.endpoint.finish();
            } else {
                // The words show as they are spoken, even over a running task's caption or above a reply.
                if opening {
                    s.last_heard.clear();
                }
                s.status = text;
                if let Some(silence) = s.voice.silence.take() {
                    silence.abort();
                }
            }
            stop
        };
        if let Some(words) = finished {
            let this = self.clone();
            tokio::spawn(async move { this.voice_command(&words, None).await });
            return;
        }
        self.publish();
        let this = self.clone();
        let silence = tokio::spawn(async move {
            // A pause alone never cuts a request short: unfinished words keep listening.
            loop {
                let Some(due) = this.state().voice.endpoint.deadline() else {
                    return;
                };
                if Instant::now() < due {
                    tokio::time::sleep_until(due).await;
                    continue;
                }
                let current = this.state().team.current().id;
                let tools = this.inner.deps.tools.clone();
                let (spoken, outcome, waiting) = {
                    let mut s = this.state();
                    let spoken = s.voice.endpoint.text();
                    let outcome = s.voice.endpoint.settle(Instant::now(), |words| {
                        recognizes_command(&*tools, current, words)
                    });
                    // Unfinished words wait the hold for the rest, and the caption says so.
                    let waiting = outcome.is_none() && s.voice.endpoint.waits_for_the_rest();
                    if waiting {
                        s.status = format!("Waiting for the rest · {}", s.voice.endpoint.text());
                    }
                    (spoken, outcome, waiting)
                };
                match outcome {
                    Some(outcome) => {
                        this.state().voice.silence = None;
                        this.settle(outcome, Some(spoken)).await;
                        return;
                    }
                    None => {
                        if waiting {
                            this.publish();
                        }
                        if this.state().voice.endpoint.deadline() == Some(due) {
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                    }
                }
            }
        });
        self.state().voice.silence = Some(silence.abort_handle());
    }

    /// Acts on judged words. `spoken` holds them as heard when the request to run leaves some out.
    async fn settle(&self, outcome: EndpointOutcome, spoken: Option<String>) {
        match outcome {
            // Text in the command field, a draft or the user's typing, is never part of a spoken request.
            EndpointOutcome::Submit(words) => self.voice_command(&words, spoken).await,
            EndpointOutcome::Drop => {
                self.state().status.clear();
                self.publish();
            }
            EndpointOutcome::Draft(words) => {
                {
                    let mut s = self.state();
                    // The words show in the caption too, since the command field is hidden while the bar is folded.
                    let draft = s.team.current().draft.clone();
                    if draft.is_empty() || draft == s.voice.voice_draft {
                        s.team.current_mut().draft = words.clone();
                        s.voice.voice_draft = words.clone();
                        s.status = format!("Kept in the command field · {words}");
                    } else {
                        s.status = format!("Not run · {words}");
                    }
                }
                self.publish();
            }
        }
    }

    async fn voice_command(&self, words: &str, spoken: Option<String>) {
        {
            let mut s = self.state();
            if s.narration
                .echo
                .should_ignore_heard_input(words, Instant::now())
            {
                s.status.clear();
                drop(s);
                self.publish();
                return;
            }
            s.last_heard = spoken.unwrap_or_else(|| words.into());
        }
        let normalized = plain(words);
        if STOP_LISTENING.contains(&normalized.as_str()) {
            self.stop_voice();
            return;
        }
        if ["stop", "disconnect", "停止", "取消"].contains(&normalized.as_str()) {
            self.stop();
            return;
        }
        self.submit(words, true).await;
    }

    pub(crate) fn voice_error(&self, message: &str) {
        self.stop_voice();
        self.set_status(message);
    }

    pub(crate) fn stop_voice(&self) {
        let was_listening = {
            let mut s = self.state();
            s.voice.turn += 1;
            s.voice.cancel_endpoint();
            s.voice.typed_guard_until = None;
            s.voice.dedup.reset();
            s.voice.room.reset();
            s.voice.last_level = None;
            if let Some(task) = s.voice.task.take() {
                task.abort();
            }
            let was = s.listening;
            if was {
                s.status.clear();
            }
            s.last_heard.clear();
            s.listening = false;
            s.meter = 0.0;
            was
        };
        if was_listening && let Some(engine) = self.inner.deps.dictation.clone() {
            tokio::spawn(async move { engine.stop().await });
        }
        self.emit(UiEvent::Meter(0.0));
        self.publish();
    }

    pub(crate) async fn set_locale(&self, locale: &str) {
        let restart = {
            let mut s = self.state();
            s.voice.locale = Some(locale.into());
            s.listening
        };
        if restart {
            if let Some(engine) = self.inner.deps.dictation.clone() {
                engine.stop().await;
            }
            self.start_dictation(false).await;
        }
    }

    /// Speaks a finished reply when spoken replies are on (`speakReply`).
    pub(crate) fn speak_reply(&self, text: &str, owner: Option<uuid::Uuid>) -> bool {
        self.speak(
            SpeechItem::new(text, SpeechSource::Reply).owned_by(owner),
            false,
        )
    }

    /// "Read that aloud" (`speakSelected`): false when the item is not spoken, so Voice settings open.
    pub(crate) fn speak_selected(
        &self,
        text: &str,
        source: SpeechSource,
        owner: Option<uuid::Uuid>,
    ) -> bool {
        self.speak(SpeechItem::selected(text, source).owned_by(owner), false)
    }

    /// Queues the item behind what is read aloud, or with `replace` drops that and speaks this
    /// instead (`replaceAndSpeak`). False when nothing will be spoken.
    pub(crate) fn speak(&self, item: SpeechItem, replace: bool) -> bool {
        let Some(speech) = self.inner.deps.speech.clone() else {
            return false;
        };
        let (accepted, interrupted, released) = {
            let mut s = self.state();
            let settings = s.prefs.spoken_replies.clone();
            let interrupted = replace && s.narration.is_active();
            let released = replace && s.narration.echo.is_speaking();
            let accepted = if replace {
                s.narration.replace_and_speak(item, &settings)
            } else {
                s.narration.enqueue(item, &settings)
            };
            (accepted, interrupted && accepted, released && accepted)
        };
        if !accepted {
            return false;
        }
        let this = self.clone();
        tokio::spawn(async move {
            if interrupted {
                speech.stop().await;
            }
            if released {
                this.gate_microphone(false).await;
            }
            this.speak_next(speech);
        });
        true
    }

    /// Starts the next waiting item when nothing is spoken, and the one after it when it ends.
    fn speak_next(&self, speech: std::sync::Arc<dyn crate::traits::SpeechSynthesizer>) {
        let next = {
            let mut s = self.state();
            let settings = s.prefs.spoken_replies.clone();
            s.narration.next(&settings).map(|next| (next, settings))
        };
        let Some(((token, item), settings)) = next else {
            return;
        };
        let this = self.clone();
        tokio::spawn(async move {
            let gated = this.state().narration.begin(token);
            let Some(gated) = gated else { return };
            if gated {
                this.gate_microphone(true).await;
            }
            this.publish();
            let error = speech
                .speak(&item, &settings)
                .await
                .err()
                .map(|e| e.to_string());
            let opened = {
                let mut s = this.state();
                let opened = s.narration.finish(token, error.clone(), Instant::now());
                if opened.is_some()
                    && let Some(message) = error
                {
                    s.status = format!("Voice · {message}");
                }
                opened
            };
            let Some(opened) = opened else { return };
            if opened {
                this.gate_microphone(false).await;
            }
            this.publish();
            this.speak_next(speech);
        });
    }

    /// The microphone is gated while Airglide talks so it never hears itself (`gateMicrophone`).
    async fn gate_microphone(&self, gated: bool) {
        let (listening, held) = {
            let mut s = self.state();
            let mut held = None;
            if gated && s.listening {
                // Words waiting for the rest move to the command field rather than vanish under the assistant's voice.
                if s.voice.endpoint.waits_for_the_rest() {
                    held = Some(s.voice.endpoint.finish());
                }
                s.voice.cancel_endpoint();
            }
            (s.listening, held)
        };
        if let Some(words) = held {
            self.settle(EndpointOutcome::Draft(words), None).await;
        }
        if listening {
            self.sync_microphone().await;
        }
    }

    /// Stops what is read aloud and what waits, without turning off listening (`SpeechOutput.stop`).
    pub(crate) fn silence_reply(&self) {
        let (active, released) = {
            let mut s = self.state();
            let active = s.narration.is_active();
            (active, s.narration.stop())
        };
        if !active && !released {
            return;
        }
        let speech = self.inner.deps.speech.clone();
        let this = self.clone();
        tokio::spawn(async move {
            if let Some(speech) = speech {
                speech.stop().await;
            }
            if released {
                this.gate_microphone(false).await;
            }
            this.publish();
        });
    }

    /// Saved Voice settings (`setOutput`): what is read aloud stops first.
    pub fn set_output(&self, settings: crate::voice::preferences::VoiceSettings) {
        self.silence_reply();
        self.update_prefs(|p| p.spoken_replies = settings.normalized());
    }

    /// The Speak Replies switch (`toggleOutput`): turning it on without a key or the local voice
    /// opens Voice settings instead.
    pub(crate) async fn toggle_output(&self, on: bool) {
        let has_key = match self
            .inner
            .deps
            .vault
            .read(crate::voice::preferences::ELEVENLABS_ACCOUNT)
            .await
        {
            Ok(key) => !key.trim().is_empty(),
            Err(error) => {
                self.set_status(&error.to_string());
                return;
            }
        };
        let toggled = {
            let s = self.state();
            if s.prefs.spoken_replies.enabled == on {
                return;
            }
            let mut settings = s.prefs.spoken_replies.clone();
            toggle_output(&mut settings, || has_key).then_some(settings)
        };
        match toggled {
            None => self.emit(UiEvent::Open(crate::traits::UiSurface::Voice)),
            Some(settings) => {
                let enabled = settings.enabled;
                self.update_prefs(|p| p.spoken_replies = settings);
                if !enabled {
                    self.silence_reply();
                }
            }
        }
    }
}

/// Whole commands that no longer request begins with, so the command pause cannot cut one in two.
const WHOLE_COMMANDS: [&str; 6] = [
    "emergency stop",
    "listen in english",
    "listen in mandarin",
    "用英语听",
    "用中文听",
    "go ahead and take control",
];

/// True for a built-in command that is complete as said and that nothing natural goes on from, so
/// it runs after the shorter command pause (`endsAsSaid`): the hearing check, showing files, a
/// chart restyle that names its kind, the selected-data phrases such as "use selected contacts",
/// a few whole session commands, and a shortcut phrase of two words or more that moves, views,
/// copies, undoes or switches tabs. Everything else keeps the usual pause: an app to open
/// ("open Calculator" goes on with "and …"), free text to type, write, click or find, any number,
/// a single word ("copy" can take what to copy), and shortcuts that close, quit, save, paste, cut,
/// delete, press return or tab, since "close the tab" can go on "in Firefox".
// shortcut: the Mac's setup check is not ported to Linux yet; add it here when it is.
pub(crate) fn ends_as_said(
    tools: &dyn crate::tools::ToolExecutor,
    current: uuid::Uuid,
    input: &str,
) -> bool {
    let prompt = DisplayRequest::parse(&Assignment::parse(input).prompt).prompt;
    // More numbers may follow any number: a chart of numbers, a sum, a time.
    let words = TaskCompleteness::words(&prompt);
    if words.is_empty() || words.iter().any(|w| is_number_word(w)) {
        return false;
    }
    if crate::workers::is_hearing_check(&prompt, false)
        || WHOLE_COMMANDS.contains(&crate::text::CommandPhrase::normalized(&prompt).as_str())
        || tools
            .route(&prompt, current, true)
            .is_some_and(|call| call.name == "conversation.selection_import")
    {
        return true;
    }
    if words.len() >= 2
        && let Some(shortcut) = crate::actions::ShortcutRequest::parse(&prompt, |_| true)
    {
        use crate::actions::ShortcutIntent::*;
        return match shortcut.intent {
            Keys(key) => {
                !key.changes_files_or_apps
                    && !["v", "x", "return", "tab", "delete"].contains(&key.key)
            }
            Reload | Back | Forward | NextTab | PreviousTab => true,
            CloseTab | CloseWindow | Quit => false,
        };
    }
    DesktopCommand::direct(&prompt).is_some_and(|command| {
        matches!(
            command.action,
            crate::tools::DesktopCommandKind::Reveal
                | crate::tools::DesktopCommandKind::Bar
                | crate::tools::DesktopCommandKind::Donut
                | crate::tools::DesktopCommandKind::Pie
        )
    })
}

/// True when the words run as a command on their own, checked with the same parsers the
/// request routing uses (`recognizesCommand`).
// shortcut: app names ("open Files") are not checked here because app resolution is async; such requests wait for the normal pause.
pub(crate) fn recognizes_command(
    tools: &dyn crate::tools::ToolExecutor,
    current: uuid::Uuid,
    input: &str,
) -> bool {
    let text = plain(input);
    if STOP_LISTENING.contains(&text.as_str()) || SESSION_COMMANDS.contains(&text.as_str()) {
        return true;
    }
    if TaskListQuery::parse(input).is_some()
        || Interruption::parse(input).is_some()
        || RuleDirective::parse(input).is_some()
    {
        return true;
    }
    let request = Assignment::parse(input);
    let prompt = DisplayRequest::parse(&request.prompt).prompt;
    if prompt.is_empty() {
        return false;
    }
    if crate::workers::is_hearing_check(&prompt, request.parallel) {
        return true;
    }
    if Reply::parse_follow_up(&prompt, 1.0).is_some() || NamedClick::parse(&prompt).is_some() {
        return true;
    }
    // String matching only: "quit Firefox" counts as said in full, and the app is checked when it runs.
    if crate::actions::ShortcutRequest::parse(&prompt, |_| true).is_some() {
        return true;
    }
    if TargetQuery::parse(&prompt).is_some_and(|q| q.intent == TargetIntent::Locate)
        || DesktopCommand::direct(&prompt).is_some()
        || crate::spoken_numbers::CalculatorKeys::request(&prompt).is_some()
    {
        return true;
    }
    tools.route(&prompt, current, true).is_some()
}
