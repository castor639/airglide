//! Settings window (`Preferences.swift`): saved models in a sidebar, one model's editor beside
//! it (`ProfileSetup` holds its rules), and the Voice page (`VoicePreferences.swift`).
//!
//! A model is set up by entering a key and letting discovery fill in the rest. The fields stay
//! editable for custom and local endpoints and for anything a provider does not list.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use airglide_core::actions::ActionPace;
use airglide_core::error::UserIssue;
use airglide_core::models::profile_setup::{DiscoveryState, ProbeRunState, ProfileSetup};
use airglide_core::models::{
    ConfigStore, ModelLibrary, ProfileDiscoverySnapshot, ProviderKind, Settings,
};
use airglide_core::presentation::permissions::{PermissionKind, PermissionReport};
use airglide_core::providers::catalog::{
    DiscoveryOptions, ModelCapabilities, ModelCatalog, ModelPace, ProviderCatalog,
};
use airglide_core::traits::SecretVault;
use airglide_core::traits::http::HttpTransport;
use airglide_core::traits::ui::UiCommand;
use airglide_core::voice::preferences::{SpeechSelectionMode, VoiceSettings};
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use uuid::Uuid;

/// Which page to show when opening the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    Models,
    Voice,
}

/// Snapshot of user-editable settings passed into `SettingsWindow`.
#[derive(Debug, Clone, Default)]
pub struct SettingsData {
    pub library: ModelLibrary,
    /// A `--local`-style override the model editor starts from (`launchSettings`).
    pub launch_settings: Option<Settings>,
    pub voice: VoiceSettings,
    pub action_pace: ActionPace,
    pub whisper_model_path: String,
    pub whisper_language: String,
    pub automatic_desktop_actions: bool,
    pub reduce_motion: bool,
}

/// Saves voice settings, the ElevenLabs key (`Some("")` removes the saved one), and the Whisper model
/// path and language.
pub type SaveVoiceFn = Rc<dyn Fn(VoiceSettings, Option<String>, String, String)>;
/// Receives the loaded voices as (id, name), or the error to show.
pub type VoicesLoaded = Rc<dyn Fn(Result<Vec<(String, String)>, String>)>;
/// Loads the ElevenLabs voices with the typed key, or the saved one when it is blank.
pub type LoadVoicesFn = Rc<dyn Fn(Option<String>, VoicesLoaded)>;

/// What the model editor needs to discover, test and save models (`ProfileSetupModel`'s
/// dependencies). Keys go only to the vault (PORTING rule 7).
#[derive(Clone)]
pub struct SetupServices {
    pub rt: tokio::runtime::Handle,
    pub vault: Arc<dyn SecretVault>,
    pub transport: Arc<dyn HttpTransport>,
    /// `None` when there is no config directory; the library then lives in memory.
    pub store: Option<ConfigStore>,
}

/// Callbacks wired by `airglide-app`.
#[derive(Clone, Default)]
pub struct SettingsCallbacks {
    pub services: Option<SetupServices>,
    /// A saved or deleted model's library, already written (`session.applyModels`).
    pub on_models_saved: Option<Rc<dyn Fn(ModelLibrary)>>,
    /// Opens the system settings for a permission (`PermissionsCoordinator.openSettings`).
    pub on_open_permission_settings: Option<Rc<dyn Fn(PermissionKind)>>,
    /// Save updated voice settings, optional ElevenLabs API key, and local Whisper settings.
    pub on_save_voice: Option<SaveVoiceFn>,
    /// Preview spoken voice output with current settings.
    pub on_preview_voice: Option<Rc<dyn Fn(VoiceSettings)>>,
    /// "Load voices" in Voice settings.
    pub on_load_voices: Option<LoadVoicesFn>,
}

const EDITABLE_PROVIDERS: [ProviderKind; 5] = [
    ProviderKind::OpenAICompatible,
    ProviderKind::LocalProcess,
    ProviderKind::Anthropic,
    ProviderKind::Gemini,
    ProviderKind::Custom,
];

/// One entry of the sidebar.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Entry {
    Profile(Uuid),
    Add,
    Voice,
}

/// The model editor's widgets. Fixed rows keep their focus; the panels are redrawn.
struct ModelWidgets {
    sidebar: gtk4::ListBox,
    entries: RefCell<Vec<Entry>>,
    pages: gtk4::Stack,
    heading: gtk4::Label,
    subheading: gtk4::Label,
    delete: gtk4::Button,
    name: adw::EntryRow,
    provider: adw::ComboRow,
    endpoint: adw::EntryRow,
    key: adw::PasswordEntryRow,
    remove_key: adw::SwitchRow,
    key_status: adw::ActionRow,
    discovery: gtk4::Box,
    model_id: adw::EntryRow,
    effort: adw::ComboRow,
    adapter: adw::PreferencesGroup,
    auth_header: adw::EntryRow,
    bearer: adw::SwitchRow,
    template: gtk4::TextView,
    response_path: adw::EntryRow,
    tools_note: gtk4::Label,
    screen: adw::SwitchRow,
    actions: adw::SwitchRow,
    manage_note: gtk4::Label,
    warnings: gtk4::Box,
    test: gtk4::Box,
    error: gtk4::Label,
    skip: gtk4::Button,
}

/// The Settings window.
#[derive(Clone)]
pub struct SettingsWindow {
    window: adw::ApplicationWindow,
    data: Rc<RefCell<SettingsData>>,
    callbacks: Rc<RefCell<SettingsCallbacks>>,
    setup: Rc<RefCell<ProfileSetup>>,
    /// Whether the edited profile's account has a saved key (`hasStoredKey`), read off-thread.
    stored_key: Rc<Cell<bool>>,
    permissions: Rc<RefCell<PermissionReport>>,
    /// Set while widgets are filled from the model, so their signals don't write back.
    syncing: Rc<Cell<bool>>,
    discover_soon: Rc<RefCell<Option<glib::SourceId>>>,
    m: Rc<ModelWidgets>,
    speak_row: adw::SwitchRow,
    read_mode_row: adw::ComboRow,
    local_tts_row: adw::SwitchRow,
    eleven_key_row: adw::PasswordEntryRow,
    remove_key_row: adw::SwitchRow,
    voice_row: adw::ComboRow,
    /// What the Voice list offers as (id, name); the first is the saved voice when not loaded.
    voices: Rc<RefCell<Vec<(String, String)>>>,
    voice_status: gtk4::Label,
    voice_model_row: adw::ComboRow,
    whisper_path_row: adw::EntryRow,
    whisper_lang_row: adw::EntryRow,
    pace_row: adw::ComboRow,
}

fn words(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_wrap(true);
    label
}

