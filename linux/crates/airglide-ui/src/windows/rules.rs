//! Rules window (`RulesView.swift`): saved rules and preferences with their editor, and the
//! memory of the current session with live speech-marker counts.

use std::cell::RefCell;
use std::rc::Rc;

use airglide_core::planning::memory::TaskMemoryStore;
use airglide_core::rules::{Rule, RuleResolver, RuleScope, RuleTrigger, SoundCue, normalized};
use airglide_core::traits::ui::UiCommand;
use airglide_core::voice::marker::{MarkerPlacement, SpeechMarkerCondition, SpeechMarkerHit};
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use uuid::Uuid;

/// Callbacks wired by `airglide-app`; the window sends `UiCommand::RemoveRule` itself.
#[derive(Clone, Default)]
pub struct RulesCallbacks {
    /// Adds or updates a rule (`session.saveRule`).
    pub on_add_rule: Option<Rc<dyn Fn(Rule)>>,
    pub on_toggle_rule: Option<Rc<dyn Fn(Uuid, bool)>>,
    pub on_delete_rule: Option<Rc<dyn Fn(Uuid)>>,
    pub on_reset_memory: Option<Rc<dyn Fn()>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectionTab {
    Rules,
    Memory,
}

impl SectionTab {
    const ALL: [SectionTab; 2] = [SectionTab::Rules, SectionTab::Memory];

    fn title(self) -> &'static str {
        match self {
            SectionTab::Rules => "Rules & Preferences",
            SectionTab::Memory => "Memory",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleFilter {
    All,
    Preferences,
    Triggers,
    SpeechMarkers,
}

impl RuleFilter {
    const ALL: [RuleFilter; 4] = [
        RuleFilter::All,
        RuleFilter::Preferences,
        RuleFilter::Triggers,
        RuleFilter::SpeechMarkers,
    ];

    fn title(self) -> &'static str {
        match self {
            RuleFilter::All => "All",
            RuleFilter::Preferences => "Preferences",
            RuleFilter::Triggers => "Triggers",
            RuleFilter::SpeechMarkers => "Speech Markers",
        }
    }

    fn keeps(self, rule: &Rule) -> bool {
        match self {
            RuleFilter::All => true,
            RuleFilter::Preferences => {
                rule.trigger == RuleTrigger::Instruction && !rule.is_speech_marker()
            }
            RuleFilter::Triggers => rule.trigger != RuleTrigger::Instruction,
            RuleFilter::SpeechMarkers => rule.is_speech_marker(),
        }
    }
}

const DEFAULT_ANCHOR: &str = "my head";
const MARKER_CHOICES: [&str; 4] = [
    "Standard preference",
    "Mark false starts & fillers",
    "Mark filler words",
    "Mark false starts",
];

/// The rule being written in the editor, with the same rules as the Mac view's state.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RuleDraft {
    pub rule: Rule,
    /// 0 = none, 1 = filler + false start, 2 = fillers, 3 = false starts.
    pub marker_choice: u32,
    pub anchor: String,
}

impl Default for RuleDraft {
    fn default() -> Self {
        Self {
            rule: Rule::new(RuleTrigger::Instruction, "", RuleScope::Durable),
            marker_choice: 0,
            anchor: DEFAULT_ANCHOR.into(),
        }
    }
}

impl RuleDraft {
    /// Index in the "When" picker: instruction, phrase, app, then one per sound cue.
    fn trigger_index(&self) -> u32 {
        match &self.rule.trigger {
            RuleTrigger::Instruction => 0,
            RuleTrigger::Phrase(_) => 1,
            RuleTrigger::Application(_) => 2,
            RuleTrigger::Sound(cue) => {
                3 + SoundCue::ALL.iter().position(|c| c == cue).unwrap_or(0) as u32
            }
        }
    }

    fn set_trigger_index(&mut self, index: u32) {
        self.rule.trigger = match index {
            1 => RuleTrigger::Phrase(String::new()),
            2 => RuleTrigger::Application(String::new()),
            i if i >= 3 => RuleTrigger::Sound(SoundCue::ALL[((i - 3) as usize).min(1)]),
            _ => RuleTrigger::Instruction,
        };
        if self.rule.trigger != RuleTrigger::Instruction {
            self.marker_choice = 0;
            self.rule.speech_condition = None;
            self.rule.marker_placement = None;
        }
    }

