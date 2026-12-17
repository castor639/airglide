//! Request queues, the limit of three assistants and extra assistants that close by themselves
//! (port of `ParallelAssistantsTests`).

use std::time::Duration;

use tokio::sync::watch;
use tokio::time::Instant;

use super::*;
use crate::presentation::coaching::CoachingRequest;

/// A clock the test moves by hand, behind extra assistants that close by themselves.
#[derive(Clone)]
struct HandClock {
    start: Instant,
    offset: Arc<watch::Sender<Duration>>,
}

impl HandClock {
    fn install(session: &Session) -> Self {
        let clock = Self {
            start: Instant::now(),
            offset: Arc::new(watch::channel(Duration::ZERO).0),
        };
        let (now, wait) = (clock.clone(), clock.clone());
        session.set_close_clock(
            Arc::new(move || now.now()),
            Arc::new(move |due| {
                let clock = wait.clone();
                Box::pin(async move { clock.sleep_until(due).await })
            }),
        );
        clock
    }

    fn now(&self) -> Instant {
        self.start + *self.offset.borrow()
    }

    async fn sleep_until(&self, due: Instant) {
        let mut changes = self.offset.subscribe();
        while self.now() < due {
            if changes.changed().await.is_err() {
                return;
            }
        }
    }

    /// Lets waiting work start, moves the clock on and wakes every wait that has come due.
    async fn advance(&self, seconds: u64) {
        settle().await;
        self.offset
            .send_modify(|o| *o += Duration::from_secs(seconds));
        settle().await;
    }
}

async fn settle() {
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
}

/// Exact calculations run locally without a model, so a queued request has a real task to run.
fn session() -> Fixture {
    let f = fixture();
    f.session.set_launch_settings(Some(Settings {
        provider: ProviderKind::Custom,
        endpoint: "invalid".into(),
        ..Settings::default()
    }));
    f
}

fn closing() -> (Fixture, HandClock) {
    let f = session();
    let clock = HandClock::install(&f.session);
    (f, clock)
}

fn count(session: &Session) -> usize {
    session.state().team.workers.len()
}

fn ids(session: &Session) -> Vec<Uuid> {
    session.state().team.workers.iter().map(|w| w.id).collect()
}

fn selected(session: &Session) -> Uuid {
    session
        .state()
        .team
        .selected_id
        .expect("an assistant is selected")
}

fn worker(session: &Session, id: Uuid) -> Worker {
    session.worker(id).expect("assistant is open")
}

fn text(session: &Session, id: Uuid) -> Option<String> {
    session.worker(id).and_then(|w| w.result).map(|r| r.text)
}

fn queued(session: &Session, id: Uuid) -> Vec<String> {
    worker(session, id)
        .queue
        .iter()
        .map(|r| r.input.clone())
        .collect()
}

fn prompts(session: &Session, id: Uuid) -> Vec<String> {
    worker(session, id)
        .history
        .iter()
        .map(|e| e.prompt.clone())
        .collect()
}

fn status(session: &Session) -> String {
    session.snapshot().status
}

fn pending_worker(session: &Session) -> Option<Uuid> {
    session.snapshot().pending.map(|p| p.worker)
}

async fn wait_for(session: &Session, done: impl Fn(&Session) -> bool) {
    let probe = session.clone();
    wait(session, move |_| done(&probe)).await;
}

