//! `Shortcuts.swift`: the fixed list of keys and shortcuts models and spoken commands may press,
//! what each visibly does and how a check judges it, and the short spoken requests one shortcut
//! answers. `WindowShape` (`ActionExecution.swift`) lives here too, since only the checks read it.
//!
//! Platform words: Command becomes Ctrl, so the Mac's `cmd+w` is `ctrl+w` here; Back and Forward
//! are Alt+Left and Alt+Right as in Linux browsers and file managers; Finder is the file manager.

use std::collections::HashMap;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};

use super::action::ACTION_KEYS;
use crate::error::UserIssue;
use crate::text::CommandPhrase;
use crate::traits::desktop::KeyModifiers;

/// A key or keyboard shortcut from a fixed list (`KeyShortcut`). Models and spoken commands can
/// press only these, always in the front app and after the same review as other input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyShortcut {
    /// How models write it, such as "ctrl+w".
    pub text: &'static str,
    /// What pressing it does, for the review.
    pub name: &'static str,
    /// The key, by the name `canonical_key` knows.
    pub key: &'static str,
    /// Ctrl, the Mac's Command and its Control for switching tabs.
    pub control: bool,
    pub shift: bool,
    /// Alt, for Back and Forward.
    pub alt: bool,
    /// Closing, quitting and saving change an app or a file, so their review is a file or app action.
    pub changes_files_or_apps: bool,
}

const fn shortcut(
    text: &'static str,
    name: &'static str,
    key: &'static str,
    shift: bool,
    changes_files_or_apps: bool,
) -> KeyShortcut {
    KeyShortcut {
        text,
        name,
        key,
        control: true,
        shift,
        alt: false,
        changes_files_or_apps,
    }
}

const fn plain(text: &'static str, name: &'static str) -> KeyShortcut {
    KeyShortcut {
        text,
        name,
        key: text,
        control: false,
        shift: false,
        alt: false,
        changes_files_or_apps: false,
    }
}

const fn alt(text: &'static str, name: &'static str, key: &'static str) -> KeyShortcut {
    KeyShortcut {
        text,
        name,
        key,
        control: false,
        shift: false,
        alt: true,
        changes_files_or_apps: false,
    }
}

static ALL: LazyLock<Vec<KeyShortcut>> = LazyLock::new(|| {
    let mut all = vec![
        shortcut("ctrl+w", "Close tab or window", "w", false, true),
        shortcut("ctrl+shift+w", "Close window", "w", true, true),
        shortcut("ctrl+q", "Quit app", "q", false, true),
        shortcut("ctrl+s", "Save", "s", false, true),
        shortcut("ctrl+t", "New tab", "t", false, false),
        shortcut("ctrl+n", "New window", "n", false, false),
        shortcut("ctrl+c", "Copy", "c", false, false),
        shortcut("ctrl+v", "Paste", "v", false, false),
        shortcut("ctrl+x", "Cut", "x", false, false),
        shortcut("ctrl+z", "Undo", "z", false, false),
        shortcut("ctrl+shift+z", "Redo", "z", true, false),
        shortcut("ctrl+a", "Select all", "a", false, false),
        shortcut("ctrl+f", "Find", "f", false, false),
        shortcut("ctrl+r", "Reload", "r", false, false),
        alt("alt+left", "Back", "left"),
        alt("alt+right", "Forward", "right"),
        shortcut("ctrl+=", "Zoom in", "equal", false, false),
        shortcut("ctrl+-", "Zoom out", "minus", false, false),
        shortcut("ctrl+0", "Actual size", "0", false, false),
        shortcut("ctrl+l", "Address bar", "l", false, false),
        shortcut("ctrl+tab", "Next tab", "tab", false, false),
        shortcut("ctrl+shift+tab", "Previous tab", "tab", true, false),
        plain("pagedown", "page down"),
        plain("pageup", "page up"),
        plain("home", "home"),
        plain("end", "end"),
    ];
    all.extend(ACTION_KEYS.iter().map(|key| plain(key, key)));
    all
});

const KEY_NAMES: &[(&str, &str)] = &[
    ("[", "leftbracket"),
    ("]", "rightbracket"),
    ("=", "equal"),
    ("plus", "equal"),
    ("equals", "equal"),
    ("-", "minus"),
    ("enter", "return"),
    ("esc", "escape"),
    ("backspace", "delete"),
    ("uparrow", "up"),
    ("downarrow", "down"),
    ("leftarrow", "left"),
    ("rightarrow", "right"),
    ("pgdn", "pagedown"),
    ("pgup", "pageup"),
    ("zero", "0"),
    ("⇥", "tab"),
];

impl KeyShortcut {
    pub fn all() -> &'static [KeyShortcut] {
        &ALL
    }

    /// The list as models read it, such as "ctrl+w (close tab or window), ctrl+t (new tab)".
    pub fn menu() -> String {
        let combos: Vec<String> = ALL
            .iter()
            .filter(|s| s.combination())
            .map(|s| format!("{} ({})", s.text, s.name.to_lowercase()))
            .collect();
        let keys: Vec<&str> = ALL
            .iter()
            .filter(|s| !s.combination())
            .map(|s| s.text)
            .collect();
        format!("{}, {}", combos.join(", "), keys.join(", "))
    }

    /// True when a modifier key is held with the key, as in Ctrl+W or Alt+Left.
    pub fn combination(&self) -> bool {
        self.control || self.alt
    }

    pub fn modifiers(&self) -> KeyModifiers {
        KeyModifiers {
            control: self.control,
            shift: self.shift,
            alt: self.alt,
            ..KeyModifiers::NONE
        }
    }

    /// The keys as Linux menus show them, such as Ctrl+Shift+W (the Mac's ⇧⌘W).
    pub fn symbols(&self) -> String {
        let key = match self.key {
            "leftbracket" => "[".to_string(),
            "rightbracket" => "]".to_string(),
            "equal" => "Plus".to_string(),
            "minus" => "Minus".to_string(),
            other => {
                let mut chars = other.chars();
                chars
                    .next()
                    .map(|c| c.to_uppercase().chain(chars).collect())
                    .unwrap_or_default()
            }
        };
        let mut parts = vec![];
        if self.control {
            parts.push("Ctrl".to_string());
        }
        if self.alt {
            parts.push("Alt".to_string());
        }
        if self.shift {
            parts.push("Shift".to_string());
        }
        parts.push(key);
        parts.join("+")
    }

    /// The words the review shows. Plain keys read as before, as in “Press return”.
    pub fn label(&self) -> String {
        if self.combination() {
            format!("Press {} · {}", self.symbols(), self.name)
        } else {
            format!("Press {}", self.name)
        }
    }

    /// The shortcut a model or a person names, as in "ctrl+w", "Control-W" or "ctrl+tab", or
    /// `None` when it is not on the list. The Mac's Command and Option read as Ctrl and Alt.
    pub fn named(raw: &str) -> Option<KeyShortcut> {
        let mut text: String = raw
            .to_lowercase()
            .replace(['⌘', '⌃'], "ctrl+")
            .replace('⇧', "shift+")
            .replace('⌥', "alt+")
            .replace("command", "ctrl")
            .replace("cmd", "ctrl")
            .replace("control", "ctrl")
            .replace("option", "alt")
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        for modifier in ["ctrl", "shift", "alt"] {
            text = text.replace(&format!("{modifier}-"), &format!("{modifier}+"));
        }
        let mut parts: Vec<&str> = text.split('+').collect();
        let last = parts.pop().filter(|l| !l.is_empty())?;
        let (mut control, mut shift, mut alt) = (false, false, false);
        for part in parts {
            match part {
                "ctrl" => control = true,
                "shift" => shift = true,
                "alt" => alt = true,
                _ => return None,
            }
        }
        let key = KEY_NAMES
            .iter()
            .find(|(name, _)| *name == last)
            .map_or(last, |(_, key)| *key);
        ALL.iter()
            .find(|s| s.key == key && s.control == control && s.shift == shift && s.alt == alt)
            .copied()
    }

    /// What pressing it visibly does, or `None` when nothing can be checked cheaply, as for copy or undo.
    pub fn effect(&self) -> Option<ShortcutEffect> {
        match self.text {
            "ctrl+t" => Some(ShortcutEffect::NewTab),
            "ctrl+w" | "ctrl+shift+w" => Some(ShortcutEffect::Closed),
            "ctrl+n" => Some(ShortcutEffect::NewWindow),
            "ctrl+tab" | "ctrl+shift+tab" => Some(ShortcutEffect::OtherTab),
            "pagedown" | "pageup" | "home" | "end" => Some(ShortcutEffect::PageMoved),
            "ctrl+l" => Some(ShortcutEffect::AddressBar),
            _ => None,
        }
    }

    /// True for a shortcut that means one thing only in a web browser: Ctrl+L, which focuses the
    /// address bar there and does something unrelated in other apps.
    pub fn browsers_only(&self) -> bool {
        self.text == "ctrl+l"
    }

    /// The reply after pressing it in an app: "Pressed" only when the check saw it work, a plain
    /// "Sent" when nothing can check it, and a failure that says so when it was checked and nothing happened.
    pub fn reply(&self, app: &str, outcome: KeyOutcome) -> Result<String, UserIssue> {
        let keys = if self.combination() {
            self.symbols()
        } else {
            self.name.to_string()
        };
        match outcome {
            KeyOutcome::Confirmed => Ok(format!("Pressed {keys} in {app}")),
            // A shortcut with a check that could not tell says so, so it never sounds like it worked.
            KeyOutcome::Unchecked => Ok(match self.effect() {
                None => format!("Sent {keys} to {app}"),
                Some(effect) => format!(
                    "Sent {keys} to {app}. Couldn’t check whether {}.",
                    effect.unchecked()
                ),
            }),
            KeyOutcome::Unseen => Err(UserIssue::new(format!(
                "Sent {keys} to {app}, but {}.",
                self.effect().map_or("nothing changed", |e| e.unseen())
            ))),
        }
    }
}