fn small(text: &str, class: &str) -> gtk4::Label {
    let label = words(text);
    label.add_css_class("caption");
    label.add_css_class(class);
    label
}

fn line() -> gtk4::Box {
    gtk4::Box::new(gtk4::Orientation::Horizontal, 8)
}

fn clear(panel: &gtk4::Box) {
    while let Some(child) = panel.first_child() {
        panel.remove(&child);
    }
}

fn badge(title: &str, enabled: bool) -> gtk4::Label {
    small(
        &format!("{} {title}", if enabled { "✓" } else { "–" }),
        if enabled { "success" } else { "dim-label" },
    )
}

fn badges(caps: &ModelCapabilities) -> gtk4::Box {
    let row = line();
    row.append(&badge("Vision", caps.vision.is_supported()));
    row.append(&badge("Tools", caps.tools.is_supported()));
    row.append(&badge("Actions", caps.desktop_actions.is_supported()));
    row
}

/// The Mac's raw value of a serialized enum (provenance, pace).
fn raw<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

fn set_entry(row: &impl IsA<gtk4::Editable>, text: &str) {
    if row.text() != text {
        row.set_text(text);
    }
}

fn group(title: &str) -> adw::PreferencesGroup {
    adw::PreferencesGroup::builder().title(title).build()
}

fn panel() -> gtk4::Box {
    let panel = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    panel.set_margin_top(6);
    panel.set_margin_bottom(6);
    panel
}