/// The poll above only wakes on a publish; this one also checks between yields.
async fn wait_until_closed(session: &Session, workers: usize) {
    for _ in 0..200 {
        if count(session) == workers {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(count(session), workers);
}

fn coaching(session: &Session, worker: Uuid) {
    session.state().annotations.show_coaching(CoachingRequest {
        text: "Save".into(),
        worker: Some(worker),
        ..CoachingRequest::default()
    });
}

/// A second assistant that shows the task history. It waits for its review, so it stays busy until approved.
async fn busy_assistant(session: &Session) -> Uuid {
    session.submit("Can you hear me?", false).await;
    session.submit("Show my task history", false).await;
    wait(session, |s| s.pending.is_some()).await;
    let busy = selected(session);
    assert!(worker(session, busy).running);
    assert_eq!(count(session), 2);
    busy
}

const BUSY: &str = "Three assistants are already working. Wait for one to finish or stop one.";

// Requests while an assistant is busy

#[tokio::test]
async fn plain_request_while_busy_waits_on_the_same_assistant() {
    let Fixture { session, .. } = session();
    let busy = busy_assistant(&session).await;
    session.submit("84*36", false).await;
    assert_eq!(
        count(&session),
        2,
        "A request without a parallel cue opens no assistant."
    );
    assert_eq!(queued(&session, busy), ["84*36"]);
    assert_eq!(
        worker(&session, busy).queue_caption().as_deref(),
        Some("Next: 84*36")
    );
    assert_eq!(worker(&session, busy).title, "task history");

    session.approve();
    wait_for(&session, |s| {
        text(s, busy).as_deref() == Some("84*36 = 3024")
    })
    .await;
    assert!(worker(&session, busy).queue.is_empty());
    assert_eq!(prompts(&session, busy), ["task history", "84*36"]);
    assert_eq!(count(&session), 2);
}

#[tokio::test]
async fn full_queue_refuses_another_request() {
    let Fixture { session, .. } = session();
    let busy = busy_assistant(&session).await;
    for request in ["1+1", "2+2", "3+3"] {
        session.submit(request, false).await;
    }
    assert_eq!(queued(&session, busy), ["1+1", "2+2", "3+3"]);
    assert_eq!(
        worker(&session, busy).queue_caption().as_deref(),
        Some("Next: 1+1 · 3 waiting")
    );
    assert_eq!(status(&session), "");

    session.submit("4+4", false).await;
    assert_eq!(queued(&session, busy), ["1+1", "2+2", "3+3"]);
    assert_eq!(
        status(&session),
        "Already 3 requests waiting. Wait or say stop."
    );
    assert_eq!(count(&session), 2);

    // The waiting requests run in order once the task in hand ends.
    session.approve();
    wait_for(&session, |s| {
        let w = worker(s, busy);
        w.history.len() == 4 && !w.running
    })
    .await;
    assert_eq!(
        prompts(&session, busy),
        ["task history", "1+1", "2+2", "3+3"]
    );
    assert_eq!(text(&session, busy).as_deref(), Some("3+3 = 6"));
}

#[tokio::test]
async fn stop_clears_the_queue() {
    let Fixture { session, .. } = session();
    let busy = busy_assistant(&session).await;
    session.submit("1+1", false).await;
    session.submit("2+2", false).await;
    assert_eq!(worker(&session, busy).queue.len(), 2);

    session.submit("Stop the task", false).await;
    settle().await;
    let stopped = worker(&session, busy);
    assert!(stopped.queue.is_empty());
    // The status line says that what waited does not run.
    assert_eq!(session.snapshot().status, "Stopped before “1+1”.");
    assert!(!stopped.running);
    assert_eq!(stopped.status, WorkerStatus::Cancelled);
    assert!(
        stopped.result.is_none(),
        "Nothing that waited runs after a stop."
    );
    assert_eq!(prompts(&session, busy), ["task history"]);

    // Stop All clears every queue.
    session.submit("Show my task history", false).await;
    wait(&session, |s| s.pending.is_some()).await;
    let again = pending_worker(&session).unwrap();
    session.submit("1+1", false).await;
    assert_eq!(worker(&session, again).queue.len(), 1);
    session.stop();
    assert_eq!(session.snapshot().status, "Stopped before “1+1”.");
    assert!(session.worker(again).is_none());
    assert_eq!(count(&session), 0);
}

#[tokio::test]
async fn closing_an_assistant_says_what_waited_does_not_run() {
    let Fixture { session, .. } = session();
    let busy = busy_assistant(&session).await;
    session.submit("1+1", false).await;
    assert_eq!(worker(&session, busy).queue.len(), 1);
    session.remove(busy);
    settle().await;
    assert!(session.worker(busy).is_none());
    assert_eq!(session.snapshot().status, "Stopped before “1+1”.");
    assert_eq!(
        Session::dropped_line(&QueuedRequest::new("add two and two", true, None), false),
        "Didn’t run “add two and two”."
    );
}

#[tokio::test]
async fn correction_still_cancels_and_replaces() {
    let Fixture { session, .. } = session();
    let busy = busy_assistant(&session).await;
    session.submit("1+1", false).await;

    session.submit("Actually, can you hear me?", true).await;
    assert_eq!(selected(&session), busy);
    assert!(session.snapshot().pending.is_none());
    assert_eq!(
        worker(&session, busy).history.first().unwrap().status,
        WorkerStatus::Cancelled
    );
    assert_eq!(count(&session), 2);

    // The correction took the place of the task in hand; what waited behind it runs next.
    wait_for(&session, |s| text(s, busy).as_deref() == Some("1+1 = 2")).await;
    assert_eq!(
        prompts(&session, busy),
        ["task history", "can you hear me?", "1+1"]
    );
}

#[tokio::test]
async fn correction_that_starts_nothing_still_runs_what_waits() {
    let (Fixture { session, .. }, clock) = closing();
    let busy = busy_assistant(&session).await;
    session.submit("1+1", false).await;
    assert_eq!(worker(&session, busy).queue.len(), 1);

    // "Actually" alone stops the task and starts nothing, so what waited runs now.
    session.submit("Actually", false).await;
    wait_for(&session, |s| text(s, busy).as_deref() == Some("1+1 = 2")).await;
    assert!(worker(&session, busy).queue.is_empty());
    assert_eq!(prompts(&session, busy), ["task history", "1+1"]);

    // Then the extra assistant closes by itself as usual.
    clock.advance(8).await;
    wait_until_closed(&session, 1).await;
    assert!(!ids(&session).contains(&busy));

    // With nothing waiting, an extra assistant stopped that way closes after the delay of a stopped task.
    let again = busy_assistant(&session).await;
    session.submit("Actually", false).await;
    assert!(!worker(&session, again).running);
    assert_eq!(worker(&session, again).status, WorkerStatus::Cancelled);
    clock.advance(11).await;
    assert_eq!(count(&session), 2);
    clock.advance(1).await;
    wait_until_closed(&session, 1).await;
    assert!(!ids(&session).contains(&again));
}

#[tokio::test]
async fn queued_request_keeps_the_reply_before_it_on_screen() {
    let Fixture { session, .. } = session();
    let busy = busy_assistant(&session).await;
    session
        .state()
        .fly(busy, &Action::point(0.5, 0.5, Some("Here")));
    let recording = "record a 3-second video of the animation";
    session.submit(recording, false).await;
    session.submit(recording, false).await;
    assert_eq!(worker(&session, busy).queue.len(), 2);

    // The task history stays on screen, with the pointer, while the first recording waits for its review.
    session.approve();
    wait_for(&session, |s| {
        worker(s, busy).title == recording && s.snapshot().pending.is_some()
    })
    .await;
    let w = worker(&session, busy);
    assert!(w.running);
    assert_eq!(pending_worker(&session), Some(busy));
    assert!(
        w.result.as_ref().unwrap().text.contains("HISTORY"),
        "The reply before stays until the next task has its own."
    );
    assert!(
        w.local_only_reply,
        "A private reply kept on screen never becomes the next request's context."
    );
    assert!(w.flight.is_some());
    assert_eq!(w.queue.len(), 1);

    // A correction runs at once; the second recording then starts with that answer still on screen.
    session.submit("Actually, 84*36", false).await;
    wait_for(&session, |s| {
        text(s, busy).as_deref() == Some("84*36 = 3024") && s.snapshot().pending.is_some()
    })
    .await;
    let w = worker(&session, busy);
    assert!(w.running);
    assert_eq!(w.title, recording);
    assert!(!w.local_only_reply);
    assert!(w.queue.is_empty());
    assert_eq!(
        prompts(&session, busy),
        ["task history", recording, "84*36", recording]
    );
    session.deny_review();
}

#[tokio::test]
async fn hearing_check_while_busy_answers_at_once() {
    let Fixture { session, .. } = session();
    let busy = busy_assistant(&session).await;
    session.submit("Can you hear me?", true).await;
    assert_eq!(status(&session), "Yes, I can hear you");
    session.submit("Can you hear me?", false).await;
    assert_eq!(status(&session), "I can read your message");
    assert_eq!(count(&session), 2);
    assert!(worker(&session, busy).queue.is_empty());
    assert!(worker(&session, busy).running);
    assert!(session.snapshot().pending.is_some());
}

// Parallel requests and the task list

#[tokio::test]
async fn explicit_parallel_requests_stop_at_three_assistants() {
    let Fixture { session, .. } = session();
    session.submit("Can you hear me?", false).await;
    session.submit("Meanwhile, can you hear me?", false).await;
    session.submit("In parallel, can you hear me?", false).await;
    assert_eq!(count(&session), 3);

    let held = ids(&session);
    for id in &held {
        session.state().team.worker_mut(*id).unwrap().running = true;
    }
    session.submit("Meanwhile, can you hear me?", false).await;
    assert_eq!(count(&session), 3);
    assert_eq!(status(&session), BUSY);

    // With no assistant free, the task list shows in the status instead of another panel.
    session.submit("List the current tasks", false).await;
    assert_eq!(count(&session), 3);
    assert!(status(&session).starts_with("CURRENT TASKS"));

    // At the limit, a finished extra assistant takes the next parallel request.
    // Like a new assistant, it keeps nothing of its earlier conversation: no draft-only plan.
    let third = held[2];
    {
        let mut s = session.state();
        let w = s.team.worker_mut(third).unwrap();
        w.running = false;
        w.plan.draft_only = true;
    }
    session.submit("Meanwhile, can you hear me?", false).await;
    assert_eq!(count(&session), 3);
    assert_eq!(selected(&session), third);
    let w = worker(&session, third);
    assert_eq!(w.history.len(), 2);
    assert_eq!(
        text(&session, third).as_deref(),
        Some("I can read your message")
    );
    assert_eq!(w.plan, crate::planning::intent::PlanContext::default());
}

#[tokio::test]
async fn parallel_request_at_the_limit_spares_an_assistant_in_use() {
    let Fixture { session, .. } = session();
    session.submit("Can you hear me?", false).await;
    session.submit("Meanwhile, can you hear me?", false).await;
    let older = selected(&session);
    session.submit("In parallel, can you hear me?", false).await;
    let newer = selected(&session);
    assert_eq!(count(&session), 3);

    // The pointer rests on the older one, so the next parallel request takes the other finished one.
    session.hover(older, true);
    session.submit("Meanwhile, 7*6", false).await;
    assert_eq!(selected(&session), newer);
    wait_for(&session, |s| text(s, newer).as_deref() == Some("7*6 = 42")).await;
    assert_eq!(
        text(&session, older).as_deref(),
        Some("I can read your message")
    );
    assert_eq!(count(&session), 3);

    // With every finished one in use, none is wiped: the request is refused.
    session.hover(newer, true);
    session.submit("In parallel, can you hear me?", false).await;
    assert_eq!(status(&session), BUSY);
    assert_eq!(selected(&session), newer);
    assert_eq!(worker(&session, older).history.len(), 1);
    assert_eq!(worker(&session, newer).history.len(), 2);
    assert_eq!(text(&session, newer).as_deref(), Some("7*6 = 42"));
    assert_eq!(count(&session), 3);
}

#[tokio::test]
async fn parallel_request_at_the_limit_never_takes_an_assistant_that_shows_something() {
    let Fixture { session, tools, .. } = session();
    session.submit("Can you hear me?", false).await;
    session.submit("Meanwhile, can you hear me?", false).await;
    let older = selected(&session);
    session.submit("In parallel, can you hear me?", false).await;
    let newer = selected(&session);

    // The older one shows a panel on the other screen; the newer one is selected with its field open.
    let mut side = SideDeskState::new(display("HDMI-A-1", 1440.0, false));
    side.is_open = true;
    session.state().side_desks.insert(older, side);
    session.expand();
    session.submit("Meanwhile, can you hear me?", true).await;
    assert_eq!(status(&session), BUSY);
    assert!(
        session.state().side_desks.contains_key(&older),
        "Nothing it shows elsewhere is taken away."
    );
    assert_eq!(worker(&session, older).history.len(), 1);
    assert_eq!(worker(&session, newer).history.len(), 1);
    assert_eq!(count(&session), 3);

    // Media it plays, the movie editor or live translation, and coaching on screen count the same way.
    session.state().side_desks.remove(&older);
    tools.live.lock().unwrap().push(older);
    session.submit("Meanwhile, can you hear me?", true).await;
    assert_eq!(status(&session), BUSY);
    tools.live.lock().unwrap().clear();
    coaching(&session, older);
    session.submit("Meanwhile, can you hear me?", true).await;
    assert_eq!(status(&session), BUSY);
    assert_eq!(worker(&session, older).history.len(), 1);
    session.state().annotations.dismiss_worker(older);

    // Once nothing shows, it takes the request like a new assistant.
    session.submit("Meanwhile, can you hear me?", true).await;
    assert_eq!(selected(&session), older);
    assert_eq!(worker(&session, older).history.len(), 2);
    assert_eq!(
        text(&session, older).as_deref(),
        Some("Yes, I can hear you")
    );
    assert_eq!(worker(&session, newer).history.len(), 1);
    assert_eq!(count(&session), 3);
}

#[tokio::test]
async fn task_list_reuses_one_report_assistant() {
    let Fixture { session, .. } = session();
    session.submit("Can you hear me?", false).await;
    session.submit("List the current tasks", false).await;
    assert_eq!(count(&session), 2);
    let report = selected(&session);
    assert_eq!(worker(&session, report).title, "Tasks");

    // Below the limit, where another assistant could still open, the list updates its own.
    session.submit("List the current tasks", false).await;
    assert_eq!(
        count(&session),
        2,
        "The task list updates its assistant instead of opening another."
    );
    assert_eq!(selected(&session), report);
    assert!(worker(&session, report).local_only_reply);

    // The task history shows in the same assistant after its review.
    session.submit("Show my task history", false).await;
    wait(&session, |s| s.pending.is_some()).await;
    assert_eq!(pending_worker(&session), Some(report));
    assert_eq!(count(&session), 2);
    session.approve();
    wait_for(&session, |s| {
        text(s, report).is_some_and(|t| t.contains("HISTORY"))
    })
    .await;
    assert!(worker(&session, report).local_only_reply);
    assert_eq!(count(&session), 2);

    // After a stopped task the report counts as finished again, without the target of that task.
    session.submit("Show my task history", false).await;
    wait(&session, |s| s.pending.is_some()).await;
    assert_eq!(pending_worker(&session), Some(report));
    assert_eq!(count(&session), 2);
    session.deny_review();
    assert_eq!(worker(&session, report).status, WorkerStatus::Cancelled);
    session.submit("List the current tasks", false).await;
    assert_eq!(selected(&session), report);
    let w = worker(&session, report);
    assert_eq!(w.title, "Tasks");
    assert_eq!(w.status, WorkerStatus::Idle);
    assert!(w.correction_target.is_none());
    assert_eq!(count(&session), 2);
}

#[tokio::test]
async fn task_list_at_the_limit_updates_its_own_assistant() {
    let Fixture { session, .. } = session();
    session.submit("Can you hear me?", false).await;
    session.submit("Meanwhile, can you hear me?", false).await;
    let older = selected(&session);
    session.submit("List the current tasks", false).await;
    assert_eq!(count(&session), 3);
    let report = selected(&session);
    assert_ne!(report, older);

    // At the limit the older finished assistant would be the one to reuse,
    // but the list and the task history stay in the report assistant.
    session.submit("List the current tasks", false).await;
    assert_eq!(count(&session), 3);
    assert_eq!(selected(&session), report);
    session.submit("Show my task history", false).await;
    wait(&session, |s| s.pending.is_some()).await;
    assert_eq!(pending_worker(&session), Some(report));
    assert_eq!(count(&session), 3);
    assert_eq!(
        text(&session, older).as_deref(),
        Some("I can read your message")
    );
    assert_eq!(worker(&session, older).history.len(), 1);
    session.deny_review();
}

// Extra assistants close by themselves

#[test]
fn close_delay_follows_the_reply() {
    let s = Duration::from_secs;
    assert_eq!(Session::close_delay(0, false), s(8));
    assert_eq!(Session::close_delay(200, false), s(15));
    assert_eq!(Session::close_delay(2000, false), s(30));
    assert_eq!(Session::close_delay(0, true), s(12));
    assert_eq!(Session::close_delay(500, true), s(30));
}

#[tokio::test]
async fn finished_extra_assistant_closes_after_its_delay() {
    let (Fixture { session, .. }, clock) = closing();
    session.submit("Can you hear me?", false).await;
    let primary = selected(&session);
    session.submit("Meanwhile, 7*6", false).await;
    let extra = selected(&session);
    assert_ne!(extra, primary);
    wait_for(&session, |s| text(s, extra).as_deref() == Some("7*6 = 42")).await;

    // A short reply keeps it the shortest time, 8 seconds.
    clock.advance(7).await;
    assert_eq!(count(&session), 2);
    clock.advance(1).await;
    wait_until_closed(&session, 1).await;
    assert_eq!(ids(&session), [primary]);

    // Closing archives its history, so the task history still lists it.
    session.submit("Show my task history", false).await;
    wait(&session, |s| s.pending.is_some()).await;
    session.approve();
    wait_for(&session, |s| {
        s.current().result.is_some_and(|r| r.text.contains("7*6"))
    })
    .await;
}

#[tokio::test]
async fn hover_keeps_a_finished_assistant_open() {
    let (Fixture { session, .. }, clock) = closing();
    session.submit("Can you hear me?", false).await;
    session.submit("Meanwhile, can you hear me?", false).await;
    let extra = selected(&session);

    session.hover(extra, true);
    clock.advance(30).await;
    assert_eq!(count(&session), 2, "It never closes under the pointer.");
    session.hover(extra, false);
    clock.advance(2).await;
    assert_eq!(
        count(&session),
        2,
        "It stays a few seconds after the pointer leaves."
    );
    clock.advance(1).await;
    wait_until_closed(&session, 1).await;
}

#[tokio::test]
async fn hover_that_outlives_the_pointer_still_lets_it_close() {
    let (Fixture { session, .. }, clock) = closing();
    session.submit("Can you hear me?", false).await;
    session.submit("Meanwhile, can you hear me?", false).await;
    let extra = selected(&session);

    // The panel moved or hid under the pointer, so no hover end came.
    session.hover(extra, true);
    session.set_pointer_over(Arc::new(|_| Some(false)));
    clock.advance(8).await;
    assert_eq!(
        count(&session),
        2,
        "It counts as just left, so it stays a few seconds more."
    );
    assert!(!worker(&session, extra).hovered);
    clock.advance(3).await;
    wait_until_closed(&session, 1).await;
}

#[tokio::test]
async fn panel_under_a_resting_pointer_stays_open() {
    let (Fixture { session, .. }, clock) = closing();
    session.submit("Can you hear me?", false).await;
    session.submit("Meanwhile, can you hear me?", false).await;
    let extra = selected(&session);

    // The panel appeared under the pointer, so no hover start came.
    let resting = Arc::new(Mutex::new(true));
    let over = resting.clone();
    session.set_pointer_over(Arc::new(move |id| {
        Some(id == extra && *over.lock().unwrap())
    }));
    clock.advance(30).await;
    assert_eq!(count(&session), 2, "It never closes under the pointer.");
    *resting.lock().unwrap() = false;
    clock.advance(3).await;
    assert_eq!(
        count(&session),
        2,
        "It stays a few seconds after the pointer leaves."
    );
    clock.advance(3).await;
    wait_until_closed(&session, 1).await;
}

/// Opens a finished extra assistant and gives it something that shows outside its panel. It outlives its
/// delay while that lasts, and closes at the next check, at most three seconds later, once it ends.
async fn check_stays_open(
    session: &Session,
    clock: &HandClock,
    show: impl Fn(Uuid),
    end: impl Fn(Uuid),
) {
    session.submit("Meanwhile, can you hear me?", false).await;
    let extra = selected(session);
    assert_ne!(ids(session)[0], extra);
    show(extra);
    clock.advance(30).await;
    assert!(
        ids(session).contains(&extra),
        "Closing it would take that away."
    );
    end(extra);
    clock.advance(2).await;
    assert!(ids(session).contains(&extra));
    clock.advance(1).await;
    wait_until_closed(session, 1).await;
}

#[tokio::test]
async fn output_elsewhere_keeps_a_finished_assistant_open() {
    let (Fixture { session, tools, .. }, clock) = closing();
    session.submit("Can you hear me?", false).await;
    let primary = selected(&session);

    // A panel it put on the other screen, until the person closes that panel.
    check_stays_open(
        &session,
        &clock,
        |id| {
            let mut side = SideDeskState::new(display("HDMI-A-1", 1440.0, false));
            side.is_open = true;
            session.state().side_desks.insert(id, side);
        },
        |id| {
            if let Some(side) = session.state().side_desks.get_mut(&id) {
                side.is_open = false;
            }
        },
    )
    .await;

    // Music it plays, the movie editor or live translation, until it ends.
    check_stays_open(
        &session,
        &clock,
        |id| tools.live.lock().unwrap().push(id),
        |_| tools.live.lock().unwrap().clear(),
    )
    .await;

    // Coaching it shows on screen, until the person dismisses its reply.
    check_stays_open(
        &session,
        &clock,
        |id| coaching(&session, id),
        |id| session.dismiss_reply(id),
    )
    .await;

    assert_eq!(ids(&session), [primary]);
}

#[tokio::test]
async fn coaching_kept_for_a_queued_request_goes_with_its_reply() {
    let (Fixture { session, .. }, clock) = closing();
    let busy = busy_assistant(&session).await;

    // Coaching that the task in hand shows, as finding a control does, stays while the next request runs,
    // and goes once that request has its own reply. It would otherwise keep the assistant open.
    coaching(&session, busy);
    session.submit("84*36", false).await;
    session.approve();
    wait_for(&session, |s| {
        text(s, busy).as_deref() == Some("84*36 = 3024")
    })
    .await;
    assert!(session.state().annotations.for_worker(busy).is_empty());
    clock.advance(8).await;
    wait_until_closed(&session, 1).await;
    assert!(!ids(&session).contains(&busy));
}

#[tokio::test]
async fn closing_by_itself_leaves_the_rest_alone() {
    let (Fixture { session, .. }, clock) = closing();
    session.submit("Can you hear me?", false).await;
    let primary = selected(&session);
    session.submit("Meanwhile, can you hear me?", false).await;
    let busy = selected(&session);
    session.state().team.worker_mut(busy).unwrap().running = true;
    session.submit("In parallel, can you hear me?", false).await;
    let finished = selected(&session);

    // A status from something else stays, and the selection goes to the first assistant that is free,
    // not to the busy one, so the next request runs at once.
    session.state().status = "Saved · Dismiss the reply when I clap".into();
    clock.advance(8).await;
    wait_until_closed(&session, 2).await;
    assert!(!ids(&session).contains(&finished));
    assert!(ids(&session).contains(&busy));
    assert_eq!(selected(&session), primary);
    assert_eq!(status(&session), "Saved · Dismiss the reply when I clap");

    // Its own error goes with it.
    session.submit("Meanwhile, can you hear me?", false).await;
    let failed = selected(&session);
    session.state().team.worker_mut(failed).unwrap().error =
        Some("Couldn’t find that window.".into());
    session.state().status = "Couldn’t find that window.".into();
    clock.advance(8).await;
    wait_until_closed(&session, 2).await;
    assert!(!ids(&session).contains(&failed));
    assert_eq!(status(&session), "");
    assert_eq!(selected(&session), primary);
}

#[tokio::test]
async fn click_on_the_mark_keeps_a_finished_assistant_open() {
    let (Fixture { session, .. }, clock) = closing();
    session.submit("Can you hear me?", false).await;
    session.submit("Meanwhile, can you hear me?", false).await;
    let clicked = selected(&session);
    session.submit("In parallel, can you hear me?", false).await;
    let other = selected(&session);
    assert_ne!(other, clicked);

    session.keep_open(clicked);
    clock.advance(8).await;
    wait_until_closed(&session, 2).await;
    assert!(
        !ids(&session).contains(&other),
        "Without a click it closes after its delay."
    );
    clock.advance(60).await;
    assert_eq!(count(&session), 2);
    assert!(ids(&session).contains(&clicked));
}

#[tokio::test]
async fn open_command_field_keeps_the_selected_assistant_open() {
    let (Fixture { session, .. }, clock) = closing();
    session.submit("Can you hear me?", false).await;
    session.submit("Meanwhile, can you hear me?", false).await;
    let extra = selected(&session);

    // The shortcut opens the field before anything is typed.
    session.expand();
    clock.advance(30).await;
    assert_eq!(count(&session), 2);
    session.fold();
    clock.advance(3).await;
    wait_until_closed(&session, 1).await;
    assert!(!ids(&session).contains(&extra));
}

#[tokio::test]
async fn new_task_and_review_keep_an_assistant_open() {
    let (Fixture { session, .. }, clock) = closing();
    session.submit("Can you hear me?", false).await;
    session.submit("Meanwhile, can you hear me?", false).await;
    let extra = selected(&session);

    // A new task that ends before the first deadline counts its delay from its own end.
    clock.advance(5).await;
    session.submit("Can you hear me?", false).await;
    assert_eq!(worker(&session, extra).history.len(), 2);
    clock.advance(4).await;
    assert_eq!(
        count(&session),
        2,
        "It outlives the deadline of the task before."
    );

    // A new task cancels the pending close, and its review keeps the assistant open.
    session
        .submit("record a 3-second video of the animation", false)
        .await;
    wait(&session, |s| s.pending.is_some()).await;
    assert_eq!(pending_worker(&session), Some(extra));
    clock.advance(60).await;
    assert_eq!(count(&session), 2);

    // Once stopped, it stays at least 12 seconds.
    session.deny_review();
    settle().await;
    clock.advance(11).await;
    assert_eq!(count(&session), 2);
    clock.advance(1).await;
    wait_until_closed(&session, 1).await;
    assert!(!ids(&session).contains(&extra));
}

#[tokio::test]
async fn primary_and_last_assistant_never_close_by_themselves() {
    let (Fixture { session, .. }, clock) = closing();
    session.submit("Can you hear me?", false).await;
    let primary = selected(&session);
    clock.advance(120).await;
    assert_eq!(count(&session), 1);

    // The first assistant finishes a task while another is open, and stays.
    session.submit("Meanwhile, can you hear me?", false).await;
    let extra = selected(&session);
    session.hover(extra, true);
    session.select(primary);
    session.submit("Can you hear me?", false).await;
    assert_eq!(worker(&session, primary).history.len(), 2);
    assert!(!worker(&session, primary).running);
    clock.advance(60).await;
    assert_eq!(count(&session), 2);
    assert_eq!(ids(&session)[0], primary);

    // Closing the first with × makes the extra the first, and as the last one left it stays too.
    session.hover(extra, false);
    session.remove(primary);
    clock.advance(120).await;
    assert_eq!(ids(&session), [extra]);
}