    fn detail(&self) -> &str {
        match &self.rule.trigger {
            RuleTrigger::Phrase(text) | RuleTrigger::Application(text) => text,
            _ => "",
        }
    }

    fn set_detail(&mut self, value: &str) {
        self.rule.trigger = match self.rule.trigger {
            RuleTrigger::Phrase(_) => RuleTrigger::Phrase(value.into()),
            _ => RuleTrigger::Application(value.into()),
        };
    }

    pub fn can_save(&self) -> bool {
        if self.marker_choice > 0 {
            return true;
        }
        if self.rule.task.trim().is_empty() {
            return false;
        }
        match self.rule.trigger {
            RuleTrigger::Phrase(_) | RuleTrigger::Application(_) => {
                !normalized(self.detail()).is_empty()
            }
            _ => true,
        }
    }

    pub fn save_title(&self, rules: &[Rule]) -> &'static str {
        let draft = &self.rule;
        if rules.iter().any(|r| {
            r.id != draft.id
                && r.trigger.matches(&draft.trigger)
                && (draft.trigger != RuleTrigger::Instruction || r.task == draft.task)
        }) {
            return "Replace Rule";
        }
        if rules.iter().any(|r| r.id == draft.id) {
            "Save Changes"
        } else {
            "Add Rule"
        }
    }

    pub fn load(rule: &Rule) -> Self {
        let marker_choice = match rule.speech_condition {
            Some(SpeechMarkerCondition::FillerOrFalseStart) => 1,
            Some(SpeechMarkerCondition::FillerWords) => 2,
            Some(SpeechMarkerCondition::FalseStarts) => 3,
            _ => 0,
        };
        let anchor = match &rule.marker_placement {
            Some(MarkerPlacement::AboveSpeaker(s) | MarkerPlacement::AboveTile(s)) => s.clone(),
            Some(MarkerPlacement::Custom(label)) => label.clone(),
            Some(MarkerPlacement::TopOverlay) => "top".into(),
            None => DEFAULT_ANCHOR.into(),
        };
        Self {
            rule: rule.clone(),
            marker_choice,
            anchor,
        }
    }

    /// The rule to save: a speech marker gets its condition, placement and default text.
    pub fn finished(&self) -> Rule {
        let mut rule = self.rule.clone();
        if rule.trigger == RuleTrigger::Instruction && self.marker_choice > 0 {
            let condition = match self.marker_choice {
                1 => SpeechMarkerCondition::FillerOrFalseStart,
                2 => SpeechMarkerCondition::FillerWords,
                _ => SpeechMarkerCondition::FalseStarts,
            };
            let anchor = self.anchor.trim();
            let placement = if anchor.is_empty() {
                MarkerPlacement::TopOverlay
            } else if anchor.to_lowercase().contains("tile") {
                MarkerPlacement::AboveTile(anchor.into())
            } else {
                MarkerPlacement::AboveSpeaker(anchor.into())
            };
            if rule.task.trim().is_empty() {
                rule.task = format!(
                    "Mark {} ({})",
                    condition.label().to_lowercase(),
                    placement.label()
                );
            }
            rule.speech_condition = Some(condition);
            rule.marker_placement = Some(placement);
        } else {
            rule.speech_condition = None;
            rule.marker_placement = None;
            rule.task = rule.task.trim().into();
        }
        rule
    }
}

struct Widgets {
    heading: gtk4::Label,
    sections: Vec<gtk4::ToggleButton>,
    stack: gtk4::Stack,
    filters: Vec<gtk4::ToggleButton>,
    conflicts: gtk4::Box,
    rule_list: gtk4::ListBox,
    when: gtk4::DropDown,
    scope: gtk4::DropDown,
    detail: gtk4::Entry,
    marker_row: gtk4::Box,
    marker: gtk4::DropDown,
    anchor: gtk4::Entry,
    sound_note: gtk4::Label,
    task: gtk4::Entry,
    scope_note: gtk4::Label,
    save: gtk4::Button,
    memory_list: gtk4::ListBox,
    reset: gtk4::Button,
}