impl SettingsWindow {
    pub fn new(
        app: &adw::Application,
        cmd_tx: async_channel::Sender<UiCommand>,
        callbacks: SettingsCallbacks,
    ) -> Self {
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Airglide Settings")
            .default_width(812)
            .default_height(650)
            .hide_on_close(true)
            .build();

        let data = Rc::new(RefCell::new(SettingsData::default()));
        let callbacks = Rc::new(RefCell::new(callbacks));

        // Sidebar: saved models, Add Model, Voice.
        let sidebar = gtk4::ListBox::new();
        sidebar.add_css_class("navigation-sidebar");
        let models_title = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        models_title.append(&gtk4::Image::from_icon_name("view-grid-symbolic"));
        let models_label = gtk4::Label::new(Some("Models"));
        models_label.add_css_class("title-3");
        models_title.append(&models_label);
        models_title.set_margin_start(12);
        models_title.set_margin_top(14);
        models_title.set_margin_bottom(6);
        let rail = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        rail.append(&models_title);
        rail.append(
            &gtk4::ScrolledWindow::builder()
                .child(&sidebar)
                .vexpand(true)
                .hscrollbar_policy(gtk4::PolicyType::Never)
                .build(),
        );
        rail.set_size_request(217, -1);
        rail.add_css_class("sidebar-pane");

        // Model editor
        let editor = adw::PreferencesPage::new();
        let top = line();
        let titles = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        titles.set_hexpand(true);
        let heading = words("Add model");
        heading.add_css_class("title-2");
        let subheading =
            words("Enter a provider key, discover compatible models, then save and test.");
        subheading.add_css_class("dim-label");
        titles.append(&heading);
        titles.append(&subheading);
        let delete = gtk4::Button::from_icon_name("user-trash-symbolic");
        delete.set_tooltip_text(Some("Delete model"));
        delete.update_property(&[gtk4::accessible::Property::Label("Delete model")]);
        delete.add_css_class("destructive-action");
        delete.set_valign(gtk4::Align::Start);
        top.append(&titles);
        top.append(&delete);
        let top_group = adw::PreferencesGroup::new();
        top_group.add(&top);
        editor.add(&top_group);

        let connection = group("Provider and key");
        let name = adw::EntryRow::builder()
            .title("Display name · optional")
            .build();
        let provider_names: Vec<&str> = EDITABLE_PROVIDERS.iter().map(|p| p.raw_value()).collect();
        let provider = adw::ComboRow::builder()
            .title("Provider")
            .model(&gtk4::StringList::new(&provider_names))
            .build();
        let endpoint = adw::EntryRow::builder().title("POST endpoint").build();
        let key = adw::PasswordEntryRow::builder().title("API key").build();
        let remove_key = adw::SwitchRow::builder().title("Remove saved key").build();
        let key_status = adw::ActionRow::new();
        key_status.set_use_markup(false);
        key_status.add_prefix(&gtk4::Image::from_icon_name("system-lock-screen-symbolic"));
        key_status.add_css_class("dim-label");
        for row in [
            name.upcast_ref::<gtk4::Widget>(),
            provider.upcast_ref(),
            endpoint.upcast_ref(),
            key.upcast_ref(),
            remove_key.upcast_ref(),
            key_status.upcast_ref(),
        ] {
            connection.add(row);
        }
        editor.add(&connection);

        let discovery_group = group("Model and tool discovery");
        let discovery = panel();
        discovery_group.add(&discovery);
        editor.add(&discovery_group);
        // A second group keeps the Model ID row below the discovery results, as on the Mac.
        let model_group = adw::PreferencesGroup::new();
        let model_id = adw::EntryRow::builder()
            .title("Model ID · from your provider")
            .build();
        model_group.add(&model_id);
        let effort = adw::ComboRow::builder()
            .title("Reasoning effort")
            .model(&gtk4::StringList::new(&[
                "Provider default",
                "Low",
                "Medium",
                "High",
            ]))
            .build();
        model_group.add(&effort);
        editor.add(&model_group);

        let adapter = group("JSON adapter");
        let auth_header = adw::EntryRow::builder()
            .title("Authentication header")
            .build();
        let bearer = adw::SwitchRow::builder()
            .title("Prefix key with Bearer")
            .build();
        adapter.add(&auth_header);
        adapter.add(&bearer);
        let body = panel();
        body.append(&small(
            "Request body · use $prompt, $model, $jpeg or $dataURL as JSON string values.",
            "dim-label",
        ));
        let template = gtk4::TextView::builder()
            .monospace(true)
            .wrap_mode(gtk4::WrapMode::WordChar)
            .height_request(76)
            .top_margin(6)
            .bottom_margin(6)
            .left_margin(6)
            .right_margin(6)
            .build();
        template.add_css_class("card");
        template.update_property(&[gtk4::accessible::Property::Label("Request body")]);
        body.append(&template);
        adapter.add(&body);
        let response_path = adw::EntryRow::builder()
            .title("Response path · blank for root or e.g. results.0.text")
            .build();
        adapter.add(&response_path);
        editor.add(&adapter);

        let capabilities = group("Capabilities and permissions");
        let tools_note = words(
            "Linux tools run immediately. The planner receives text and recent output. Video edits run on your computer.",
        );
        tools_note.set_margin_top(6);
        let screen = adw::SwitchRow::builder()
            .title("Use screen context")
            .subtitle("Each step sends your display to this model. Without Screen Capture, Airglide uses text only.")
            .build();
        let actions = adw::SwitchRow::builder()
            .title("Allow desktop actions with individual approval")
            .build();
        let manage_note = small(
            "Manage Screen Capture and Desktop Control from the tray icon under Permissions.",
            "dim-label",
        );
        manage_note.set_margin_top(6);
        let warnings = panel();
        capabilities.add(&tools_note);
        capabilities.add(&screen);
        capabilities.add(&actions);
        capabilities.add(&manage_note);
        capabilities.add(&warnings);
        editor.add(&capabilities);

        let check = group("Connection check");
        let test = panel();
        check.add(&test);
        editor.add(&check);

        let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        footer.set_margin_top(10);
        footer.set_margin_bottom(12);
        footer.set_margin_start(16);
        footer.set_margin_end(16);
        let error = words("");
        error.add_css_class("error");
        error.set_hexpand(true);
        let skip = gtk4::Button::with_label("Skip for now");
        skip.set_tooltip_text(Some(
            "Keep the compact mark accessible in Offline preview mode.",
        ));
        let cancel = gtk4::Button::with_label("Cancel");
        let save = gtk4::Button::with_label("Save and Use");
        save.add_css_class("suggested-action");
        footer.append(&error);
        footer.append(&skip);
        footer.append(&cancel);
        footer.append(&save);
        let model_page = adw::ToolbarView::builder().content(&editor).build();
        model_page.add_bottom_bar(&footer);

        // =================================================================
        // Voice
        // =================================================================
        let voice_page = adw::PreferencesPage::new();

        let tts_group = adw::PreferencesGroup::builder()
            .title("Voice")
            .description("Speech output toggles independently from microphone listening. When set to selected content only, Airglide speaks only items you explicitly ask to read aloud.")
            .build();

        // Like the Mac form, the switch is saved with Save Voice.
        let speak_row = adw::SwitchRow::builder().title("Speak replies").build();

        let read_modes = gtk4::StringList::new(&[
            SpeechSelectionMode::AllReplies.title(),
            SpeechSelectionMode::SelectedOnly.title(),
        ]);
        let read_mode_row = adw::ComboRow::builder()
            .title("Read aloud")
            .model(&read_modes)
            .build();

        let local_tts_row = adw::SwitchRow::builder()
            .title("Use Linux speech when ElevenLabs key is missing")
            .active(false)
            .build();

        let eleven_group = adw::PreferencesGroup::builder()
            .title("ElevenLabs")
            .description("Stored separately in the Secret Service")
            .build();
        let eleven_key_row = adw::PasswordEntryRow::builder()
            .title("API key · Blank keeps saved key")
            .build();
        let remove_key_row = adw::SwitchRow::builder().title("Remove saved key").build();

        let voice_row = adw::ComboRow::builder().title("Voice").build();
        let load_voices_btn = gtk4::Button::builder()
            .label("Load voices")
            .valign(gtk4::Align::Center)
            .build();
        voice_row.add_suffix(&load_voices_btn);
        let voice_status = gtk4::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .css_classes(["error"])
            .build();

        let voice_model_labels: Vec<&str> =
            VoiceSettings::MODELS.iter().map(|(_, lbl)| *lbl).collect();
        let voice_models = gtk4::StringList::new(&voice_model_labels);
        let voice_model_row = adw::ComboRow::builder()
            .title("Speech model")
            .model(&voice_models)
            .build();

        tts_group.add(&speak_row);
        tts_group.add(&read_mode_row);
        tts_group.add(&local_tts_row);
        voice_page.add(&tts_group);
        eleven_group.add(&eleven_key_row);
        eleven_group.add(&remove_key_row);
        eleven_group.add(&voice_row);
        eleven_group.add(&voice_model_row);
        eleven_group.add(&voice_status);
        voice_page.add(&eleven_group);

        let stt_group = adw::PreferencesGroup::builder()
            .title("Speech Recognition (Local Whisper STT)")
            .description("Optional local transcription for voice commands.")
            .build();

        let whisper_path_row = adw::EntryRow::builder().title("Whisper Model Path").build();
        let whisper_lang_row = adw::EntryRow::builder()
            .title("Language Code (e.g. en, auto)")
            .text("auto")
            .build();

        let pace_labels: Vec<&str> = ActionPace::ALL.iter().map(|p| p.raw_value()).collect();
        let pace_list = gtk4::StringList::new(&pace_labels);
        let pace_row = adw::ComboRow::builder()
            .title("Action pace")
            .subtitle("Controls pointer travel settle time between automated steps")
            .model(&pace_list)
            .selected(1)
            .build();
        {
            let tx = cmd_tx.clone();
            pace_row.connect_selected_notify(move |combo| {
                let idx = combo.selected() as usize;
                if let Some(&pace) = ActionPace::ALL.get(idx) {
                    let _ = tx.try_send(UiCommand::SetActionPace(pace));
                }
            });
        }

        stt_group.add(&whisper_path_row);
        stt_group.add(&whisper_lang_row);
        stt_group.add(&pace_row);
        voice_page.add(&stt_group);

        let voice_actions_group = adw::PreferencesGroup::new();
        let voice_btns = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let preview_voice_btn = gtk4::Button::with_label("Preview Voice");
        let save_voice_btn = gtk4::Button::with_label("Save Voice");
        save_voice_btn.add_css_class("suggested-action");
        voice_btns.append(&preview_voice_btn);
        voice_btns.append(&save_voice_btn);
        voice_actions_group.add(&voice_btns);
        voice_page.add(&voice_actions_group);

        let pages = gtk4::Stack::new();
        pages.set_hexpand(true);
        pages.add_named(&model_page, Some("model"));
        pages.add_named(&voice_page, Some("voice"));
        let split = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        split.append(&rail);
        split.append(&gtk4::Separator::new(gtk4::Orientation::Vertical));
        split.append(&pages);
        let view = adw::ToolbarView::builder().content(&split).build();
        view.add_top_bar(&adw::HeaderBar::new());
        window.set_content(Some(&view));

        let instance = Self {
            window,
            data,
            callbacks,
            setup: Rc::new(RefCell::new(ProfileSetup::new(
                ModelLibrary::default(),
                None,
            ))),
            stored_key: Rc::new(Cell::new(false)),
            permissions: Rc::new(RefCell::new(PermissionReport::default())),
            syncing: Rc::new(Cell::new(false)),
            discover_soon: Rc::new(RefCell::new(None)),
            m: Rc::new(ModelWidgets {
                sidebar,
                entries: RefCell::new(vec![]),
                pages,
                heading,
                subheading,
                delete,
                name,
                provider,
                endpoint,
                key,
                remove_key,
                key_status,
                discovery,
                model_id,
                effort,
                adapter,
                auth_header,
                bearer,
                template,
                response_path,
                tools_note,
                screen,
                actions,
                manage_note,
                warnings,
                test,
                error,
                skip,
            }),
            speak_row,
            read_mode_row,
            local_tts_row,
            eleven_key_row,
            remove_key_row,
            voice_row,
            voices: Rc::new(RefCell::new(vec![])),
            voice_status,
            voice_model_row,
            whisper_path_row,
            whisper_lang_row,
            pace_row,
        };
        instance.wire_models(&cancel, &save);
        {
            let inst = instance.clone();
            save_voice_btn.connect_clicked(move |_| {
                let voice = inst.build_voice_settings();
                let key = if inst.remove_key_row.is_active() {
                    Some(String::new())
                } else {
                    non_empty_string(&inst.eleven_key_row.text())
                };
                let w_path = inst.whisper_path_row.text().trim().to_string();
                let w_lang = inst.whisper_lang_row.text().trim().to_string();
                {
                    let mut d = inst.data.borrow_mut();
                    d.voice = voice.clone();
                    d.whisper_model_path = w_path.clone();
                    d.whisper_language = w_lang.clone();
                }
                if let Some(cb) = inst.callbacks.borrow().on_save_voice.clone() {
                    cb(voice, key, w_path, w_lang);
                }
            });
        }
        {
            let inst = instance.clone();
            let refresh = move || {
                // Without a key only the local voice can speak (`VoicePreferences`).
                let remove = inst.remove_key_row.is_active();
                let local = inst.local_tts_row.is_active();
                if remove && !local {
                    inst.speak_row.set_active(false);
                }
                inst.speak_row.set_sensitive(!remove || local);
                inst.eleven_key_row.set_sensitive(!remove);
                inst.voice_row.set_sensitive(!remove);
                inst.voice_model_row.set_sensitive(!remove);
            };
            let again = refresh.clone();
            instance
                .remove_key_row
                .connect_active_notify(move |_| refresh());
            instance
                .local_tts_row
                .connect_active_notify(move |_| again());
        }
        {
            let inst = instance.clone();
            instance.eleven_key_row.connect_changed(move |_| {
                // A new key may list other voices.
                let current = inst.build_voice_settings();
                inst.set_voices(&current, vec![]);
            });
        }
        {
            let inst = instance.clone();
            load_voices_btn.connect_clicked(move |button| {
                let Some(load) = inst.callbacks.borrow().on_load_voices.clone() else {
                    return;
                };
                inst.voice_status.set_text("");
                button.set_sensitive(false);
                let (inst, button) = (inst.clone(), button.clone());
                load(
                    non_empty_string(&inst.eleven_key_row.text()),
                    Rc::new(move |result| {
                        button.set_sensitive(true);
                        let current = inst.build_voice_settings();
                        match result {
                            Ok(voices) if voices.is_empty() => inst
                                .voice_status
                                .set_text("No voices found. Enter a voice ID."),
                            Ok(voices) => inst.set_voices(&current, voices),
                            Err(message) => inst.voice_status.set_text(&message),
                        }
                    }),
                );
            });
        }
        {
            let inst = instance.clone();
            preview_voice_btn.connect_clicked(move |_| {
                let voice = inst.build_voice_settings();
                if let Some(cb) = inst.callbacks.borrow().on_preview_voice.clone() {
                    cb(voice);
                }
            });
        }
        instance.refresh();
        instance
    }

