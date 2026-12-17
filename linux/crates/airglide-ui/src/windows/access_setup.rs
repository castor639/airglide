//! Permissions window (`AccessSetup.swift`): what Airglide can do now, a button per
//! permission, a guided "Set up all", the automatic-actions switch and the first-run flag.
//! Linux has no single privacy database, so each row probes the desktop piece behind it
//! (screen capture, AT-SPI, input injection, PipeWire, whisper.cpp, the Secret Service).

use std::cell::RefCell;
use std::rc::Rc;

use airglide_core::presentation::permissions::{
    PermissionKind, PermissionReport, PermissionStatus, PermissionsState,
};
use gdk4::prelude::*;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::widgets::GlideMarkWidget;

/// The Hyprland drop-in shipped in `packaging/`, so the copy here never drifts from it.
pub const HYPRLAND_SNIPPET: &str = include_str!("../../../../packaging/hyprland-airglide.conf");

/// Distro package installation commands for optional Linux helpers.
pub const DISTRO_INSTALL_TIPS: &str = r#"Arch:
  sudo pacman -S grim wtype wl-clipboard at-spi2-core espeak-ng ffmpeg

Fedora:
  sudo dnf install grim wtype wl-clipboard at-spi2-core espeak-ng ffmpeg

Debian / Ubuntu:
  sudo apt install grim wtype wl-clipboard at-spi2-core espeak-ng ffmpeg"#;

/// Hands the fresh report back once a request has finished.
pub type RequestDone = Box<dyn FnOnce(PermissionReport)>;

/// Callbacks wired by `airglide-app`, which owns the permission backend.
#[derive(Clone, Default)]
pub struct AccessCallbacks {
    /// Re-probes everything; the result arrives through `update_report`.
    pub on_refresh: Option<Rc<dyn Fn()>>,
    /// Requests one permission (portal dialog or re-probe), then calls back with a new report.
    pub on_request: Option<Rc<dyn Fn(PermissionKind, RequestDone)>>,
    pub on_open_settings: Option<Rc<dyn Fn(PermissionKind)>>,
    /// The "Run desktop actions without asking each time" switch (`automaticDesktopActions`).
    pub on_automatic: Option<Rc<dyn Fn(bool)>>,
    /// Continue or Skip: the first-run setup is finished (`finishedAccessSetup`).
    pub on_finish: Option<Rc<dyn Fn()>>,
}

/// The sections of the window, each with its permissions (`AccessSetup.body`).
const SECTIONS: [(&str, &str, &[PermissionKind]); 3] = [
    (
        "Desktop visibility and control",
        "Granted separately by your desktop, its portals and installed tools.",
        &[
            PermissionKind::ScreenRecording,
            PermissionKind::Accessibility,
            PermissionKind::InputControl,
        ],
    ),
    (
        "Voice input (optional)",
        "Skip voice to use typed prompts immediately.",
        &[
            PermissionKind::Microphone,
            PermissionKind::SpeechRecognition,
        ],
    ),
    (
        "Keys and helpers (optional)",
        "Typed prompts work without these.",
        &[
            PermissionKind::SecretService,
            PermissionKind::Clipboard,
            PermissionKind::TakeoverProbe,
        ],
    ),
];

struct Widgets {
    summary: gtk4::Label,
    session: gtk4::Label,
    setup_all: gtk4::Button,
    groups: Vec<(adw::PreferencesGroup, RefCell<Vec<adw::ActionRow>>)>,
    waiting: gtk4::Label,
    status: gtk4::Label,
    automatic: adw::SwitchRow,
    skip: gtk4::Button,
}

/// The Permissions window.
#[derive(Clone)]
pub struct AccessSetupWindow {
    window: adw::ApplicationWindow,
    state: Rc<RefCell<PermissionsState>>,
    ui: Rc<Widgets>,
    callbacks: Rc<RefCell<AccessCallbacks>>,
}