struct State {
    rules: Vec<Rule>,
    memory: TaskMemoryStore,
    markers: Vec<SpeechMarkerHit>,
    tab: SectionTab,
    filter: RuleFilter,
    draft: RuleDraft,
    /// Set while the widgets are filled from the draft, so their signals don't write back.
    loading: bool,
}

/// The Rules window.
#[derive(Clone)]
pub struct RulesWindow {
    window: adw::ApplicationWindow,
    state: Rc<RefCell<State>>,
    ui: Rc<Widgets>,
    callbacks: Rc<RefCell<RulesCallbacks>>,
    cmd_tx: async_channel::Sender<UiCommand>,
}

fn caption(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.add_css_class("caption");
    label.add_css_class("dim-label");
    label
}

fn segmented(titles: &[&str]) -> (gtk4::Box, Vec<gtk4::ToggleButton>) {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    row.add_css_class("linked");
    let mut buttons: Vec<gtk4::ToggleButton> = vec![];
    for title in titles {
        let button = gtk4::ToggleButton::with_label(title);
        if let Some(first) = buttons.first() {
            button.set_group(Some(first));
        }
        row.append(&button);
        buttons.push(button);
    }
    (row, buttons)
}

fn labeled(title: &str, child: &impl IsA<gtk4::Widget>) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let label = gtk4::Label::new(Some(title));
    label.add_css_class("heading");
    row.append(&label);
    row.append(child);
    row
}

fn scrolled(list: &gtk4::ListBox) -> gtk4::ScrolledWindow {
    list.add_css_class("boxed-list");
    list.set_selection_mode(gtk4::SelectionMode::None);
    list.set_valign(gtk4::Align::Start);
    gtk4::ScrolledWindow::builder()
        .child(list)
        .vexpand(true)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .build()
}

fn unavailable(title: &str, description: &str, icon: &str) -> adw::StatusPage {
    let page = adw::StatusPage::builder()
        .title(title)
        .description(description)
        .icon_name(icon)
        .build();
    page.add_css_class("compact");
    page
}