/// An app's windows as the compositor and AT-SPI tell them: how many, and the focused one's title,
/// tabs and whether a text field has the keyboard (`WindowShape`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WindowShape {
    pub windows: usize,
    pub title: Option<String>,
    /// How many tabs the focused window's tab bar has, counted; `None` when they were not counted.
    pub tabs: Option<usize>,
    /// Whether the keyboard goes to a text field, or `None` when AT-SPI gives no focused element.
    pub typing: Option<bool>,
    /// Which tab is in front, by its place in the tab bar from 0.
    pub selected_tab: Option<usize>,
    /// A walk through all the window's controls found no tab bar.
    pub no_tab_bar: bool,
    /// Why the tabs were not counted, for the key report.
    pub tabs_missing: Option<String>,
}

impl WindowShape {
    pub fn new(windows: usize, title: &str, tabs: Option<usize>) -> Self {
        Self {
            windows,
            title: Some(title.into()),
            tabs,
            ..Self::default()
        }
    }

    /// The tabs as the key report gives them.
    pub fn tabs_text(&self) -> String {
        if let Some(tabs) = self.tabs {
            return format!(
                "{tabs} counted{}",
                self.selected_tab
                    .map(|t| format!(", tab {} in front", t + 1))
                    .unwrap_or_default()
            );
        }
        if self.no_tab_bar {
            return "no tab bar".into();
        }
        format!(
            "not counted: {}",
            self.tabs_missing.as_deref().unwrap_or("not read")
        )
    }

    /// The window as the key report gives it.
    pub fn text(&self) -> String {
        format!(
            "{} window(s), title “{}”, tabs {}",
            self.windows,
            self.title.as_deref().unwrap_or(""),
            self.tabs_text()
        )
    }
}

/// What a shortcut visibly does that Airglide can check after pressing it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutEffect {
    NewTab,
    Closed,
    NewWindow,
    OtherTab,
    PageMoved,
    /// A text field took the keyboard, as a browser's address bar does for Ctrl+L.
    AddressBar,
}

/// What one reading of an app's windows says about a shortcut's effect, with the reading that says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EffectJudgment {
    Happened(String),
    DidNotHappen(String),
    CannotTell(String),
}

/// What Airglide saw after pressing a shortcut.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyOutcome {
    /// The shortcut did what it is for.
    Confirmed,
    /// It could be checked, and nothing happened.
    Unseen,
    /// Nothing cheap can tell whether it worked, or the check that exists could not tell this time.
    Unchecked,
}

impl ShortcutEffect {
    /// Whether the app's windows show the effect. True only when a reading shows it happened.
    pub fn seen(&self, before: &WindowShape, after: Option<&WindowShape>) -> bool {
        matches!(self.judge(before, after), EffectJudgment::Happened(_))
    }

    /// What the app's windows before and after the key say about the effect. An effect is said
    /// not to have happened only where a reading that would show it was read both times and stayed.
    /// A window with no tab bar counts as one tab next to a count on the other side; two such
    /// windows prove nothing. Windows that cannot be read after the key cannot tell.
    pub fn judge(&self, before: &WindowShape, after: Option<&WindowShape>) -> EffectJudgment {
        use EffectJudgment::*;
        let Some(after) = after else {
            return CannotTell("the windows gave nothing after the key".into());
        };
        let title = |s: &WindowShape| s.title.clone().unwrap_or_default();
        let titled = after.title != before.title;
        let titles = format!(
            "the title went from “{}” to “{}”",
            title(before),
            title(after)
        );
        let tab_count = |s: &WindowShape| s.tabs.or(s.no_tab_bar.then_some(1));
        let (start, end) = (tab_count(before), tab_count(after));
        let counted = before.tabs.is_some() && after.tabs.is_some();
        let comparable =
            start.is_some() && end.is_some() && (before.tabs.is_some() || after.tabs.is_some());
        let stayed = format!(
            "the windows stayed at {} and the title at “{}”",
            after.windows,
            title(after)
        );
        let uncounted = format!(
            "the tabs were not counted (before: {}; after: {})",
            before.tabs_text(),
            after.tabs_text()
        );
        let windows = format!(
            "the windows went from {} to {}",
            before.windows, after.windows
        );
        let tabs = |s: usize, e: usize| format!("the tabs went from {s} to {e}");
        match self {
            ShortcutEffect::NewTab | ShortcutEffect::Closed => {
                let new = *self == ShortcutEffect::NewTab;
                if (new && after.windows > before.windows)
                    || (!new && after.windows < before.windows)
                {
                    return Happened(windows);
                }
                if comparable
                    && let (Some(s), Some(e)) = (start, end)
                    && ((new && e > s) || (!new && e < s))
                {
                    return Happened(tabs(s, e));
                }
                if titled {
                    return Happened(titles);
                }
                if counted {
                    return DidNotHappen(format!(
                        "the tabs stayed at {}, {stayed}",
                        after.tabs.unwrap_or(0)
                    ));
                }
                CannotTell(format!("{stayed}, and {uncounted}"))
            }
            ShortcutEffect::NewWindow => {
                if after.windows > before.windows {
                    return Happened(windows);
                }
                if titled {
                    return Happened(titles);
                }
                DidNotHappen(stayed)
            }
            ShortcutEffect::OtherTab => {
                if titled {
                    return Happened(titles);
                }
                if let (Some(s), Some(e)) = (before.selected_tab, after.selected_tab) {
                    if s != e {
                        return Happened(format!(
                            "the tab in front went from tab {} to tab {}",
                            s + 1,
                            e + 1
                        ));
                    }
                    return DidNotHappen(format!(
                        "tab {} stayed in front and the title at “{}”",
                        s + 1,
                        title(after)
                    ));
                }
                if before.tabs == Some(1) && after.tabs == Some(1) {
                    return DidNotHappen("the window has one tab".into());
                }
                CannotTell(format!(
                    "the title stayed at “{}” and which tab is in front was not read",
                    title(after)
                ))
            }
            ShortcutEffect::PageMoved => {
                CannotTell("the page is checked by the screen, not its windows".into())
            }
            ShortcutEffect::AddressBar => match after.typing {
                Some(true) => Happened("a text field took the keyboard".into()),
                Some(false) => {
                    DidNotHappen("the element with the keyboard is no text field".into())
                }
                None => CannotTell("AT-SPI gave no focused element after the key".into()),
            },
        }
    }

    /// Whether the window as it was before the press can show the effect at all. Where AT-SPI
    /// gives no focused element, nothing can tell whether the address bar took the keyboard.
    pub fn checkable(&self, before: &WindowShape) -> bool {
        *self != ShortcutEffect::AddressBar || before.typing.is_some()
    }

