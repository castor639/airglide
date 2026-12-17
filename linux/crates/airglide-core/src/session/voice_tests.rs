//! Listening, the voice channel and spoken replies through the session (ports of
//! `ListeningTests`, `ContinuousVoiceTests` and `SpeechOutputTests` cases that need a session).
//! Time is paused: sleeps advance the clock at once.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use tokio::sync::Notify;

use super::*;
use crate::voice::channel::{HostPlaybackGate, HostPlaybackState, PlaybackDecision};
use crate::voice::cues::AcousticCue;
use crate::voice::preferences::{SpeechItem, VoiceSettings};

/// A microphone that plays a script: transcripts, levels, errors and the end of its stream.
#[derive(Default)]
struct ScriptedMic {
    tx: Mutex<Option<mpsc::Sender<DictationEvent>>>,
    turns: AtomicUsize,
    muted: AtomicBool,
    discarded: AtomicUsize,
    missing: AtomicBool,
}

impl ScriptedMic {
    async fn send(&self, event: DictationEvent) {
        let tx = self.tx.lock().unwrap().clone();
        if let Some(tx) = tx {
            let _ = tx.send(event).await;
        }
        tokio::task::yield_now().await;
    }

    async fn partial(&self, words: &str) {
        self.words(words, false).await;
    }

    async fn final_(&self, words: &str) {
        self.words(words, true).await;
    }

    async fn words(&self, words: &str, is_final: bool) {
        self.send(DictationEvent::Transcript(SpeechTranscript {
            text: words.into(),
            is_final,
            timestamp: 0.0,
            locale: None,
        }))
        .await;
    }

    /// Feeds the input level every 20 ms, as the capture does.
    async fn sound(&self, level: f32, duration: Duration) {
        let end = Instant::now() + duration;
        while Instant::now() < end {
            self.send(DictationEvent::Level {
                level,
                timestamp: 0.0,
            })
            .await;
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

#[async_trait]
impl DictationEngine for ScriptedMic {
    fn name(&self) -> &str {
        "scripted"
    }
    async fn has_microphone(&self) -> bool {
        !self.missing.load(Ordering::SeqCst)
    }
    async fn start(&self, _locale: Option<&str>) -> BackendResult<mpsc::Receiver<DictationEvent>> {
        let (tx, rx) = mpsc::channel(64);
        *self.tx.lock().unwrap() = Some(tx);
        self.turns.fetch_add(1, Ordering::SeqCst);
        Ok(rx)
    }
    async fn stop(&self) {
        *self.tx.lock().unwrap() = None;
    }
    async fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::SeqCst);
    }
    async fn discard_partial(&self) {
        self.discarded.fetch_add(1, Ordering::SeqCst);
    }
}

/// Speaks until `finish` is called, like a long sentence.
#[derive(Default)]
struct HeldVoice {
    spoken: Mutex<Vec<String>>,
    started: Notify,
    done: Notify,
}

#[async_trait]
impl SpeechSynthesizer for HeldVoice {
    fn name(&self) -> &str {
        "held"
    }
    async fn speak(&self, item: &SpeechItem, _settings: &VoiceSettings) -> BackendResult<()> {
        self.spoken.lock().unwrap().push(item.text.clone());
        self.started.notify_one();
        self.done.notified().await;
        Ok(())
    }
    async fn stop(&self) {}
    async fn is_speaking(&self) -> bool {
        false
    }
}

struct Rig {
    session: Session,
    mic: Arc<ScriptedMic>,
    voice: Arc<HeldVoice>,
    events: Arc<Events>,
}

async fn listen() -> Rig {
    let rig = rig(None);
    rig.session.toggle_mic().await;
    assert_eq!(rig.mic.turns.load(Ordering::SeqCst), 1);
    rig
}

fn rig(config: Option<ConfigStore>) -> Rig {
    let mic = Arc::new(ScriptedMic::default());
    let voice = Arc::new(HeldVoice::default());
    let events = Arc::new(Events::default());
    let session = Session::new(SessionDeps {
        desktop: Arc::new(MockDesktop {
            displays: vec![display("eDP-1", 0.0, true)],
        }),
        capture: Arc::new(NoCapture),
        accessibility: None,
        input: Arc::new(NoInput),
        launcher: Arc::new(NoApps),
        vault: Arc::new(MemoryVault::new()),
        transport: Arc::new(Offline),
        tools: Arc::new(MockTools::default()),
        ui: events.clone(),
        dictation: Some(mic.clone()),
        speech: Some(voice.clone()),
        config,
    });
    session.set_launch_settings(Some(Settings::default()));
    Rig {
        session,
        mic,
        voice,
        events,
    }
}

impl Rig {
    /// Assistants that took a request (`session.workers.count`).
    fn workers(&self) -> usize {
        let s = self.session.state();
        s.team
            .assistants()
            .iter()
            .filter(|w| !w.history.is_empty())
            .count()
    }

