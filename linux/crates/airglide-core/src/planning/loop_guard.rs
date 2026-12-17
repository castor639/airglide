//! Per-step guard around model actions (`PlanLoopGuard`, `Attempt`): schema retries, step
//! budget, read-only lookups, guidance downgrade, target changes, rejected targets, repeated
//! unchanged steps and A-B-A-B oscillation.

use std::collections::{BTreeMap, BTreeSet};

use super::intent::{ExecutionMode, IntentPlanner, PlanContext, PlannerCapabilities};
use crate::actions::{Action, ActionKind};
use crate::traits::geometry::Pid;

/// One executed step with the screen it saw (`Attempt`).
#[derive(Debug, Clone, PartialEq)]
pub struct Attempt {
    pub step: Action,
    pub pixels: Vec<u8>,
    pub pid: Pid,
}

impl Attempt {
    /// Same app, same action/text/direction, nearly the same point, and < 1 % of pixels changed.
    pub fn repeats(&self, previous: &Attempt) -> bool {
        let sign = |a: &Action| a.pixels.unwrap_or(0).signum();
        if self.pid != previous.pid
            || self.step.action != previous.step.action
            || self.step.text != previous.step.text
            || sign(&self.step) != sign(&previous.step)
            || (self.step.x.unwrap_or(0.0) - previous.step.x.unwrap_or(0.0)).abs() >= 0.015
            || (self.step.y.unwrap_or(0.0) - previous.step.y.unwrap_or(0.0)).abs() >= 0.015
            || self.pixels.is_empty()
            || self.pixels.len() != previous.pixels.len()
        {
            return false;
        }
        let changed = self
            .pixels
            .iter()
            .zip(&previous.pixels)
            .filter(|(a, b)| (**a as i32 - **b as i32).abs() > 12)
            .count();
        changed * 100 < self.pixels.len()
    }
}

/// What the guard knows about the screen for this step.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WorkspaceSnapshot {
    pub front_pid: Pid,
    pub front_app: String,
    pub front_app_id: Option<String>,
    pub valid_control_ids: BTreeSet<i64>,
    pub control_labels: BTreeMap<i64, String>,
    pub pixels: Vec<u8>,
}