impl AccessSetupWindow {
    pub fn new(
        app: &adw::Application,
        initial_report: PermissionReport,
        callbacks: AccessCallbacks,
    ) -> Self {
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Airglide Permissions")
            .default_width(640)
            .default_height(720)
            .hide_on_close(true)
            .build();
        let page = adw::PreferencesPage::new();

        // Header: mark, title and "Set up all".
        let hero = gtk4::Box::new(gtk4::Orientation::Horizontal, 14);
        let mark = GlideMarkWidget::new(56, true, 0.0);
        hero.append(mark.widget());
        let titles = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        titles.set_hexpand(true);
        let title = label("Set up Airglide");
        title.add_css_class("title-1");
        titles.append(&title);
        let subtitle =
            label("Grant only what you need now, or skip and continue with typed commands.");
        subtitle.add_css_class("dim-label");
        titles.append(&subtitle);
        let session = label("");
        session.add_css_class("caption");
        session.add_css_class("dim-label");
        titles.append(&session);
        hero.append(&titles);
        let setup_all = gtk4::Button::with_label("Set up all");
        setup_all.set_valign(gtk4::Align::Center);
        hero.append(&setup_all);
        let hero_group = adw::PreferencesGroup::new();
        hero_group.add(&hero);
        let summary = label("");
        summary.add_css_class("card");
        summary.set_margin_top(12);
        hero_group.add(&summary);
        page.add(&hero_group);

        let mut groups = vec![];
        for (title, subtitle, _) in SECTIONS {
            let group = adw::PreferencesGroup::builder()
                .title(title)
                .description(subtitle)
                .build();
            page.add(&group);
            groups.push((group, RefCell::new(vec![])));
        }

        let progress = adw::PreferencesGroup::new();
        let waiting = label("Enable Airglide in Settings, then return here.");
        waiting.add_css_class("card");
        waiting.set_visible(false);
        progress.add(&waiting);
        let status = label("");
        status.add_css_class("dim-label");
        status.set_visible(false);
        progress.add(&status);
        page.add(&progress);

        let options = adw::PreferencesGroup::new();
        let automatic = adw::SwitchRow::builder()
            .title("Run desktop actions without asking each time")
            .subtitle("Applies to every model with desktop actions enabled. It can open apps, click, scroll and type in your active window. Use Stop to cancel.")
            .build();
        options.add(&automatic);
        let walkthrough = adw::ExpanderRow::new();
        walkthrough.set_use_markup(false);
        walkthrough.set_title("Quick walkthrough & shortcuts");
        for line in [
            "• Press Alt+Super+G from any app to show or fold the compact mark; press Ctrl+D to toggle the mic.",
            "• Start with a typed prompt (for example, \"Open Text Editor\" or \"Design a prop plane\"), switch to voice for follow-ups, or use Stop anytime.",
            "• Choose \"Run Demo\" in the tray menu to watch the silent visual walkthrough without an API key or microphone.",
        ] {
            let text = label(line);
            text.add_css_class("dim-label");
            text.set_margin_top(4);
            text.set_margin_bottom(4);
            text.set_margin_start(12);
            text.set_margin_end(12);
            walkthrough.add_row(&text);
        }
        options.add(&walkthrough);
        options.add(&copyable(
            "Hyprland layer rules & shortcut",
            "Adds glass blur and the Alt+Super+G toggle",
            HYPRLAND_SNIPPET,
        ));
        options.add(&copyable(
            "Install the helpers (Arch / Fedora / Debian)",
            "grim, wtype, wl-clipboard, at-spi2-core, espeak-ng, ffmpeg",
            DISTRO_INSTALL_TIPS,
        ));
        page.add(&options);

        let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        footer.set_margin_top(10);
        footer.set_margin_bottom(14);
        footer.set_margin_start(16);
        footer.set_margin_end(16);
        let again = label("Revisit from the tray icon → Permissions.");
        again.add_css_class("dim-label");
        again.set_hexpand(true);
        let refresh = gtk4::Button::with_label("Refresh");
        let skip = gtk4::Button::with_label("Skip for now");
        let proceed = gtk4::Button::with_label("Continue");
        proceed.add_css_class("suggested-action");
        for widget in [
            again.upcast_ref::<gtk4::Widget>(),
            refresh.upcast_ref(),
            skip.upcast_ref(),
            proceed.upcast_ref(),
        ] {
            footer.append(widget);
        }

        let view = adw::ToolbarView::builder().content(&page).build();
        view.add_top_bar(&adw::HeaderBar::new());
        view.add_bottom_bar(&footer);
        window.set_content(Some(&view));
        window.set_default_widget(Some(&proceed));

        let this = Self {
            window,
            state: Rc::new(RefCell::new(PermissionsState::default())),
            ui: Rc::new(Widgets {
                summary,
                session,
                setup_all,
                groups,
                waiting,
                status,
                automatic,
                skip,
            }),
            callbacks: Rc::new(RefCell::new(callbacks)),
        };

        {
            let this = this.clone();
            this.ui.setup_all.clone().connect_clicked(move |_| {
                let running = this.state.borrow().setup_all;
                if running {
                    this.state.borrow_mut().cancel_setup();
                    this.show();
                } else if this.state.borrow_mut().start_setup_all() {
                    this.next_step();
                }
            });
        }
        {
            let this = this.clone();
            refresh.connect_clicked(move |_| {
                if let Some(cb) = this.callbacks.borrow().on_refresh.clone() {
                    cb();
                }
            });
        }
        for button in [&this.ui.skip, &proceed] {
            let this = this.clone();
            button.connect_clicked(move |_| this.finish());
        }
        // When the window last took the keyboard, for the click that brings it forward.
        let activated = Rc::new(std::cell::Cell::new(None::<std::time::Instant>));
        {
            let activated = activated.clone();
            this.window.connect_is_active_notify(move |window| {
                if window.is_active() {
                    activated.set(Some(std::time::Instant::now()));
                }
            });
        }
        {
            let this = this.clone();
            this.ui.automatic.connect_active_notify(move |row| {
                let since = activated.get().map(|at| at.elapsed());
                if refuses_switch_on(row.is_active(), this.window.is_active(), since) {
                    row.set_active(false);
                    return;
                }
                if let Some(cb) = this.callbacks.borrow().on_automatic.clone() {
                    cb(row.is_active());
                }
            });
        }
        {
            let this = this.clone();
            this.window.connect_close_request(move |_| {
                this.state.borrow_mut().finish_setup_all();
                glib::Propagation::Proceed
            });
        }

        this.update_report(&initial_report);
        this
    }

