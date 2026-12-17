//! Checks that need a real desktop (Windows `Checks.cs`): windows, focus, AT-SPI, capture,
//! input, the model client over a loopback socket and the tools, run inside the app with
//! `airglide --test <report> [--animate] [--recordable]`. Debug builds only.
//!
//! A check is an `async fn(Rc<Desk>) -> Result<()>` in the file of its group, listed in
//! [`SUITE`]. It reports each result with [`check`], says why it could not run with [`skip`],
//! and closes every window and process it opens. Checks run one after another on the GTK
//! thread, in the order of their names. `AIRGLIDE_CHECKS=focus` runs only the checks whose
//! name contains `focus`.

mod base;
mod capture;
mod file_reveal;
pub mod fixture;
mod focus;
mod heard;
mod loopback;
mod microphone;
mod model_reply;
mod placement;
mod playback;
mod pointer;
mod setup;
mod timing;
mod visual;

use std::future::Future;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use airglide_core::BackendResult;
use airglide_core::session::Session;
use airglide_core::traits::{
    AccessibilityBackend, AppLauncher, AppResolution, AppTarget, DesktopBackend, DisplayInfo,
    InputInjector, PermissionBackend, Pid, ScreenCaptureBackend, SecretVault, SessionKind,
    UiSnapshot,
};
use airglide_ui::AirglideUiController;
use anyhow::{Result, bail};

/// What `--test` asks for.
#[derive(Debug, Clone)]
pub struct Options {
    /// The checks' own folder for settings and files, removed when they end.
    pub home: PathBuf,
    /// Animations run at their real pace; otherwise motion is reduced so the run is quick.
    /// (`--recordable` is accepted as on Windows and changes nothing: Linux never leaves
    /// Airglide's windows out of screenshots yet.)
    pub animate: bool,
}

/// The running app as the checks see it. The session keeps its settings in `home` and its
/// keys in memory; only [`base`] touches the Secret Service, with a fixture key it removes.
pub struct Desk {
    pub session: Session,
    pub kind: SessionKind,
    pub desktop: Arc<dyn DesktopBackend>,
    pub capture: Arc<dyn ScreenCaptureBackend>,
    pub accessibility: Arc<dyn AccessibilityBackend>,
    pub input: Arc<dyn InputInjector>,
    pub permissions: Arc<dyn PermissionBackend>,
    pub secret_service: Arc<dyn SecretVault>,
    pub controller: AirglideUiController,
    pub home: PathBuf,
}

type CheckFn = fn(Rc<Desk>) -> Pin<Box<dyn Future<Output = Result<()>>>>;

macro_rules! suite {
    ($($group:ident :: $name:ident),* $(,)?) => {
        &[$((concat!(stringify!($group), "::", stringify!($name)), |desk| Box::pin($group::$name(desk)))),*]
    };
}

/// Every check, by group. A feature adds its check here and beside its group's others.
const SUITE: &[(&str, CheckFn)] = suite![
    base::the_secret_service_keeps_and_removes_a_key,
    base::named_controls_are_found_through_at_spi,
    capture::a_screenshot_shows_the_window_at_its_place,
    file_reveal::show_my_files_selects_the_newest_file,
    focus::a_listed_shortcut_reaches_the_app_and_is_refused_for_another_window,
    focus::activating_a_window_brings_it_to_the_front,
    focus::the_fixture_window_is_listed_where_it_is,
    focus::typed_text_reaches_the_window_in_front,
    heard::a_hearing_check_is_answered_as_heard_or_read,
    microphone::the_microphone_delivers_audio_or_is_skipped,
    microphone::the_microphone_button_says_what_is_missing,
    model_reply::a_model_reply_over_a_loopback_socket_is_shown,
    model_reply::a_refused_request_names_the_provider_without_raw_json,
    model_reply::a_slow_model_can_be_stopped,
    model_reply::a_model_that_takes_no_pictures_is_asked_again_without_the_screen,
    placement::each_display_has_a_place_and_one_is_main,
    placement::the_mark_is_on_screen_after_launch,
    playback::a_selected_sound_file_plays_and_pauses,
    pointer::a_click_lands_on_the_button_under_the_pointer,
    pointer::the_pointer_moves_to_the_middle_of_a_window,
    setup::every_permission_gate_answers_twice_the_same,
    setup::settings_opens_and_closes,
    timing::a_timed_run_writes_each_mark_in_order,
    visual::a_chart_the_model_asks_for_is_drawn_and_revised,
    visual::a_clock_is_saved_as_svg,
    visual::a_clock_opens_in_its_own_window_and_changes_there,
    visual::a_diagram_opens_when_started_and_changes_in_the_same_window,
    visual::the_calculator_answers_locally,
];

static REPORT: Mutex<Option<PathBuf>> = Mutex::new(None);

fn append(line: &str) {
    let path = REPORT.lock().unwrap_or_else(|p| p.into_inner()).clone();
    if let Some(path) = path {
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .and_then(|mut file| writeln!(file, "{line}"));
    }
}

/// Records what was proven, or fails the check with it.
pub fn check(condition: bool, message: impl AsRef<str>) -> Result<()> {
    if !condition {
        bail!("{}", message.as_ref());
    }
    append(&format!("PASS  {}", message.as_ref()));
    Ok(())
}

/// Records that a check could not run here, for example without a microphone.
pub fn skip(reason: impl AsRef<str>) {
    append(&format!("SKIP  {}", reason.as_ref()));
}

