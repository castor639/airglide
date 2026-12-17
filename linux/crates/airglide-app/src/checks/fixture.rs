//! The window the checks act on (Windows checks use their own WPF fixture window): a small GTK4
//! app started as `airglide --check-fixture <title>`, so it is another process with its own
//! accessibility tree, exactly like an app the person uses. It prints what happens to it on
//! stdout, one line each: `ready`, `area <x> <y> <w> <h>`, `clicked File`, `text <words>` and
//! `pointer <x> <y>` (relative to the green area).

use std::cell::Cell;
use std::io::Write;
use std::process::{ExitCode, Stdio};
use std::rc::Rc;
use std::time::Duration;

use airglide_core::traits::{LogicalPoint, LogicalRect, WindowInfo};
use anyhow::{Context, Result, bail};
use gtk4::prelude::*;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc;

use super::Desk;

pub const APP_ID: &str = "io.github.castor639.airglide.fixture";
/// The area's color, pure green so a screenshot finds it.
pub const GREEN: [u8; 3] = [0, 255, 0];

fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

fn rect(bounds: &gtk4::graphene::Rect) -> String {
    format!(
        "{:.0} {:.0} {:.0} {:.0}",
        bounds.x(),
        bounds.y(),
        bounds.width(),
        bounds.height()
    )
}