    /// The end of "Sent Ctrl+T to Firefox. Couldn’t check whether …" when no check could tell.
    pub fn unchecked(&self) -> &'static str {
        match self {
            ShortcutEffect::NewTab => "a new tab opened",
            ShortcutEffect::Closed => "anything closed",
            ShortcutEffect::NewWindow => "a new window opened",
            ShortcutEffect::OtherTab => "the tab changed",
            ShortcutEffect::PageMoved => "the page moved",
            ShortcutEffect::AddressBar => "the address bar took the keyboard",
        }
    }

    /// The end of "Sent Ctrl+T to Firefox, but …" when the check saw nothing happen.
    pub fn unseen(&self) -> &'static str {
        match self {
            ShortcutEffect::NewTab => "no new tab opened",
            ShortcutEffect::Closed => "nothing closed",
            ShortcutEffect::NewWindow => "no new window opened",
            ShortcutEffect::OtherTab => "the tab didn’t change",
            ShortcutEffect::PageMoved => "the page didn’t move",
            ShortcutEffect::AddressBar => "the address bar didn’t take the keyboard",
        }
    }
}

/// How a key press is built (`KeyStroke`): one key-down and one key-up, the modifiers held
/// around it, the key down for `HOLD`, so apps that read a key's timing see an ordinary keystroke.
pub struct KeyStroke;

impl KeyStroke {
    pub const HOLD: std::time::Duration = std::time::Duration::from_millis(30);
}

/// `--key-report` (`KeyReport`): lines on standard error around each key Airglide sends, saying
/// which app is the target and which is in front. Without the option nothing is read or written.
pub struct KeyReport;

static KEY_REPORT: AtomicBool = AtomicBool::new(false);

impl KeyReport {
    pub fn enable() {
        KEY_REPORT.store(true, Ordering::Relaxed);
    }

    pub fn enabled() -> bool {
        KEY_REPORT.load(Ordering::Relaxed)
    }

    /// Writes one line; the text is built only when the report is on.
    pub fn write(line: impl FnOnce() -> String) {
        if Self::enabled() {
            eprintln!("key report: {}", line());
        }
    }
}

/// A short spoken request that one shortcut in the front app answers, such as “close this tab” or
/// “copy that” (`ShortcutRequest`). Only the whole request counts, so “copy the chart into an
/// email” or “save the diagram as png” stay as they were.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutRequest {
    pub intent: ShortcutIntent,
    /// The app a “quit Firefox” or “close the Chrome tab” names. It comes to the front first.
    pub app: Option<String>,
    /// Words typed once the shortcut has run, as Find's search for “find invoice on this page”.
    pub typing: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShortcutIntent {
    /// The same keys in every app.
    Keys(KeyShortcut),
    /// Ctrl+W, which closes a tab for certain only in a web browser.
    CloseTab,
    /// Ctrl+Shift+W in a web browser, Ctrl+W elsewhere.
    CloseWindow,
    /// Browsers only.
    Reload,
    /// Browsers and file managers only.
    Back,
    Forward,
    /// Ctrl+Q.
    Quit,
    /// Ctrl+Tab and Ctrl+Shift+Tab, which switch tabs for certain in a web browser or file manager.
    NextTab,
    PreviousTab,
}

/// What the request needs from the front app before anything is pressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutNeed {
    Nothing,
    /// A window of the front app on this screen.
    Window,
    /// A focused field or item to put the content in or take it from.
    Focus,
}

fn keys(text: &str) -> ShortcutIntent {
    ShortcutIntent::Keys(KeyShortcut::named(text).expect("listed shortcut"))
}

static PHRASES: LazyLock<HashMap<String, ShortcutIntent>> = LazyLock::new(|| {
    let mut table = HashMap::new();
    let mut add = |intent: ShortcutIntent, list: &[&str]| {
        for phrase in list {
            table.insert(phrase.to_string(), intent.clone());
        }
    };
    use ShortcutIntent::*;
    add(
        CloseTab,
        &[
            "close this tab",
            "close the tab",
            "close tab",
            "close current tab",
            "close the current tab",
            "close that tab",
        ],
    );
    add(
        CloseWindow,
        &[
            "close this window",
            "close the window",
            "close window",
            "close current window",
            "close the current window",
            "close that window",
        ],
    );
    add(
        keys("ctrl+t"),
        &[
            "new tab",
            "newtab",
            "a new tab",
            "open a new tab",
            "open new tab",
            "open another tab",
            "open a tab",
            "make a new tab",
            "create a new tab",
        ],
    );
    add(
        NextTab,
        &[
            "next tab",
            "the next tab",
            "switch to the next tab",
            "switch to next tab",
            "go to the next tab",
            "go to next tab",
            "move to the next tab",
            "move to next tab",
            "show the next tab",
            "show next tab",
        ],
    );
    add(
        PreviousTab,
        &[
            "previous tab",
            "the previous tab",
            "switch to the previous tab",
            "switch to previous tab",
            "go to the previous tab",
            "go to previous tab",
            "move to the previous tab",
            "move to previous tab",
            "show the previous tab",
            "show previous tab",
            "go back a tab",
            "go back one tab",
        ],
    );
    add(
        keys("ctrl+n"),
        &[
            "new window",
            "a new window",
            "open a new window",
            "open new window",
            "open another window",
            "make a new window",
            "create a new window",
        ],
    );
    add(
        Quit,
        &[
            "quit this app",
            "quit the app",
            "quit app",
            "quit this application",
            "quit the application",
            "quit the current app",
        ],
    );
    add(
        keys("ctrl+s"),
        &[
            "save",
            "save this",
            "save it",
            "save that",
            "save the file",
            "save this file",
            "save the document",
            "save this document",
            "save my work",
            "save changes",
            "save the changes",
            "save my changes",
        ],
    );
    add(
        keys("ctrl+c"),
        &[
            "copy",
            "copy this",
            "copy that",
            "copy it",
            "copy the selection",
            "copy selection",
            "copy the selected text",
            "copy selected text",
        ],
    );
    add(
        keys("ctrl+v"),
        &[
            "paste",
            "paste this",
            "paste that",
            "paste it",
            "paste here",
            "paste it here",
            "paste that here",
        ],
    );
    add(
        keys("ctrl+x"),
        &[
            "cut",
            "cut this",
            "cut that",
            "cut it",
            "cut the selection",
            "cut selection",
            "cut the selected text",
        ],
    );
    add(
        keys("ctrl+z"),
        &[
            "undo",
            "undo that",
            "undo this",
            "undo it",
            "undo the last change",
        ],
    );
    add(
        keys("ctrl+shift+z"),
        &["redo", "redo that", "redo this", "redo it"],
    );
    add(
        keys("ctrl+a"),
        &[
            "select all",
            "select everything",
            "select all text",
            "select all the text",
            "select it all",
        ],
    );
    add(
        keys("ctrl+f"),
        &[
            "find",
            "find on page",
            "find on this page",
            "find in page",
            "find in this page",
            "search this page",
            "search the page",
            "search on this page",
            "search in this page",
            "open find",
        ],
    );
    add(
        Reload,
        &[
            "reload",
            "reload the page",
            "reload this page",
            "reload page",
            "refresh",
            "refresh the page",
            "refresh this page",
            "refresh page",
        ],
    );
    add(
        Back,
        &[
            "go back",
            "go back a page",
            "go back one page",
            "back one page",
            "go to the previous page",
        ],
    );
    add(
        Forward,
        &[
            "go forward",
            "go forward a page",
            "go forward one page",
            "forward one page",
        ],
    );
    add(keys("ctrl+="), &["zoom in"]);
    add(keys("ctrl+-"), &["zoom out"]);
    add(
        keys("ctrl+0"),
        &["actual size", "reset zoom", "reset the zoom"],
    );
    add(
        keys("pagedown"),
        &[
            "scroll down",
            "page down",
            "scroll down a page",
            "scroll down one page",
            "scroll a page down",
        ],
    );
    add(
        keys("pageup"),
        &[
            "scroll up",
            "page up",
            "scroll up a page",
            "scroll up one page",
            "scroll a page up",
        ],
    );
    add(
        keys("home"),
        &[
            "scroll to the top",
            "scroll to top",
            "go to the top",
            "go to top",
            "back to the top",
            "scroll all the way up",
        ],
    );
    add(
        keys("end"),
        &[
            "scroll to the bottom",
            "scroll to bottom",
            "go to the bottom",
            "go to bottom",
            "scroll all the way down",
        ],
    );
    // "press return", "hit the escape key", "press the up arrow".
    let named = [
        ("return", "return"),
        ("enter", "return"),
        ("escape", "escape"),
        ("esc", "escape"),
        ("tab", "tab"),
        ("delete", "delete"),
        ("backspace", "delete"),
        ("up", "up"),
        ("down", "down"),
        ("left", "left"),
        ("right", "right"),
        ("up arrow", "up"),
        ("down arrow", "down"),
        ("left arrow", "left"),
        ("right arrow", "right"),
        ("page up", "pageup"),
        ("page down", "pagedown"),
        ("home", "home"),
        ("end", "end"),
    ];
    for verb in ["press", "hit", "push", "tap"] {
        for (spoken, key) in named {
            for article in ["", "the "] {
                for suffix in ["", " key", " button"] {
                    add(keys(key), &[&format!("{verb} {article}{spoken}{suffix}")]);
                }
            }
        }
    }
    table
});