impl WorkspaceSnapshot {
    pub fn new(front_pid: Pid, front_app: &str, front_app_id: Option<&str>) -> Self {
        Self {
            front_pid,
            front_app: front_app.into(),
            front_app_id: front_app_id.map(str::to_string),
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum LoopGuardVerdict {
    Allow(Action),
    DowngradeToGuidance { action: Action, reason: String },
    Retry { reason: String, prompt_hint: String },
    BlockUnrelatedEdit { reason: String },
    Pause { reason: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlanLoopGuard {
    pub max_steps: usize,
    pub max_repeats: usize,
    pub max_retries: usize,
    pub expected_front_pid: Option<Pid>,
    pub expected_front_app_id: Option<String>,
    pub step_count: usize,
    pub consecutive_retries: usize,
    pub history: Vec<Action>,
    pub attempts: Vec<Attempt>,
}

impl Default for PlanLoopGuard {
    fn default() -> Self {
        Self::new(10, 2, 3, None, None)
    }
}

const BROWSER_TOKENS: [&str; 12] = [
    "safari",
    "chrome",
    "chromium",
    "firefox",
    "brave",
    "edge",
    "librewolf",
    "vivaldi",
    "zen",
    "epiphany",
    "falkon",
    "browser",
];

impl PlanLoopGuard {
    pub fn new(
        max_steps: usize,
        max_repeats: usize,
        max_retries: usize,
        pid: Option<Pid>,
        app_id: Option<&str>,
    ) -> Self {
        Self {
            max_steps,
            max_repeats,
            max_retries,
            expected_front_pid: pid,
            expected_front_app_id: app_id.map(str::to_string),
            step_count: 0,
            consecutive_retries: 0,
            history: vec![],
            attempts: vec![],
        }
    }

    pub fn reset_target(&mut self, pid: Option<Pid>, app_id: Option<&str>) {
        self.expected_front_pid = pid;
        self.expected_front_app_id = app_id.map(str::to_string);
    }

    fn retry(&mut self, reason: String, hint: &str) -> LoopGuardVerdict {
        self.consecutive_retries += 1;
        if self.consecutive_retries > self.max_retries {
            return LoopGuardVerdict::Pause {
                reason: format!("{reason} Stopped after {} retries.", self.max_retries),
            };
        }
        LoopGuardVerdict::Retry {
            reason,
            prompt_hint: hint.into(),
        }
    }

    pub fn evaluate(
        &mut self,
        proposed: &Action,
        snapshot: &WorkspaceSnapshot,
        context: &PlanContext,
        caps: &PlannerCapabilities,
    ) -> LoopGuardVerdict {
        if let Err(issue) = proposed.clone().validated() {
            return self.retry(
                issue.0,
                "Emit one valid Action JSON with normalized coordinates or a listed control ID.",
            );
        }
        if self.step_count >= self.max_steps {
            return LoopGuardVerdict::Pause {
                reason: format!(
                    "Paused after {} actions. Send a new request to continue.",
                    self.max_steps
                ),
            };
        }
        if context.read_only_source_lookup && proposed.needs_input() {
            let app_id = snapshot
                .front_app_id
                .as_deref()
                .unwrap_or("")
                .to_lowercase();
            let app = snapshot.front_app.to_lowercase();
            if !BROWSER_TOKENS
                .iter()
                .any(|t| app_id.contains(t) || app.contains(t))
            {
                return LoopGuardVerdict::BlockUnrelatedEdit {
                    reason: format!(
                        "Blocked unrelated edit in {} during source lookup.",
                        snapshot.front_app
                    ),
                };
            }
        }
        if context.read_only_source_lookup
            && proposed.action == ActionKind::Done
            && let (Some(goal), Some(message)) = (&context.active_goal, &proposed.message)
            && IntentPlanner::is_likely_mishearing(goal, message)
        {
            return self.retry(
                format!("Model reply did not address “{goal}”."),
                &format!("Acknowledge the mishearing and consult the source for “{goal}”."),
            );
        }
        if proposed.needs_input()
            && (context.mode == ExecutionMode::Guidance || !caps.can_execute_desktop_actions())
        {
            if let (Some(x), Some(y)) = (proposed.x, proposed.y) {
                self.consecutive_retries = 0;
                return LoopGuardVerdict::DowngradeToGuidance {
                    action: Action::point(
                        x,
                        y,
                        Some(&format!("Guide only · {}", proposed.label())),
                    ),
                    reason: if context.mode == ExecutionMode::Guidance {
                        "Guidance mode does not perform input actions.".into()
                    } else {
                        "Actions are disabled or desktop control permission is not granted.".into()
                    },
                };
            }
            return LoopGuardVerdict::Pause {
                reason: format!(
                    "Cannot execute “{}” without action permission.",
                    proposed.label()
                ),
            };
        }
        if proposed.needs_input() {
            if self
                .expected_front_pid
                .is_some_and(|pid| pid != snapshot.front_pid)
            {
                return LoopGuardVerdict::Pause {
                    reason: format!(
                        "The target window changed to {}. Try again.",
                        snapshot.front_app
                    ),
                };
            }
            if let Some(expected) = &self.expected_front_app_id
                && snapshot.front_app_id.as_ref() != Some(expected)
            {
                return LoopGuardVerdict::Pause {
                    reason: format!(
                        "The active app changed to {}. Try again.",
                        snapshot.front_app
                    ),
                };
            }
        }
        if let Some(control) = proposed.control
            && !snapshot.valid_control_ids.is_empty()
            && !snapshot.valid_control_ids.contains(&control)
        {
            return self.retry(
                format!("Control #{control} is not in the current window."),
                "Choose a control ID from the current step only.",
            );
        }
        if let Some(control) = proposed.control
            && let Some(label) = snapshot.control_labels.get(&control)
            && context
                .rejected_labels
                .iter()
                .any(|r| label.to_lowercase().contains(r.as_str()))
        {
            return self.retry(
                format!("Control “{label}” was rejected by the user."),
                "Select a different target than the rejected one.",
            );
        }
        if let Some(text) = proposed.text.as_deref().filter(|t| !t.is_empty())
            && context
                .rejected_labels
                .iter()
                .any(|r| text.to_lowercase().contains(r.as_str()))
        {
            return self.retry(
                format!("Input “{text}” matches a rejected target."),
                "Use the corrected referent instead.",
            );
        }
        if proposed.needs_input() {
            let attempt = Attempt {
                step: proposed.clone(),
                pixels: snapshot.pixels.clone(),
                pid: snapshot.front_pid,
            };
            if !snapshot.pixels.is_empty() {
                let prior = self.attempts.iter().filter(|a| attempt.repeats(a)).count();
                if prior >= self.max_repeats {
                    return LoopGuardVerdict::Pause {
                        reason: format!(
                            "The same action left the screen unchanged {prior} times. Paused."
                        ),
                    };
                }
            } else {
                let tail = self
                    .history
                    .iter()
                    .rev()
                    .take_while(|a| *a == proposed)
                    .count();
                if tail >= self.max_repeats {
                    return LoopGuardVerdict::Pause {
                        reason: format!(
                            "Repeated the same action {} times without progress. Paused.",
                            tail + 1
                        ),
                    };
                }
            }
            let n = self.history.len();
            if n >= 3
                && self.history[n - 2] == *proposed
                && self.history[n - 1] == self.history[n - 3]
                && self.history[n - 1] != *proposed
            {
                return LoopGuardVerdict::Pause {
                    reason: "Detected alternating loop between two actions. Paused.".into(),
                };
            }
            self.attempts.push(attempt);
            self.history.push(proposed.clone());
            self.step_count += 1;
        }
        self.consecutive_retries = 0;
        LoopGuardVerdict::Allow(proposed.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::planning::intent::{
        CandidateKind, CandidateOption, PlanInputs, ReferentKind, SourceCandidate,
    };

    fn exec_context() -> PlanContext {
        PlanContext {
            mode: ExecutionMode::Execution,
            ..Default::default()
        }
    }

    #[test]
    fn rejected_recipient_is_retried_then_correct_one_allowed() {
        let mut context = PlanContext::default();
        let caps = PlannerCapabilities::default();
        let contacts = vec![
            CandidateOption::new(
                "c1",
                "Andrew Hanly",
                Some("ahanly@example.com"),
                CandidateKind::Contact,
            ),
            CandidateOption::new(
                "c2",
                "Andrew Park",
                Some("apark@example.com"),
                CandidateKind::Contact,
            ),
        ];
        IntentPlanner::plan(
            "Write it to Andrew",
            &mut context,
            &caps,
            PlanInputs {
                candidates: &contacts,
                ..Default::default()
            },
        );
        IntentPlanner::plan("The first one", &mut context, &caps, PlanInputs::default());
        IntentPlanner::plan(
            "No, the other one",
            &mut context,
            &caps,
            PlanInputs::default(),
        );
        let mut guard = PlanLoopGuard::new(10, 2, 3, Some(42), Some("org.mozilla.thunderbird"));
        let snapshot = WorkspaceSnapshot::new(42, "Thunderbird", Some("org.mozilla.thunderbird"));
        let LoopGuardVerdict::Retry { reason, .. } = guard.evaluate(
            &Action::type_text("Andrew Hanly"),
            &snapshot,
            &context,
            &caps,
        ) else {
            panic!()
        };
        assert!(reason.contains("rejected"));
        assert_eq!(
            guard.evaluate(
                &Action::type_text("Andrew Park"),
                &snapshot,
                &context,
                &caps
            ),
            LoopGuardVerdict::Allow(Action::type_text("Andrew Park"))
        );
    }

    #[test]
    fn guidance_mode_downgrades_clicks() {
        let context = PlanContext {
            mode: ExecutionMode::Guidance,
            ..Default::default()
        };
        let mut guard = PlanLoopGuard::new(10, 2, 3, Some(99), None);
        let verdict = guard.evaluate(
            &Action::click(0.72, 0.34),
            &WorkspaceSnapshot::new(99, "LibreOffice", None),
            &context,
            &PlannerCapabilities::default(),
        );
        let LoopGuardVerdict::DowngradeToGuidance { action, .. } = verdict else {
            panic!("{verdict:?}")
        };
        assert_eq!(action.action, ActionKind::Point);
        assert_eq!(
            action.message.as_deref(),
            Some("Guide only · Click at the pointer")
        );
    }

    #[test]
    fn read_only_lookup_blocks_edits_and_off_topic_replies() {
        let mut context = PlanContext::default();
        let source = [SourceCandidate {
            id: "s".into(),
            title: "Meet Skydive".into(),
            url: String::new(),
            sections: vec!["Availability: At launch in the EU, Skydive is available to Business Premium seats.".into()],
        }];
        IntentPlanner::plan(
            "Check Skydive availability in the EU.",
            &mut context,
            &PlannerCapabilities::default(),
            PlanInputs {
                available_sources: &source,
                last_reply: Some("I sampled too dark a shade and undid the fill."),
                ..Default::default()
            },
        );
        assert_eq!(
            context.referents[&ReferentKind::SourceQuery],
            "Skydive availability in the EU"
        );
        let mut guard = PlanLoopGuard::default();
        let canvas = WorkspaceSnapshot::new(77, "Krita", Some("org.kde.krita"));
        let LoopGuardVerdict::BlockUnrelatedEdit { reason } = guard.evaluate(
            &Action::click(0.5, 0.5),
            &canvas,
            &context,
            &PlannerCapabilities::default(),
        ) else {
            panic!()
        };
        assert!(reason.contains("Krita"));
        let browser = WorkspaceSnapshot::new(78, "Firefox", Some("org.mozilla.firefox"));
        assert!(matches!(
            guard.evaluate(
                &Action::click(0.5, 0.5),
                &browser,
                &context,
                &PlannerCapabilities::default()
            ),
            LoopGuardVerdict::Allow(_)
        ));
        let LoopGuardVerdict::Retry { reason, .. } = guard.evaluate(
            &Action::done("Undid the dark fill on the canvas."),
            &canvas,
            &context,
            &PlannerCapabilities::default(),
        ) else {
            panic!()
        };
        assert!(reason.contains("Skydive availability in the EU"));
    }

    #[test]
    fn repeats_oscillation_retries_and_changed_target() {
        let context = exec_context();
        let caps = PlannerCapabilities::default();
        let mut repeat = PlanLoopGuard::new(10, 2, 2, Some(10), Some("org.gnome.TextEditor"));
        let snapshot = WorkspaceSnapshot {
            valid_control_ids: BTreeSet::from([1, 2]),
            pixels: vec![40; 1024],
            ..WorkspaceSnapshot::new(10, "Text Editor", Some("org.gnome.TextEditor"))
        };
        for step in [Action::click(0.3, 0.4), Action::click(0.301, 0.4)] {
            assert_eq!(
                repeat.evaluate(&step, &snapshot, &context, &caps),
                LoopGuardVerdict::Allow(step.clone())
            );
        }
        let LoopGuardVerdict::Pause { reason } =
            repeat.evaluate(&Action::click(0.3, 0.401), &snapshot, &context, &caps)
        else {
            panic!()
        };
        assert!(reason.contains("unchanged"));

        let mut oscillation = PlanLoopGuard::new(10, 3, 2, Some(10), None);
        let plain = WorkspaceSnapshot::new(10, "Text Editor", None);
        let (a, b) = (Action::click(0.2, 0.2), Action::click(0.8, 0.8));
        for step in [&a, &b, &a] {
            assert_eq!(
                oscillation.evaluate(step, &plain, &context, &caps),
                LoopGuardVerdict::Allow(step.clone())
            );
        }
        let LoopGuardVerdict::Pause { reason } = oscillation.evaluate(&b, &plain, &context, &caps)
        else {
            panic!()
        };
        assert!(reason.contains("alternating"));

        let mut retry = PlanLoopGuard::new(10, 2, 2, Some(10), None);
        let bad = Action::click_control(9);
        assert!(matches!(
            retry.evaluate(&bad, &snapshot, &context, &caps),
            LoopGuardVerdict::Retry { .. }
        ));
        assert!(matches!(
            retry.evaluate(&bad, &snapshot, &context, &caps),
            LoopGuardVerdict::Retry { .. }
        ));
        let LoopGuardVerdict::Pause { reason } = retry.evaluate(&bad, &snapshot, &context, &caps)
        else {
            panic!()
        };
        assert!(reason.contains("retries"));

        let moved = WorkspaceSnapshot::new(55, "Firefox", Some("org.mozilla.firefox"));
        let LoopGuardVerdict::Pause { reason } =
            repeat.evaluate(&Action::click(0.5, 0.5), &moved, &context, &caps)
        else {
            panic!()
        };
        assert!(reason.contains("Firefox"));

        let mut malformed = PlanLoopGuard::new(10, 2, 1, None, None);
        let wrong = Action::click(1.5, 0.2);
        assert!(matches!(
            malformed.evaluate(&wrong, &plain, &context, &caps),
            LoopGuardVerdict::Retry { .. }
        ));
        assert!(matches!(
            malformed.evaluate(&wrong, &plain, &context, &caps),
            LoopGuardVerdict::Pause { .. }
        ));
    }

    #[test]
    fn step_budget_pauses() {
        let mut guard = PlanLoopGuard::new(1, 5, 3, None, None);
        let context = exec_context();
        let snap = WorkspaceSnapshot::new(1, "App", None);
        assert!(matches!(
            guard.evaluate(
                &Action::click(0.1, 0.1),
                &snap,
                &context,
                &PlannerCapabilities::default()
            ),
            LoopGuardVerdict::Allow(_)
        ));
        let LoopGuardVerdict::Pause { reason } = guard.evaluate(
            &Action::click(0.9, 0.9),
            &snap,
            &context,
            &PlannerCapabilities::default(),
        ) else {
            panic!()
        };
        assert_eq!(
            reason,
            "Paused after 1 actions. Send a new request to continue."
        );
    }
}