impl RulesWindow {
    pub fn new(
        app: &adw::Application,
        cmd_tx: async_channel::Sender<UiCommand>,
        callbacks: RulesCallbacks,
    ) -> Self {
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Airglide Rules")
            .default_width(620)
            .default_height(640)
            .hide_on_close(true)
            .build();

        let page = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
        page.set_margin_top(12);
        page.set_margin_bottom(22);
        page.set_margin_start(22);
        page.set_margin_end(22);

        let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let heading = gtk4::Label::new(Some(SectionTab::Rules.title()));
        heading.add_css_class("title-2");
        heading.set_hexpand(true);
        heading.set_xalign(0.0);
        let section_titles: Vec<&str> = SectionTab::ALL.iter().map(|t| t.title()).collect();
        let (section_box, sections) = segmented(&section_titles);
        header.append(&heading);
        header.append(&section_box);
        page.append(&header);

        let stack = gtk4::Stack::new();
        stack.set_vexpand(true);
        page.append(&stack);

        // Rules & Preferences
        let rules_tab = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
        let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let filter_titles: Vec<&str> = RuleFilter::ALL.iter().map(|f| f.title()).collect();
        let (filter_box, filters) = segmented(&filter_titles);
        filter_box.set_hexpand(true);
        filter_box.set_halign(gtk4::Align::Start);
        let new_rule = gtk4::Button::builder()
            .child(
                &adw::ButtonContent::builder()
                    .label("New Rule")
                    .icon_name("list-add-symbolic")
                    .build(),
            )
            .build();
        top.append(&filter_box);
        top.append(&new_rule);
        rules_tab.append(&top);

        let conflicts = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        conflicts.add_css_class("card");
        conflicts.set_visible(false);
        rules_tab.append(&conflicts);

        let rule_list = gtk4::ListBox::new();
        rules_tab.append(&scrolled(&rule_list));

        let editor = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        let mut when_titles: Vec<String> = vec![
            "Custom instruction (each request)".into(),
            "I say or type".into(),
            "I switch to an app".into(),
        ];
        when_titles.extend(SoundCue::ALL.iter().map(|cue| format!("I {}", cue.name())));
        let when_refs: Vec<&str> = when_titles.iter().map(String::as_str).collect();
        let when = gtk4::DropDown::from_strings(&when_refs);
        when.set_hexpand(true);
        let scope = gtk4::DropDown::from_strings(&["Durable", "This session"]);
        let pickers = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
        let when_row = labeled("When", &when);
        when_row.set_hexpand(true);
        pickers.append(&when_row);
        pickers.append(&labeled("Scope", &scope));
        editor.append(&pickers);

        let detail = gtk4::Entry::new();
        editor.append(&detail);
        let marker = gtk4::DropDown::from_strings(&MARKER_CHOICES);
        let anchor = gtk4::Entry::builder()
            .placeholder_text("Placement (e.g. Alex, left tile)")
            .width_chars(22)
            .build();
        anchor.update_property(&[gtk4::accessible::Property::Label(
            "Placement (e.g. Alex, left tile)",
        )]);
        let marker_row = labeled("Speech marker", &marker);
        marker_row.append(&anchor);
        editor.append(&marker_row);
        let sound_note = gtk4::Label::new(Some(
            "Start Listening to detect this sound on your computer.",
        ));
        sound_note.set_xalign(0.0);
        sound_note.add_css_class("dim-label");
        editor.append(&sound_note);
        let task = gtk4::Entry::new();
        editor.append(&task);
        let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let scope_note = caption("");
        scope_note.set_hexpand(true);
        let save = gtk4::Button::with_label("Add Rule");
        save.add_css_class("suggested-action");
        footer.append(&scope_note);
        footer.append(&save);
        editor.append(&footer);
        rules_tab.append(&editor);
        stack.add_named(&rules_tab, Some("rules"));

        // Memory
        let memory_tab = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        let note = gtk4::Label::new(Some(
            "Retained task state (scores, drafts, and session context) stays separate from your durable preferences and clears on restart.",
        ));
        note.set_wrap(true);
        note.set_xalign(0.0);
        note.add_css_class("dim-label");
        memory_tab.append(&note);
        let memory_list = gtk4::ListBox::new();
        memory_tab.append(&scrolled(&memory_list));
        let memory_footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let keep_note = caption(
            "Durable preferences in Rules & Preferences are preserved when resetting memory.",
        );
        keep_note.set_hexpand(true);
        let reset = gtk4::Button::with_label("Reset Airglide’s memory");
        reset.add_css_class("destructive-action");
        memory_footer.append(&keep_note);
        memory_footer.append(&reset);
        memory_tab.append(&memory_footer);
        stack.add_named(&memory_tab, Some("memory"));

        let view = adw::ToolbarView::builder().content(&page).build();
        view.add_top_bar(&adw::HeaderBar::new());
        window.set_content(Some(&view));
        window.set_default_widget(Some(&save));
        task.set_activates_default(true);
        detail.set_activates_default(true);

        let this = Self {
            window,
            state: Rc::new(RefCell::new(State {
                rules: vec![],
                memory: TaskMemoryStore::default(),
                markers: vec![],
                tab: SectionTab::Rules,
                filter: RuleFilter::All,
                draft: RuleDraft::default(),
                loading: false,
            })),
            ui: Rc::new(Widgets {
                heading,
                sections,
                stack,
                filters,
                conflicts,
                rule_list,
                when,
                scope,
                detail,
                marker_row,
                marker,
                anchor,
                sound_note,
                task,
                scope_note,
                save,
                memory_list,
                reset,
            }),
            callbacks: Rc::new(RefCell::new(callbacks)),
            cmd_tx,
        };
        this.wire(&new_rule);
        this.show_draft();
        this
    }