const LEAD_INS: &[&str] = &[
    "hey airglide ",
    "ok airglide ",
    "airglide ",
    "please ",
    "can you please ",
    "could you please ",
    "would you please ",
    "can you ",
    "could you ",
    "would you ",
    "will you ",
    "go ahead and ",
    "now ",
    "just ",
    "ok ",
    "okay ",
    "um ",
    "uh ",
];
const TAILS: &[&str] = &[" please", " now", " for me", " thanks", " thank you"];
const NOT_APPS: &[&str] = &[
    "it",
    "this",
    "that",
    "the",
    "current",
    "everything",
    "all",
    "now",
];

/// Web browsers whose tab, window and page shortcuts are known for certain, by app ID or the
/// last part of a reverse-DNS app ID.
const BROWSERS: &[&str] = &[
    "firefox",
    "firefox-esr",
    "org.mozilla.firefox",
    "chromium",
    "chromium-browser",
    "org.chromium.chromium",
    "google-chrome",
    "google-chrome-stable",
    "com.google.chrome",
    "brave-browser",
    "com.brave.browser",
    "microsoft-edge",
    "microsoft-edge-stable",
    "librewolf",
    "io.gitlab.librewolf-community",
    "vivaldi",
    "vivaldi-stable",
    "zen",
    "zen-browser",
    "app.zen_browser.zen",
];

/// File managers, where Back and Forward work as in Finder.
const FILE_MANAGERS: &[&str] = &[
    "nautilus",
    "org.gnome.nautilus",
    "dolphin",
    "org.kde.dolphin",
    "thunar",
    "nemo",
    "pcmanfm",
    "pcmanfm-qt",
    "caja",
];

/// Words a find on this page cannot be looking for.
const NO_SEARCH: &[&str] = &[
    "it",
    "this",
    "that",
    "them",
    "something",
    "text",
    "words",
    "find",
    "on",
    "in",
];

/// Last words that name a control, as in “find the Subscribe button on this page”, which asks
/// where it is.
const CONTROL_WORDS: &[&str] = &[
    "button",
    "buttons",
    "control",
    "controls",
    "link",
    "links",
    "field",
    "fields",
    "icon",
    "icons",
    "menu",
    "menus",
    "tab",
    "tabs",
    "checkbox",
    "checkboxes",
    "toggle",
    "toggles",
];

fn known(list: &[&str], app_id: Option<&str>) -> bool {
    let id = app_id.unwrap_or_default().to_lowercase();
    let id = id.strip_suffix(".desktop").unwrap_or(&id);
    !id.is_empty() && list.contains(&id)
}

impl ShortcutRequest {
    pub const NEEDS_ACCESSIBILITY: &'static str =
        "Airglide needs Accessibility to press keys. Enable it in Airglide → Permissions.";
    pub const NEEDS_BROWSER: &'static str =
        "The address bar is in a web browser. Bring one to the front, then try again.";
    pub const NEEDS_FRONT_APP: &'static str =
        "Bring the app you want to the front, then try again.";
    pub const NEEDS_FOCUS: &'static str = "Click the text or item first, then try again.";

    pub fn needs_window(app: &str) -> String {
        format!("There’s no {app} window on this screen. Open one, then try again.")
    }

    /// A shortcut a model chose from the list, pressed in the front app.
    pub fn from_shortcut(shortcut: KeyShortcut) -> Self {
        Self {
            intent: ShortcutIntent::Keys(shortcut),
            app: None,
            typing: None,
        }
    }

    /// The words as compared: the command normalisation the other built-in commands use, inner
    /// punctuation read as spaces, and polite lead-ins and endings dropped. A recognizer writes
    /// "new tab" as "newtab" too.
    pub fn comparable(prompt: &str) -> String {
        let normalized = CommandPhrase::normalized(prompt).replace('’', "'");
        let spaced: String = normalized
            .chars()
            .map(|c| if ",.!?;:+-".contains(c) { ' ' } else { c })
            .collect();
        let mut text = spaced
            .split_whitespace()
            .map(|w| if w == "newtab" { "new tab" } else { w })
            .collect::<Vec<_>>()
            .join(" ");
        let mut changed = true;
        while changed {
            changed = false;
            for lead in LEAD_INS {
                if let Some(rest) = text.strip_prefix(lead) {
                    text = rest.to_string();
                    changed = true;
                }
            }
            for tail in TAILS {
                if let Some(rest) = text.strip_suffix(tail) {
                    text = rest.to_string();
                    changed = true;
                }
            }
        }
        text
    }

    /// `is_app` is true when the words name an app, for “quit Firefox” and “close the Chrome
    /// tab”. It runs only once the rest of the phrase matched.
    pub fn parse(prompt: &str, is_app: impl Fn(&str) -> bool) -> Option<Self> {
        let text = Self::comparable(prompt);
        if text.is_empty() || text.chars().count() > 60 {
            return None;
        }
        if let Some(intent) = PHRASES.get(&text) {
            return Some(Self {
                intent: intent.clone(),
                app: None,
                typing: None,
            });
        }
        if let Some(words) = Self::find_words(prompt) {
            return Some(Self {
                intent: keys("ctrl+f"),
                app: None,
                typing: Some(words),
            });
        }
        // "press control w", "hit ctrl shift z": only shortcuts on the list.
        if let Some(m) = crate::re!(
            r"^(?:press|hit|push) (?:the )?((?:control|ctrl|shift|alt)(?: (?:control|ctrl|shift|alt))*) (\w+)(?: key)?$"
        )
        .captures(&text)
        {
            let modifiers = m[1].split(' ').collect::<Vec<_>>().join("+");
            let shortcut = KeyShortcut::named(&format!("{modifiers}+{}", &m[2]))
                .filter(KeyShortcut::combination)?;
            return Some(Self::from_shortcut(shortcut));
        }
        // "quit Firefox", "close the Chrome tab", "close the tab in Chrome": the app it names comes forward first.
        let named: [(&regex::Regex, ShortcutIntent); 5] = [
            (
                crate::re!(r"^quit (?:the )?(.+?)(?: app| application)?$"),
                ShortcutIntent::Quit,
            ),
            (
                crate::re!(r"^close (?:the |this |that )?(.+?) tab$"),
                ShortcutIntent::CloseTab,
            ),
            (
                crate::re!(
                    r"^close (?:the |this |that )?(?:current )?tab (?:in|on) (?:the )?(.+?)(?: app)?$"
                ),
                ShortcutIntent::CloseTab,
            ),
            (
                crate::re!(r"^close (?:the |this |that )?(.+?) window$"),
                ShortcutIntent::CloseWindow,
            ),
            (
                crate::re!(
                    r"^close (?:the |this |that )?(?:current )?window (?:in|on|of) (?:the )?(.+?)(?: app)?$"
                ),
                ShortcutIntent::CloseWindow,
            ),
        ];
        for (pattern, intent) in named {
            let Some(m) = pattern.captures(&text) else {
                continue;
            };
            let name = &m[1];
            if NOT_APPS.contains(&name) || name.split(' ').count() > 4 || !is_app(name) {
                return None;
            }
            return Some(Self {
                intent,
                app: Some(name.to_string()),
                typing: None,
            });
        }
        None
    }

    /// The question before a shortcut the front app may not take as asked, such as
    /// "Next tab in Text Editor? (Ctrl+Tab)".
    fn ask(shortcut: &KeyShortcut, front_name: &str) -> String {
        format!(
            "{} in {front_name}? ({})",
            shortcut.name,
            shortcut.symbols()
        )
    }

