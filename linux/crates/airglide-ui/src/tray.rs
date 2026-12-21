//! Freedesktop StatusNotifierItem + D-BusMenu system tray (`ksni` over Tokio).
//!
//! Works natively on Waybar, Hyprpanel, Swaybar, AGS/Astal, KDE Plasma, XFCE, Polybar, and
//! GNOME (with AppIndicator extension).

use airglide_core::actions::ActionPace;
use airglide_core::traits::ui::{UiCommand, UiSnapshot, UiSurface};
use ksni::menu::{CheckmarkItem, MenuItem, RadioGroup, RadioItem, StandardItem, SubMenu};
use ksni::{Category, Icon, Status, ToolTip, Tray, TrayMethods};
use tracing::{debug, warn};
use uuid::Uuid;

use crate::error::{UiError, UiResult};
use crate::widgets::render_tray_icon_argb32;

/// Mutable menu state synchronized from `UiSnapshot` and `ModelLibrary`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayState {
    pub command_bar_expanded: bool,
    pub listening: bool,
    pub active: bool,
    pub speak_replies: bool,
    pub action_pace: ActionPace,
    pub active_model_id: Option<Uuid>,
    pub active_model_title: String,
    pub models: Vec<(Uuid, String)>,
}

impl Default for TrayState {
    fn default() -> Self {
        Self {
            command_bar_expanded: false,
            listening: false,
            active: false,
            speak_replies: false,
            action_pace: ActionPace::Normal,
            active_model_id: None,
            active_model_title: "Offline preview".into(),
            models: Vec::new(),
        }
    }
}

impl TrayState {
    /// Updates tray checkmarks and labels from a live `UiSnapshot`.
    pub fn apply_snapshot(&mut self, snap: &UiSnapshot) {
        self.command_bar_expanded = !snap.compact;
        self.listening = snap.listening;
        self.active = snap.active;
        self.speak_replies = snap.speak_replies;
        self.action_pace = snap.action_pace;
        self.active_model_title = snap.model_title.clone();
    }

    /// Computes the selected radio index for the Active Model submenu.
    /// Index `0..models.len()` corresponds to saved profiles; index `models.len()` is Offline preview.
    pub fn selected_model_index(&self) -> usize {
        if let Some(active_id) = self.active_model_id
            && let Some(pos) = self.models.iter().position(|(id, _)| *id == active_id)
        {
            return pos;
        }
        if let Some(pos) = self
            .models
            .iter()
            .position(|(_, title)| title == &self.active_model_title)
        {
            return pos;
        }
        self.models.len()
    }

    /// Computes the selected radio index for the Action Pace submenu.
    pub fn selected_pace_index(&self) -> usize {
        ActionPace::ALL
            .iter()
            .position(|p| *p == self.action_pace)
            .unwrap_or(1)
    }
}

/// `ksni::Tray` implementation for Airglide.
pub struct AirglideTray {
    pub state: TrayState,
    cmd_tx: async_channel::Sender<UiCommand>,
    quit_tx: async_channel::Sender<()>,
    pixmaps: Vec<Icon>,
}

impl AirglideTray {
    pub fn new(
        state: TrayState,
        cmd_tx: async_channel::Sender<UiCommand>,
        quit_tx: async_channel::Sender<()>,
    ) -> Self {
        let pixmaps = [22, 32, 48]
            .into_iter()
            .map(|sz| Icon {
                width: sz,
                height: sz,
                data: render_tray_icon_argb32(sz),
            })
            .collect();
        Self {
            state,
            cmd_tx,
            quit_tx,
            pixmaps,
        }
    }

    fn send_cmd(&self, cmd: UiCommand) {
        if let Err(err) = self.cmd_tx.try_send(cmd) {
            warn!(error = %err, "Failed to dispatch UiCommand from tray");
        }
    }
}

impl Tray for AirglideTray {
    fn id(&self) -> String {
        "io.github.castor639.airglide".into()
    }

    fn category(&self) -> Category {
        Category::ApplicationStatus
    }

