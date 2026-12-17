//! GTK4 / Libadwaita windows: floating overlays (`CommandPanel`, `SideDeskWindow`) and
//! standard management surfaces (`SettingsWindow`, `RulesWindow`, `AccessSetupWindow`, `MovieDeskWindow`).

pub mod access_setup;
pub mod command_panel;
pub mod drawing;
pub mod movie_desk;
pub mod rules;
pub mod settings;
pub mod side_desk;

pub use access_setup::{AccessCallbacks, AccessSetupWindow, RequestDone};
pub use command_panel::CommandPanel;
pub use drawing::DrawingWindow;
pub use movie_desk::{MovieDeskAction, MovieDeskState, MovieDeskWindow};
pub use rules::{RulesCallbacks, RulesWindow};
pub use settings::{SettingsCallbacks, SettingsData, SettingsTab, SettingsWindow, SetupServices};
pub use side_desk::SideDeskWindow;