    /// The words “find invoice on this page” or “search this page for invoice” looks for, as
    /// said. Words such as “it”, two searches joined by “and”, or a control such as “the Subscribe
    /// button” are no search.
    fn find_words(prompt: &str) -> Option<String> {
        let request = CommandPhrase::dropping_closers(prompt, &[], false);
        let request = request.trim();
        let patterns = [
            crate::re!(
                r"(?i)^(?:(?:please|can you|could you) +)?(?:find|search for|look for|search) +(?:the words? +)?(.+?) +(?:on|in) +(?:this|the) +(?:web +)?page[.!?]*$"
            ),
            crate::re!(
                r"(?i)^(?:(?:please|can you|could you) +)?(?:search|find on) +(?:this|the) +page +for +(?:the words? +)?(.+?)[.!?]*$"
            ),
        ];
        let m = patterns.iter().find_map(|p| p.captures(request))?;
        let words = m[1].trim_matches(|c| "\"“”'‘’ ".contains(c));
        let lower = words.to_lowercase();
        let last = lower
            .split(|c: char| !c.is_alphabetic())
            .rfind(|w| !w.is_empty());
        if words.is_empty()
            || words.chars().count() > 60
            || lower.contains(" and ")
            || NO_SEARCH.contains(&lower.as_str())
            || last.is_none_or(|w| CONTROL_WORDS.contains(&w))
        {
            return None;
        }
        Some(words.to_string())
    }

    /// True for the web browsers whose tab, window and page shortcuts are known for certain.
    pub fn is_browser(app_id: Option<&str>) -> bool {
        known(BROWSERS, app_id)
    }

    pub fn is_file_manager(app_id: Option<&str>) -> bool {
        known(FILE_MANAGERS, app_id)
    }

    pub fn need(&self) -> ShortcutNeed {
        match &self.intent {
            ShortcutIntent::Keys(s) if ["v", "x"].contains(&s.key) && s.control && !s.shift => {
                ShortcutNeed::Focus
            }
            ShortcutIntent::Keys(s) if ["t", "n"].contains(&s.key) && s.control => {
                ShortcutNeed::Nothing
            }
            ShortcutIntent::Quit => ShortcutNeed::Nothing,
            _ => ShortcutNeed::Window,
        }
    }