    pub fn window(&self) -> &adw::ApplicationWindow {
        &self.window
    }

    pub fn set_callbacks(&self, callbacks: SettingsCallbacks) {
        *self.callbacks.borrow_mut() = callbacks;
    }

    pub fn load_data(&self, new_data: SettingsData, _cmd_tx: async_channel::Sender<UiCommand>) {
        self.speak_row.set_active(new_data.voice.enabled);
        self.read_mode_row.set_selected(match new_data.voice.mode {
            SpeechSelectionMode::AllReplies => 0,
            SpeechSelectionMode::SelectedOnly => 1,
        });
        self.local_tts_row
            .set_active(new_data.voice.fallback_to_local_speech);
        self.remove_key_row.set_active(false);
        self.voice_status.set_text("");
        self.set_voices(&new_data.voice, vec![]);
        if let Some(idx) = VoiceSettings::MODELS
            .iter()
            .position(|(id, _)| *id == new_data.voice.model)
        {
            self.voice_model_row.set_selected(idx as u32);
        }
        self.whisper_path_row.set_text(&new_data.whisper_model_path);
        self.whisper_lang_row.set_text(&new_data.whisper_language);
        if let Some(p_idx) = ActionPace::ALL
            .iter()
            .position(|p| *p == new_data.action_pace)
        {
            self.pace_row.set_selected(p_idx as u32);
        }
        *self.data.borrow_mut() = new_data;
        // An open editor keeps its own copy, like the Mac's `ProfileSetupModel`.
        if !self.window.is_visible() {
            self.begin_setup();
        } else {
            self.refresh();
        }
    }

    /// Permission state for the capability warnings (`permissions.snapshot`).
    pub fn set_permission_report(&self, report: PermissionReport) {
        *self.permissions.borrow_mut() = report;
        self.refresh();
    }

    pub fn present_tab(&self, tab: SettingsTab) {
        if !self.window.is_visible() {
            self.begin_setup();
        }
        self.show_page(tab == SettingsTab::Voice);
        self.window.present();
    }

    /// A fresh editor on the saved library, as when the Mac opens Preferences.
    fn begin_setup(&self) {
        self.cancel_discover_soon();
        let (library, launch) = {
            let d = self.data.borrow();
            (d.library.clone(), d.launch_settings.clone())
        };
        *self.setup.borrow_mut() = ProfileSetup::new(library, launch);
        self.check_stored_key();
        self.refresh();
    }

    fn show_page(&self, voice: bool) {
        self.m
            .pages
            .set_visible_child_name(if voice { "voice" } else { "model" });
        self.draw_sidebar();
    }

    fn services(&self) -> Option<SetupServices> {
        self.callbacks.borrow().services.clone()
    }