    pub fn window(&self) -> &adw::ApplicationWindow {
        &self.window
    }

    pub fn present(&self) {
        self.window.present();
    }

    pub fn set_callbacks(&self, callbacks: AccessCallbacks) {
        *self.callbacks.borrow_mut() = callbacks;
    }

    /// The current `automaticDesktopActions` value.
    pub fn set_automatic(&self, automatic: bool) {
        if self.ui.automatic.is_active() != automatic {
            self.ui.automatic.set_active(automatic);
        }
    }

    /// Updates the readiness banner and every row from a fresh report.
    pub fn update_report(&self, report: &PermissionReport) {
        self.state.borrow_mut().refresh(report.clone());
        self.show();
    }

    fn finish(&self) {
        self.state.borrow_mut().finish_setup_all();
        if let Some(cb) = self.callbacks.borrow().on_finish.clone() {
            cb();
        }
        self.window.set_visible(false);
    }

    fn request(&self, kind: PermissionKind, then_next: bool) {
        let Some(request) = self.callbacks.borrow().on_request.clone() else {
            return;
        };
        self.state.borrow_mut().status_message.clear();
        self.show();
        let this = self.clone();
        request(
            kind,
            Box::new(move |report| {
                this.state.borrow_mut().after_request(kind, report);
                this.show();
                if then_next {
                    this.next_step();
                }
            }),
        );
    }

    /// One step of "Set up all": voice first, screen capture last, like the Mac.
    fn next_step(&self) {
        let next = self.state.borrow_mut().next_setup_step();
        self.show();
        if let Some(kind) = next {
            self.request(kind, true);
        }
    }

    fn open_settings(&self, kind: PermissionKind) {
        if let Some(cb) = self.callbacks.borrow().on_open_settings.clone() {
            cb(kind);
        }
        self.state.borrow_mut().opened_settings(kind);
        self.show();
    }

    fn show(&self) {
        let state = self.state.borrow().clone();
        let report = &state.report;
        let ui = &self.ui;
        let backend = if report.backend.is_empty() {
            String::new()
        } else {
            format!(" · {}", report.backend)
        };
        ui.session
            .set_text(&format!("{}{backend}", report.session.title()));
        ui.summary.set_text(&format!(
            "{} {}",
            if report.all_granted() { "✓" } else { "ⓘ" },
            report.readiness_summary()
        ));
        ui.setup_all
            .set_visible(state.setup_all || !report.all_granted());
        ui.setup_all.set_label(if state.setup_all {
            "Stop setup"
        } else {
            "Set up all"
        });
        if state.setup_all {
            ui.setup_all.remove_css_class("suggested-action");
        } else {
            ui.setup_all.add_css_class("suggested-action");
        }
        ui.waiting
            .set_visible(state.setup_all && state.waiting_for_consent);
        ui.status.set_text(&state.status_message);
        ui.status.set_visible(!state.status_message.is_empty());
        ui.skip.set_visible(!report.all_granted());

        for ((group, rows), (_, _, kinds)) in ui.groups.iter().zip(SECTIONS) {
            group.set_sensitive(!state.setup_all);
            for row in rows.borrow_mut().drain(..) {
                group.remove(&row);
            }
            for kind in kinds {
                let row = self.permission_row(report, *kind);
                group.add(&row);
                rows.borrow_mut().push(row);
            }
        }
    }