    /// The shortcut for this request in the front app, and a question to ask first when that app
    /// may not do what was asked. Fails when the request does not fit the front app at all.
    pub fn plan(
        &self,
        front_app_id: Option<&str>,
        front_name: &str,
    ) -> Result<(KeyShortcut, Option<String>), UserIssue> {
        let browser = Self::is_browser(front_app_id);
        // shortcut: Linux terminals open and switch tabs with Ctrl+Shift+T and Ctrl+PageDown, not the Mac Terminal's keys, so they ask like any other app; add a terminal plan if that matters.
        let tabs = browser || Self::is_file_manager(front_app_id);
        let named = |text| KeyShortcut::named(text).expect("listed shortcut");
        if let Some(typing) = &self.typing {
            // In the file manager Ctrl+F searches files, not a page.
            if Self::is_file_manager(front_app_id) {
                return Err(UserIssue::new(
                    "The file manager has no page to search. Bring a browser or document to the front, then try again.",
                ));
            }
            return Ok((
                named("ctrl+f"),
                Some(format!("Find “{typing}” in {front_name}?")),
            ));
        }
        Ok(match &self.intent {
            ShortcutIntent::Keys(shortcut) => {
                if shortcut.browsers_only() && !browser {
                    return Err(UserIssue::new(Self::NEEDS_BROWSER));
                }
                // Ctrl+T opens a tab for certain only in a browser or file manager; elsewhere it may
                // do something else, as a terminal's shell or an editor's own command, so ask first.
                if shortcut.text == "ctrl+t" && !tabs {
                    return Ok((*shortcut, Some(Self::ask(shortcut, front_name))));
                }
                (*shortcut, None)
            }
            ShortcutIntent::NextTab | ShortcutIntent::PreviousTab => {
                let next = self.intent == ShortcutIntent::NextTab;
                let shortcut = named(if next { "ctrl+tab" } else { "ctrl+shift+tab" });
                // Elsewhere Ctrl+Tab may move between fields instead, so ask first.
                (shortcut, (!tabs).then(|| Self::ask(&shortcut, front_name)))
            }
            ShortcutIntent::Quit => (named("ctrl+q"), None),
            // Outside a browser Ctrl+W may close the whole window, so ask first.
            ShortcutIntent::CloseTab => (
                named("ctrl+w"),
                (!browser).then(|| format!("Close this {front_name} window? (Ctrl+W)")),
            ),
            ShortcutIntent::CloseWindow => {
                (named(if browser { "ctrl+shift+w" } else { "ctrl+w" }), None)
            }
            ShortcutIntent::Reload => {
                if !browser {
                    return Err(UserIssue::new(
                        "Reload works in a web browser. Bring one to the front, then try again.",
                    ));
                }
                (named("ctrl+r"), None)
            }
            ShortcutIntent::Back | ShortcutIntent::Forward => {
                if !browser && !Self::is_file_manager(front_app_id) {
                    return Err(UserIssue::new(
                        "Back and forward work in a web browser or the file manager. Bring one to the front, then try again.",
                    ));
                }
                let back = self.intent == ShortcutIntent::Back;
                (named(if back { "alt+left" } else { "alt+right" }), None)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::action::Action;

    fn keys_of(phrase: &str) -> Option<&'static str> {
        match ShortcutRequest::parse(phrase, |_| false)?.intent {
            ShortcutIntent::Keys(s) => Some(s.text),
            _ => None,
        }
    }

    fn intent(phrase: &str) -> Option<ShortcutIntent> {
        ShortcutRequest::parse(phrase, |_| false).map(|r| r.intent)
    }

    #[test]
    fn built_in_phrases_and_their_hearing_variants() {
        let expected = [
            ("new tab", "ctrl+t"),
            ("newtab", "ctrl+t"),
            ("New tab.", "ctrl+t"),
            ("open a new tab", "ctrl+t"),
            ("Open new tab", "ctrl+t"),
            ("new window", "ctrl+n"),
            ("open a new window", "ctrl+n"),
            ("copy", "ctrl+c"),
            ("Copy that.", "ctrl+c"),
            ("copy it please", "ctrl+c"),
            ("can you copy this", "ctrl+c"),
            ("paste", "ctrl+v"),
            ("paste it here", "ctrl+v"),
            ("cut", "ctrl+x"),
            ("cut that", "ctrl+x"),
            ("undo", "ctrl+z"),
            ("undo that", "ctrl+z"),
            ("redo", "ctrl+shift+z"),
            ("select all", "ctrl+a"),
            ("select everything", "ctrl+a"),
            ("save", "ctrl+s"),
            ("save the file", "ctrl+s"),
            ("find", "ctrl+f"),
            ("find on this page", "ctrl+f"),
            ("zoom in", "ctrl+="),
            ("zoom out", "ctrl+-"),
            ("actual size", "ctrl+0"),
            ("scroll down", "pagedown"),
            ("Scroll up.", "pageup"),
            ("page down", "pagedown"),
            ("scroll to the top", "home"),
            ("go to the bottom", "end"),
            ("press return", "return"),
            ("Press Enter.", "return"),
            ("hit the escape key", "escape"),
            ("press tab", "tab"),
            ("press the down arrow", "down"),
            ("please press escape", "escape"),
            ("press control w", "ctrl+w"),
            ("press control-shift-z", "ctrl+shift+z"),
            ("hit ctrl t", "ctrl+t"),
        ];
        for (phrase, shortcut) in expected {
            assert_eq!(keys_of(phrase), Some(shortcut), "{phrase}");
        }
        for phrase in [
            "close this tab",
            "Close the tab.",
            "close tab",
            "can you close the tab please",
            "close the current tab",
        ] {
            assert_eq!(intent(phrase), Some(ShortcutIntent::CloseTab), "{phrase}");
        }
        for phrase in ["close this window", "close the window", "close window"] {
            assert_eq!(
                intent(phrase),
                Some(ShortcutIntent::CloseWindow),
                "{phrase}"
            );
        }
        assert_eq!(intent("reload the page"), Some(ShortcutIntent::Reload));
        assert_eq!(intent("refresh"), Some(ShortcutIntent::Reload));
        assert_eq!(intent("go back"), Some(ShortcutIntent::Back));
        assert_eq!(intent("go forward"), Some(ShortcutIntent::Forward));
        assert_eq!(intent("quit this app"), Some(ShortcutIntent::Quit));
        assert_eq!(
            ShortcutRequest::parse("quit this app", |_| false)
                .unwrap()
                .app,
            None
        );

        // An app named in the request comes forward first; words that name no app are no shortcut.
        let apps = ["firefox", "chrome", "google chrome"];
        let is_app = |name: &str| apps.contains(&name);
        let quit = ShortcutRequest::parse("quit firefox", is_app).unwrap();
        assert_eq!(quit.intent, ShortcutIntent::Quit);
        assert_eq!(quit.app.as_deref(), Some("firefox"));
        assert_eq!(
            ShortcutRequest::parse("close the chrome tab", is_app)
                .unwrap()
                .app
                .as_deref(),
            Some("chrome")
        );
        assert_eq!(
            ShortcutRequest::parse("close the tab in google chrome", is_app)
                .unwrap()
                .app
                .as_deref(),
            Some("google chrome")
        );
        assert_eq!(
            ShortcutRequest::parse("close the firefox window", is_app)
                .unwrap()
                .intent,
            ShortcutIntent::CloseWindow
        );
        assert!(ShortcutRequest::parse("quit trying", is_app).is_none());
        assert!(ShortcutRequest::parse("close the tab in the background", is_app).is_none());
    }

    #[test]
    fn near_misses_stay_with_their_own_commands_or_the_model() {
        let others = [
            "copy the chart into an email",
            "save the diagram as png",
            "save the clock",
            "save shader as Grid",
            "cut here",
            "cut there",
            "zoom in a little",
            "zoom in 10 percent",
            "undo calendar move",
            "undo portrait",
            "close it",
            "close that",
            "close compose",
            "close player",
            "type hello",
            "scroll down a bit",
            "press keys c e g",
            "press New Game",
            "find the save button",
            "find cats in the video",
            "quit",
            "stop",
            "open the file menu",
            "open firefox",
            "press control shift t",
            "press control alt escape",
            "go to google.com",
            "switch to firefox",
            "copy the text from the pdf and paste it into notes",
            "please write a note saying copy that",
        ];
        for phrase in others {
            assert!(
                ShortcutRequest::parse(phrase, |name| name == "firefox").is_none(),
                "{phrase}"
            );
        }
    }

    #[test]
    fn only_listed_shortcuts_are_accepted() {
        let text = |raw| KeyShortcut::named(raw).map(|s| s.text);
        assert_eq!(text("Control-W"), Some("ctrl+w"));
        assert_eq!(text("⇧⌃Z"), Some("ctrl+shift+z"));
        assert_eq!(
            text("Command-W"),
            Some("ctrl+w"),
            "the Mac's Command reads as Ctrl"
        );
        assert_eq!(text("ctrl+plus"), Some("ctrl+="));
        assert_eq!(text("Enter"), Some("return"));
        assert_eq!(text("page down"), Some("pagedown"));
        assert_eq!(text("Alt+Left"), Some("alt+left"));
        for refused in [
            "ctrl+shift+t",
            "ctrl+alt+escape",
            "ctrl+alt+delete",
            "ctrl+shift+3",
            "alt+tab",
            "alt+f4",
            "super+l",
            "space",
            "ctrl+",
            "fn+f1",
            "ctrl+k",
            "ctrl+delete",
        ] {
            assert!(KeyShortcut::named(refused).is_none(), "{refused}");
            assert!(Action::key(refused).validated().is_err(), "{refused}");
        }
        assert_eq!(
            Action::key("Control+W")
                .validated()
                .unwrap()
                .text
                .as_deref(),
            Some("ctrl+w")
        );
        assert_eq!(
            Action::key("ctrl+w").label(),
            "Press Ctrl+W · Close tab or window"
        );
        assert_eq!(Action::key("return").label(), "Press return");
        assert_eq!(
            KeyShortcut::named("ctrl+shift+w").unwrap().symbols(),
            "Ctrl+Shift+W"
        );
        assert_eq!(
            KeyShortcut::named("alt+left").unwrap().symbols(),
            "Alt+Left"
        );
        assert!(KeyShortcut::menu().contains("ctrl+w (close tab or window)"));
        // "ctrl+shift+tab" is listed, Ctrl+Shift+T (reopen a tab) is not.
        assert!(!KeyShortcut::menu().contains("ctrl+shift+t ("));
    }

    // TabSwitchTests.testNextAndPreviousTabPhrases
    #[test]
    fn next_and_previous_tab_phrases() {
        for phrase in [
            "Switch to the next tab",
            "switch to the next tab.",
            "Can you switch to the next tab?",
            "next tab",
            "Next tab.",
            "go to the next tab",
            "switch to the next tab please",
        ] {
            assert_eq!(intent(phrase), Some(ShortcutIntent::NextTab), "{phrase}");
        }
        for phrase in [
            "previous tab",
            "Go to the previous tab.",
            "switch to the previous tab",
            "go back a tab",
        ] {
            assert_eq!(
                intent(phrase),
                Some(ShortcutIntent::PreviousTab),
                "{phrase}"
            );
        }
        // Near misses keep their own commands, or none.
        assert_eq!(
            intent("go to the previous page"),
            Some(ShortcutIntent::Back)
        );
        for phrase in [
            "switch tabs",
            "next",
            "switch to the analytics tab",
            "next tab over there",
        ] {
            assert_ne!(intent(phrase), Some(ShortcutIntent::NextTab), "{phrase}");
        }
    }

    // TabSwitchTests.testABrowserOrFinderSwitchesTabsAndOtherAppsAsk
    #[test]
    fn a_browser_or_file_manager_switches_tabs_and_other_apps_ask() {
        let next = ShortcutRequest::parse("next tab", |_| false).unwrap();
        let (shortcut, question) = next.plan(Some("google-chrome"), "Google Chrome").unwrap();
        assert_eq!(shortcut.text, "ctrl+tab");
        assert_eq!(question, None);
        assert_eq!(
            next.plan(Some("org.kde.dolphin"), "Dolphin").unwrap().1,
            None
        );
        assert_eq!(
            next.plan(Some("org.gnome.TextEditor"), "Text Editor")
                .unwrap()
                .1
                .as_deref(),
            Some("Next tab in Text Editor? (Ctrl+Tab)")
        );
        let previous = ShortcutRequest::parse("previous tab", |_| false).unwrap();
        assert_eq!(
            previous.plan(Some("firefox"), "Firefox").unwrap().0.text,
            "ctrl+shift+tab"
        );
        assert_eq!(next.need(), ShortcutNeed::Window);
    }

    // TabSwitchTests.testTheNextTabIsNoTabToReuseAndNewtabIsANewTab (the shortcut half)
    #[test]
    fn newtab_is_a_new_tab() {
        for phrase in ["open a newtab", "newtab", "Open a newtab."] {
            assert_eq!(keys_of(phrase), Some("ctrl+t"), "{phrase}");
        }
    }

    // FindOnPageTests.testFindWordsOnThisPage
    #[test]
    fn find_words_on_this_page() {
        for phrase in [
            "Find invoice on this page",
            "find invoice on this page.",
            "Please find invoice on this page",
            "search this page for invoice",
            "find the word invoice on this page",
            "look for invoice on the page",
            "find invoice on this page please",
        ] {
            let request = ShortcutRequest::parse(phrase, |_| false);
            assert_eq!(
                request.as_ref().and_then(|r| r.typing.as_deref()),
                Some("invoice"),
                "{phrase}"
            );
            assert_eq!(keys_of(phrase), Some("ctrl+f"), "{phrase}");
        }
        assert_eq!(
            ShortcutRequest::parse("find “Invoice 42” on this page", |_| false)
                .and_then(|r| r.typing),
            Some("Invoice 42".into())
        );
        // Find alone opens Find, and words that are no search on a page stay with their own
        // commands or the model.
        let find = ShortcutRequest::parse("find on this page", |_| false).unwrap();
        assert_eq!(find.typing, None);
        for phrase in [
            "find invoice",
            "find the save button",
            "find cats in the video",
            "find it on this page",
            "find invoice and total on this page",
        ] {
            assert_eq!(
                ShortcutRequest::parse(phrase, |_| false).and_then(|r| r.typing),
                None,
                "{phrase}"
            );
        }
    }

    // FindOnPageTests.testWordsThatNameAControlAskWhereItIsInstead
    #[test]
    fn words_that_name_a_control_ask_where_it_is_instead() {
        use crate::actions::TargetQuery;
        use crate::actions::screen_context::TargetIntent;
        for phrase in [
            "find the Subscribe button on this page",
            "Find Subscribe button on this page.",
            "find the search field on this page",
            "find the Pricing link on the page",
            "find the settings icon on this page",
            "find the File menu on this page",
            "find the Reviews tab on this page",
            "find the dark mode toggle on this page",
            "find the terms checkbox on this page",
            "find the volume control on this page",
        ] {
            assert_eq!(ShortcutRequest::parse(phrase, |_| false), None, "{phrase}");
            assert_eq!(
                TargetQuery::parse(phrase).map(|q| q.intent),
                Some(TargetIntent::Locate),
                "{phrase}"
            );
        }
        assert_eq!(
            TargetQuery::parse("find the Subscribe button on this page").and_then(|q| q.label),
            Some("Subscribe".into())
        );
        // Text searches still open Find.
        for (phrase, words) in [
            ("search this page for refund policy", "refund policy"),
            ("find button batteries on this page", "button batteries"),
        ] {
            assert_eq!(
                ShortcutRequest::parse(phrase, |_| false).and_then(|r| r.typing),
                Some(words.into())
            );
        }
    }

    // FindOnPageTests.testTheFindIsReviewedWithItsWordsAndNeverSearchesFiles
    #[test]
    fn the_find_is_reviewed_with_its_words_and_never_searches_files() {
        let find = ShortcutRequest::parse("find invoice on this page", |_| false).unwrap();
        let (shortcut, question) = find.plan(Some("firefox"), "Firefox").unwrap();
        assert_eq!(shortcut.text, "ctrl+f");
        assert_eq!(question.as_deref(), Some("Find “invoice” in Firefox?"));
        assert_eq!(find.need(), ShortcutNeed::Window);
        assert_eq!(
            find.plan(Some("org.gnome.Nautilus"), "Files")
                .unwrap_err()
                .0,
            "The file manager has no page to search. Bring a browser or document to the front, then try again."
        );
    }

    #[test]
    fn the_front_app_decides_and_uncertain_cases_ask() {
        let tab = ShortcutRequest::parse("close this tab", |_| false).unwrap();
        let (shortcut, question) = tab.plan(Some("google-chrome"), "Google Chrome").unwrap();
        assert_eq!(shortcut.text, "ctrl+w");
        assert_eq!(question, None);
        let (shortcut, question) = tab
            .plan(Some("org.gnome.TextEditor"), "Text Editor")
            .unwrap();
        assert_eq!(shortcut.text, "ctrl+w");
        assert_eq!(
            question.as_deref(),
            Some("Close this Text Editor window? (Ctrl+W)")
        );

        // Ctrl+T opens a tab for certain in a browser or file manager; elsewhere it asks first, as
        // a terminal hands it to the shell and Calculator has no tabs.
        let new_tab = ShortcutRequest::parse("open a new tab", |_| false).unwrap();
        for (id, name) in [
            ("firefox", "Firefox"),
            ("google-chrome", "Google Chrome"),
            ("org.gnome.Nautilus", "Files"),
        ] {
            let (shortcut, question) = new_tab.plan(Some(id), name).unwrap();
            assert_eq!(shortcut.text, "ctrl+t", "{name}");
            assert_eq!(question, None, "{name}");
        }
        for (id, name) in [
            (Some("org.gnome.TextEditor"), "Text Editor"),
            (Some("org.gnome.Calculator"), "Calculator"),
            (Some("org.gnome.Ptyxis"), "Terminal"),
            (None, "the front app"),
        ] {
            assert_eq!(
                new_tab.plan(id, name).unwrap().1,
                Some(format!("New tab in {name}? (Ctrl+T)"))
            );
        }

        let window = ShortcutRequest::parse("close this window", |_| false).unwrap();
        assert_eq!(
            window.plan(Some("firefox"), "Firefox").unwrap().0.text,
            "ctrl+shift+w"
        );
        assert_eq!(
            window
                .plan(Some("org.gnome.TextEditor"), "Text Editor")
                .unwrap()
                .0
                .text,
            "ctrl+w"
        );

        let reload = ShortcutRequest::parse("reload the page", |_| false).unwrap();
        assert_eq!(
            reload
                .plan(Some("org.mozilla.firefox"), "Firefox")
                .unwrap()
                .0
                .text,
            "ctrl+r"
        );
        assert_eq!(
            reload
                .plan(Some("thunderbird"), "Thunderbird")
                .unwrap_err()
                .0,
            "Reload works in a web browser. Bring one to the front, then try again."
        );
        let back = ShortcutRequest::parse("go back", |_| false).unwrap();
        assert_eq!(
            back.plan(Some("org.gnome.Nautilus"), "Files")
                .unwrap()
                .0
                .text,
            "alt+left"
        );
        assert!(
            back.plan(Some("org.gnome.TextEditor"), "Text Editor")
                .is_err()
        );

        let need = |phrase| ShortcutRequest::parse(phrase, |_| false).unwrap().need();
        assert_eq!(need("paste"), ShortcutNeed::Focus);
        assert_eq!(need("cut"), ShortcutNeed::Focus);
        assert_eq!(need("save"), ShortcutNeed::Window);
        assert_eq!(need("new tab"), ShortcutNeed::Nothing);
        assert_eq!(need("quit this app"), ShortcutNeed::Nothing);
    }

    // AddressBarShortcutTests
    #[test]
    fn the_address_bar_is_on_the_list_a_model_reads() {
        let address = KeyShortcut::named("ctrl+l").unwrap();
        assert_eq!(address.symbols(), "Ctrl+L");
        assert_eq!(Action::key("ctrl+l").label(), "Press Ctrl+L · Address bar");
        assert_eq!(
            Action::key("Control-L")
                .validated()
                .unwrap()
                .text
                .as_deref(),
            Some("ctrl+l")
        );
        assert!(KeyShortcut::menu().contains("ctrl+l (address bar)"));
        assert!(address.browsers_only());
        assert_eq!(address.effect(), Some(ShortcutEffect::AddressBar));
        assert!(!KeyShortcut::named("ctrl+t").unwrap().browsers_only());
    }

    #[test]
    fn only_a_browser_gets_it() {
        let address = ShortcutRequest::from_shortcut(KeyShortcut::named("ctrl+l").unwrap());
        let (shortcut, question) = address.plan(Some("firefox"), "Firefox").unwrap();
        assert_eq!(shortcut.text, "ctrl+l");
        assert_eq!(question, None);
        assert!(
            address
                .plan(Some("com.google.Chrome"), "Google Chrome")
                .is_ok()
        );
        for (id, name) in [
            ("org.gnome.TextEditor", "Text Editor"),
            ("org.gnome.Nautilus", "Files"),
            ("thunderbird", "Thunderbird"),
        ] {
            assert_eq!(
                address.plan(Some(id), name).unwrap_err().0,
                ShortcutRequest::NEEDS_BROWSER,
                "{name}"
            );
        }
    }

    #[test]
    fn the_address_bar_is_seen_when_a_text_field_takes_the_keyboard() {
        let page = WindowShape {
            typing: Some(false),
            ..WindowShape::new(1, "Apple", None)
        };
        let typing = WindowShape {
            typing: Some(true),
            ..page.clone()
        };
        let effect = ShortcutEffect::AddressBar;
        assert!(effect.seen(&page, Some(&typing)));
        assert!(!effect.seen(&page, Some(&page)));
        assert!(!effect.seen(&page, None));
        assert!(effect.checkable(&page));
        assert!(!effect.checkable(&WindowShape::new(1, "Apple", None)));
        assert!(ShortcutEffect::NewTab.checkable(&WindowShape::new(1, "Apple", None)));
    }

    #[test]
    fn web_search_stays_with_the_model() {
        for words in [
            "search the web for weather in paris",
            "focus the address bar",
            "search for cats",
        ] {
            assert!(
                ShortcutRequest::parse(words, |_| false).is_none(),
                "{words}"
            );
        }
        assert_eq!(keys_of("press control L"), Some("ctrl+l"));
    }

    #[test]
    fn what_each_shortcut_should_visibly_change() {
        let effect = |text| KeyShortcut::named(text).unwrap().effect();
        assert_eq!(effect("ctrl+t"), Some(ShortcutEffect::NewTab));
        assert_eq!(effect("ctrl+w"), Some(ShortcutEffect::Closed));
        assert_eq!(effect("ctrl+shift+w"), Some(ShortcutEffect::Closed));
        assert_eq!(effect("ctrl+n"), Some(ShortcutEffect::NewWindow));
        assert_eq!(effect("ctrl+tab"), Some(ShortcutEffect::OtherTab));
        assert_eq!(effect("pagedown"), Some(ShortcutEffect::PageMoved));
        assert_eq!(effect("ctrl+c"), None);
        assert_eq!(effect("ctrl+z"), None);

        let one = WindowShape {
            no_tab_bar: true,
            ..WindowShape::new(1, "Apple", None)
        };
        let new_tab = ShortcutEffect::NewTab;
        assert!(new_tab.seen(&one, Some(&WindowShape::new(1, "Apple", Some(2)))));
        assert!(new_tab.seen(&one, Some(&WindowShape::new(2, "Apple", None))));
        assert!(!new_tab.seen(&one, Some(&one)));
        assert!(!new_tab.seen(&one, None));
        let two = WindowShape::new(1, "News", Some(2));
        let closed = ShortcutEffect::Closed;
        let lone = WindowShape {
            no_tab_bar: true,
            ..WindowShape::new(1, "News", None)
        };
        assert!(closed.seen(&two, Some(&lone)));
        assert!(closed.seen(&two, Some(&WindowShape::new(1, "Apple", Some(2)))));
        assert!(!closed.seen(&one, None));
        assert!(!closed.seen(&two, Some(&two)));
        let other = ShortcutEffect::OtherTab;
        assert!(other.seen(&two, Some(&WindowShape::new(1, "Apple", Some(2)))));
        assert!(!other.seen(&two, Some(&two)));

        let close = KeyShortcut::named("ctrl+w").unwrap();
        assert_eq!(
            close.reply("Firefox", KeyOutcome::Confirmed).unwrap(),
            "Pressed Ctrl+W in Firefox"
        );
        assert_eq!(
            close.reply("Firefox", KeyOutcome::Unseen).unwrap_err().0,
            "Sent Ctrl+W to Firefox, but nothing closed."
        );
        assert_eq!(
            KeyShortcut::named("ctrl+c")
                .unwrap()
                .reply("Firefox", KeyOutcome::Unchecked)
                .unwrap(),
            "Sent Ctrl+C to Firefox"
        );
    }

    #[test]
    fn each_shortcut_says_it_did_not_happen_only_where_a_reading_can_prove_it() {
        let judge = |effect: ShortcutEffect, before: &WindowShape, after: Option<&WindowShape>| {
            match effect.judge(before, after) {
                EffectJudgment::Happened(_) => "happened",
                EffectJudgment::DidNotHappen(_) => "did not happen",
                EffectJudgment::CannotTell(_) => "cannot tell",
            }
        };
        let start = WindowShape {
            tabs_missing: Some("the tab bar gave no tabs to count".into()),
            ..WindowShape::new(2, "Start Page", None)
        };
        let two = WindowShape {
            selected_tab: Some(1),
            ..WindowShape::new(2, "Start Page", Some(2))
        };
        let three = WindowShape {
            selected_tab: Some(2),
            ..WindowShape::new(2, "Start Page", Some(3))
        };
        let lone = WindowShape {
            no_tab_bar: true,
            ..WindowShape::new(1, "Long page", None)
        };
        use ShortcutEffect::*;

        assert_eq!(judge(NewTab, &start, Some(&start)), "cannot tell");
        assert_eq!(judge(NewTab, &two, Some(&three)), "happened");
        assert_eq!(judge(NewTab, &two, Some(&two)), "did not happen");
        assert_eq!(judge(NewTab, &two, Some(&start)), "cannot tell");
        assert_eq!(
            judge(
                NewTab,
                &start,
                Some(&WindowShape::new(3, "Start Page", None))
            ),
            "happened"
        );
        assert_eq!(
            judge(
                NewTab,
                &WindowShape::new(1, "Long page", None),
                Some(&WindowShape::new(1, "Start Page", None))
            ),
            "happened"
        );
        assert_eq!(
            judge(
                NewTab,
                &lone,
                Some(&WindowShape::new(1, "Long page", Some(2)))
            ),
            "happened"
        );
        assert_eq!(judge(NewTab, &lone, Some(&lone)), "cannot tell");
        assert_eq!(judge(NewTab, &two, None), "cannot tell");

        assert_eq!(judge(Closed, &three, Some(&two)), "happened");
        let no_bar = WindowShape {
            no_tab_bar: true,
            ..WindowShape::new(2, "Start Page", None)
        };
        assert_eq!(judge(Closed, &two, Some(&no_bar)), "happened");
        assert_eq!(
            judge(Closed, &two, Some(&WindowShape::new(1, "Start Page", None))),
            "happened"
        );
        assert_eq!(judge(Closed, &two, Some(&two)), "did not happen");
        assert_eq!(judge(Closed, &start, Some(&start)), "cannot tell");
        assert_eq!(judge(Closed, &lone, Some(&lone)), "cannot tell");
        assert_eq!(judge(Closed, &two, None), "cannot tell");

        let first = WindowShape {
            selected_tab: Some(0),
            ..WindowShape::new(2, "Start Page", Some(3))
        };
        assert_eq!(judge(OtherTab, &three, Some(&first)), "happened");
        assert_eq!(
            judge(OtherTab, &two, Some(&WindowShape::new(2, "Apple", Some(2)))),
            "happened"
        );
        assert_eq!(judge(OtherTab, &three, Some(&three)), "did not happen");
        let single = WindowShape::new(1, "A", Some(1));
        assert_eq!(judge(OtherTab, &single, Some(&single)), "did not happen");
        assert_eq!(judge(OtherTab, &start, Some(&start)), "cannot tell");
        assert_eq!(
            judge(
                OtherTab,
                &two,
                Some(&WindowShape::new(2, "Start Page", Some(2)))
            ),
            "cannot tell"
        );

        assert_eq!(
            judge(
                NewWindow,
                &start,
                Some(&WindowShape::new(3, "Start Page", None))
            ),
            "happened"
        );
        assert_eq!(judge(NewWindow, &start, Some(&start)), "did not happen");
        assert_eq!(judge(NewWindow, &start, None), "cannot tell");

        let page = WindowShape {
            typing: Some(false),
            ..WindowShape::new(1, "Apple", None)
        };
        let typing = WindowShape {
            typing: Some(true),
            ..page.clone()
        };
        assert_eq!(judge(AddressBar, &page, Some(&typing)), "happened");
        assert_eq!(judge(AddressBar, &page, Some(&page)), "did not happen");
        assert_eq!(
            judge(AddressBar, &page, Some(&WindowShape::new(1, "Apple", None))),
            "cannot tell"
        );

        assert_eq!(
            start.tabs_text(),
            "not counted: the tab bar gave no tabs to count"
        );
        assert_eq!(three.tabs_text(), "3 counted, tab 3 in front");
        assert_eq!(lone.tabs_text(), "no tab bar");
        assert_eq!(
            two.text(),
            "2 window(s), title “Start Page”, tabs 2 counted, tab 2 in front"
        );
    }

    #[test]
    fn unchecked_replies_say_the_check_could_not_tell() {
        let replies: Vec<String> = ["ctrl+w", "ctrl+n", "ctrl+tab", "ctrl+l"]
            .iter()
            .map(|t| {
                KeyShortcut::named(t)
                    .unwrap()
                    .reply("Firefox", KeyOutcome::Unchecked)
                    .unwrap()
            })
            .collect();
        assert_eq!(
            replies,
            [
                "Sent Ctrl+W to Firefox. Couldn’t check whether anything closed.",
                "Sent Ctrl+N to Firefox. Couldn’t check whether a new window opened.",
                "Sent Ctrl+Tab to Firefox. Couldn’t check whether the tab changed.",
                "Sent Ctrl+L to Firefox. Couldn’t check whether the address bar took the keyboard.",
            ]
        );
        assert!(
            !KeyReport::enabled(),
            "the report is off unless launched with --key-report"
        );
    }
}