/// A measurement line for the report.
pub fn note(line: impl AsRef<str>) {
    append(line.as_ref());
}

/// Waits for a state reached after a transition, without assuming how long it takes.
pub async fn until(mut ready: impl FnMut() -> bool, timeout: Duration) -> bool {
    let start = Instant::now();
    while !ready() && start.elapsed() < timeout {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    ready()
}

/// Airglide's own windows on screen with this title. The compositor's list leaves Airglide's
/// windows out, so GTK's list of toplevels is read instead.
pub fn own_windows(title: &str) -> Vec<gtk4::Window> {
    use gtk4::prelude::*;
    gtk4::Window::list_toplevels()
        .into_iter()
        .filter_map(|w| w.downcast::<gtk4::Window>().ok())
        .filter(|w| w.is_visible() && w.title().as_deref() == Some(title))
        .collect()
}

/// [`own_windows`] once at least one shows, or after five seconds.
pub async fn until_own_window(title: &str) -> Vec<gtk4::Window> {
    until(|| !own_windows(title).is_empty(), Duration::from_secs(5)).await;
    own_windows(title)
}

impl Desk {
    pub async fn main_display(&self) -> Result<DisplayInfo> {
        let displays = self.desktop.displays().await?;
        displays
            .iter()
            .find(|d| d.is_main)
            .or(displays.first())
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("The compositor reports no display"))
    }

    /// Submits typed or spoken words and waits until the session is idle again, allowing every
    /// review once on the way. Returns the snapshot it ended with.
    pub async fn ask(&self, words: &str, spoken: bool) -> UiSnapshot {
        // Submitting returns once the request has started its task (or was handled at once).
        let submitted = tokio::spawn(self.session.submit(words, spoken));
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(60) {
            let snapshot = self.session.snapshot();
            if snapshot.pending.is_some() {
                self.session.approve();
            } else if submitted.is_finished()
                && !snapshot.workers.iter().any(|w| w.running)
                && snapshot.pending.is_none()
            {
                return snapshot;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        self.session.snapshot()
    }

    /// The reply of the selected assistant.
    pub fn reply(&self) -> String {
        self.session
            .current()
            .result
            .map(|r| r.text)
            .unwrap_or_default()
    }

    /// Starts every check with no assistant, reply or review left from the one before.
    pub fn reset(&self) {
        self.session.stop();
        self.session.set_launch_settings(None);
    }
}

/// Runs the suite and returns the exit code: 0 only when every selected check passed.
pub async fn run(desk: Rc<Desk>) -> u8 {
    let start = Instant::now();
    let mut ran = 0;
    let selected = std::env::var("AIRGLIDE_CHECKS").unwrap_or_default();
    for (name, check) in SUITE
        .iter()
        .filter(|(name, _)| name.contains(selected.as_str()))
    {
        desk.reset();
        let outcome = tokio::time::timeout(Duration::from_secs(180), check(desk.clone())).await;
        let failure = match outcome {
            Ok(Ok(())) => None,
            Ok(Err(error)) => Some(format!("{error:#}")),
            // A check that hangs fails after three minutes instead of holding the whole run.
            Err(_) => Some("The check did not finish within three minutes.".into()),
        };
        if let Some(failure) = failure {
            append(&format!("FAIL {name} · {failure}"));
            return 1;
        }
        ran += 1;
    }
    desk.reset();
    append(&format!(
        "Ran {ran} marked checks in {:.1} s.",
        start.elapsed().as_secs_f64()
    ));
    append("All selected checks passed.");
    0
}

/// Starts the report: its header line, and the checks' own folder for settings and files.
pub fn begin(report: &Path, kind: SessionKind) -> std::io::Result<PathBuf> {
    *REPORT.lock().unwrap_or_else(|p| p.into_inner()) = Some(std::path::absolute(report)?);
    let os = std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .map(|r| format!("Linux {}", r.trim()))
        .unwrap_or_else(|_| "Linux".into());
    std::fs::write(
        report,
        format!(
            "Airglide  ·  {os} ({})  ·  {}\n",
            kind.title(),
            chrono::Utc::now().format("%Y-%m-%d %H:%M:%SZ")
        ),
    )?;
    let home = std::env::temp_dir().join(format!(
        "airglide-checks-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    ));
    std::fs::create_dir_all(&home)?;
    Ok(home)
}

/// What the tools open with during the checks: results are "opened" without starting a
/// viewer, so no app the checks did not start comes forward; everything else, revealing in the
/// file manager included, goes to the real launcher.
pub struct QuietLauncher(pub Arc<dyn AppLauncher>);

#[async_trait::async_trait]
impl AppLauncher for QuietLauncher {
    async fn installed_apps(&self) -> BackendResult<Vec<AppTarget>> {
        self.0.installed_apps().await
    }
    async fn resolve(&self, prompt: &str) -> BackendResult<AppResolution> {
        self.0.resolve(prompt).await
    }
    async fn open(&self, target: &AppTarget, display: &DisplayInfo) -> BackendResult<Pid> {
        self.0.open(target, display).await
    }
    async fn open_uri(&self, _uri_or_path: &str, _app: Option<&AppTarget>) -> BackendResult<()> {
        Ok(())
    }
    async fn reveal(&self, path: &Path) -> BackendResult<()> {
        self.0.reveal(path).await
    }
}

/// The run could not start, for example because Airglide already runs.
pub fn refuse(message: &str) {
    append(&format!("FAIL {message}"));
}