    fn wire(&self, new_rule: &gtk4::Button) {
        let ui = &self.ui;
        for (index, button) in ui.sections.iter().enumerate() {
            let this = self.clone();
            button.connect_toggled(move |b| {
                if b.is_active() {
                    this.state.borrow_mut().tab = SectionTab::ALL[index];
                    this.refresh();
                }
            });
        }
        for (index, button) in ui.filters.iter().enumerate() {
            let this = self.clone();
            button.connect_toggled(move |b| {
                if b.is_active() {
                    this.state.borrow_mut().filter = RuleFilter::ALL[index];
                    this.refresh();
                }
            });
        }
        {
            let this = self.clone();
            new_rule.connect_clicked(move |_| this.reset());
        }
        self.on_edit(&ui.when, |draft, w: &gtk4::DropDown| {
            draft.set_trigger_index(w.selected())
        });
        self.on_edit(&ui.scope, |draft, w: &gtk4::DropDown| {
            draft.rule.scope = if w.selected() == 0 {
                RuleScope::Durable
            } else {
                RuleScope::Session
            };
        });
        self.on_edit(&ui.marker, |draft, w: &gtk4::DropDown| {
            draft.marker_choice = w.selected().min(3)
        });
        self.on_text(&ui.detail, |draft, text| draft.set_detail(text));
        self.on_text(&ui.anchor, |draft, text| draft.anchor = text.into());
        self.on_text(&ui.task, |draft, text| draft.rule.task = text.into());
        {
            let this = self.clone();
            ui.save.connect_clicked(move |_| this.save_draft());
        }
        {
            let this = self.clone();
            ui.reset.connect_clicked(move |_| {
                {
                    let mut s = this.state.borrow_mut();
                    s.memory = TaskMemoryStore::default();
                    s.markers.clear();
                }
                if let Some(cb) = this.callbacks.borrow().on_reset_memory.clone() {
                    cb();
                }
                this.show_memory();
            });
        }
    }

    fn on_edit(&self, widget: &gtk4::DropDown, change: fn(&mut RuleDraft, &gtk4::DropDown)) {
        let this = self.clone();
        widget.connect_selected_notify(move |w| {
            if this.state.borrow().loading {
                return;
            }
            change(&mut this.state.borrow_mut().draft, w);
            this.show_draft();
        });
    }

    fn on_text(&self, widget: &gtk4::Entry, change: fn(&mut RuleDraft, &str)) {
        let this = self.clone();
        widget.connect_changed(move |w| {
            if this.state.borrow().loading {
                return;
            }
            change(&mut this.state.borrow_mut().draft, w.text().as_str());
            this.update_editor();
        });
    }

    pub fn window(&self) -> &adw::ApplicationWindow {
        &self.window
    }

    pub fn present(&self) {
        self.window.present();
    }

    pub fn set_callbacks(&self, callbacks: RulesCallbacks) {
        *self.callbacks.borrow_mut() = callbacks;
    }

    pub fn set_rules(&self, rules: Vec<Rule>) {
        self.state.borrow_mut().rules = rules;
        self.refresh();
    }

    pub fn set_memory(&self, store: TaskMemoryStore) {
        self.state.borrow_mut().memory = store;
        self.show_memory();
    }

    /// Live speech-marker badges with their hit counts.
    pub fn set_markers(&self, markers: Vec<SpeechMarkerHit>) {
        self.state.borrow_mut().markers = markers;
        self.show_memory();
    }

    fn reset(&self) {
        self.state.borrow_mut().draft = RuleDraft::default();
        self.show_draft();
    }

    fn load_for_editing(&self, rule: &Rule) {
        self.state.borrow_mut().draft = RuleDraft::load(rule);
        self.show_draft();
        self.ui.task.grab_focus();
    }

    fn save_draft(&self) {
        let rule = {
            let s = self.state.borrow();
            if !s.draft.can_save() {
                return;
            }
            s.draft.finished()
        };
        {
            let mut s = self.state.borrow_mut();
            match s.rules.iter_mut().find(|r| r.id == rule.id) {
                Some(existing) => *existing = rule.clone(),
                None => s.rules.push(rule.clone()),
            }
        }
        if let Some(cb) = self.callbacks.borrow().on_add_rule.clone() {
            cb(rule);
        }
        self.reset();
    }

    fn set_enabled(&self, id: Uuid, enabled: bool) {
        {
            let mut s = self.state.borrow_mut();
            if s.draft.rule.id == id {
                s.draft.rule.enabled = enabled;
            }
            if let Some(rule) = s.rules.iter_mut().find(|r| r.id == id) {
                rule.enabled = enabled;
            }
        }
        if let Some(cb) = self.callbacks.borrow().on_toggle_rule.clone() {
            cb(id, enabled);
        }
    }