    fn status(&self) -> Status {
        if self.state.active || self.state.listening {
            Status::Active
        } else {
            Status::Passive
        }
    }

    fn title(&self) -> String {
        "Airglide".into()
    }

    fn icon_name(&self) -> String {
        "io.github.castor639.airglide".into()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        self.pixmaps.clone()
    }

    fn tool_tip(&self) -> ToolTip {
        let desc = if self.state.listening {
            format!("Listening · {}", self.state.active_model_title)
        } else if self.state.active {
            format!("Working · {}", self.state.active_model_title)
        } else {
            format!("Ready · {}", self.state.active_model_title)
        };
        ToolTip {
            title: "Airglide".into(),
            description: desc,
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        let cmd = if self.state.command_bar_expanded {
            UiCommand::Fold
        } else {
            UiCommand::Expand
        };
        self.send_cmd(cmd);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let toggle_label = if self.state.command_bar_expanded {
            "Hide Command Bar"
        } else {
            "Show Command Bar"
        };
        let mic_label = if self.state.listening {
            "Stop Listening"
        } else {
            "Start Listening"
        };

        // Dynamic model radio options (+ Offline preview at end)
        let mut model_options: Vec<RadioItem> = self
            .state
            .models
            .iter()
            .map(|(_, title)| RadioItem {
                label: title.clone(),
                ..Default::default()
            })
            .collect();
        model_options.push(RadioItem {
            label: "Offline preview".into(),
            ..Default::default()
        });
        let selected_model = self.state.selected_model_index();

        let pace_options: Vec<RadioItem> = ActionPace::ALL
            .iter()
            .map(|pace| RadioItem {
                label: pace.raw_value().into(),
                ..Default::default()
            })
            .collect();
        let selected_pace = self.state.selected_pace_index();

        vec![
            StandardItem {
                label: toggle_label.into(),
                activate: Box::new(|this: &mut Self| {
                    let cmd = if this.state.command_bar_expanded {
                        UiCommand::Fold
                    } else {
                        UiCommand::Expand
                    };
                    this.send_cmd(cmd);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: mic_label.into(),
                activate: Box::new(|this: &mut Self| this.send_cmd(UiCommand::ToggleMic)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Run Demo (--demo)".into(),
                activate: Box::new(|this: &mut Self| this.send_cmd(UiCommand::Demo)),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            SubMenu {
                label: format!("Active Model ({})", self.state.active_model_title),
                submenu: vec![
                    RadioGroup {
                        selected: selected_model,
                        select: Box::new(|this: &mut Self, idx: usize| {
                            let target = this.state.models.get(idx).map(|(id, _)| *id);
                            this.state.active_model_id = target;
                            this.send_cmd(UiCommand::SwitchModel(target));
                        }),
                        options: model_options,
                    }
                    .into(),
                ],
                ..Default::default()
            }
            .into(),
            CheckmarkItem {
                label: "Voice Output (Speak Replies)".into(),
                checked: self.state.speak_replies,
                activate: Box::new(|this: &mut Self| {
                    let next = !this.state.speak_replies;
                    this.state.speak_replies = next;
                    this.send_cmd(UiCommand::SetSpeakReplies(next));
                }),
                ..Default::default()
            }
            .into(),
            SubMenu {
                label: "Action Pace".into(),
                submenu: vec![
                    RadioGroup {
                        selected: selected_pace,
                        select: Box::new(|this: &mut Self, idx: usize| {
                            if let Some(&pace) = ActionPace::ALL.get(idx) {
                                this.state.action_pace = pace;
                                this.send_cmd(UiCommand::SetActionPace(pace));
                            }
                        }),
                        options: pace_options,
                    }
                    .into(),
                ],
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Rules & Memory…".into(),
                activate: Box::new(|this: &mut Self| {
                    this.send_cmd(UiCommand::Open(UiSurface::Rules))
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Setup & Permissions…".into(),
                activate: Box::new(|this: &mut Self| {
                    this.send_cmd(UiCommand::Open(UiSurface::Permissions))
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Preferences…".into(),
                activate: Box::new(|this: &mut Self| {
                    this.send_cmd(UiCommand::Open(UiSurface::Settings))
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Stop All Tasks".into(),
                enabled: self.state.active || self.state.listening,
                activate: Box::new(|this: &mut Self| this.send_cmd(UiCommand::Stop)),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit Airglide".into(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.quit_tx.try_send(());
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

/// Handle to the running Tokio `ksni` StatusNotifierItem service.
#[derive(Clone)]
pub struct TrayHandle {
    inner: ksni::Handle<AirglideTray>,
}

impl TrayHandle {
    /// Spawns the `ksni` StatusNotifierItem service on the current Tokio runtime.
    pub async fn spawn(
        initial_state: TrayState,
        cmd_tx: async_channel::Sender<UiCommand>,
        quit_tx: async_channel::Sender<()>,
    ) -> UiResult<Self> {
        let tray = AirglideTray::new(initial_state, cmd_tx, quit_tx);
        let handle = tray
            .spawn()
            .await
            .map_err(|e| UiError::Tray(e.to_string()))?;
        debug!("Airglide ksni StatusNotifierItem tray service started");
        Ok(Self { inner: handle })
    }

    /// Immediately refreshes tray checkmarks and labels from a new `UiSnapshot`.
    pub async fn update_from_snapshot(&self, snapshot: UiSnapshot) {
        self.inner
            .update(move |tray| {
                tray.state.apply_snapshot(&snapshot);
            })
            .await;
    }

    /// Updates the list of selectable model profiles in the tray submenu.
    pub async fn update_models(&self, models: Vec<(Uuid, String)>, active_id: Option<Uuid>) {
        self.inner
            .update(move |tray| {
                tray.state.models = models;
                tray.state.active_model_id = active_id;
            })
            .await;
    }

    /// Shuts down the tray D-Bus service cleanly.
    pub async fn shutdown(&self) {
        self.inner.shutdown().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use airglide_core::presentation::mark::MarkState;

    #[test]
    fn tray_state_tracks_snapshot_and_model_indices() {
        let id1 = Uuid::new_v4();
        let id2 = Uuid::new_v4();
        let mut st = TrayState {
            models: vec![(id1, "GPT-4o".into()), (id2, "Claude Sonnet".into())],
            active_model_id: Some(id2),
            ..Default::default()
        };
        assert_eq!(st.selected_model_index(), 1);
        assert_eq!(st.selected_pace_index(), 1); // Normal

        let snap = UiSnapshot {
            compact: false,
            listening: true,
            speaking: false,
            previewing: false,
            demo_voice: false,
            active: true,
            mark: MarkState::Listening,
            status: "Listening".into(),
            last_heard: String::new(),
            meter: 0.4,
            workers: vec![],
            selected: None,
            draft: String::new(),
            pending: None,
            model_title: "GPT-4o".into(),
            action_pace: ActionPace::Guided,
            speak_replies: true,
            rules: vec![],
        };
        st.apply_snapshot(&snap);
        assert!(st.command_bar_expanded);
        assert!(st.listening);
        assert!(st.speak_replies);
        assert_eq!(st.selected_pace_index(), 2); // Guided

        st.active_model_id = None;
        assert_eq!(st.selected_model_index(), 0); // matches "GPT-4o" title
        st.active_model_title = "Offline preview".into();
        assert_eq!(st.selected_model_index(), 2); // Offline preview slot
    }

    #[test]
    fn tray_builds_full_menu_and_pixmaps_headless() {
        let (cmd_tx, _cmd_rx) = async_channel::bounded(8);
        let (quit_tx, _quit_rx) = async_channel::bounded(2);
        let tray = AirglideTray::new(TrayState::default(), cmd_tx, quit_tx);
        assert_eq!(tray.id(), "io.github.castor639.airglide");
        let icons = tray.icon_pixmap();
        assert_eq!(icons.len(), 3);
        assert_eq!(icons[1].width, 32);
        assert_eq!(icons[1].data.len(), 32 * 32 * 4);
        let menu = tray.menu();
        assert!(menu.len() >= 12);
    }
}