    fn draft(&self) -> String {
        self.session.current().draft
    }

    fn status(&self) -> String {
        self.session.state().status.clone()
    }

    /// Nothing reached the model as a fragment (`fragments` in the Swift tests).
    fn no_fragments(&self) {
        assert!(
            !self.status().starts_with("Choose a model"),
            "{}",
            self.status()
        );
    }

    fn last_heard(&self) -> String {
        self.session.state().last_heard.clone()
    }

    /// The badge the selected assistant shows now.
    fn badge(&self) -> StatusPresentation {
        let current = self.session.current();
        let s = self.session.state();
        StatusPresentation::resolve(StatusInputs {
            worker_title: &current.title,
            worker_progress: &current.progress,
            worker_running: current.running,
            worker_error: current.error.as_deref(),
            session_status: &s.status,
            selected: true,
            folded: s.compact,
            listening: s.listening,
            heard: &s.last_heard,
            ..Default::default()
        })
    }

    /// What the recognizer heard and the endpoint holds.
    fn heard(&self) -> String {
        self.session.state().voice.endpoint.text()
    }
}

// ───────────────────────────────── ListeningTests ─────────────────────────────────

#[tokio::test(start_paused = true)]
async fn quiet_microphone_hears_the_whole_sentence() {
    let rig = listen().await;
    // The level never reaches 0.08: a quiet microphone or low input gain.
    rig.mic.sound(0.004, Duration::from_millis(300)).await;
    for words in ["Can", "Can you", "Can you hear", "Can you hear me?"] {
        rig.mic.partial(words).await;
        rig.mic.sound(0.03, Duration::from_millis(300)).await;
    }
    rig.mic.sound(0.004, Duration::from_secs(2)).await;

    rig.no_fragments();
    assert_eq!(rig.workers(), 1, "One sentence is one command.");
    assert_eq!(reply(&rig.session).as_deref(), Some("Yes, I can hear you"));
    assert!(rig.session.listening());
    rig.session.stop();
}

#[tokio::test(start_paused = true)]
async fn short_pause_does_not_split_the_sentence() {
    let rig = listen().await;
    rig.mic.sound(0.01, Duration::from_millis(200)).await;
    rig.mic.partial("Can you").await;
    rig.mic.sound(0.4, Duration::from_millis(300)).await;
    // A breath in the middle of the sentence.
    rig.mic.sound(0.01, Duration::from_millis(500)).await;
    rig.mic.partial("Can you hear me?").await;
    rig.mic.sound(0.4, Duration::from_millis(300)).await;
    rig.mic.sound(0.01, Duration::from_secs(2)).await;

    rig.no_fragments();
    assert_eq!(rig.workers(), 1, "One sentence is one command.");
    assert_eq!(reply(&rig.session).as_deref(), Some("Yes, I can hear you"));
    rig.session.stop();
}

#[tokio::test(start_paused = true)]
async fn long_pause_separates_two_commands() {
    let rig = listen().await;
    rig.mic.sound(0.01, Duration::from_millis(200)).await;
    rig.mic.partial("Can you hear").await;
    rig.mic.sound(0.4, Duration::from_millis(300)).await;
    rig.mic.partial("Can you hear me?").await;
    rig.mic.sound(0.4, Duration::from_millis(200)).await;
    rig.mic.sound(0.01, Duration::from_millis(1800)).await;
    rig.mic.partial("Meanwhile, can you").await;
    rig.mic.sound(0.4, Duration::from_millis(300)).await;
    rig.mic.partial("Meanwhile, can you hear me?").await;
    rig.mic.sound(0.4, Duration::from_millis(200)).await;
    rig.mic.sound(0.01, Duration::from_secs(2)).await;

    rig.no_fragments();
    assert_eq!(rig.workers(), 2, "Two sentences are two commands.");
    let s = rig.session.state();
    assert!(
        s.team
            .assistants()
            .iter()
            .all(|w| w.result.as_ref().map(|r| r.text.as_str()) == Some("Yes, I can hear you"))
    );
    drop(s);
    rig.session.stop();
}

#[tokio::test(start_paused = true)]
async fn typed_correction_wins_over_pending_sentence() {
    let rig = listen().await;
    rig.mic.partial("While you're doing that, can you").await;
    rig.mic.sound(0.4, Duration::from_millis(100)).await;
    rig.session.submit("Can you hear me?", false).await;
    rig.mic.sound(0.01, Duration::from_secs(2)).await;

    rig.no_fragments();
    assert_eq!(rig.workers(), 1);
    assert_eq!(
        reply(&rig.session).as_deref(),
        Some("I can read your message")
    );
    assert!(rig.session.listening());
    rig.session.stop();
}

#[tokio::test(start_paused = true)]
async fn recognizer_final_does_not_end_the_request() {
    let rig = listen().await;
    rig.mic.final_("Can you").await;
    rig.mic.sound(0.004, Duration::from_secs(2)).await;
    assert_eq!(rig.workers(), 0, "Unfinished words never run on their own.");
    rig.mic.partial("hear me?").await;
    rig.mic.sound(0.004, Duration::from_secs(2)).await;

    rig.no_fragments();
    assert_eq!(rig.workers(), 1);
    assert_eq!(reply(&rig.session).as_deref(), Some("Yes, I can hear you"));
    rig.session.stop();
}

#[tokio::test(start_paused = true)]
async fn filler_is_dropped_silently() {
    let rig = listen().await;
    rig.mic.partial("Um").await;
    rig.mic.sound(0.004, Duration::from_secs(2)).await;

    rig.no_fragments();
    assert_eq!(rig.workers(), 0);
    assert_eq!(rig.status(), "");
    assert_eq!(rig.draft(), "");
    assert!(rig.session.listening());
    rig.session.stop();
}

#[tokio::test(start_paused = true)]
async fn unfinished_request_moves_to_the_draft_and_the_next_request_runs_on_its_own() {
    let rig = listen().await;
    rig.session.state().voice.endpoint.timing.hold = Duration::from_secs(2);
    rig.mic.partial("Can you").await;
    rig.mic.sound(0.004, Duration::from_millis(1200)).await;
    assert_eq!(rig.draft(), "", "The hold has not passed yet.");
    assert_eq!(
        rig.status(),
        "Waiting for the rest · Can you",
        "Words held for the rest say so."
    );
    rig.mic.sound(0.004, Duration::from_secs(3)).await;

    assert_eq!(rig.draft(), "Can you");
    // The kept words show in the caption, since the command field is hidden while the bar is folded.
    assert_eq!(rig.status(), "Kept in the command field · Can you");
    assert_eq!(rig.workers(), 0);
    assert!(rig.session.listening());

    // The same recognition stream goes on, its transcript still starting with the drafted words:
    // only the new words run, and the draft stays in the field as it was.
    rig.mic.partial("Can you can you hear me?").await;
    rig.mic.sound(0.004, Duration::from_secs(2)).await;
    rig.no_fragments();
    assert_eq!(reply(&rig.session).as_deref(), Some("Yes, I can hear you"));
    assert_eq!(rig.last_heard(), "can you hear me?");
    assert_eq!(rig.draft(), "Can you");
    rig.session.stop();
}

#[tokio::test(start_paused = true)]
async fn draft_is_never_joined_to_the_next_spoken_command() {
    let rig = listen().await;
    rig.session.state().voice.endpoint.timing.hold = Duration::from_secs(2);
    rig.mic.partial("Open notes and").await;
    rig.mic.sound(0.004, Duration::from_secs(4)).await;
    assert_eq!(rig.status(), "Kept in the command field · Open notes and");
    // A new recognition stream hears the next request from its first word.
    rig.mic.final_("").await;
    rig.mic.sound(0.004, Duration::from_millis(300)).await;
    rig.mic.partial("Can you hear me?").await;
    rig.mic.sound(0.004, Duration::from_secs(2)).await;
    assert_eq!(reply(&rig.session).as_deref(), Some("Yes, I can hear you"));
    assert_eq!(
        rig.last_heard(),
        "Can you hear me?",
        "What was heard is what ran."
    );
    assert_eq!(
        rig.draft(),
        "Open notes and",
        "The draft stays in the field untouched."
    );
    rig.no_fragments();
    rig.session.stop();
}

#[tokio::test(start_paused = true)]
async fn typed_text_is_never_joined_to_a_spoken_command_or_replaced_by_a_draft() {
    let rig = listen().await;
    rig.session.state().voice.endpoint.timing.hold = Duration::from_secs(2);
    rig.session.set_draft("remind me about the");
    rig.mic.partial("Can you hear me?").await;
    rig.mic.sound(0.004, Duration::from_secs(2)).await;
    assert_eq!(reply(&rig.session).as_deref(), Some("Yes, I can hear you"));
    assert_eq!(rig.last_heard(), "Can you hear me?");
    assert_eq!(rig.draft(), "remind me about the");

    // Unfinished words do not take the place of the typing either; the caption keeps them.
    rig.mic.final_("").await;
    rig.mic.sound(0.004, Duration::from_millis(300)).await;
    rig.mic.partial("Open notes and").await;
    rig.mic.sound(0.004, Duration::from_secs(4)).await;
    assert_eq!(rig.status(), "Not run · Open notes and");
    assert_eq!(rig.draft(), "remind me about the");
    assert_eq!(rig.workers(), 1);
    rig.session.stop();
}

#[tokio::test(start_paused = true)]
async fn held_words_join_the_rest_said_within_the_hold() {
    let rig = listen().await;
    rig.mic.partial("Can you").await;
    rig.mic.sound(0.004, Duration::from_millis(1500)).await;
    assert_eq!(rig.status(), "Waiting for the rest · Can you");
    rig.mic.partial("Can you hear me?").await;
    rig.mic.sound(0.004, Duration::from_secs(2)).await;
    assert_eq!(reply(&rig.session).as_deref(), Some("Yes, I can hear you"));
    assert_eq!(rig.last_heard(), "Can you hear me?");
    assert_eq!(rig.draft(), "");
    rig.session.stop();
}

#[tokio::test(start_paused = true)]
async fn stop_listening_acts_at_once() {
    let rig = listen().await;
    rig.mic.partial("Stop listening").await;
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert!(!rig.session.listening());
    assert_eq!(rig.workers(), 0);
    rig.session.stop();
}

#[tokio::test(start_paused = true)]
async fn complete_command_runs_after_the_pause() {
    let rig = listen().await;
    // With the command pause off, as with --command-pause-ms at the pause, every request waits the pause.
    rig.session.state().voice.endpoint.timing.command_pause = None;
    rig.mic.partial("Can you hear me?").await;
    rig.mic.sound(0.004, Duration::from_millis(500)).await;
    assert_eq!(
        rig.workers(),
        0,
        "The words are judged only after the pause."
    );
    rig.mic.sound(0.004, Duration::from_secs(2)).await;
    assert_eq!(rig.workers(), 1);
    assert_eq!(reply(&rig.session).as_deref(), Some("Yes, I can hear you"));
    rig.session.stop();
}

#[tokio::test(start_paused = true)]
async fn please_after_a_command_runs_the_command_after_the_pause() {
    let rig = listen().await;
    rig.mic.partial("Can you hear me, please?").await;
    rig.mic.sound(0.004, Duration::from_millis(500)).await;
    assert_eq!(
        rig.workers(),
        0,
        "The words are judged only after the pause."
    );
    rig.mic.sound(0.004, Duration::from_secs(2)).await;
    rig.no_fragments();
    assert_eq!(reply(&rig.session).as_deref(), Some("Yes, I can hear you"));
    assert_eq!(rig.draft(), "");
    rig.session.stop();
}

#[tokio::test(start_paused = true)]
async fn please_after_a_lead_in_still_waits_for_the_rest() {
    let rig = listen().await;
    rig.mic.partial("Can you please").await;
    rig.mic.sound(0.004, Duration::from_secs(2)).await;
    assert_eq!(rig.workers(), 0, "A lead-in never runs, however polite.");
    assert_eq!(rig.status(), "Waiting for the rest · Can you please");
    assert_eq!(rig.draft(), "");

    rig.mic.partial("Can you hear me, please?").await;
    rig.mic.sound(0.004, Duration::from_secs(2)).await;
    rig.no_fragments();
    assert_eq!(rig.workers(), 1);
    assert_eq!(reply(&rig.session).as_deref(), Some("Yes, I can hear you"));
    rig.session.stop();
}

#[tokio::test(start_paused = true)]
async fn words_show_while_a_reply_is_on_screen_and_the_heard_words_stay_with_it() {
    let rig = listen().await;
    rig.mic.partial("Can you hear me?").await;
    assert_eq!(rig.status(), "Can you hear me?");
    rig.mic.sound(0.004, Duration::from_millis(1500)).await;
    assert_eq!(reply(&rig.session).as_deref(), Some("Yes, I can hear you"));
    assert_eq!(
        rig.last_heard(),
        "Can you hear me?",
        "What was heard stays with the reply."
    );
    let badge = rig.badge();
    assert_eq!(badge.caption, "Listening");
    assert_eq!(badge.heard.as_deref(), Some("Heard · Can you hear me?"));
    assert!(badge.show_badge);

    // The next words show at once, above the reply that is still on screen.
    rig.mic.partial("Meanwhile, can you").await;
    assert_eq!(rig.status(), "Meanwhile, can you");
    assert_eq!(reply(&rig.session).as_deref(), Some("Yes, I can hear you"));
    assert_eq!(
        rig.last_heard(),
        "",
        "New words take the place of the last request's."
    );
    assert_eq!(rig.badge().heard, None);
    rig.session.stop();
    assert_eq!(rig.last_heard(), "");
}

#[tokio::test(start_paused = true)]
async fn heard_words_are_shown_as_spoken_when_the_command_leaves_some_out() {
    let rig = listen().await;
    rig.mic.partial("Can you hear me, please?").await;
    rig.mic.sound(0.004, Duration::from_secs(2)).await;
    assert_eq!(reply(&rig.session).as_deref(), Some("Yes, I can hear you"));
    assert_eq!(rig.last_heard(), "Can you hear me, please?");
    assert_eq!(
        rig.badge().heard.as_deref(),
        Some("Heard · Can you hear me, please?")
    );
    rig.session.stop();
}

#[tokio::test(start_paused = true)]
async fn heard_words_stay_with_the_answer_that_asks_for_something() {
    let rig = listen().await;
    rig.mic
        .partial("What is the tallest mountain in Europe?")
        .await;
    rig.mic.sound(0.004, Duration::from_secs(2)).await;
    assert_eq!(rig.status(), "Choose a model in Settings to continue.");
    assert_eq!(rig.last_heard(), "What is the tallest mountain in Europe?");
    let badge = rig.badge();
    assert_eq!(badge.caption, "Choose a model in Settings to continue.");
    assert_eq!(
        badge.heard.as_deref(),
        Some("Heard · What is the tallest mountain in Europe?")
    );
    // A typed request is shown as typed, so the spoken words go.
    rig.session.submit("Can you hear me?", false).await;
    assert_eq!(rig.last_heard(), "");
    rig.session.stop();
}

#[tokio::test(start_paused = true)]
async fn dropped_filler_clears_its_words() {
    let rig = listen().await;
    rig.mic.partial("Um").await;
    assert_eq!(rig.status(), "Um");
    rig.mic.sound(0.004, Duration::from_secs(2)).await;
    assert_eq!(rig.status(), "");
    assert_eq!(rig.last_heard(), "");
    rig.session.stop();
}

#[tokio::test(start_paused = true)]
async fn short_request_runs_at_the_pause() {
    let rig = listen().await;
    rig.mic.partial("Format see.").await;
    rig.mic.sound(0.004, Duration::from_millis(500)).await;
    rig.no_fragments();
    rig.mic.sound(0.004, Duration::from_secs(2)).await;
    assert_eq!(rig.status(), "Choose a model in Settings to continue.");
    assert_eq!(rig.last_heard(), "Format see.");
    assert_eq!(rig.draft(), "");
    rig.session.stop();
}

#[tokio::test(start_paused = true)]
async fn small_talk_alone_waits_and_runs_nothing() {
    let rig = listen().await;
    rig.mic.partial("Thank you.").await;
    rig.mic.sound(0.004, Duration::from_secs(2)).await;
    rig.no_fragments();
    assert_eq!(rig.workers(), 0);
    assert_eq!(rig.status(), "Waiting for the rest · Thank you.");
    rig.session.stop();
}

#[tokio::test(start_paused = true)]
async fn held_small_talk_does_not_spoil_the_hearing_check() {
    let rig = listen().await;
    rig.mic.partial("Yes.").await;
    rig.mic.sound(0.004, Duration::from_millis(1500)).await;
    assert_eq!(rig.status(), "Waiting for the rest · Yes.");
    // The recognizer's transcript goes on with the waiting words.
    rig.mic.partial("Yes. Can you hear me?").await;
    rig.mic.sound(0.004, Duration::from_secs(2)).await;
    assert_eq!(reply(&rig.session).as_deref(), Some("Yes, I can hear you"));
    rig.no_fragments();
    assert_eq!(rig.draft(), "");
    assert_eq!(rig.last_heard(), "Yes. Can you hear me?");
    rig.session.stop();
}

#[tokio::test(start_paused = true)]
async fn typing_and_clicking_wait_for_the_rest_after_a_connective() {
    for words in ["Type hello and", "Click Save then"] {
        let rig = listen().await;
        rig.mic.partial(words).await;
        rig.mic.sound(0.004, Duration::from_millis(1500)).await;
        assert_eq!(rig.status(), format!("Waiting for the rest · {words}"));
        assert_eq!(rig.workers(), 0);
        assert!(rig.session.state().pending.is_none());
        rig.session.stop();
    }
}

#[tokio::test(start_paused = true)]
async fn negation_before_a_pause_keeps_the_command_after_it_from_running() {
    let rig = listen().await;
    rig.mic.partial("No, not").await;
    rig.mic.sound(0.004, Duration::from_millis(1200)).await;
    assert_eq!(rig.status(), "Waiting for the rest · No, not");
    rig.mic.partial("No, not the next tab").await;
    rig.mic.sound(0.004, Duration::from_secs(2)).await;
    // With no model chosen the whole phrase gets the plain answer, and no key is pressed or asked about.
    assert_eq!(rig.status(), "Choose a model in Settings to continue.");
    assert_eq!(rig.last_heard(), "No, not the next tab");
    assert!(rig.session.state().pending.is_none());
    rig.session.stop();
}

#[tokio::test(start_paused = true)]
async fn stop_listening_after_words_that_wait_acts_at_once() {
    let rig = listen().await;
    rig.mic.partial("Open notes and").await;
    rig.mic.sound(0.004, Duration::from_millis(1200)).await;
    assert_eq!(rig.status(), "Waiting for the rest · Open notes and");
    rig.mic.partial("Open notes and stop listening").await;
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert!(!rig.session.listening());
    assert_eq!(rig.workers(), 0);
    rig.session.stop();
}

#[tokio::test(start_paused = true)]
async fn hearing_check_runs_at_the_command_pause() {
    let rig = listen().await;
    rig.mic.partial("Can you hear me?").await;
    rig.mic.sound(0.004, Duration::from_millis(250)).await;
    assert!(
        reply(&rig.session).is_none(),
        "Not before the command pause."
    );
    rig.mic.sound(0.004, Duration::from_millis(400)).await;
    assert_eq!(
        reply(&rig.session).as_deref(),
        Some("Yes, I can hear you"),
        "Within 0.65 s: the command pause, not the pause."
    );
    rig.session.stop();
}

#[test]
fn what_runs_after_the_command_pause() {
    let tools = MockTools::default();
    let current = Uuid::new_v4();
    let quick = |words: &str| crate::session::voice::ends_as_said(&tools, current, words);
    for words in [
        "Can you hear me?",
        "show my files",
        "make it a pie chart",
        "Make it a bar chart.",
        "scroll down please",
        "next tab",
        "emergency stop",
        "Listen in English.",
        "go ahead and take control",
    ] {
        assert!(quick(words), "{words}");
    }
    // A longer request can begin with each of these, so they keep the pause.
    for words in [
        "Open calculator.",
        "Switch to Firefox.",
        "Press seven.",
        "Close this tab.",
        "draw a clock",
        "stop all",
        "hang up",
        "read that aloud",
        "pause",
        "what are you working on",
        "open calculator",
        "type hello",
        "click Save",
        "press 7 8 9",
        "what is 2 plus 2",
        "make a bar chart of 4 8 and 15",
        "stop",
        "write a note saying hello",
        "make it bigger",
        "copy",
        "undo",
        "paste it here",
        "cut that",
        "close the window",
        "quit the app",
        "save the file",
        "press return",
        "press enter",
        "press tab",
        "press delete",
        "go back one page",
        "scroll down and",
    ] {
        assert!(!quick(words), "{words}");
    }
}

// TabSwitchTests.testTheNextTabNeedsNoModel (the listening half)
#[test]
fn the_next_tab_is_a_whole_command() {
    use crate::voice::endpoint::TaskCompleteness;
    let tools = MockTools::default();
    let current = Uuid::new_v4();
    let known = |words: &str| crate::session::voice::recognizes_command(&tools, current, words);
    assert!(known("next tab"));
    assert_eq!(
        TaskCompleteness::judge("next tab", known),
        TaskCompleteness::Complete
    );
}

#[tokio::test(start_paused = true)]
async fn final_with_the_same_words_does_not_restart_the_pause() {
    let rig = listen().await;
    rig.session.state().voice.endpoint.timing.command_pause = None;
    rig.mic.partial("Can you hear me?").await;
    rig.mic.sound(0.004, Duration::from_millis(500)).await;
    rig.mic.final_("Can you hear me?").await;
    rig.mic.sound(0.004, Duration::from_millis(600)).await;
    // Due 0.8 s after the words, not 0.8 s after the final.
    assert_eq!(reply(&rig.session).as_deref(), Some("Yes, I can hear you"));
    rig.no_fragments();
    rig.session.stop();
}

// ───────────────────────────────── VoiceEditing ─────────────────────────────────

#[tokio::test(start_paused = true)]
async fn typed_correction_supersedes_delayed_voice_final() {
    let rig = listen().await;
    rig.mic
        .partial("While you're doing that, can you hear me?")
        .await;
    rig.session.submit("Can you hear me?", false).await;
    rig.mic
        .final_("While you're doing that, can you hear me?")
        .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(rig.workers(), 1);
    assert_eq!(
        reply(&rig.session).as_deref(),
        Some("I can read your message")
    );
    assert!(rig.session.listening());
    rig.session.stop();
}

#[tokio::test(start_paused = true)]
async fn sound_rules_across_sessions() {
    let root = std::env::temp_dir().join(format!("airglide-sound-rules-{}", Uuid::new_v4()));
    let summaries =
        |rig: &Rig| -> Vec<String> { rig.session.rules().0.iter().map(Rule::summary).collect() };
    let first = rig(Some(ConfigStore::at(&root)));
    first
        .session
        .submit("When I snap, exit full screen", false)
        .await;
    first
        .session
        .submit("Dismiss the reply when I clap", true)
        .await;
    assert_eq!(first.workers(), 0);

    let next = rig(Some(ConfigStore::at(&root)));
    assert_eq!(
        summaries(&next),
        ["Exit full screen on snap", "Dismiss reply on clap"]
    );
    next.session.submit("Can you hear me?", false).await;
    next.session.heard_sound(SoundCue::Clap).await;
    assert!(
        reply(&next.session).is_some(),
        "sounds count only while listening"
    );
    next.session.toggle_mic().await;
    next.session.heard_sound(SoundCue::Clap).await;
    assert!(reply(&next.session).is_none());
    next.session
        .submit("When I snap, stop listening", false)
        .await;
    next.session.heard_sound(SoundCue::Snap).await;
    assert!(!next.session.listening());
    next.session.submit("Forget my snap rule", false).await;

    let last = rig(Some(ConfigStore::at(&root)));
    assert_eq!(summaries(&last), ["Dismiss reply on clap"]);
    let _ = std::fs::remove_dir_all(&root);
}

/// Heard sounds go through the rule's trigger engine: one event fires once, and a second clap
/// inside the 0.8 s cooldown is ignored (`heardEvent`).
#[tokio::test(start_paused = true)]
async fn a_second_clap_inside_the_cooldown_fires_once() {
    let rig = listen().await;
    rig.session
        .submit("Dismiss the reply when I clap", false)
        .await;
    let cue = |id| AcousticCue {
        id,
        cue: crate::voice::cues::AudioCueKind::Clap,
        identifier: "clapping".into(),
        confidence: 0.95,
        certainty: crate::voice::cues::SignalCertainty::High,
        competing_identifier: None,
        competing_confidence: None,
        timestamp: 0.0,
        source_path: Default::default(),
        uncertainty_note: None,
    };
    let id = Uuid::new_v4();
    rig.session.submit("Can you hear me?", false).await;
    rig.session.heard_event(cue(id)).await;
    assert!(reply(&rig.session).is_none());
    rig.session.submit("Can you hear me?", false).await;
    rig.session.heard_event(cue(id)).await;
    assert!(reply(&rig.session).is_some(), "the same event is one event");
    rig.session.heard_event(cue(Uuid::new_v4())).await;
    assert!(reply(&rig.session).is_some(), "inside the cooldown");
    // The trigger clock is the real monotonic clock, not the paused one.
    std::thread::sleep(std::time::Duration::from_millis(850));
    rig.session.heard_event(cue(Uuid::new_v4())).await;
    assert!(reply(&rig.session).is_none());
    rig.session.stop();
}

// ───────────────────────────────── ContinuousVoiceTests ─────────────────────────────────

#[tokio::test(start_paused = true)]
async fn typed_correction_discards_in_flight_partial_and_guards_race() {
    let rig = listen().await;
    rig.mic.partial("Tell me how to mask").await;
    assert_eq!(rig.heard(), "Tell me how to mask");

    // A typed correction while the microphone is live drops the open words.
    rig.session
        .notify_typed_input("Tell me how to mask the branch")
        .await;
    assert_eq!(rig.mic.discarded.load(Ordering::SeqCst), 1);

    // Trailing speech inside the 350 ms guard is dropped.
    rig.mic.final_("mask the").await;
    assert!(!rig.heard().contains("mask the"), "{}", rig.heard());

    // After the guard a spoken follow-up is heard normally.
    tokio::time::sleep(Duration::from_millis(400)).await;
    rig.mic.final_("write that in red").await;
    assert!(
        rig.heard().ends_with("write that in red"),
        "{}",
        rig.heard()
    );
    rig.session.stop();
}

#[tokio::test(start_paused = true)]
async fn session_voice_to_typed_channel_steering() {
    let rig = listen().await;
    rig.mic.final_("Can you hear me?").await;
    rig.mic.sound(0.004, Duration::from_secs(2)).await;
    assert_eq!(reply(&rig.session).as_deref(), Some("Yes, I can hear you"));
    assert!(rig.session.listening());

    // A typed follow-up steers the voice task without turning off listening.
    rig.session.submit("write that in red", false).await;
    let answer = rig.session.current().result.unwrap();
    assert_eq!(answer.text, "Yes, I can hear you");
    assert_eq!(answer.style.color.as_deref(), Some("red"));
    assert!(rig.session.listening());
    rig.session.stop();
}

#[tokio::test(start_paused = true)]
async fn transient_recognition_errors_retry_with_backoff_and_exhaust_cleanly() {
    let rig = listen().await;
    let fail = || DictationEvent::Error {
        message: "The recognizer hiccuped.".into(),
        recoverable: true,
    };
    // A transient error restarts recognition by itself.
    rig.mic.send(fail()).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(rig.mic.turns.load(Ordering::SeqCst), 2);
    assert!(rig.session.listening());
    assert_eq!(rig.status(), "");

    // Too many in a row stop listening with a clear message.
    for _ in 0..4 {
        rig.mic.send(fail()).await;
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    assert!(!rig.session.listening());
    assert!(rig.status().contains("repeated errors"), "{}", rig.status());
}

#[tokio::test(start_paused = true)]
async fn audio_configuration_change_restarts_or_reports_disconnect() {
    let rig = listen().await;
    // The input device changed: the stream ends and listening goes on with a new one.
    rig.mic.send(DictationEvent::Ended).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(rig.mic.turns.load(Ordering::SeqCst), 2);
    assert!(rig.session.listening());
    assert_eq!(rig.status(), "");

    // The microphone was unplugged: listening stops with the disconnect message.
    rig.mic.missing.store(true, Ordering::SeqCst);
    rig.mic.send(DictationEvent::Ended).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(rig.mic.turns.load(Ordering::SeqCst), 2);
    assert!(!rig.session.listening());
    assert!(
        rig.status().contains("Microphone disconnected"),
        "{}",
        rig.status()
    );
}

#[tokio::test(start_paused = true)]
async fn host_playback_distinguished_from_new_command() {
    // 1. The gate on Mandarin and English read-aloud.
    let now = Instant::now();
    let mut gate = HostPlaybackGate::default();
    gate.tail_guard = Duration::from_millis(60);
    gate.update(
        HostPlaybackState::media(
            Some("ChatGPT"),
            Some("好的，我现在帮你按回车发送这条消息。"),
        ),
        now,
    );
    assert_eq!(
        gate.evaluate("我现在帮你按回车发送", now),
        PlaybackDecision::SuppressEcho
    );
    assert_eq!(gate.evaluate("停止", now), PlaybackDecision::AllowBargeIn);
    assert_eq!(gate.evaluate("回车就可以了", now), PlaybackDecision::Allow);
    gate.update(HostPlaybackState::media(Some("ChatGPT"), None), now);
    assert!(gate.is_audio_gated(now));
    assert_eq!(
        gate.evaluate("some played audio", now),
        PlaybackDecision::SuppressHostPlayback
    );
    gate.update(HostPlaybackState::inactive(), now);
    assert!(gate.is_audio_gated(now));
    assert!(!gate.is_audio_gated(now + Duration::from_millis(80)));

    // 2. Through the session while another app reads aloud.
    let rig = listen().await;
    rig.session
        .set_host_playback(HostPlaybackState::media(
            Some("ChatGPT"),
            Some("好的，我现在帮你按回车发送这条消息。"),
        ))
        .await;
    rig.mic.final_("我现在帮你按回车发送").await;
    assert_eq!(rig.heard(), "");
    // An explicit barge-in passes during playback.
    rig.mic.final_("停止").await;
    assert_eq!(rig.heard(), "停止");

    // Airglide's own playback mutes the microphone; listening resumes by itself once the tail
    // after playback has passed.
    rig.session
        .set_host_playback(HostPlaybackState::assistant(Some("Yes, I can hear you")))
        .await;
    assert!(rig.mic.muted.load(Ordering::SeqCst));
    rig.session
        .set_host_playback(HostPlaybackState::inactive())
        .await;
    assert!(
        rig.mic.muted.load(Ordering::SeqCst),
        "the tail is still gated"
    );
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(!rig.mic.muted.load(Ordering::SeqCst));
    rig.mic.final_("回车就可以了").await;
    assert!(rig.heard().ends_with("回车就可以了"), "{}", rig.heard());
    rig.session.stop();
}

// ───────────────────────────────── SpeechOutputTests through the session ─────────────────────────────────

#[tokio::test(start_paused = true)]
async fn spoken_replies_queue_gate_the_microphone_and_keep_their_assistant() {
    let rig = listen().await;
    rig.session.update_preferences(|p| {
        p.spoken_replies = VoiceSettings {
            enabled: true,
            ..Default::default()
        }
    });
    let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
    assert!(
        rig.session
            .speak_reply("The first assistant's reply", Some(first))
    );
    assert!(
        rig.session
            .speak_reply("The second assistant's reply", Some(second))
    );
    rig.voice.started.notified().await;
    tokio::time::sleep(Duration::from_millis(1)).await;
    {
        let s = rig.session.state();
        assert!(s.narration.reads_for(first) && s.narration.reads_for(second));
        assert!(s.speaking());
    }
    assert!(
        rig.mic.muted.load(Ordering::SeqCst),
        "the microphone never hears Airglide"
    );

    rig.voice.done.notify_one();
    rig.voice.started.notified().await;
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert!(!rig.session.state().narration.reads_for(first));
    assert!(rig.session.state().narration.reads_for(second));

    // Stop drops the rest and opens the microphone again.
    rig.session.silence_reply();
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert!(!rig.session.state().narration.reads_for(second));
    assert!(!rig.mic.muted.load(Ordering::SeqCst));
    assert_eq!(
        *rig.voice.spoken.lock().unwrap(),
        [
            "The first assistant's reply",
            "The second assistant's reply"
        ]
    );
    rig.session.stop();
}

#[tokio::test(start_paused = true)]
async fn speak_replies_without_a_key_opens_voice_settings() {
    let rig = listen().await;
    rig.session.handle(UiCommand::SetSpeakReplies(true)).await;
    assert!(!rig.session.preferences().spoken_replies.enabled);
    assert!(
        rig.events
            .0
            .lock()
            .unwrap()
            .contains(&UiEvent::Open(UiSurface::Voice))
    );
    rig.session
        .update_preferences(|p| p.spoken_replies.fallback_to_local_speech = true);
    rig.session.handle(UiCommand::SetSpeakReplies(true)).await;
    assert!(rig.session.preferences().spoken_replies.enabled);
    rig.session.stop();
}