    fn delete(&self, id: Uuid) {
        let editing = {
            let mut s = self.state.borrow_mut();
            s.rules.retain(|r| r.id != id);
            s.draft.rule.id == id
        };
        if editing {
            self.state.borrow_mut().draft = RuleDraft::default();
        }
        let _ = self.cmd_tx.try_send(UiCommand::RemoveRule(id));
        if let Some(cb) = self.callbacks.borrow().on_delete_rule.clone() {
            cb(id);
        }
        // Defer the rebuild: this runs inside the row's own button handler.
        let this = self.clone();
        glib::idle_add_local_once(move || this.show_draft());
    }

    /// Fills the editor widgets from the draft, then refreshes everything.
    fn show_draft(&self) {
        let draft = {
            let mut s = self.state.borrow_mut();
            s.loading = true;
            s.draft.clone()
        };
        let ui = &self.ui;
        ui.when.set_selected(draft.trigger_index());
        ui.scope.set_selected(if draft.rule.scope.is_persistent() {
            0
        } else {
            1
        });
        set_text(&ui.detail, draft.detail());
        ui.marker.set_selected(draft.marker_choice);
        set_text(&ui.anchor, &draft.anchor);
        set_text(&ui.task, &draft.rule.task);
        self.state.borrow_mut().loading = false;
        self.refresh();
    }

    fn update_editor(&self) {
        let s = self.state.borrow();
        let ui = &self.ui;
        let draft = &s.draft;
        let trigger = &draft.rule.trigger;
        let instruction = *trigger == RuleTrigger::Instruction;
        ui.detail.set_visible(matches!(
            trigger,
            RuleTrigger::Phrase(_) | RuleTrigger::Application(_)
        ));
        ui.detail
            .set_placeholder_text(Some(if matches!(trigger, RuleTrigger::Phrase(_)) {
                "Exact phrase, e.g. focus mode"
            } else {
                "App name or app ID, e.g. Text Editor"
            }));
        ui.marker_row.set_visible(instruction);
        ui.anchor.set_visible(draft.marker_choice > 0);
        ui.sound_note
            .set_visible(matches!(trigger, RuleTrigger::Sound(_)));
        let hint = if instruction {
            "Use Thunderbird for email."
        } else {
            "What should Airglide do?"
        };
        ui.task.set_placeholder_text(Some(hint));
        ui.task
            .update_property(&[gtk4::accessible::Property::Label(hint)]);
        ui.scope_note.set_text(if draft.rule.scope.is_persistent() {
            "Saved across restarts."
        } else {
            "Active only until Airglide restarts or session rules are cleared."
        });
        ui.save.set_label(draft.save_title(&s.rules));
        ui.save.set_sensitive(draft.can_save());
    }

    fn refresh(&self) {
        let (tab, filter) = {
            let s = self.state.borrow();
            (s.tab, s.filter)
        };
        let ui = &self.ui;
        ui.heading.set_text(tab.title());
        ui.stack.set_visible_child_name(match tab {
            SectionTab::Rules => "rules",
            SectionTab::Memory => "memory",
        });
        // Their toggled handlers borrow the state, so it is not held here.
        for (index, button) in ui.sections.iter().enumerate() {
            button.set_active(SectionTab::ALL[index] == tab);
        }
        for (index, button) in ui.filters.iter().enumerate() {
            button.set_active(RuleFilter::ALL[index] == filter);
        }
        self.show_conflicts();
        self.show_rules();
        self.show_memory();
        self.update_editor();
    }

    fn show_conflicts(&self) {
        let conflicts = RuleResolver::resolve(&self.state.borrow().rules, None, None).conflicts;
        let banner = &self.ui.conflicts;
        while let Some(child) = banner.first_child() {
            banner.remove(&child);
        }
        banner.set_visible(!conflicts.is_empty());
        if conflicts.is_empty() {
            return;
        }
        let title = gtk4::Label::new(Some(&format!(
            "⚠ {} conflicting rule{} detected",
            conflicts.len(),
            if conflicts.len() == 1 { "" } else { "s" }
        )));
        title.set_xalign(0.0);
        title.add_css_class("caption-heading");
        title.add_css_class("warning");
        banner.append(&title);
        for conflict in conflicts.iter().take(2) {
            banner.append(&caption(&conflict.reason));
        }
    }