    fn permission_row(&self, report: &PermissionReport, kind: PermissionKind) -> adw::ActionRow {
        let item = report.item(kind);
        let row = adw::ActionRow::new();
        row.set_use_markup(false);
        row.set_title(kind.title());
        row.set_subtitle(&match &item.recovery_hint {
            Some(hint) => format!("{}\n{hint}", kind.detail()),
            None => kind.detail().to_string(),
        });
        row.add_prefix(&gtk4::Image::from_icon_name(icon(kind)));
        let action: gtk4::Widget = match &item.status {
            PermissionStatus::Granted => badge("✓ Enabled", "airglide-status-granted"),
            PermissionStatus::NotDetermined | PermissionStatus::NeedsConsent => {
                let this = self.clone();
                button("Enable", &format!("Enable {}", kind.title()), move || {
                    this.request(kind, false)
                })
            }
            PermissionStatus::Denied => {
                let this = self.clone();
                button("Open Settings", "Open Settings", move || {
                    this.open_settings(kind)
                })
            }
            PermissionStatus::Restricted => badge("Restricted", "dim-label"),
            missing @ PermissionStatus::MissingDependency(_) => {
                badge(&missing.label(), "airglide-status-missing")
            }
        };
        row.add_suffix(&action);
        row
    }
}

fn label(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_wrap(true);
    label
}

fn badge(text: &str, class: &str) -> gtk4::Widget {
    let label = gtk4::Label::new(Some(text));
    label.set_valign(gtk4::Align::Center);
    label.add_css_class(class);
    label.upcast()
}

fn button(title: &str, name: &str, action: impl Fn() + 'static) -> gtk4::Widget {
    let button = gtk4::Button::with_label(title);
    button.set_valign(gtk4::Align::Center);
    button.update_property(&[gtk4::accessible::Property::Label(name)]);
    // Rows are rebuilt by the action, so it runs after this click has returned.
    let action = Rc::new(action);
    button.connect_clicked(move |_| {
        let action = action.clone();
        glib::idle_add_local_once(move || action());
    });
    button.upcast()
}

fn icon(kind: PermissionKind) -> &'static str {
    match kind {
        PermissionKind::ScreenRecording => "video-display-symbolic",
        PermissionKind::Accessibility => "preferences-desktop-accessibility-symbolic",
        PermissionKind::InputControl => "input-mouse-symbolic",
        PermissionKind::Microphone => "audio-input-microphone-symbolic",
        PermissionKind::SpeechRecognition => "audio-x-generic-symbolic",
        PermissionKind::Clipboard => "edit-paste-symbolic",
        PermissionKind::TakeoverProbe => "input-keyboard-symbolic",
        PermissionKind::SecretService => "dialog-password-symbolic",
    }
}

fn copyable(title: &str, subtitle: &str, text: &'static str) -> adw::ExpanderRow {
    let expander = adw::ExpanderRow::new();
    expander.set_use_markup(false);
    expander.set_title(title);
    expander.set_subtitle(subtitle);
    let content = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    content.set_margin_top(8);
    content.set_margin_bottom(8);
    content.set_margin_start(12);
    content.set_margin_end(12);
    let snippet = label(text);
    snippet.set_wrap(false);
    snippet.add_css_class("airglide-code-snippet");
    snippet.set_selectable(true);
    content.append(&snippet);
    let copy = gtk4::Button::with_label("Copy");
    copy.set_halign(gtk4::Align::Start);
    copy.connect_clicked(move |_| {
        if let Some(display) = gdk4::Display::default() {
            display.clipboard().set_text(text);
        }
    });
    content.append(&copy);
    expander.add_row(&content);
    expander
}

/// The click that brings the window forward never switches on running desktop actions without
/// asking (`keyWindowOnly`): that takes a click once the window has the keyboard.
fn refuses_switch_on(on: bool, active: bool, since_active: Option<std::time::Duration>) -> bool {
    on && (!active || since_active.is_none_or(|t| t < std::time::Duration::from_millis(300)))
}

#[cfg(test)]
mod switch_tests {
    use super::refuses_switch_on;
    use std::time::Duration;

    // TitledWindowTests: only a click on the window that already has the keyboard switches it on.
    #[test]
    fn the_click_that_brings_the_window_forward_never_switches_on_automatic_actions() {
        let ms = |n| Some(Duration::from_millis(n));
        assert!(refuses_switch_on(true, false, ms(5000)));
        assert!(refuses_switch_on(true, true, ms(20)));
        assert!(refuses_switch_on(true, true, None));
        assert!(!refuses_switch_on(true, true, ms(900)));
        // Switching it off is always allowed.
        assert!(!refuses_switch_on(false, false, None));
    }
}