    /// Runs `work` on Tokio, then `then` with its result back on the GTK thread.
    fn on_tokio<T: Send + 'static>(
        &self,
        work: impl Future<Output = T> + Send + 'static,
        then: impl FnOnce(&Self, T) + 'static,
    ) {
        let Some(services) = self.services() else {
            return;
        };
        let job = services.rt.spawn(work);
        let this = self.clone();
        glib::spawn_future_local(async move {
            if let Ok(value) = job.await {
                then(&this, value);
            }
        });
    }

    fn check_stored_key(&self) {
        self.stored_key.set(false);
        let Some(services) = self.services() else {
            return;
        };
        let setup = self.setup.borrow().clone();
        let draft = setup.draft.id;
        self.on_tokio(
            async move { setup.has_stored_key(&*services.vault).await },
            move |this, stored| {
                if this.setup.borrow().draft.id == draft {
                    this.stored_key.set(stored);
                    this.refresh();
                }
            },
        );
    }

    /// Edits the model, then redraws once the current signal has returned.
    fn edit(&self, change: impl FnOnce(&mut ProfileSetup)) {
        if self.syncing.get() {
            return;
        }
        change(&mut self.setup.borrow_mut());
        let this = self.clone();
        glib::idle_add_local_once(move || this.refresh());
    }

    fn wire_models(&self, cancel: &gtk4::Button, save: &gtk4::Button) {
        let m = &self.m;
        {
            let this = self.clone();
            m.sidebar.connect_row_activated(move |_, row| {
                let entry = this.m.entries.borrow().get(row.index() as usize).copied();
                match entry {
                    Some(Entry::Voice) => this.show_page(true),
                    Some(Entry::Add) => {
                        this.setup.borrow_mut().begin_new_profile();
                        this.after_switch();
                    }
                    Some(Entry::Profile(id)) => {
                        let profile = this.setup.borrow().library.profile(id).cloned();
                        if let Some(profile) = profile {
                            this.setup.borrow_mut().select_profile(profile);
                        }
                        this.after_switch();
                    }
                    None => {}
                }
            });
        }
        {
            let this = self.clone();
            m.name.connect_changed(move |row| {
                let text = row.text().to_string();
                this.edit(|s| s.draft.name = text);
            });
        }
        {
            let this = self.clone();
            m.provider.connect_selected_notify(move |row| {
                if let Some(&kind) = EDITABLE_PROVIDERS.get(row.selected() as usize) {
                    this.edit(|s| s.select_provider(kind));
                }
            });
        }
        {
            let this = self.clone();
            m.endpoint.connect_changed(move |row| {
                let text = row.text().to_string();
                this.edit(|s| {
                    s.draft.settings.endpoint = text;
                    s.endpoint_changed();
                });
            });
        }
        {
            let this = self.clone();
            m.key.connect_changed(move |row| {
                let text = row.text().to_string();
                if this.syncing.get() {
                    return;
                }
                let typed = !text.is_empty();
                this.edit(|s| {
                    s.key = text;
                    s.credentials_changed();
                });
                // Discovery starts by itself once the key has stopped changing.
                this.cancel_discover_soon();
                if typed {
                    let soon = this.clone();
                    let id = glib::timeout_add_local_once(Duration::from_millis(750), move || {
                        soon.discover_soon.borrow_mut().take();
                        let idle = {
                            let s = soon.setup.borrow();
                            !s.key.is_empty() && s.discovery == DiscoveryState::Idle
                        };
                        if idle {
                            soon.start_discovery();
                        }
                    });
                    *this.discover_soon.borrow_mut() = Some(id);
                }
            });
        }
        {
            let this = self.clone();
            m.remove_key
                .connect_active_notify(move |row| this.edit(|s| s.remove = row.is_active()));
        }
        {
            let this = self.clone();
            m.effort.connect_selected_notify(move |row| {
                let effort = (row.selected() as usize)
                    .checked_sub(1)
                    .and_then(|i| Settings::EFFORT_LEVELS.get(i))
                    .map(|e| e.to_string());
                this.edit(|s| s.draft.settings.effort = effort);
            });
        }
        {
            let this = self.clone();
            m.model_id.connect_changed(move |row| {
                let text = row.text().to_string();
                this.edit(|s| s.draft.settings.model = text);
            });
        }
        {
            let this = self.clone();
            m.auth_header.connect_changed(move |row| {
                let text = row.text().to_string();
                this.edit(|s| s.draft.settings.auth_header = text);
            });
        }
        {
            let this = self.clone();
            m.bearer.connect_active_notify(move |row| {
                this.edit(|s| s.draft.settings.bearer = row.is_active())
            });
        }
        {
            let this = self.clone();
            m.template.buffer().connect_changed(move |buffer| {
                let text = buffer
                    .text(&buffer.start_iter(), &buffer.end_iter(), false)
                    .to_string();
                this.edit(|s| s.draft.settings.template = text);
            });
        }
        {
            let this = self.clone();
            m.response_path.connect_changed(move |row| {
                let text = row.text().to_string();
                this.edit(|s| s.draft.settings.response_path = text);
            });
        }
        {
            let this = self.clone();
            m.screen.connect_active_notify(move |row| {
                this.edit(|s| s.draft.settings.screen_context = Some(row.is_active()))
            });
        }
        {
            let this = self.clone();
            m.actions.connect_active_notify(move |row| {
                this.edit(|s| s.draft.settings.allow_actions = row.is_active())
            });
        }
        {
            let this = self.clone();
            m.delete.connect_clicked(move |_| this.confirm_delete());
        }
        for button in [&m.skip, cancel] {
            let this = self.clone();
            button.connect_clicked(move |_| this.close());
        }
        {
            let this = self.clone();
            save.connect_clicked(move |_| this.save());
        }
        {
            let this = self.clone();
            self.window.connect_close_request(move |_| {
                this.cancel_discover_soon();
                this.setup.borrow_mut().cancel_async_work();
                glib::Propagation::Proceed
            });
        }
    }

    fn after_switch(&self) {
        self.cancel_discover_soon();
        self.check_stored_key();
        self.show_page(false);
        self.refresh();
    }

    fn cancel_discover_soon(&self) {
        if let Some(id) = self.discover_soon.borrow_mut().take() {
            id.remove();
        }
    }

    fn close(&self) {
        self.cancel_discover_soon();
        self.setup.borrow_mut().cancel_async_work();
        self.window.set_visible(false);
    }

    fn start_discovery(&self) {
        let Some(services) = self.services() else {
            return;
        };
        let snapshot = self.setup.borrow().clone();
        let vault = services.vault.clone();
        self.on_tokio(
            async move {
                let secret = snapshot.resolve_effective_key(&*vault).await;
                (snapshot, secret)
            },
            move |this, (snapshot, secret)| {
                let pending = {
                    let mut s = this.setup.borrow_mut();
                    // The key was resolved for this draft; a changed one starts over.
                    if s.draft != snapshot.draft || s.key != snapshot.key {
                        return;
                    }
                    s.begin_discovery_with(secret)
                };
                this.refresh();
                let Some(pending) = pending else {
                    return;
                };
                let transport = services.transport.clone();
                let request = pending.clone();
                this.on_tokio(
                    async move {
                        ProviderCatalog::discover(
                            &*transport,
                            &request.settings,
                            &request.secret,
                            DiscoveryOptions::default(),
                        )
                        .await
                    },
                    move |this, result| {
                        this.setup.borrow_mut().finish_discovery(&pending, result);
                        this.refresh();
                    },
                );
            },
        );
    }

    fn start_probe(&self) {
        let Some(services) = self.services() else {
            return;
        };
        let snapshot = self.setup.borrow().clone();
        let vault = services.vault.clone();
        self.on_tokio(
            async move {
                let secret = snapshot.resolve_effective_key(&*vault).await;
                (snapshot, secret)
            },
            move |this, (snapshot, secret)| {
                let pending = {
                    let mut s = this.setup.borrow_mut();
                    if s.draft != snapshot.draft || s.key != snapshot.key {
                        return;
                    }
                    s.begin_probe_with(secret)
                };
                this.refresh();
                let Some(pending) = pending else {
                    return;
                };
                let transport = services.transport.clone();
                let request = pending.clone();
                this.on_tokio(
                    async move {
                        ProviderCatalog::probe(
                            &*transport,
                            &request.settings,
                            &request.secret,
                            Duration::from_secs(15),
                        )
                        .await
                    },
                    move |this, result| {
                        this.setup.borrow_mut().finish_probe(&pending, result);
                        this.refresh();
                    },
                );
            },
        );
    }

    fn save(&self) {
        let Some(services) = self.services() else {
            self.setup.borrow_mut().error = "Settings can't be saved in this preview.".into();
            self.refresh();
            return;
        };
        self.cancel_discover_soon();
        let mut setup = self.setup.borrow().clone();
        self.on_tokio(
            async move {
                let result = setup.save(&*services.vault, services.store.as_ref()).await;
                (setup, result)
            },
            |this, (setup, result)| this.adopt(setup, result.map(Some)),
        );
    }

    fn confirm_delete(&self) {
        let dialog = adw::AlertDialog::new(Some("Delete this model and its saved API key?"), None);
        dialog.add_responses(&[("cancel", "Cancel"), ("delete", "Delete")]);
        dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        dialog.set_close_response("cancel");
        let this = self.clone();
        dialog.connect_response(None, move |_, response| {
            if response != "delete" {
                return;
            }
            let Some(services) = this.services() else {
                return;
            };
            let mut setup = this.setup.borrow().clone();
            this.on_tokio(
                async move {
                    let result = setup
                        .delete(&*services.vault, services.store.as_ref())
                        .await;
                    (setup, result)
                },
                |this, (setup, result)| this.adopt(setup, result),
            );
        });
        dialog.present(Some(&self.window));
    }

    /// Takes a saved or deleted library and closes, or shows why it failed.
    fn adopt(&self, setup: ProfileSetup, result: Result<Option<ModelLibrary>, UserIssue>) {
        match result {
            Ok(Some(library)) => {
                *self.setup.borrow_mut() = setup;
                self.data.borrow_mut().library = library.clone();
                if let Some(cb) = self.callbacks.borrow().on_models_saved.clone() {
                    cb(library);
                }
                self.close();
            }
            Ok(None) => {}
            Err(issue) => {
                self.setup.borrow_mut().error = issue.0;
                self.refresh();
            }
        }
    }

    /// Brings every part of the model page in line with the model.
    fn refresh(&self) {
        if self.syncing.get() {
            return;
        }
        self.syncing.set(true);
        self.sync_fields();
        self.draw_sidebar();
        self.draw_discovery();
        self.draw_capabilities();
        self.draw_test();
        self.syncing.set(false);
    }

    fn sync_fields(&self) {
        let m = &self.m;
        let s = self.setup.borrow();
        let settings = &s.draft.settings;
        let original = s.original().is_some();
        let fresh = s.is_fresh_install();
        m.heading.set_text(if original {
            "Edit model"
        } else if fresh {
            "Set up your first model"
        } else {
            "Add model"
        });
        m.subheading.set_visible(fresh);
        m.delete.set_visible(original);
        m.skip.set_visible(fresh);
        set_entry(&m.name, &s.draft.name);
        if let Some(index) = EDITABLE_PROVIDERS
            .iter()
            .position(|p| *p == settings.provider)
        {
            m.provider.set_selected(index as u32);
        }
        set_entry(&m.endpoint, &settings.endpoint);
        set_entry(&m.key, &s.key);
        let stored = s.keeps_account() && self.stored_key.get();
        m.key.set_title(if stored {
            "API key · blank keeps saved key"
        } else {
            "API key · optional for local models"
        });
        m.key.set_sensitive(!s.remove);
        m.remove_key.set_visible(stored);
        m.remove_key.set_active(s.remove);
        m.key_status
            .set_title(&s.key_status_label_with(self.stored_key.get()));
        set_entry(&m.model_id, &settings.model);
        m.effort.set_visible(settings.takes_effort());
        let effort = settings
            .saved_effort()
            .and_then(|e| Settings::EFFORT_LEVELS.iter().position(|l| *l == e))
            .map_or(0, |i| i + 1);
        if m.effort.selected() != effort as u32 {
            m.effort.set_selected(effort as u32);
        }
        set_entry(&m.auth_header, &settings.auth_header);
        m.bearer.set_active(settings.bearer);
        let buffer = m.template.buffer();
        if buffer.text(&buffer.start_iter(), &buffer.end_iter(), false) != settings.template {
            buffer.set_text(&settings.template);
        }
        set_entry(&m.response_path, &settings.response_path);
        m.adapter
            .set_visible(settings.provider == ProviderKind::Custom);
        m.error.set_text(&s.error);
    }

    fn draw_sidebar(&self) {
        let m = &self.m;
        m.sidebar.remove_all();
        let s = self.setup.borrow();
        let voice = m.pages.visible_child_name().as_deref() == Some("voice");
        let mut entries = vec![];
        let mut current = None;
        let add_row = |title: &str, caption: &str, active: bool| {
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            row.set_margin_top(6);
            row.set_margin_bottom(6);
            let text = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
            text.set_hexpand(true);
            let name = words(title);
            name.set_wrap(false);
            name.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            text.append(&name);
            if !caption.is_empty() {
                let detail = small(caption, "dim-label");
                detail.set_wrap(false);
                detail.set_ellipsize(gtk4::pango::EllipsizeMode::End);
                text.append(&detail);
            }
            row.append(&text);
            if active {
                let check = gtk4::Image::from_icon_name("object-select-symbolic");
                check.add_css_class("accent");
                check.update_property(&[gtk4::accessible::Property::Label("Active")]);
                row.append(&check);
            }
            m.sidebar.append(&row);
        };
        for profile in &s.library.profiles {
            if !voice && s.draft.id == profile.id {
                current = Some(entries.len());
            }
            entries.push(Entry::Profile(profile.id));
            add_row(
                &profile.title(),
                profile.settings.provider.raw_value(),
                s.library.selected == Some(profile.id),
            );
        }
        if !voice && s.original().is_none() {
            current = Some(entries.len());
        }
        entries.push(Entry::Add);
        add_row("+  Add Model", "", false);
        if voice {
            current = Some(entries.len());
        }
        entries.push(Entry::Voice);
        add_row("Voice", "", false);
        if let Some(row) = m.sidebar.row_at_index(entries.len() as i32 - 1) {
            row.set_header(Some(&gtk4::Separator::new(gtk4::Orientation::Horizontal)));
        }
        if let Some(row) = current.and_then(|i| m.sidebar.row_at_index(i as i32)) {
            m.sidebar.select_row(Some(&row));
        }
        *m.entries.borrow_mut() = entries;
    }

    /// A button whose action runs after the current redraw.
    fn push(&self, title: &str, action: impl Fn(&Self) + 'static) -> gtk4::Button {
        let button = gtk4::Button::with_label(title);
        button.set_valign(gtk4::Align::Center);
        let this = self.clone();
        let action = Rc::new(action);
        button.connect_clicked(move |_| {
            let (this, action) = (this.clone(), action.clone());
            glib::idle_add_local_once(move || action(&this));
        });
        button
    }

    fn draw_discovery(&self) {
        let panel = &self.m.discovery;
        clear(panel);
        let s = self.setup.borrow();
        let row = line();
        if s.discovery == DiscoveryState::Discovering {
            row.append(&gtk4::Spinner::builder().spinning(true).build());
            row.append(&small(
                "Discovering available models and tools…",
                "dim-label",
            ));
            row.append(&self.push("Cancel", |this| {
                this.setup.borrow_mut().cancel_discovery(true);
                this.refresh();
            }));
        } else {
            row.append(&self.push("Discover models", |this| this.start_discovery()));
            let found = s.loaded_catalog().map_or(0, |c| c.candidates.len());
            if found > 0 {
                row.append(&small(&format!("{found} found"), "dim-label"));
            }
        }
        panel.append(&row);
        match &s.discovery {
            DiscoveryState::Idle => {
                if let Some(saved) = &s.draft.discovery {
                    panel.append(&saved_summary(saved));
                }
            }
            DiscoveryState::Discovering => {}
            DiscoveryState::Cancelled => panel.append(&small(
                "Discovery cancelled. Enter a Model ID manually or retry.",
                "dim-label",
            )),
            DiscoveryState::Failed {
                message,
                retryable,
                gaps,
            } => {
                let failure = words(message);
                failure.add_css_class("error");
                panel.append(&failure);
                for gap in gaps {
                    panel.append(&small(&format!("• {gap}"), "dim-label"));
                }
                let retry = line();
                if *retryable {
                    retry.append(&self.push("Retry discovery", |this| this.start_discovery()));
                }
                retry.append(&small(
                    "Enter a Model ID manually below if needed.",
                    "dim-label",
                ));
                panel.append(&retry);
            }
            DiscoveryState::Loaded(catalog) => self.draw_catalog(panel, &s, catalog),
        }
    }

    fn draw_catalog(&self, panel: &gtk4::Box, s: &ProfileSetup, catalog: &ModelCatalog) {
        let settings = &s.draft.settings;
        if let Some(id) = s.unlisted_model_id() {
            panel.append(&small(
                &format!(
                    "⚠ “{id}” wasn’t listed. Choose a discovered model or use Test request to check this ID."
                ),
                "warning",
            ));
        }
        if !catalog.summary.is_empty() {
            panel.append(&small(&catalog.summary, "dim-label"));
        }
        if let Some(recommendation) = &catalog.recommendation {
            let row = line();
            let text = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
            text.set_hexpand(true);
            let title = words(&format!("✦ Recommended: {}", recommendation.model_id));
            title.add_css_class("heading");
            text.append(&title);
            text.append(&small(&recommendation.reason, "dim-label"));
            row.append(&text);
            if settings.model != recommendation.model_id
                || recommendation.screen_context != settings.uses_screen()
                || recommendation.allow_actions != settings.allow_actions
            {
                let title = if recommendation.allow_actions {
                    "Use with screen and actions"
                } else if recommendation.screen_context {
                    "Use with screen"
                } else {
                    "Use text only"
                };
                let chosen = recommendation.clone();
                row.append(&self.push(title, move |this| {
                    this.setup.borrow_mut().apply_recommendation(&chosen);
                    this.refresh();
                }));
            }
            panel.append(&row);
        }
        if !catalog.candidates.is_empty() {
            let mut ids: Vec<String> = vec![];
            let mut titles: Vec<String> = vec![];
            if s.selected_candidate().is_none() {
                ids.push(settings.model.clone());
                titles.push(if settings.model.is_empty() {
                    "Choose a model".into()
                } else {
                    format!("{} (unlisted)", settings.model)
                });
            }
            for candidate in &catalog.candidates {
                ids.push(candidate.id.clone());
                let recommended = catalog
                    .recommendation
                    .as_ref()
                    .is_some_and(|r| r.model_id == candidate.id);
                titles.push(if recommended {
                    format!("{} (Recommended)", candidate.display_name)
                } else {
                    candidate.display_name.clone()
                });
            }
            let refs: Vec<&str> = titles.iter().map(String::as_str).collect();
            let picker = gtk4::DropDown::from_strings(&refs);
            picker.update_property(&[gtk4::accessible::Property::Label("Discovered model")]);
            if let Some(index) = ids.iter().position(|id| *id == settings.model) {
                picker.set_selected(index as u32);
            }
            let this = self.clone();
            let candidates = catalog.candidates.clone();
            picker.connect_selected_notify(move |p| {
                let Some(id) = ids.get(p.selected() as usize).cloned() else {
                    return;
                };
                let candidate = candidates.iter().find(|c| c.id == id).cloned();
                this.edit(|s| match candidate {
                    Some(candidate) => s.select_candidate(&candidate),
                    None => s.draft.settings.model = id,
                });
            });
            let row = line();
            row.append(&words("Discovered model"));
            picker.set_hexpand(true);
            row.append(&picker);
            panel.append(&row);
            if let Some(chosen) = s.selected_candidate() {
                let row = badges(&chosen.capabilities);
                row.append(&small(&raw(&chosen.provenance), "dim-label"));
                if chosen.capabilities.pace.recommended != ModelPace::Unavailable {
                    row.append(&small(
                        &format!("· {}", raw(&chosen.capabilities.pace.recommended)),
                        "dim-label",
                    ));
                }
                panel.append(&row);
                for note in &chosen.notes {
                    panel.append(&small(&format!("• {note}"), "dim-label"));
                }
            }
        }
        if !catalog.tools.is_empty() {
            let title = small("Account tools", "dim-label");
            title.add_css_class("heading");
            panel.append(&title);
            for tool in &catalog.tools {
                panel.append(&small(
                    &format!(
                        "{} {} — {}",
                        if tool.available { "✓" } else { "–" },
                        tool.title,
                        tool.detail
                    ),
                    if tool.available {
                        "success"
                    } else {
                        "dim-label"
                    },
                ));
            }
        }
        for gap in &catalog.gaps {
            panel.append(&small(&format!("• {gap}"), "warning"));
        }
    }

    fn draw_capabilities(&self) {
        let m = &self.m;
        let s = self.setup.borrow();
        let settings = &s.draft.settings;
        let tools = settings.provider == ProviderKind::LocalProcess;
        let screen = settings.uses_screen();
        m.tools_note.set_visible(tools);
        m.screen.set_visible(!tools);
        m.screen.set_active(screen);
        m.actions.set_visible(!tools);
        m.actions.set_active(settings.allow_actions);
        m.actions
            .set_subtitle(ProfileSetup::actions_note(settings.allow_actions));
        m.actions
            .set_title(if self.data.borrow().automatic_desktop_actions {
                "Allow automatic desktop actions"
            } else {
                "Allow desktop actions with individual approval"
            });
        m.manage_note.set_visible(!tools);
        clear(&m.warnings);
        let report = self.permissions.borrow();
        let warnings = s.permission_warnings(&report);
        m.warnings.set_visible(!tools && !warnings.is_empty());
        if tools || warnings.is_empty() {
            return;
        }
        for warning in warnings {
            m.warnings
                .append(&small(&format!("⚠ {warning}"), "warning"));
        }
        let fixes = line();
        if screen && !report.can_capture_screen() {
            fixes.append(&self.push("Screen Capture Settings", |this| {
                this.open_permission(PermissionKind::ScreenRecording)
            }));
        }
        if settings.allow_actions && !report.can_control_desktop() {
            fixes.append(&self.push("Desktop Control Settings", |this| {
                this.open_permission(PermissionKind::InputControl)
            }));
        }
        m.warnings.append(&fixes);
    }

    fn open_permission(&self, kind: PermissionKind) {
        if let Some(cb) = self.callbacks.borrow().on_open_permission_settings.clone() {
            cb(kind);
        }
    }

    fn draw_test(&self) {
        let panel = &self.m.test;
        clear(panel);
        let s = self.setup.borrow();
        let row = line();
        if s.probe == ProbeRunState::Probing {
            row.append(&gtk4::Spinner::builder().spinning(true).build());
            row.append(&small("Sending safe text test request…", "dim-label"));
            row.append(&self.push("Cancel", |this| {
                this.setup.borrow_mut().cancel_probe(true);
                this.refresh();
            }));
        } else {
            row.append(&self.push("Test request", |this| this.start_probe()));
            row.append(&small(
                "Sends a text-only check without screenshots or desktop actions.",
                "dim-label",
            ));
        }
        panel.append(&row);
        let result = match &s.probe {
            ProbeRunState::Succeeded(result) => {
                let timing = result
                    .latency_ms
                    .map(|ms| format!(" ({ms} ms)"))
                    .unwrap_or_default();
                Some((
                    format!("✓ {}{timing} · {}", result.message, raw(&result.provenance)),
                    "success",
                ))
            }
            ProbeRunState::Failed { message, .. } => Some((format!("✕ {message}"), "error")),
            ProbeRunState::Cancelled => Some(("Test request cancelled.".into(), "dim-label")),
            _ => None,
        };
        if let Some((text, class)) = result {
            let label = words(&text);
            label.add_css_class(class);
            panel.append(&label);
        }
    }

    /// Fills the Voice list: the saved voice first when the loaded ones don't have it (its name, or
    /// "Custom"), then the loaded voices; the saved one stays selected.
    fn set_voices(&self, current: &VoiceSettings, loaded: Vec<(String, String)>) {
        let mut entries = loaded;
        if let Some(found) = entries.iter().position(|(id, _)| *id == current.voice_id) {
            self.voice_row.set_model(Some(&names(&entries)));
            *self.voices.borrow_mut() = entries;
            self.voice_row.set_selected(found as u32);
            return;
        }
        entries.insert(0, (current.voice_id.clone(), current.voice_name.clone()));
        let labels = names(&entries);
        if current.voice_name.is_empty() {
            labels.splice(0, 1, &["Custom"]);
        }
        self.voice_row.set_model(Some(&labels));
        *self.voices.borrow_mut() = entries;
        self.voice_row.set_selected(0);
    }

    fn build_voice_settings(&self) -> VoiceSettings {
        let model_idx = self.voice_model_row.selected() as usize;
        let model_id = VoiceSettings::MODELS
            .get(model_idx)
            .map(|(id, _)| (*id).to_string())
            .unwrap_or_else(|| VoiceSettings::default().model);
        let (voice_id, voice_name) = self
            .voices
            .borrow()
            .get(self.voice_row.selected() as usize)
            .cloned()
            .unwrap_or_else(|| (VoiceSettings::default().voice_id, String::new()));
        let mode = if self.read_mode_row.selected() == 1 {
            SpeechSelectionMode::SelectedOnly
        } else {
            SpeechSelectionMode::AllReplies
        };
        VoiceSettings {
            enabled: self.speak_row.is_active(),
            voice_id: voice_id.clone(),
            model: model_id,
            mode,
            voice_name,
            fallback_to_local_speech: self.local_tts_row.is_active(),
        }
        .normalized()
    }
}

fn saved_summary(saved: &ProfileDiscoverySnapshot) -> gtk4::Box {
    let panel = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let row = line();
    row.append(&small(
        &format!("Saved metadata: {}", raw(&saved.provenance)),
        "dim-label",
    ));
    if let Some(last) = &saved.last_probe {
        row.append(&if last.is_usable() {
            small("✓ Verified", "success")
        } else {
            small("⚠ Last test failed", "warning")
        });
    }
    panel.append(&row);
    if let Some(caps) = &saved.capabilities {
        panel.append(&badges(caps));
    }
    panel
}

fn non_empty_string(s: &str) -> Option<String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn names(voices: &[(String, String)]) -> gtk4::StringList {
    let names: Vec<&str> = voices.iter().map(|(_, name)| name.as_str()).collect();
    gtk4::StringList::new(&names)
}