    fn show_rules(&self) {
        let list = &self.ui.rule_list;
        list.remove_all();
        let s = self.state.borrow();
        let rules: Vec<Rule> = s
            .rules
            .iter()
            .filter(|r| s.filter.keeps(r))
            .cloned()
            .collect();
        if rules.is_empty() {
            list.append(&unavailable(
                "No saved rules",
                "Add a custom instruction, shortcut, or speech marker below.",
                "preferences-system-symbolic",
            ));
            return;
        }
        for rule in rules {
            list.append(&self.rule_row(&rule, s.draft.rule.id == rule.id));
        }
    }

    fn rule_row(&self, rule: &Rule, editing: bool) -> gtk4::Box {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
        row.set_margin_top(6);
        row.set_margin_bottom(6);
        row.set_margin_start(10);
        row.set_margin_end(6);
        let toggle = gtk4::Switch::builder()
            .active(rule.enabled)
            .valign(gtk4::Align::Center)
            .tooltip_text("Enabled")
            .build();
        toggle.update_property(&[gtk4::accessible::Property::Label("Enabled")]);
        {
            let (this, id) = (self.clone(), rule.id);
            toggle.connect_state_set(move |_, on| {
                this.set_enabled(id, on);
                glib::Propagation::Proceed
            });
        }
        row.append(&toggle);

        let text = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
        text.set_hexpand(true);
        let line = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let trigger = caption(&if rule.is_speech_marker() {
            "Speech marker".to_string()
        } else {
            rule.trigger.label()
        });
        trigger.set_wrap(false);
        line.append(&trigger);
        let scope = gtk4::Label::new(Some(&rule.scope.label()));
        scope.add_css_class("caption");
        scope.add_css_class("airglide-pill");
        line.append(&scope);
        if let Some(placement) = &rule.marker_placement {
            let place = caption(&placement.label());
            place.set_wrap(false);
            line.append(&place);
        }
        text.append(&line);
        let task = gtk4::Label::new(Some(&rule.task));
        task.set_xalign(0.0);
        task.set_wrap(true);
        task.set_lines(2);
        task.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        task.set_tooltip_text(Some(&rule.task));
        if editing {
            task.add_css_class("heading");
        }
        text.append(&task);
        row.append(&text);

        let edit = gtk4::Button::with_label("Edit");
        edit.add_css_class("flat");
        edit.set_valign(gtk4::Align::Center);
        {
            let (this, rule) = (self.clone(), rule.clone());
            edit.connect_clicked(move |_| this.load_for_editing(&rule));
        }
        row.append(&edit);
        let delete = gtk4::Button::from_icon_name("user-trash-symbolic");
        delete.add_css_class("flat");
        delete.set_valign(gtk4::Align::Center);
        delete.set_tooltip_text(Some("Delete rule"));
        delete.update_property(&[gtk4::accessible::Property::Label("Delete rule")]);
        {
            let (this, id) = (self.clone(), rule.id);
            delete.connect_clicked(move |_| this.delete(id));
        }
        row.append(&delete);
        row
    }

    fn show_memory(&self) {
        let list = &self.ui.memory_list;
        list.remove_all();
        let s = self.state.borrow();
        let empty = s.memory.is_empty() && s.markers.is_empty();
        self.ui.reset.set_sensitive(!empty);
        if empty {
            list.append(&unavailable(
                "No retained session memory",
                "Scores, temporary drafts, and live markers for active tasks appear here.",
                "dialog-information-symbolic",
            ));
            return;
        }
        let section = |title: &str| {
            let label = gtk4::Label::new(Some(title));
            label.set_xalign(0.0);
            label.add_css_class("heading");
            label.set_margin_top(8);
            label.set_margin_start(10);
            label.set_margin_bottom(4);
            label
        };
        if !s.memory.items.is_empty() {
            list.append(&section("Retained Task State"));
            for item in &s.memory.items {
                list.append(&entry(
                    &item.key,
                    &format!(
                        "{} · Round {} · {}",
                        item.kind.label(),
                        item.round,
                        item.task_id
                    ),
                    &item.value,
                    false,
                ));
            }
        }
        if !s.markers.is_empty() {
            list.append(&section("Active Speech Markers"));
            for hit in &s.markers {
                list.append(&entry(
                    &hit.badge_text,
                    &hit.placement.label(),
                    &format!("×{}", hit.count),
                    true,
                ));
            }
        }
    }
}

