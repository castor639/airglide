//! The offline preview (`/demo`, `--demo`): highlight the dock, fake a listening meter, point
//! at the top bar, then stop. Needs no model, microphone or input permission.

use std::time::Duration;

use super::Session;
use crate::actions::Action;
use crate::traits::{NormalizedRect, UiEvent};

/// Shown while the preview highlights the dock or panel.
pub const DEMO_DOCK_STATUS: &str = "Finding the dock";
pub const DEMO_POINT_STATUS: &str = "Pointing to the top bar";
pub const DEMO_POINT_MESSAGE: &str = "The active app’s menus and status live here.";
pub const DEMO_DONE_STATUS: &str = "Preview complete";

impl Session {
    pub fn demo(&self) {
        self.stop();
        self.state().previewing = true;
        self.publish();
        let this = self.clone();
        let job = tokio::spawn(async move {
            let size = match this.display().await {
                Ok(display) => display.bounds.size(),
                Err(_) => this.state().display_size,
            };
            tokio::time::sleep(Duration::from_millis(850)).await;
            {
                let mut s = this.state();
                s.status = DEMO_DOCK_STATUS.into();
                s.team.standby.fly(
                    &Action::highlight(NormalizedRect::new(0.34, 0.91, 0.32, 0.08), None),
                    size,
                );
            }
            this.publish();
            tokio::time::sleep(Duration::from_millis(1700)).await;
            {
                let mut s = this.state();
                s.team.standby.clear_cursor();
                s.demo_voice = true;
                s.status = "Listening".into();
            }
            this.publish();
            for i in 0..35 {
                let level = (i as f64 / 4.0).sin().abs() * 0.8;
                this.state().meter = level;
                this.emit(UiEvent::Meter(level));
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            {
                let mut s = this.state();
                s.meter = 0.0;
                s.status = DEMO_POINT_STATUS.into();
                s.team
                    .standby
                    .fly(&Action::point(0.15, 0.015, Some(DEMO_POINT_MESSAGE)), size);
            }
            this.emit(UiEvent::Meter(0.0));
            this.publish();
            tokio::time::sleep(Duration::from_millis(1700)).await;
            this.stop();
            this.set_status(DEMO_DONE_STATUS);
        });
        let mut s = self.state();
        if s.previewing {
            s.job = Some(job.abort_handle());
        } else {
            job.abort();
        }
    }
}