/// `airglide --check-fixture <title>`: shows the window until it is closed or killed.
pub fn run(title: String) -> ExitCode {
    let app = gtk4::Application::builder()
        .application_id(APP_ID)
        .flags(gtk4::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_activate(move |app| {
        let column = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        let button = gtk4::Button::with_label("File");
        button.connect_clicked(|_| say("clicked File"));
        let entry = gtk4::Entry::new();
        entry.connect_changed(|entry| say(&format!("text {}", entry.text())));
        let area = gtk4::DrawingArea::new();
        area.set_vexpand(true);
        area.set_hexpand(true);
        let window = gtk4::ApplicationWindow::builder()
            .application(app)
            .title(&title)
            .default_width(480)
            .default_height(360)
            // No client-side title bar or shadow, so the window's place is its content's place.
            .decorated(false)
            .build();
        let drawn = Rc::new(Cell::new(false));
        let (shown, root, file) = (drawn.clone(), window.clone(), button.clone());
        area.set_draw_func(move |area, cr, _, _| {
            cr.set_source_rgb(0.0, 1.0, 0.0);
            let _ = cr.paint();
            if !shown.replace(true)
                && let Some(bounds) = area.compute_bounds(&root)
            {
                say(&format!("area {}", rect(&bounds)));
                if let Some(bounds) = file.compute_bounds(&root) {
                    say(&format!("button {}", rect(&bounds)));
                }
                say("ready");
            }
        });
        let motion = gtk4::EventControllerMotion::new();
        motion.connect_motion(|_, x, y| say(&format!("pointer {x:.0} {y:.0}")));
        area.add_controller(motion);
        column.append(&button);
        column.append(&entry);
        column.append(&area);
        window.set_child(Some(&column));
        window.connect_is_active_notify(|window| say(&format!("active {}", window.is_active())));
        window.present();
        entry.grab_focus();
    });
    let argv0 = std::env::args().next().unwrap_or_else(|| "airglide".into());
    app.run_with_args(&[argv0]).into()
}

/// A fixture window the checks started; dropping it ends the process.
pub struct Fixture {
    child: tokio::process::Child,
    lines: mpsc::UnboundedReceiver<String>,
    pub pid: i32,
    /// The window has keyboard focus, as it last reported.
    active: bool,
    /// The green area relative to the window.
    pub area: LogicalRect,
    /// The File button relative to the window.
    pub button: LogicalRect,
}

impl Fixture {
    /// Starts a fixture and waits until it has drawn and the compositor lists its window.
    pub async fn open(desk: &Desk, title: &str) -> Result<Self> {
        let exe = std::env::current_exe()?;
        let mut child = tokio::process::Command::new(exe)
            .args(["--check-fixture", title])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .context("The fixture window did not start")?;
        let pid = child.id().context("The fixture exited at once")? as i32;
        let stdout = child.stdout.take().context("no fixture output")?;
        let (tx, lines) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut fixture = Self {
            child,
            lines,
            pid,
            active: false,
            area: LogicalRect::ZERO,
            button: LogicalRect::ZERO,
        };
        fixture.area = fixture
            .expect(
                |line| line.strip_prefix("area ").and_then(parse_rect),
                Duration::from_secs(15),
            )
            .await
            .context("The fixture window never drew")?;
        fixture.button = fixture
            .expect(
                |line| line.strip_prefix("button ").and_then(parse_rect),
                Duration::from_secs(5),
            )
            .await?;
        fixture
            .expect(
                |line| (line == "ready").then_some(()),
                Duration::from_secs(5),
            )
            .await?;
        let listed = until_async(
            || async { fixture.window(desk).await.is_some() },
            Duration::from_secs(10),
        )
        .await;
        if !listed {
            bail!("The compositor never listed the fixture window “{title}”");
        }
        Ok(fixture)
    }

    /// The fixture's window as the compositor reports it.
    pub async fn window(&self, desk: &Desk) -> Option<WindowInfo> {
        desk.desktop
            .windows(None)
            .await
            .ok()?
            .into_iter()
            .find(|w| w.pid == self.pid)
    }

    /// The middle of a part of the window (`area` or `button`) in global logical pixels.
    pub async fn center_of(&self, desk: &Desk, part: LogicalRect) -> Result<LogicalPoint> {
        let window = self
            .window(desk)
            .await
            .context("The fixture window is gone")?;
        Ok(LogicalPoint::new(
            window.bounds.x + part.mid_x(),
            window.bounds.y + part.mid_y(),
        ))
    }

    /// Waits for a line `pick` accepts, dropping the ones before it.
    pub async fn expect<T>(
        &mut self,
        pick: impl Fn(&str) -> Option<T>,
        timeout: Duration,
    ) -> Result<T> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            match tokio::time::timeout_at(deadline, self.lines.recv()).await {
                Ok(Some(line)) => {
                    match line.as_str() {
                        "active true" => self.active = true,
                        "active false" => self.active = false,
                        _ => {}
                    }
                    if let Some(found) = pick(&line) {
                        return Ok(found);
                    }
                }
                Ok(None) => bail!("The fixture window closed"),
                Err(_) => bail!("The fixture did not report in time"),
            }
        }
    }

    /// The lines it printed so far.
    pub fn drain(&mut self) -> Vec<String> {
        let lines: Vec<String> = std::iter::from_fn(|| self.lines.try_recv().ok()).collect();
        for line in &lines {
            match line.as_str() {
                "active true" => self.active = true,
                "active false" => self.active = false,
                _ => {}
            }
        }
        lines
    }

    /// Waits until the window has keyboard focus: the compositor focusing it is not yet the
    /// window receiving keys.
    pub async fn until_active(&mut self) -> bool {
        self.drain();
        self.active
            || self
                .expect(
                    |line| (line == "active true").then_some(()),
                    Duration::from_secs(5),
                )
                .await
                .is_ok()
    }

    pub async fn close(mut self) {
        let _ = self.child.start_kill();
        let _ = tokio::time::timeout(Duration::from_secs(5), self.child.wait()).await;
    }
}

/// [`until`] for a condition that has to ask the desktop.
pub async fn until_async<F: Future<Output = bool>>(
    mut ready: impl FnMut() -> F,
    timeout: Duration,
) -> bool {
    let start = std::time::Instant::now();
    loop {
        if ready().await {
            return true;
        }
        if start.elapsed() >= timeout {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn parse_rect(text: &str) -> Option<LogicalRect> {
    let numbers: Vec<f64> = text.split(' ').filter_map(|n| n.parse().ok()).collect();
    match numbers[..] {
        [x, y, width, height] => Some(LogicalRect::new(x, y, width, height)),
        _ => None,
    }
}