fn entry(title: &str, detail: &str, value: &str, bold: bool) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    row.set_margin_top(6);
    row.set_margin_bottom(6);
    row.set_margin_start(10);
    row.set_margin_end(10);
    let text = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    text.set_hexpand(true);
    let name = gtk4::Label::new(Some(title));
    name.set_xalign(0.0);
    name.set_wrap(true);
    name.add_css_class(if bold { "heading" } else { "body" });
    text.append(&name);
    let detail = caption(detail);
    text.append(&detail);
    row.append(&text);
    let value = gtk4::Label::new(Some(value));
    value.add_css_class("numeric");
    value.add_css_class("dim-label");
    value.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    value.set_max_width_chars(30);
    row.append(&value);
    row
}

fn set_text(entry: &gtk4::Entry, text: &str) {
    if entry.text() != text {
        entry.set_text(text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_filter_sorts_preferences_triggers_and_markers() {
        let preference = Rule::new(
            RuleTrigger::Instruction,
            "Use Thunderbird for email.",
            RuleScope::Durable,
        );
        let phrase = Rule::new(
            RuleTrigger::Phrase("focus mode".into()),
            "Open Text Editor",
            RuleScope::Durable,
        );
        let marker = RuleDraft {
            marker_choice: 1,
            anchor: "Alex".into(),
            ..RuleDraft::default()
        }
        .finished();
        assert_eq!(
            marker.task,
            "Mark false starts or filler words (Above Alex)"
        );
        let keeps = |filter: RuleFilter| {
            [&preference, &phrase, &marker]
                .into_iter()
                .filter(|r| filter.keeps(r))
                .count()
        };
        assert_eq!(keeps(RuleFilter::All), 3);
        assert!(RuleFilter::Preferences.keeps(&preference) && keeps(RuleFilter::Preferences) == 1);
        assert!(RuleFilter::Triggers.keeps(&phrase) && keeps(RuleFilter::Triggers) == 1);
        assert!(RuleFilter::SpeechMarkers.keeps(&marker) && keeps(RuleFilter::SpeechMarkers) == 1);
    }

    #[test]
    fn rule_draft_saves_edits_and_replaces_like_the_mac() {
        let mut draft = RuleDraft::default();
        assert!(!draft.can_save());
        assert_eq!(draft.save_title(&[]), "Add Rule");
        draft.set_trigger_index(1);
        draft.rule.task = "Open Text Editor".into();
        assert!(!draft.can_save(), "a phrase rule needs its phrase");
        draft.set_detail("focus mode");
        assert!(draft.can_save());
        let saved = draft.finished();
        assert!(
            saved
                .trigger
                .matches(&RuleTrigger::Phrase("Focus mode!".into()))
        );

        let mut edit = RuleDraft::load(&saved);
        assert_eq!((edit.trigger_index(), edit.detail()), (1, "focus mode"));
        assert_eq!(
            edit.save_title(std::slice::from_ref(&saved)),
            "Save Changes"
        );
        edit.rule.id = Uuid::new_v4();
        assert_eq!(edit.save_title(&[saved]), "Replace Rule");

        // Switching away from an instruction drops a speech marker.
        let mut marker = RuleDraft {
            marker_choice: 2,
            ..RuleDraft::default()
        };
        marker.set_trigger_index(3);
        assert_eq!(marker.marker_choice, 0);
        assert_eq!(marker.rule.trigger, RuleTrigger::Sound(SoundCue::Snap));
        marker.rule.task = "  Pause playback  ".into();
        let sound = marker.finished();
        assert_eq!(sound.task, "Pause playback");
        assert!(sound.speech_condition.is_none());

        // An anchor naming a tile places the marker above that tile.
        let tile = RuleDraft {
            marker_choice: 3,
            anchor: "left tile".into(),
            ..RuleDraft::default()
        }
        .finished();
        assert_eq!(
            tile.marker_placement,
            Some(MarkerPlacement::AboveTile("left tile".into()))
        );
        assert_eq!(RuleDraft::load(&tile).marker_choice, 3);
    }
}
