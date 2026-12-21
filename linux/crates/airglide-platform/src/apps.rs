//! XDG `.desktop` application discovery, natural-language app resolution, launching, URI opening,
//! and Freedesktop FileManager1 reveal.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use airglide_core::error::{BackendError, BackendResult, UserIssue};
use airglide_core::traits::{
    AppLauncher, AppMatchKind, AppResolution, AppTarget, DesktopBackend, DisplayInfo, Pid,
    RunningApp, SessionKind, WindowInfo, WorkspaceInfo,
};
use async_trait::async_trait;
use freedesktop_desktop_entry::{DesktopEntry, get_languages_from_env};
use tokio::process::Command;
use tokio::time::sleep;

use crate::desktop::hyprland::HyprlandDesktop;
use crate::detect::which;

const CACHE_TTL: Duration = Duration::from_secs(30);
/// `AppLaunchPolicy.timeout` and `pollInterval`.
const LAUNCH_POLL_TIMEOUT: Duration = Duration::from_secs(8);
const LAUNCH_POLL_INTERVAL: Duration = Duration::from_millis(50);

pub struct LinuxAppLauncher {
    session: SessionKind,
    desktop: Arc<dyn DesktopBackend>,
    cache: Arc<std::sync::Mutex<KeptApps>>,
    coordinator: AppLaunchCoordinator,
    /// Where the installed apps are read from (`AppFolders`). Tests replace it.
    folders: AppFolders,
}

/// The folders apps are installed in. Reading them is the only disk work behind an app request.
#[derive(Clone, Copy)]
pub struct AppFolders {
    /// Reads every installed app, and the folders' modification dates before they are listed.
    pub scan: fn() -> (Vec<AppTarget>, FolderStamp),
    /// The modification dates of these folders now.
    pub stamp: fn(Vec<PathBuf>) -> FolderStamp,
}

impl AppFolders {
    pub const DISK: Self = Self {
        scan: read_app_folders,
        stamp: folder_stamp,
    };
}

/// The folders' modification dates when they were read. A folder that is missing has none.
pub type FolderStamp = Vec<(PathBuf, Option<std::time::SystemTime>)>;

/// The installed apps as last read (`AppCatalog.cachedInstalled`), when, and the app folders'
/// modification dates at that moment.
#[derive(Default)]
struct KeptApps {
    at: Option<Instant>,
    apps: Vec<AppTarget>,
    stamp: FolderStamp,
    refreshing: bool,
}

impl KeptApps {
    /// Keeps a read unless a later one was kept meanwhile.
    fn keep(&mut self, (apps, stamp): (Vec<AppTarget>, FolderStamp), at: Instant) {
        if self.at.is_some_and(|kept| kept > at) {
            return;
        }
        self.apps = apps;
        self.stamp = stamp;
        self.at = Some(at);
    }

    fn is_stale(&self, now: Instant) -> bool {
        self.at
            .is_none_or(|at| now.saturating_duration_since(at) >= CACHE_TTL)
    }
}

/// The modification dates of these folders now (`AppFolders.stamp`).
fn folder_stamp(dirs: Vec<PathBuf>) -> FolderStamp {
    dirs.into_iter()
        .map(|dir| {
            let date = std::fs::metadata(&dir).and_then(|m| m.modified()).ok();
            (dir, date)
        })
        .collect()
}

/// Reads every installed app, and the folders' modification dates before they are listed.
fn read_app_folders() -> (Vec<AppTarget>, FolderStamp) {
    let stamp = folder_stamp(app_dirs());
    (scan_desktop_entries(), stamp)
}

impl LinuxAppLauncher {
    pub fn new(session: SessionKind, desktop: Arc<dyn DesktopBackend>) -> Self {
        Self {
            session,
            desktop,
            cache: Default::default(),
            coordinator: AppLaunchCoordinator::default(),
            folders: AppFolders::DISK,
        }
    }

    /// Reads the installed apps from `folders` instead of the disk.
    pub fn with_folders(mut self, folders: AppFolders) -> Self {
        self.folders = folders;
        self
    }

    fn kept(&self) -> std::sync::MutexGuard<'_, KeptApps> {
        self.cache.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Reads the app folders now, off the async threads, and keeps the read.
    async fn read_now(&self, at: Instant) -> Vec<AppTarget> {
        let scan = tokio::task::spawn_blocking(self.folders.scan)
            .await
            .unwrap_or_default();
        let mut kept = self.kept();
        kept.keep(scan, at);
        kept.apps.clone()
    }

    /// The kept apps, and whether the read is older than the cache age. The folders are read
    /// first only when nothing was kept yet, or when apps were added or removed since.
    async fn load_installed_cached(&self) -> (Vec<AppTarget>, bool) {
        let now = Instant::now();
        let (empty, folders) = {
            let kept = self.kept();
            let folders: Vec<PathBuf> = kept.stamp.iter().map(|(dir, _)| dir.clone()).collect();
            (kept.at.is_none(), folders)
        };
        let changed = !empty && {
            let current = (self.folders.stamp)(folders);
            self.kept().stamp != current
        };
        if empty || changed {
            self.read_now(now).await;
        }
        let kept = self.kept();
        (kept.apps.clone(), kept.is_stale(now))
    }

    /// Reads the folders again in the background when the kept read is old. Lookups meanwhile
    /// answer from the apps already kept (`AppCatalog.refreshIfStale`).
    fn refresh_in_background(&self) {
        let now = Instant::now();
        {
            let mut kept = self.kept();
            if kept.refreshing || !kept.is_stale(now) {
                return;
            }
            kept.refreshing = true;
        }
        let (cache, scan) = (self.cache.clone(), self.folders.scan);
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            self.kept().refreshing = false;
            return;
        };
        runtime.spawn(async move {
            let scan = tokio::task::spawn_blocking(scan).await.unwrap_or_default();
            let mut kept = cache.lock().unwrap_or_else(|p| p.into_inner());
            kept.refreshing = false;
            kept.keep(scan, now);
        });
    }

    /// Starts the app once (Hyprland `exec`, `gio launch`, `gtk-launch` or its Exec line).
    /// Returns the spawned pid when Airglide started the process itself.
    async fn launch(&self, target: &AppTarget) -> Result<Option<Pid>, UserIssue> {
        let mut spawned_pid: Option<Pid> = None;
        let exec_tokens = target
            .exec
            .as_deref()
            .map(sanitize_exec)
            .unwrap_or_default();

        if self.session == SessionKind::Hyprland && !exec_tokens.is_empty() {
            let cmdline = shell_join(&exec_tokens);
            let _ = HyprlandDesktop::exec_command(&cmdline).await;
        } else if let Some(ref desktop_file) = target.desktop_file {
            if which("gio").is_some() {
                let _ = Command::new("gio")
                    .arg("launch")
                    .arg(desktop_file)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
            } else if which("gtk-launch").is_some() {
                let _ = Command::new("gtk-launch")
                    .arg(&target.id)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
            } else if !exec_tokens.is_empty() {
                let child = Command::new(&exec_tokens[0])
                    .args(&exec_tokens[1..])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .map_err(|e| {
                        UserIssue::new(format!("failed to launch {}: {e}", target.name))
                    })?;
                spawned_pid = child.id().map(|p| p as Pid);
            }
        } else if !exec_tokens.is_empty() {
            let child = Command::new(&exec_tokens[0])
                .args(&exec_tokens[1..])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| UserIssue::new(format!("failed to launch {}: {e}", target.name)))?;
            spawned_pid = child.id().map(|p| p as Pid);
        } else {
            return Err(UserIssue::new(format!("{} isn’t installed.", target.name)));
        }

        Ok(spawned_pid)
    }
}

/// The XDG application folders, Flatpak exports included.
fn app_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = freedesktop_desktop_entry::default_paths().collect();

    let extra_dirs = [
        PathBuf::from("/usr/share/applications"),
        PathBuf::from("/usr/local/share/applications"),
        PathBuf::from("/var/lib/flatpak/exports/share/applications"),
    ];
    for d in extra_dirs {
        if !dirs.contains(&d) {
            dirs.push(d);
        }
    }
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        let local_apps = home.join(".local/share/applications");
        let flatpak_user = home.join(".local/share/flatpak/exports/share/applications");
        for d in [local_apps, flatpak_user] {
            if !dirs.contains(&d) {
                dirs.push(d);
            }
        }
    }

    dirs
}

/// Scans standard XDG `.desktop` application directories (including Flatpak exports).
pub fn scan_desktop_entries() -> Vec<AppTarget> {
    let locales = get_languages_from_env();
    let dirs = app_dirs();

    let mut by_id: BTreeMap<String, AppTarget> = BTreeMap::new();
    for dir in dirs {
        if !dir.is_dir() {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            let Ok(de) = DesktopEntry::from_path(&path, Some(&locales)) else {
                continue;
            };
            if de.no_display() || de.hidden() {
                continue;
            }
            if de.type_().is_some_and(|t| t != "Application") {
                continue;
            }
            let Some(name) = de
                .name(&locales)
                .map(|c| c.trim().to_string())
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let id = de.id().to_string();
            let mut aliases: Vec<String> = Vec::new();
            if let Some(gn) = de.generic_name(&locales) {
                let gn = gn.trim().to_string();
                if !gn.is_empty() && !gn.eq_ignore_ascii_case(&name) {
                    aliases.push(gn);
                }
            }
            if let Some(kw) = de.keywords(&locales) {
                for k in kw {
                    let s = k.trim().to_string();
                    if !s.is_empty() {
                        aliases.push(s);
                    }
                }
            }
            if let Some(wm) = de.startup_wm_class() {
                let wm = wm.trim().to_string();
                if !wm.is_empty() {
                    aliases.push(wm);
                }
            }
            for extra in builtin_aliases_for(&id, &name) {
                aliases.push((*extra).to_string());
            }
            aliases.sort();
            aliases.dedup();

            by_id
                .entry(id.to_ascii_lowercase())
                .or_insert_with(|| AppTarget {
                    name,
                    id,
                    desktop_file: Some(path),
                    exec: de.exec().map(str::to_string),
                    wm_class: de.startup_wm_class().map(str::to_string),
                    aliases,
                });
        }
    }

    let mut result: Vec<AppTarget> = by_id.into_values().collect();
    result.sort_by_key(|a| a.name.to_lowercase());
    result
}

fn builtin_aliases_for(id: &str, name: &str) -> Vec<&'static str> {
    let combined = format!("{} {}", id.to_ascii_lowercase(), name.to_ascii_lowercase());
    let mut out = Vec::new();
    if combined.contains("firefox") {
        out.extend(["firefox", "browser", "web browser"]);
    }
    if combined.contains("chromium")
        || combined.contains("google-chrome")
        || combined.contains("chrome")
    {
        out.extend(["chrome", "google chrome", "browser"]);
    }
    if combined.contains("brave") || combined.contains("vivaldi") || combined.contains("zen") {
        out.push("browser");
    }
    if combined.contains("kitty")
        || combined.contains("alacritty")
        || combined.contains("foot")
        || combined.contains("ghostty")
        || combined.contains("wezterm")
        || combined.contains("konsole")
        || combined.contains("gnome-terminal")
        || combined.contains("ptyxis")
    {
        out.extend(["terminal", "term", "shell", "console"]);
    }
    if combined.contains("nautilus")
        || combined.contains("dolphin")
        || combined.contains("thunar")
        || combined.contains("nemo")
        || combined.contains("pcmanfm")
    {
        out.extend(["files", "file manager", "finder"]);
    }
    if combined.contains("calculator")
        || combined.contains("kcalc")
        || combined.contains("qalculate")
    {
        out.extend(["calculator", "calc"]);
    }
    if combined.contains("thunderbird")
        || combined.contains("geary")
        || combined.contains("evolution")
    {
        out.extend(["mail", "email"]);
    }
    if combined.contains("visual studio code")
        || id.eq_ignore_ascii_case("code")
        || id.contains("codium")
    {
        out.extend(["vscode", "vs code", "code"]);
    }
    if combined.contains("control-center") || combined.contains("systemsettings") {
        out.extend(["settings", "system settings", "preferences"]);
    }
    if combined.contains("spotify") {
        out.extend(["spotify", "music"]);
    }
    if combined.contains("discord") {
        out.push("discord");
    }
    if combined.contains("slack") {
        out.push("slack");
    }
    out
}

/// Strips freedesktop `Exec=` field codes (`%u`, `%U`, `%f`, `%F`, `%i`, `%c`, `%k`, etc.)
/// and splits respecting single/double quotes and backslash escapes.
pub fn sanitize_exec(raw: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escape = false;

    for ch in raw.chars() {
        if escape {
            current.push(ch);
            escape = false;
            continue;
        }
        match ch {
            '\\' if !in_single => escape = true,
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            c if c.is_whitespace() && !in_single && !in_double => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }

    let mut cleaned = Vec::with_capacity(tokens.len());
    for tok in tokens {
        // Unescape `%%` -> `%` and strip field codes like `%u`, `%U`, `%f`, `%F`, `%d`, `%D`, `%n`, `%N`, `%i`, `%c`, `%k`, `%v`, `%m`.
        if tok.len() == 2 && tok.starts_with('%') {
            let code = tok.as_bytes()[1] as char;
            if matches!(
                code,
                'f' | 'F' | 'u' | 'U' | 'd' | 'D' | 'n' | 'N' | 'i' | 'c' | 'k' | 'v' | 'm'
            ) {
                continue;
            }
        }
        let replaced = tok.replace("%%", "%");
        if !replaced.is_empty() {
            cleaned.push(replaced);
        }
    }
    cleaned
}

// ---------------------------------------------------------------------------------------------
// Natural-language app prompt parsing & resolution (AppTargeting.swift parity)
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedAppPrompt {
    pub verb: String,
    pub query: String,
    pub is_navigation_verb: bool,
}

const NEGATION_PREFIXES: &[&str] = &[
    "don't ", "do not ", "never ", "stop ", "close ", "quit ", "hide ", "kill ", "不要", "别",
    "关闭", "退出",
];
const COMPOUND_MARKERS: &[&str] = &[
    " and ",
    " then ",
    " to search",
    " in order to ",
    "; ",
    " 然后",
    " 并且",
];
const POLITENESS_PREFIXES: &[&str] = &[
    "hey airglide",
    "ok airglide",
    "airglide",
    "please can you",
    "can you please",
    "could you please",
    "would you please",
    "can you",
    "could you",
    "would you",
    "can u",
    "could u",
    "i want you to",
    "i need you to",
    "please",
    "请帮我",
    "帮我",
    "麻烦",
    "请",
    "能不能",
    "可以",
];
const OPEN_VERBS: &[(&str, bool)] = &[
    ("switch back to", false),
    ("bring forward", false),
    ("take me to", true),
    ("navigate to", true),
    ("switch to", false),
    ("bring up", false),
    ("focus on", false),
    ("open up", false),
    ("pull up", false),
    ("pop open", false),
    ("show me", false),
    ("head to", true),
    ("go to", true),
    ("launch", false),
    ("activate", false),
    ("reopen", false),
    ("reuse", false),
    ("focus", false),
    ("start", false),
    ("open", false),
    ("show", false),
    ("切换到", false),
    ("打开", false),
    ("开启", false),
    ("启动", false),
    ("切到", false),
    ("显示", false),
    ("调出", false),
    ("回到", false),
];
const TRAILING_FILLERS: &[&str] = &[
    "right now",
    "for me",
    "back up",
    "please",
    "again",
    "now",
    "too",
    "一下",
    "吧",
];
const GENERIC_NON_APPS: &[&str] = &[
    "it",
    "that",
    "this",
    "them",
    "there",
    "here",
    "one",
    "something",
    "file",
    "document",
    "folder",
    "link",
    "page",
    "tab",
    "window",
    "menu",
    "email",
    "video",
    "image",
    "picture",
    "screenshot",
    "chart",
    "project",
    "draft",
    "report",
    "note",
    "url",
    "website",
    "site",
];

/// `AppPromptParser.trimChars`: whitespace, punctuation and CJK punctuation.
fn trim_punct(s: &str) -> &str {
    s.trim_matches(|c: char| {
        c.is_whitespace()
            || airglide_core::text::is_punctuation(c)
            || "。？！，；：“”‘’「」『』".contains(c)
    })
}

fn strip_ci_prefix(input: &str, prefix: &str) -> Option<String> {
    let lower = input.to_lowercase();
    if !lower.starts_with(prefix) {
        return None;
    }
    let skip_chars = prefix.chars().count();
    Some(input.chars().skip(skip_chars).collect())
}

fn strip_ci_suffix(input: &str, suffix: &str) -> Option<String> {
    let lower = input.to_lowercase();
    if !lower.ends_with(suffix) {
        return None;
    }
    let total_chars = input.chars().count();
    let keep_chars = total_chars.saturating_sub(suffix.chars().count());
    Some(input.chars().take(keep_chars).collect())
}

/// `AppPromptParser.parse`: an `"open firefox"` / `"打开 Firefox"` / `"please launch the terminal"` prompt.
pub fn parse_app_prompt(prompt: &str) -> Option<ParsedAppPrompt> {
    let collapsed: String = trim_punct(prompt)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if collapsed.is_empty() {
        return None;
    }
    let lowered = collapsed.to_lowercase();
    if NEGATION_PREFIXES.iter().any(|p| lowered.starts_with(p)) {
        return None;
    }
    if COMPOUND_MARKERS.iter().any(|m| lowered.contains(m)) {
        return None;
    }

    // An English word needs a boundary after it; Chinese is written without spaces.
    let ascii_end = |phrase: &str| phrase.chars().last().is_some_and(|c| c.is_ascii());
    let mut remaining = collapsed;
    loop {
        let mut stripped = false;
        for prefix in POLITENESS_PREFIXES {
            if let Some(rest) = strip_ci_prefix(&remaining, prefix)
                && (!ascii_end(prefix)
                    || rest.is_empty()
                    || rest.starts_with(' ')
                    || rest.starts_with(','))
            {
                remaining = trim_punct(&rest).to_string();
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }

    let mut matched_verb: Option<(&str, bool)> = None;
    let mut target_part = String::new();
    for &(verb, nav) in OPEN_VERBS {
        if let Some(rest) = strip_ci_prefix(&remaining, verb)
            && (!ascii_end(verb) || rest.starts_with(' '))
        {
            matched_verb = Some((verb, nav));
            target_part = trim_punct(&rest).to_string();
            break;
        }
    }
    let (verb, is_navigation_verb) = matched_verb?;
    if target_part.is_empty() {
        return None;
    }

    let mut cleaned = target_part;
    loop {
        let mut stripped = false;
        for suffix in TRAILING_FILLERS {
            let ascii_start = suffix.chars().next().is_some_and(|c| c.is_ascii());
            if let Some(prefix) = strip_ci_suffix(&cleaned, suffix)
                && (!ascii_start || prefix.ends_with(' '))
            {
                let cand = trim_punct(&prefix);
                if !cand.is_empty() {
                    cleaned = cand.to_string();
                    stripped = true;
                    break;
                }
            }
        }
        if !stripped {
            break;
        }
    }

    let mut had_article = false;
    for article in ["the ", "a ", "an "] {
        if let Some(rest) = strip_ci_prefix(&cleaned, article) {
            cleaned = trim_punct(&rest).to_string();
            had_article = true;
            break;
        }
    }
    for app_suffix in [" application", " app"] {
        if let Some(prefix) = strip_ci_suffix(&cleaned, app_suffix) {
            let trimmed = trim_punct(&prefix);
            if !trimmed.is_empty() {
                cleaned = trimmed.to_string();
            }
        }
    }

    if cleaned.is_empty() {
        return None;
    }
    let norm = cleaned.to_lowercase();
    if GENERIC_NON_APPS.contains(&norm.as_str())
        || (had_article && (norm == "photo" || norm == "photos"))
    {
        return None;
    }

    Some(ParsedAppPrompt {
        verb: verb.to_string(),
        query: cleaned,
        is_navigation_verb,
    })
}

fn web_destination_for(query: &str, is_navigation: bool) -> Option<String> {
    let trimmed = trim_punct(query);
    let lower = trimmed.to_ascii_lowercase();
    match lower.as_str() {
        "2048" | "play2048" | "play2048.co" => return Some("https://play2048.co".into()),
        "excalidraw" => return Some("https://excalidraw.com".into()),
        "gmail" => return Some("https://mail.google.com".into()),
        "youtube" => return Some("https://www.youtube.com".into()),
        _ => {}
    }
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Some(trimmed.to_string());
    }
    if (is_navigation || trimmed.contains('.'))
        && is_valid_domain(&lower)
        && !lower.starts_with("org.")
        && !lower.starts_with("com.")
        && !lower.starts_with("io.")
        && !lower.starts_with("net.")
    {
        return Some(format!("https://{trimmed}"));
    }
    None
}

fn is_valid_domain(lower: &str) -> bool {
    let (host, _path) = lower.split_once('/').unwrap_or((lower, ""));
    if host.contains(char::is_whitespace) || !host.contains('.') {
        return false;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let tld = labels.last().copied().unwrap_or("");
    if tld.len() < 2 || !tld.chars().all(|c| c.is_ascii_alphabetic()) {
        return false;
    }
    labels.iter().all(|lbl| {
        !lbl.is_empty()
            && !lbl.starts_with('-')
            && !lbl.ends_with('-')
            && lbl.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    })
}

fn normalize_name(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn tokens(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(|t| t.to_ascii_lowercase())
        .collect()
}

/// Pure resolver matching a natural-language prompt against installed `.desktop` targets and running apps.
pub fn resolve_app_prompt(
    prompt: &str,
    installed: &[AppTarget],
    running: &[RunningApp],
) -> AppResolution {
    let Some(parsed) = parse_app_prompt(prompt) else {
        return AppResolution::NotAnAppRequest;
    };
    let resolution =
        resolve_app_query(&parsed.query, parsed.is_navigation_verb, installed, running);
    // "Show me the weather in Paris" asks to see something, so it asks for an app only when it names one outright.
    let uncertain = matches!(
        resolution,
        AppResolution::Missing { .. }
            | AppResolution::Ambiguous { .. }
            | AppResolution::Resolved {
                kind: AppMatchKind::PrefixTokens,
                ..
            }
    );
    if parsed.verb == "show me" && uncertain {
        return AppResolution::NotAnAppRequest;
    }
    resolution
}

/// `AppTarget.isKnownOrRunning` against the known apps (entries with built-in aliases, the
/// Linux stand-in for the Mac's `builtInKnown`) and the running apps.
pub fn known_or_running_match(
    words: &str,
    installed: &[AppTarget],
    running: &[RunningApp],
) -> bool {
    let known: Vec<AppTarget> = installed
        .iter()
        .filter(|a| {
            !builtin_aliases_for(&a.id, &a.name).is_empty()
                || running
                    .iter()
                    .any(|r| a.matches_app_id(&r.app_id) || a.matches_app_id(&r.name))
        })
        .cloned()
        .collect();
    matches!(
        resolve_app_prompt(&format!("open {words}"), &known, running),
        AppResolution::Resolved { kind, .. } if kind != AppMatchKind::PrefixTokens
    )
}

/// Pure resolver for an extracted app query string.
pub fn resolve_app_query(
    query: &str,
    is_navigation: bool,
    installed: &[AppTarget],
    running: &[RunningApp],
) -> AppResolution {
    let q_lower = query.trim().to_ascii_lowercase();
    let q_norm = normalize_name(&q_lower);
    let q_tokens = tokens(&q_lower);

    // 1. Exact ID
    let exact_id: Vec<AppTarget> = installed
        .iter()
        .filter(|a| a.id.eq_ignore_ascii_case(&q_lower))
        .cloned()
        .collect();
    if exact_id.len() == 1 {
        return AppResolution::Resolved {
            target: exact_id.into_iter().next().unwrap(),
            kind: AppMatchKind::ExactId,
        };
    }

    // 2. Exact name
    let exact_name: Vec<AppTarget> = installed
        .iter()
        .filter(|a| a.name.eq_ignore_ascii_case(&q_lower))
        .cloned()
        .collect();
    if exact_name.len() == 1 {
        return AppResolution::Resolved {
            target: exact_name.into_iter().next().unwrap(),
            kind: AppMatchKind::ExactName,
        };
    } else if exact_name.len() > 1 {
        return AppResolution::Ambiguous {
            query: query.to_string(),
            candidates: exact_name,
        };
    }

    // 3. Normalized name
    let norm_matches: Vec<AppTarget> = installed
        .iter()
        .filter(|a| normalize_name(&a.name) == q_norm || normalize_name(&a.id) == q_norm)
        .cloned()
        .collect();
    if norm_matches.len() == 1 {
        return AppResolution::Resolved {
            target: norm_matches.into_iter().next().unwrap(),
            kind: AppMatchKind::NormalizedName,
        };
    } else if norm_matches.len() > 1 {
        return AppResolution::Ambiguous {
            query: query.to_string(),
            candidates: norm_matches,
        };
    }

    // 4. Alias match (prefer running app if multiple apps share a generic alias like "browser" or "terminal")
    let alias_matches: Vec<AppTarget> = installed
        .iter()
        .filter(|a| {
            a.aliases
                .iter()
                .any(|al| al.eq_ignore_ascii_case(&q_lower) || normalize_name(al) == q_norm)
        })
        .cloned()
        .collect();
    if alias_matches.len() == 1 {
        return AppResolution::Resolved {
            target: alias_matches.into_iter().next().unwrap(),
            kind: AppMatchKind::Alias,
        };
    } else if alias_matches.len() > 1 {
        let running_ids: HashSet<String> = running
            .iter()
            .map(|r| r.app_id.to_ascii_lowercase())
            .collect();
        let running_alias: Vec<AppTarget> = alias_matches
            .iter()
            .filter(|a| running_ids.iter().any(|rid| a.matches_app_id(rid)))
            .cloned()
            .collect();
        if running_alias.len() == 1 {
            return AppResolution::Resolved {
                target: running_alias.into_iter().next().unwrap(),
                kind: AppMatchKind::Alias,
            };
        }
        return AppResolution::Ambiguous {
            query: query.to_string(),
            candidates: alias_matches,
        };
    }

    // 5. Web destination (URL / domain / known web app)
    if let Some(url) = web_destination_for(query, is_navigation) {
        return AppResolution::WebDestination { url };
    }

    // 6. All-token prefix match
    if !q_tokens.is_empty() {
        let prefix_matches: Vec<AppTarget> = installed
            .iter()
            .filter(|a| {
                let target_tokens = tokens(&a.name);
                q_tokens
                    .iter()
                    .all(|qt| target_tokens.iter().any(|tt| tt.starts_with(qt)))
            })
            .cloned()
            .collect();
        if prefix_matches.len() == 1 {
            return AppResolution::Resolved {
                target: prefix_matches.into_iter().next().unwrap(),
                kind: AppMatchKind::PrefixTokens,
            };
        } else if prefix_matches.len() > 1 {
            return AppResolution::Ambiguous {
                query: query.to_string(),
                candidates: prefix_matches,
            };
        }
    }

    // 7. Running app fallback
    let running_matches: Vec<&RunningApp> = running
        .iter()
        .filter(|r| {
            r.name.eq_ignore_ascii_case(&q_lower)
                || r.app_id.eq_ignore_ascii_case(&q_lower)
                || normalize_name(&r.name) == q_norm
        })
        .collect();
    if running_matches.len() == 1 {
        let r = running_matches[0];
        return AppResolution::Resolved {
            target: AppTarget::new(r.name.clone(), r.app_id.clone()),
            kind: AppMatchKind::Running,
        };
    }

    // 8. Missing with suggestions
    let suggestions: Vec<String> = installed
        .iter()
        .filter(|a| {
            let n = normalize_name(&a.name);
            !q_norm.is_empty() && (n.contains(&q_norm) || q_norm.contains(&n))
        })
        .map(|a| a.name.clone())
        .take(5)
        .collect();

    AppResolution::Missing {
        query: query.to_string(),
        suggestions,
    }
}

// ---------------------------------------------------------------------------------------------
// Launch coordination (`AppLaunchCoordinator`, `WorkspaceDriver`)
// ---------------------------------------------------------------------------------------------

/// What the target's front window shows right now (`WindowContentState`).
#[derive(Debug, Clone, PartialEq)]
pub enum WindowContentState {
    Usable {
        window: WindowInfo,
        menu_title: Option<String>,
        accessibility_verified: bool,
    },
    WrongApp {
        actual_name: String,
        actual_app_id: Option<String>,
        actual_window_title: Option<String>,
    },
    NoVisibleWindow,
    Loading {
        reason: String,
    },
    ExistingTabMismatch {
        actual_title: String,
        expected_title: String,
    },
}

impl WindowContentState {
    pub fn is_usable(&self) -> bool {
        matches!(self, WindowContentState::Usable { .. })
    }
}

/// Evidence collected while opening an app (`LaunchEvent`). Rust cancels by dropping the
/// future, so the Mac's `.cancelled` event has no counterpart here.
#[derive(Debug, Clone, PartialEq)]
pub enum LaunchEvent {
    ReusedExistingProcess {
        pid: Pid,
        was_hidden: bool,
        restored_minimized: bool,
    },
    LaunchedOrReopened {
        app_id: String,
        launch: Option<String>,
    },
    WrongAppObserved {
        name: String,
        app_id: Option<String>,
        pid: Pid,
        window_title: Option<String>,
    },
    RepeatRequestObserved {
        prompt: String,
        while_in_flight: bool,
    },
    WaitingForLaunch {
        elapsed_ms: u128,
        finished_launching: bool,
        window_count: usize,
    },
    ContentStateObserved(WindowContentState),
    Recovered {
        from_app_id: Option<String>,
        to_app_id: String,
        pid: Pid,
    },
    Failed(String),
}

/// `AppLaunchPolicy`.
#[derive(Debug, Clone, PartialEq)]
pub struct AppLaunchPolicy {
    pub timeout: Duration,
    pub poll_interval: Duration,
    pub unhide_wait: Duration,
    pub recovery_cooldown: Duration,
    pub empty_window_reopen_delay: Duration,
    pub max_recovery_attempts: u32,
    pub minimum_window_size: f64,
    pub expected_title: Option<String>,
}

impl Default for AppLaunchPolicy {
    fn default() -> Self {
        Self {
            timeout: LAUNCH_POLL_TIMEOUT,
            poll_interval: LAUNCH_POLL_INTERVAL,
            unhide_wait: Duration::from_millis(150),
            recovery_cooldown: Duration::from_millis(250),
            empty_window_reopen_delay: Duration::from_millis(350),
            max_recovery_attempts: 2,
            minimum_window_size: 40.0,
            expected_title: None,
        }
    }
}

/// A running process of the target app (`RunningAppHandle`).
#[derive(Debug, Clone, PartialEq)]
pub struct RunningAppHandle {
    pub pid: Pid,
    pub app_id: String,
    pub name: String,
    pub is_active: bool,
    pub is_hidden: bool,
    pub is_finished_launching: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AppLaunchOutcome {
    pub target: AppTarget,
    pub handle: RunningAppHandle,
    pub content: WindowContentState,
    pub events: Vec<LaunchEvent>,
    pub reused_process: bool,
    pub recovered_from_wrong_app: bool,
}

/// The desktop as the launch coordinator sees it (`WorkspaceDriver`).
#[async_trait]
pub trait WorkspaceDriver: Send + Sync {
    async fn running_apps(&self, target: &AppTarget) -> Vec<RunningAppHandle>;
    async fn unhide(&self, pid: Pid) -> bool;
    /// `(restored, accessibility_available)`.
    async fn restore_minimized(&self, pid: Pid) -> (bool, bool);
    async fn activate(&self, pid: Pid) -> bool;
    /// How the app would be launched (desktop file or Exec line), `None` when not installed.
    fn application_url(&self, target: &AppTarget) -> Option<String>;
    async fn open_application(
        &self,
        target: &AppTarget,
        launch: &str,
    ) -> Result<RunningAppHandle, UserIssue>;
    async fn snapshot(&self) -> WorkspaceInfo;
    async fn inspect_content(
        &self,
        target: &AppTarget,
        handle: &RunningAppHandle,
        workspace: &WorkspaceInfo,
        minimum_window_size: f64,
        expected_title: Option<&str>,
    ) -> WindowContentState;
    async fn sleep(&self, duration: Duration);
    fn now(&self) -> Instant;
}

/// `Workspace.visibleWindows(for:minimumSize:)`.
pub fn visible_windows(workspace: &WorkspaceInfo, pid: Pid, minimum_size: f64) -> Vec<&WindowInfo> {
    workspace
        .windows
        .iter()
        .filter(|w| {
            w.pid == pid && w.bounds.width >= minimum_size && w.bounds.height >= minimum_size
        })
        .collect()
}

/// `Workspace.primaryWindow(for:minimumSize:)`.
pub fn primary_window(
    workspace: &WorkspaceInfo,
    pid: Pid,
    minimum_size: f64,
) -> Option<&WindowInfo> {
    visible_windows(workspace, pid, minimum_size)
        .into_iter()
        .next()
        .or_else(|| workspace.windows.iter().find(|w| w.pid == pid))
}

/// `Workspace.isFrontmost(bundle:)`.
pub fn is_frontmost(workspace: &WorkspaceInfo, target: &AppTarget) -> bool {
    workspace
        .front_app_id
        .as_deref()
        .is_some_and(|id| target.matches_app_id(id))
}

fn non_empty_title(window: Option<&WindowInfo>) -> Option<String> {
    window
        .and_then(|w| w.title.clone())
        .filter(|t| !t.is_empty())
}

/// The wrong-app answer for whatever is in front.
pub fn wrong_app(workspace: &WorkspaceInfo, minimum_size: f64) -> WindowContentState {
    WindowContentState::WrongApp {
        actual_name: workspace.front_name.clone(),
        actual_app_id: workspace.front_app_id.clone(),
        actual_window_title: non_empty_title(primary_window(
            workspace,
            workspace.front_pid,
            minimum_size,
        )),
    }
}

/// Window title checks shared by the live driver (`inspectContent` after the app checks).
pub fn title_content(
    window: &WindowInfo,
    expected_title: Option<&str>,
    accessibility_verified: bool,
    menu_title: Option<String>,
) -> WindowContentState {
    let title = window.title.clone().unwrap_or_default();
    let lower = title.to_lowercase();
    if lower.contains("loading") || lower.contains("connecting") || lower.contains("please wait") {
        return WindowContentState::Loading { reason: title };
    }
    if let Some(expected) = expected_title.filter(|e| !e.is_empty()) {
        if title.is_empty() {
            return WindowContentState::Loading {
                reason: format!("waiting for {expected}"),
            };
        }
        if !lower.contains(&expected.to_lowercase()) {
            return WindowContentState::ExistingTabMismatch {
                actual_title: title,
                expected_title: expected.into(),
            };
        }
    }
    WindowContentState::Usable {
        window: window.clone(),
        menu_title,
        accessibility_verified,
    }
}

struct InFlight {
    started_at: std::time::Instant,
    repeat_events: std::sync::Mutex<Vec<LaunchEvent>>,
    done: tokio::sync::watch::Sender<Option<Result<AppLaunchOutcome, UserIssue>>>,
}

/// Opens each app once at a time: a repeated request while one is in flight waits for it and
/// is recorded as evidence instead of launching again (`AppLaunchCoordinator`).
#[derive(Default)]
pub struct AppLaunchCoordinator {
    active: std::sync::Mutex<BTreeMap<String, Arc<InFlight>>>,
}

/// Removes the in-flight slot when the first open finishes or is dropped.
struct ActiveSlot<'a> {
    active: &'a std::sync::Mutex<BTreeMap<String, Arc<InFlight>>>,
    key: String,
    slot: Arc<InFlight>,
}

impl Drop for ActiveSlot<'_> {
    fn drop(&mut self) {
        let mut active = self.active.lock().unwrap();
        // A newer launch may hold the key now, when this one outlived its limit.
        if active
            .get(&self.key)
            .is_some_and(|slot| Arc::ptr_eq(slot, &self.slot))
        {
            active.remove(&self.key);
        }
    }
}

impl AppLaunchCoordinator {
    /// Nothing is in flight (`isIdle`).
    pub fn is_idle(&self) -> bool {
        self.active.lock().unwrap().is_empty()
    }

    pub async fn open(
        &self,
        target: &AppTarget,
        prompt: Option<&str>,
        policy: &AppLaunchPolicy,
        driver: &dyn WorkspaceDriver,
    ) -> Result<AppLaunchOutcome, UserIssue> {
        let key = target.id.to_lowercase();
        // Only a launch still within its own time limit is joined; one that never came back stays
        // out of the way, so no open waits on another open's launch. A caller that gave up drops its slot.
        let existing = self
            .active
            .lock()
            .unwrap()
            .get(&key)
            .filter(|slot| slot.started_at.elapsed() < policy.timeout + Duration::from_secs(2))
            .cloned();
        if let Some(slot) = existing {
            let repeat = LaunchEvent::RepeatRequestObserved {
                prompt: prompt.unwrap_or(&target.name).to_string(),
                while_in_flight: true,
            };
            slot.repeat_events.lock().unwrap().push(repeat.clone());
            let mut done = slot.done.subscribe();
            let result = done
                .wait_for(Option::is_some)
                .await
                .ok()
                .and_then(|value| value.clone())
                .unwrap_or_else(|| {
                    Err(UserIssue::new(format!(
                        "Couldn’t bring {} to the front.",
                        target.name
                    )))
                });
            let mut outcome = result?;
            if !outcome.events.contains(&repeat) {
                outcome.events.push(repeat);
            }
            return Ok(outcome);
        }
        let slot = Arc::new(InFlight {
            started_at: std::time::Instant::now(),
            repeat_events: std::sync::Mutex::new(vec![]),
            done: tokio::sync::watch::channel(None).0,
        });
        self.active
            .lock()
            .unwrap()
            .insert(key.clone(), slot.clone());
        let _remove = ActiveSlot {
            active: &self.active,
            key,
            slot: slot.clone(),
        };
        let result = perform_open(target, policy, driver, &slot).await;
        slot.done.send_replace(Some(result.clone()));
        result
    }
}

fn is_confusable(front_name: &str, target: &AppTarget) -> bool {
    let a = front_name.to_lowercase();
    let b = target.name.to_lowercase();
    if a.contains("photo") && b.contains("photo") {
        return true;
    }
    let words = |s: &str| -> Vec<String> {
        s.split(|c: char| !c.is_alphanumeric())
            .filter(|t| !t.is_empty())
            .map(str::to_string)
            .collect()
    };
    let b_tokens = words(&b);
    words(&a).iter().any(|t| {
        t.chars().count() >= 4
            && b_tokens
                .iter()
                .any(|u| u.starts_with(t.as_str()) || t.starts_with(u.as_str()))
    })
}

async fn perform_open(
    target: &AppTarget,
    policy: &AppLaunchPolicy,
    driver: &dyn WorkspaceDriver,
    slot: &InFlight,
) -> Result<AppLaunchOutcome, UserIssue> {
    let mut events: Vec<LaunchEvent> = vec![];
    let mut observed_wrong: Option<String> = None;
    let mut last_wrong_signature: Option<String> = None;
    let mut last_content: Option<WindowContentState> = None;
    let mut reused_process = false;
    let min = policy.minimum_window_size;

    let mut record_wrong = |events: &mut Vec<LaunchEvent>,
                            name: &str,
                            app_id: Option<&str>,
                            pid: Pid,
                            title: Option<String>| {
        let signature = format!(
            "{}#{pid}#{}",
            app_id.unwrap_or(name),
            title.as_deref().unwrap_or("")
        );
        if last_wrong_signature.as_ref() != Some(&signature) {
            last_wrong_signature = Some(signature);
            observed_wrong = Some(app_id.unwrap_or(name).to_string());
            events.push(LaunchEvent::WrongAppObserved {
                name: name.into(),
                app_id: app_id.map(str::to_string),
                pid,
                window_title: title,
            });
        }
    };
    let mut record_content = |events: &mut Vec<LaunchEvent>, state: &WindowContentState| {
        if last_content.as_ref() != Some(state) {
            last_content = Some(state.clone());
            events.push(LaunchEvent::ContentStateObserved(state.clone()));
        }
    };
    let not_installed = |events: &mut Vec<LaunchEvent>| {
        let message = format!("{} isn’t installed.", target.name);
        events.push(LaunchEvent::Failed(message.clone()));
        UserIssue::new(message)
    };

    // Keep a confusable app already in front (Photos before Photo Booth) as evidence.
    let initial = driver.snapshot().await;
    if let Some(front_id) = initial.front_app_id.as_deref()
        && !target.matches_app_id(front_id)
        && is_confusable(&initial.front_name, target)
    {
        let title = non_empty_title(primary_window(&initial, initial.front_pid, min));
        record_wrong(
            &mut events,
            &initial.front_name,
            Some(front_id),
            initial.front_pid,
            title,
        );
    }

    // Step 1: reuse the running process, or launch/reopen without a second process.
    let existing_apps = driver.running_apps(target).await;
    let mut handle = if let Some(existing) = existing_apps
        .iter()
        .find(|a| a.is_active)
        .or(existing_apps.first())
        .cloned()
    {
        let mut was_hidden = false;
        let mut restored_minimized = false;
        if existing.is_hidden {
            was_hidden = driver.unhide(existing.pid).await;
            let start = driver.now();
            while driver.now() - start < policy.unhide_wait {
                if !visible_windows(&driver.snapshot().await, existing.pid, min).is_empty() {
                    break;
                }
                driver.sleep(policy.poll_interval).await;
            }
        }
        let mut has_visible =
            !visible_windows(&driver.snapshot().await, existing.pid, min).is_empty();
        if !has_visible {
            restored_minimized = driver.restore_minimized(existing.pid).await.0;
            if restored_minimized {
                has_visible =
                    !visible_windows(&driver.snapshot().await, existing.pid, min).is_empty();
            }
        }
        if has_visible || restored_minimized {
            if !existing.is_active {
                driver.activate(existing.pid).await;
            }
            reused_process = true;
            events.push(LaunchEvent::ReusedExistingProcess {
                pid: existing.pid,
                was_hidden,
                restored_minimized,
            });
            existing
        } else {
            let Some(launch) = driver.application_url(target) else {
                return Err(not_installed(&mut events));
            };
            let handle = driver.open_application(target, &launch).await?;
            reused_process = handle.pid == existing.pid;
            events.push(LaunchEvent::LaunchedOrReopened {
                app_id: target.id.clone(),
                launch: Some(launch),
            });
            handle
        }
    } else {
        let Some(launch) = driver.application_url(target) else {
            return Err(not_installed(&mut events));
        };
        let handle = driver.open_application(target, &launch).await?;
        events.push(LaunchEvent::LaunchedOrReopened {
            app_id: target.id.clone(),
            launch: Some(launch),
        });
        handle
    };

    // Step 2: bounded verification and recovery (slow launch, wrong app, no window, loading).
    let start = driver.now();
    let mut last_action = start;
    let mut recovery_attempts = 0;
    let mut last_observed;
    let finish = |events: Vec<LaunchEvent>,
                  handle: RunningAppHandle,
                  content: WindowContentState,
                  recovered: bool| AppLaunchOutcome {
        target: target.clone(),
        handle,
        content,
        events: events
            .into_iter()
            .chain(slot.repeat_events.lock().unwrap().iter().cloned())
            .collect(),
        reused_process,
        recovered_from_wrong_app: recovered,
    };
    loop {
        let running = driver.running_apps(target).await;
        if let Some(refreshed) = running
            .iter()
            .find(|a| a.pid == handle.pid)
            .or(running.first())
        {
            handle = refreshed.clone();
        }
        let state = driver.snapshot().await;
        let content = driver
            .inspect_content(
                target,
                &handle,
                &state,
                min,
                policy.expected_title.as_deref(),
            )
            .await;
        last_observed = content.clone();
        match &content {
            WindowContentState::Usable { .. } => {
                record_content(&mut events, &content);
                let recovered = observed_wrong.is_some();
                if let Some(wrong) = observed_wrong.take() {
                    events.push(LaunchEvent::Recovered {
                        from_app_id: Some(wrong),
                        to_app_id: target.id.clone(),
                        pid: handle.pid,
                    });
                }
                return Ok(finish(events, handle, content, recovered));
            }
            WindowContentState::WrongApp {
                actual_name,
                actual_app_id,
                actual_window_title,
            } => {
                record_wrong(
                    &mut events,
                    actual_name,
                    actual_app_id.as_deref(),
                    state.front_pid,
                    actual_window_title.clone(),
                );
                record_content(&mut events, &content);
                let now = driver.now();
                if recovery_attempts < policy.max_recovery_attempts
                    && now - last_action >= policy.recovery_cooldown
                {
                    recovery_attempts += 1;
                    last_action = now;
                    if let Some(live) = driver.running_apps(target).await.into_iter().next() {
                        if live.is_hidden {
                            driver.unhide(live.pid).await;
                        }
                        driver.activate(live.pid).await;
                        handle = live;
                    } else if let Some(launch) = driver.application_url(target) {
                        handle = driver.open_application(target, &launch).await?;
                        events.push(LaunchEvent::LaunchedOrReopened {
                            app_id: target.id.clone(),
                            launch: Some(launch),
                        });
                    }
                }
            }
            WindowContentState::NoVisibleWindow => {
                record_content(&mut events, &content);
                let now = driver.now();
                if handle.is_finished_launching
                    && now - start >= policy.empty_window_reopen_delay
                    && recovery_attempts < policy.max_recovery_attempts
                    && now - last_action >= policy.recovery_cooldown
                {
                    recovery_attempts += 1;
                    last_action = now;
                    if !driver.restore_minimized(handle.pid).await.0
                        && let Some(launch) = driver.application_url(target)
                    {
                        handle = driver.open_application(target, &launch).await?;
                        events.push(LaunchEvent::LaunchedOrReopened {
                            app_id: target.id.clone(),
                            launch: Some(launch),
                        });
                    }
                }
            }
            WindowContentState::Loading { .. } => record_content(&mut events, &content),
            WindowContentState::ExistingTabMismatch { .. } => {
                record_content(&mut events, &content);
                let recovered = observed_wrong.is_some();
                return Ok(finish(events, handle, content, recovered));
            }
        }
        let elapsed = driver.now() - start;
        if elapsed >= policy.timeout {
            break;
        }
        if !matches!(events.last(), Some(LaunchEvent::WaitingForLaunch { .. })) {
            events.push(LaunchEvent::WaitingForLaunch {
                elapsed_ms: elapsed.as_millis(),
                finished_launching: handle.is_finished_launching,
                window_count: visible_windows(&state, handle.pid, min).len(),
            });
        }
        driver.sleep(policy.poll_interval).await;
    }
    let message = match &last_observed {
        WindowContentState::WrongApp { actual_name, .. } => {
            format!(
                "Expected {}, but {actual_name} stayed in front.",
                target.name
            )
        }
        WindowContentState::NoVisibleWindow => {
            format!(
                "{} is running, but no visible window appeared.",
                target.name
            )
        }
        WindowContentState::Loading { reason } => {
            format!("{} didn’t finish loading ({reason}).", target.name)
        }
        WindowContentState::ExistingTabMismatch {
            actual_title,
            expected_title,
        } => format!(
            "{} is open to “{actual_title}” instead of “{expected_title}”.",
            target.name
        ),
        WindowContentState::Usable { .. } => {
            format!("Couldn’t bring {} to the front.", target.name)
        }
    };
    events.push(LaunchEvent::Failed(message.clone()));
    Err(UserIssue::new(message))
}

/// The live desktop behind one open request. Launching twice for the same request returns the
/// first launch, the Linux stand-in for `createsNewApplicationInstance = false`.
struct LinuxWorkspaceDriver<'a> {
    launcher: &'a LinuxAppLauncher,
    display: DisplayInfo,
    launched: std::sync::Mutex<Option<RunningAppHandle>>,
}

impl LinuxWorkspaceDriver<'_> {
    async fn window_visible(&self, pid: Pid) -> bool {
        self.launcher
            .desktop
            .windows(Some(&self.display.id))
            .await
            .is_ok_and(|list| list.iter().any(|w| w.pid == pid && !w.is_minimized))
    }
}

#[async_trait]
impl WorkspaceDriver for LinuxWorkspaceDriver<'_> {
    async fn running_apps(&self, target: &AppTarget) -> Vec<RunningAppHandle> {
        self.launcher
            .desktop
            .running_apps()
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|a| target.matches_app_id(&a.app_id) || target.matches_app_id(&a.name))
            .map(|a| RunningAppHandle {
                pid: a.pid,
                app_id: a.app_id,
                name: a.name,
                is_active: a.is_active,
                is_hidden: a.is_hidden,
                is_finished_launching: true,
            })
            .collect()
    }

    async fn unhide(&self, pid: Pid) -> bool {
        self.activate(pid).await
    }

    /// Focusing a window on a Hyprland special workspace or another workspace brings it back.
    async fn restore_minimized(&self, pid: Pid) -> (bool, bool) {
        if self.window_visible(pid).await {
            return (false, true);
        }
        self.activate(pid).await;
        (self.window_visible(pid).await, true)
    }

    async fn activate(&self, pid: Pid) -> bool {
        self.launcher
            .desktop
            .activate(pid, None)
            .await
            .unwrap_or(false)
    }

    fn application_url(&self, target: &AppTarget) -> Option<String> {
        target
            .desktop_file
            .as_ref()
            .filter(|path| path.exists())
            .map(|path| path.display().to_string())
            .or_else(|| target.exec.clone().filter(|e| !sanitize_exec(e).is_empty()))
    }

    async fn open_application(
        &self,
        target: &AppTarget,
        _launch: &str,
    ) -> Result<RunningAppHandle, UserIssue> {
        if let Some(handle) = self.launched.lock().unwrap().clone() {
            return Ok(handle);
        }
        let spawned = self.launcher.launch(target).await?;
        let handle = self
            .running_apps(target)
            .await
            .into_iter()
            .next()
            .unwrap_or(RunningAppHandle {
                pid: spawned.unwrap_or(-1),
                app_id: target.id.clone(),
                name: target.name.clone(),
                is_active: false,
                is_hidden: false,
                is_finished_launching: false,
            });
        *self.launched.lock().unwrap() = Some(handle.clone());
        Ok(handle)
    }

    async fn snapshot(&self) -> WorkspaceInfo {
        self.launcher
            .desktop
            .workspace(&self.display)
            .await
            .unwrap_or_else(|_| WorkspaceInfo {
                front_pid: -1,
                front_name: "unknown".into(),
                front_app_id: None,
                windows: vec![],
                running_apps: vec![],
                display_bounds: self.display.bounds,
            })
    }

    async fn inspect_content(
        &self,
        target: &AppTarget,
        handle: &RunningAppHandle,
        workspace: &WorkspaceInfo,
        minimum_window_size: f64,
        expected_title: Option<&str>,
    ) -> WindowContentState {
        if !is_frontmost(workspace, target) {
            return wrong_app(workspace, minimum_window_size);
        }
        let Some(primary) = visible_windows(workspace, handle.pid, minimum_window_size)
            .into_iter()
            .next()
            .or_else(|| {
                visible_windows(workspace, workspace.front_pid, minimum_window_size)
                    .into_iter()
                    .next()
            })
        else {
            return WindowContentState::NoVisibleWindow;
        };
        if !handle.is_finished_launching {
            return WindowContentState::Loading {
                reason: "launching".into(),
            };
        }
        // shortcut: no global menu bar or control count on Linux, so the window title decides;
        // read the AT-SPI application name here if wrong-app windows slip through.
        title_content(primary, expected_title, false, None)
    }

    async fn sleep(&self, duration: Duration) {
        sleep(duration).await;
    }

    fn now(&self) -> Instant {
        Instant::now()
    }
}

fn path_to_file_uri(path: &Path) -> String {
    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let raw = abs.to_string_lossy();
    let mut encoded = String::from("file://");
    for b in raw.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(*b as char);
            }
            byte => {
                use std::fmt::Write;
                let _ = write!(&mut encoded, "%{byte:02X}");
            }
        }
    }
    encoded
}

#[async_trait]
impl AppLauncher for LinuxAppLauncher {
    async fn installed_apps(&self) -> BackendResult<Vec<AppTarget>> {
        let (apps, _) = self.load_installed_cached().await;
        self.refresh_in_background();
        Ok(apps)
    }

    /// Words that ask for no app never touch the installed apps. The kept apps answer at once;
    /// the folders are read once more before answering only when apps were added or removed
    /// since, or when the answer names no single app outright and the kept read is older than
    /// the cache age, so an app installed a moment ago is found at the first try.
    async fn resolve(&self, prompt: &str) -> BackendResult<AppResolution> {
        if parse_app_prompt(prompt).is_none() {
            return Ok(AppResolution::NotAnAppRequest);
        }
        let (mut installed, stale) = self.load_installed_cached().await;
        let running = self.desktop.running_apps().await.unwrap_or_default();
        let mut resolution = resolve_app_prompt(prompt, &installed, &running);
        let uncertain = matches!(
            resolution,
            AppResolution::Missing { .. }
                | AppResolution::Ambiguous { .. }
                | AppResolution::Resolved {
                    kind: AppMatchKind::PrefixTokens,
                    ..
                }
        );
        if uncertain && stale {
            installed = self.read_now(Instant::now()).await;
            resolution = resolve_app_prompt(prompt, &installed, &running);
        }
        self.refresh_in_background();
        Ok(resolution)
    }

    fn refresh_if_stale(&self) {
        self.refresh_in_background();
    }

    async fn open(&self, target: &AppTarget, display: &DisplayInfo) -> BackendResult<Pid> {
        let driver = LinuxWorkspaceDriver {
            launcher: self,
            display: display.clone(),
            launched: std::sync::Mutex::new(None),
        };
        let outcome = self
            .coordinator
            .open(target, None, &AppLaunchPolicy::default(), &driver)
            .await
            .map_err(|issue| BackendError::System(issue.0))?;
        Ok(match outcome.content {
            WindowContentState::Usable { window, .. } => window.pid,
            _ => outcome.handle.pid,
        })
    }

    async fn open_uri(&self, uri_or_path: &str, app: Option<&AppTarget>) -> BackendResult<()> {
        if let Some(target) = app
            && let Some(ref raw) = target.exec
        {
            let mut tokens = sanitize_exec(raw);
            if !tokens.is_empty() {
                let prog = tokens.remove(0);
                Command::new(prog)
                    .args(tokens)
                    .arg(uri_or_path)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .map_err(|e| {
                        BackendError::System(format!("failed to launch {}: {e}", target.name))
                    })?;
                return Ok(());
            }
        }
        if which("xdg-open").is_some() {
            Command::new("xdg-open")
                .arg(uri_or_path)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| BackendError::System(format!("failed to run xdg-open: {e}")))?;
            return Ok(());
        }
        if which("gio").is_some() {
            Command::new("gio")
                .args(["open", uri_or_path])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| BackendError::System(format!("failed to run gio open: {e}")))?;
            return Ok(());
        }
        Err(BackendError::PermissionRequired(
            "Neither xdg-open nor gio is installed to open URIs".into(),
        ))
    }

    async fn is_known_or_running(&self, words: &str) -> bool {
        let (installed, _) = self.load_installed_cached().await;
        self.refresh_in_background();
        let running = self.desktop.running_apps().await.unwrap_or_default();
        known_or_running_match(words, &installed, &running)
    }

    async fn reveal(&self, path: &Path) -> BackendResult<()> {
        let uri = path_to_file_uri(path);
        if let Ok(conn) = zbus::Connection::session().await {
            let res = tokio::time::timeout(
                Duration::from_secs(2),
                conn.call_method(
                    Some("org.freedesktop.FileManager1"),
                    "/org/freedesktop/FileManager1",
                    Some("org.freedesktop.FileManager1"),
                    "ShowItems",
                    &(vec![uri.as_str()], ""),
                ),
            )
            .await;
            if matches!(res, Ok(Ok(_))) {
                return Ok(());
            }
        }
        let parent = if path.is_dir() {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        self.open_uri(&parent.to_string_lossy(), None).await
    }
}

fn shell_join(tokens: &[String]) -> String {
    tokens
        .iter()
        .map(|t| {
            if t.chars().all(|c| {
                c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.' | ':' | '=')
            }) {
                t.clone()
            } else {
                format!("'{}'", t.replace('\'', "'\\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    // WorkspaceTargetingTests / ListeningTests: app requests answer from the kept apps, and
    // words that ask for no app never read the app folders. Each test has its own counters.
    mod kept {
        use super::*;
        use std::sync::atomic::{AtomicUsize, Ordering};

        fn launcher(folders: AppFolders) -> LinuxAppLauncher {
            LinuxAppLauncher::new(
                SessionKind::OtherWayland,
                Arc::new(crate::desktop::fallback::FallbackWaylandDesktop::new(
                    SessionKind::OtherWayland,
                )),
            )
            .with_folders(folders)
        }

        fn shader() -> AppTarget {
            AppTarget::new("Shader Tool", "dev.example.ShaderTool")
        }

        static NO_APP_SCANS: AtomicUsize = AtomicUsize::new(0);
        static NO_APP_STAMPS: AtomicUsize = AtomicUsize::new(0);

        #[tokio::test]
        async fn words_that_ask_for_no_app_never_read_the_app_folders() {
            let apps = launcher(AppFolders {
                scan: || {
                    NO_APP_SCANS.fetch_add(1, Ordering::SeqCst);
                    (vec![shader()], vec![])
                },
                stamp: |_| {
                    NO_APP_STAMPS.fetch_add(1, Ordering::SeqCst);
                    vec![]
                },
            });
            for words in [
                "summarize this page for me",
                "What is the tallest mountain in Europe?",
                "Don't open Firefox",
                "reply to this email please",
                "make it bigger",
            ] {
                assert_eq!(
                    apps.resolve(words).await.unwrap(),
                    AppResolution::NotAnAppRequest,
                    "{words}"
                );
            }
            assert_eq!(NO_APP_SCANS.load(Ordering::SeqCst), 0);
            assert_eq!(NO_APP_STAMPS.load(Ordering::SeqCst), 0);
        }

        static KEPT_SCANS: AtomicUsize = AtomicUsize::new(0);

        #[tokio::test]
        async fn app_requests_answer_from_the_kept_apps_without_reading_them_again() {
            let apps = launcher(AppFolders {
                scan: || {
                    KEPT_SCANS.fetch_add(1, Ordering::SeqCst);
                    (vec![shader()], vec![])
                },
                stamp: |_| vec![],
            });
            let resolved = |r: AppResolution| match r {
                AppResolution::Resolved { target, .. } => Some(target.id),
                _ => None,
            };
            assert_eq!(
                resolved(apps.resolve("open Shader Tool").await.unwrap()).as_deref(),
                Some("dev.example.ShaderTool")
            );
            assert_eq!(
                KEPT_SCANS.load(Ordering::SeqCst),
                1,
                "With nothing kept, the first app request reads the folders once."
            );
            for _ in 0..3 {
                assert!(resolved(apps.resolve("open shader tool").await.unwrap()).is_some());
            }
            assert_eq!(
                KEPT_SCANS.load(Ordering::SeqCst),
                1,
                "Kept apps answer without reading the folders again."
            );
        }

        static INSTALLED: AtomicUsize = AtomicUsize::new(0);
        static INSTALL_SCANS: AtomicUsize = AtomicUsize::new(0);

        fn installed_stamp(_: Vec<PathBuf>) -> FolderStamp {
            let date = std::time::UNIX_EPOCH
                + Duration::from_secs(1_000 + INSTALLED.load(Ordering::SeqCst) as u64);
            vec![(PathBuf::from("/usr/share/applications"), Some(date))]
        }

        #[tokio::test]
        async fn an_app_installed_a_moment_ago_is_found_at_the_first_try() {
            let apps = launcher(AppFolders {
                scan: || {
                    INSTALL_SCANS.fetch_add(1, Ordering::SeqCst);
                    let mut apps = vec![shader()];
                    if INSTALLED.load(Ordering::SeqCst) > 0 {
                        apps.push(AppTarget::new("Balatro", "com.playstack.Balatro"));
                    }
                    (apps, installed_stamp(vec![]))
                },
                stamp: installed_stamp,
            });
            apps.resolve("open Shader Tool").await.unwrap();
            INSTALLED.store(1, Ordering::SeqCst);
            assert!(matches!(
                apps.resolve("open Balatro").await.unwrap(),
                AppResolution::Resolved { .. }
            ));
            assert_eq!(
                INSTALL_SCANS.load(Ordering::SeqCst),
                2,
                "A changed app folder is read once more."
            );
            apps.resolve("open Balatro").await.unwrap();
            assert_eq!(INSTALL_SCANS.load(Ordering::SeqCst), 2);
        }

        #[test]
        fn a_later_read_is_never_replaced_by_an_earlier_one() {
            let mut kept = KeptApps::default();
            let now = Instant::now();
            kept.keep((vec![shader()], vec![]), now + Duration::from_secs(1));
            kept.keep((vec![], vec![]), now);
            assert_eq!(kept.apps.len(), 1);
            assert!(!kept.is_stale(now + Duration::from_secs(5)));
            assert!(kept.is_stale(now + Duration::from_secs(31)));
        }
    }

    #[test]
    fn known_or_running_apps_are_named_outright() {
        let mut calculator = AppTarget::new("Calculator", "org.gnome.Calculator");
        calculator.aliases = vec!["calculator".into()];
        let installed = vec![
            calculator,
            AppTarget::new("Closet Organizer", "com.example.Closet"),
            AppTarget::new("Notes", "com.example.Notes"),
        ];
        let running = vec![RunningApp {
            pid: 7,
            app_id: "com.example.Notes".into(),
            name: "Notes".into(),
            is_active: false,
            is_hidden: false,
        }];
        assert!(known_or_running_match("Calculator", &installed, &running));
        assert!(known_or_running_match("Notes", &installed, &running));
        assert!(!known_or_running_match("Notes", &installed, &[]));
        // Only installed, or only the start of a name.
        assert!(!known_or_running_match(
            "Closet Organizer",
            &installed,
            &running
        ));
        assert!(!known_or_running_match("close", &installed, &running));
    }

    #[test]
    fn sanitizes_desktop_exec_field_codes() {
        assert_eq!(
            sanitize_exec("firefox --new-window %u"),
            vec!["firefox", "--new-window"]
        );
        assert_eq!(
            sanitize_exec("\"/opt/My App/bin/app\" --flag %F %%literal"),
            vec!["/opt/My App/bin/app", "--flag", "%literal"]
        );
        assert_eq!(
            sanitize_exec("env FOO=1 kitty %U"),
            vec!["env", "FOO=1", "kitty"]
        );
    }

    #[test]
    fn parses_app_prompts_and_rejects_negations() {
        let p = parse_app_prompt("Please open the Firefox app now!").unwrap();
        assert_eq!(p.query, "Firefox");
        assert!(!p.is_navigation_verb);

        let nav = parse_app_prompt("go to example.com").unwrap();
        assert_eq!(nav.query, "example.com");
        assert!(nav.is_navigation_verb);

        assert!(parse_app_prompt("don't open firefox").is_none());
        assert!(parse_app_prompt("open firefox and search rust").is_none());
        assert!(parse_app_prompt("open the file").is_none());

        // AppTargeting tests: aliases, multilingual CJK, article stripping, conservative rejection.
        let parsed = |prompt: &str| parse_app_prompt(prompt).map(|p| p.query);
        assert_eq!(parsed("打开 Photo Booth").as_deref(), Some("Photo Booth"));
        assert_eq!(
            parsed("请帮我打开Photo Booth一下").as_deref(),
            Some("Photo Booth")
        );
        assert_eq!(
            parsed("Could you please open photobooth?").as_deref(),
            Some("photobooth")
        );
        assert_eq!(parsed("can u open chrome").as_deref(), Some("chrome"));
        assert_eq!(
            parsed("could u switch to chrome").as_deref(),
            Some("chrome")
        );
        assert_eq!(
            parsed("open com.apple.PhotoBooth").as_deref(),
            Some("com.apple.PhotoBooth")
        );
        assert_eq!(parsed("switch to chrome").as_deref(), Some("chrome"));
        assert_eq!(
            parsed("Open the shader tool").as_deref(),
            Some("shader tool")
        );
        assert_eq!(
            parsed("Hey Airglide, open Text Edit app please").as_deref(),
            Some("Text Edit")
        );
        assert_eq!(
            parsed("Could you open Text Edit?").as_deref(),
            Some("Text Edit")
        );
        let web = parse_app_prompt("Can you go to 2048?").unwrap();
        assert_eq!(web.query, "2048");
        assert!(web.is_navigation_verb);
        assert!(parse_app_prompt("Don't open Safari").is_none());
        assert!(parse_app_prompt("Open Safari and search").is_none());
        assert!(parse_app_prompt("Open that").is_none());
        assert!(parse_app_prompt("Open the photo").is_none());
        assert!(parse_app_prompt("不要打开 Photo Booth").is_none());
        // Only the Mac grammar: no German verbs, fillers or negations.
        assert!(parse_app_prompt("Bitte öffne Firefox").is_none());
    }

    // OpenWordsTests.testOpenWordsThatNameNoAppGoOnInsteadOfFailing: such words are no missing
    // app, so the request goes on to the other commands or the model.
    #[test]
    fn open_words_that_name_no_app_go_on_instead_of_failing() {
        let installed = vec![AppTarget::new("News", "org.example.News")];
        for words in [
            "open a new tab",
            "open new tab",
            "open a new window",
            "open the file menu",
            "open downloads",
            "open the link",
            "open that pdf file",
        ] {
            let goes_on = match resolve_app_prompt(words, &installed, &[]) {
                AppResolution::Missing { query, .. } => AppResolution::names_no_app(&query),
                AppResolution::NotAnAppRequest => true,
                _ => false,
            };
            assert!(goes_on, "{words}");
        }
        // A real or misspelt app name still opens or gets the helpful message.
        assert!(matches!(
            resolve_app_prompt("open news", &installed, &[]),
            AppResolution::Resolved { .. }
        ));
        for words in ["open Firefoxx", "open Balatro", "open the newz app"] {
            let AppResolution::Missing { query, .. } = resolve_app_prompt(words, &installed, &[])
            else {
                continue;
            };
            assert!(!AppResolution::names_no_app(&query), "{words}");
        }
        assert!(!AppResolution::names_no_app("Firefox"));
        assert!(AppResolution::names_no_app("file menu"));
    }

    #[test]
    fn resolves_exact_alias_web_and_missing_apps() {
        let mut ff = AppTarget::new("Firefox", "org.mozilla.firefox");
        ff.aliases = vec!["browser".into(), "web browser".into()];
        let mut kitty = AppTarget::new("Kitty", "kitty");
        kitty.aliases = vec!["terminal".into(), "term".into()];
        let installed = vec![ff.clone(), kitty.clone()];

        assert_eq!(
            resolve_app_prompt("open firefox", &installed, &[]),
            AppResolution::Resolved {
                target: ff.clone(),
                kind: AppMatchKind::ExactName
            }
        );
        assert_eq!(
            resolve_app_prompt("launch the terminal", &installed, &[]),
            AppResolution::Resolved {
                target: kitty.clone(),
                kind: AppMatchKind::Alias
            }
        );
        assert_eq!(
            resolve_app_prompt("open youtube", &installed, &[]),
            AppResolution::WebDestination {
                url: "https://www.youtube.com".into()
            }
        );
        assert_eq!(
            resolve_app_prompt("open nonexistent", &installed, &[]),
            AppResolution::Missing {
                query: "nonexistent".into(),
                suggestions: vec![]
            }
        );
        assert_eq!(
            resolve_app_prompt("go to rust-lang.org", &installed, &[]),
            AppResolution::WebDestination {
                url: "https://rust-lang.org".into()
            }
        );

        // "Show me" opens an app only when it names one; other verbs still say what is missing.
        let weather = AppTarget::new("Weather", "org.gnome.Weather");
        let with_weather = vec![weather.clone()];
        assert_eq!(
            resolve_app_prompt("show me the weather in Paris", &with_weather, &[]),
            AppResolution::NotAnAppRequest
        );
        assert!(matches!(
            resolve_app_prompt("show me Weather", &with_weather, &[]),
            AppResolution::Resolved { target, .. } if target == weather
        ));
        assert!(matches!(
            resolve_app_prompt("open the weather in Paris", &with_weather, &[]),
            AppResolution::Missing { .. }
                | AppResolution::Resolved {
                    kind: AppMatchKind::PrefixTokens,
                    ..
                }
        ));

        let mut alacritty = AppTarget::new("Alacritty", "Alacritty");
        alacritty.aliases = vec!["terminal".into()];
        let both = vec![kitty.clone(), alacritty];
        assert!(matches!(
            resolve_app_prompt("open terminal", &both, &[]),
            AppResolution::Ambiguous { .. }
        ));
        let running = vec![RunningApp {
            pid: 42,
            app_id: "kitty".into(),
            name: "Kitty".into(),
            is_active: true,
            is_hidden: false,
        }];
        assert_eq!(
            resolve_app_prompt("open terminal", &both, &running),
            AppResolution::Resolved {
                target: kitty,
                kind: AppMatchKind::Alias
            }
        );
    }
    // ---- WorkspaceTargetingTests -------------------------------------------------------------

    use std::sync::Mutex;

    struct Step {
        running: Vec<RunningAppHandle>,
        workspace: WorkspaceInfo,
        content: Option<WindowContentState>,
    }

    #[derive(Default)]
    struct Calls {
        step: usize,
        virtual_elapsed: Duration,
        minimized: HashSet<Pid>,
        unhide: Vec<Pid>,
        activate: Vec<Pid>,
        open: Vec<String>,
        restore: Vec<Pid>,
        sleeps: usize,
        cancel_at: Option<usize>,
    }

    struct MockDriver {
        steps: Vec<Step>,
        ax_trusted: bool,
        open_delay: Duration,
        start: Instant,
        calls: Mutex<Calls>,
    }

    impl MockDriver {
        fn new(steps: Vec<Step>) -> Self {
            Self {
                steps,
                ax_trusted: true,
                open_delay: Duration::ZERO,
                start: Instant::now(),
                calls: Mutex::new(Calls::default()),
            }
        }
        fn current(&self) -> &Step {
            let i = self.calls.lock().unwrap().step;
            &self.steps[i.min(self.steps.len() - 1)]
        }
        fn advance(&self) {
            let mut calls = self.calls.lock().unwrap();
            if calls.step + 1 < self.steps.len() {
                calls.step += 1;
            }
        }
        fn calls(&self) -> std::sync::MutexGuard<'_, Calls> {
            self.calls.lock().unwrap()
        }
    }

    #[async_trait]
    impl WorkspaceDriver for MockDriver {
        async fn running_apps(&self, target: &AppTarget) -> Vec<RunningAppHandle> {
            self.current()
                .running
                .iter()
                .filter(|h| h.app_id.eq_ignore_ascii_case(&target.id))
                .cloned()
                .collect()
        }
        async fn unhide(&self, pid: Pid) -> bool {
            self.calls().unhide.push(pid);
            true
        }
        async fn restore_minimized(&self, pid: Pid) -> (bool, bool) {
            let mut calls = self.calls();
            calls.restore.push(pid);
            if !self.ax_trusted {
                return (false, false);
            }
            (calls.minimized.remove(&pid), true)
        }
        async fn activate(&self, pid: Pid) -> bool {
            self.calls().activate.push(pid);
            true
        }
        fn application_url(&self, target: &AppTarget) -> Option<String> {
            target
                .desktop_file
                .as_ref()
                .map(|p| p.display().to_string())
        }
        async fn open_application(
            &self,
            _target: &AppTarget,
            launch: &str,
        ) -> Result<RunningAppHandle, UserIssue> {
            self.calls().open.push(launch.into());
            if !self.open_delay.is_zero() {
                sleep(self.open_delay).await;
            }
            self.advance();
            Ok(self
                .current()
                .running
                .first()
                .cloned()
                .unwrap_or(RunningAppHandle {
                    pid: 999,
                    app_id: String::new(),
                    name: launch.into(),
                    is_active: false,
                    is_hidden: false,
                    is_finished_launching: false,
                }))
        }
        async fn snapshot(&self) -> WorkspaceInfo {
            self.current().workspace.clone()
        }
        async fn inspect_content(
            &self,
            target: &AppTarget,
            handle: &RunningAppHandle,
            workspace: &WorkspaceInfo,
            minimum_window_size: f64,
            expected_title: Option<&str>,
        ) -> WindowContentState {
            if let Some(content) = &self.current().content {
                return content.clone();
            }
            if !is_frontmost(workspace, target) {
                return wrong_app(workspace, minimum_window_size);
            }
            let Some(window) = visible_windows(workspace, handle.pid, minimum_window_size)
                .into_iter()
                .next()
            else {
                return WindowContentState::NoVisibleWindow;
            };
            if !handle.is_finished_launching {
                return WindowContentState::Loading {
                    reason: "launching".into(),
                };
            }
            let trusted = self.ax_trusted;
            title_content(
                window,
                expected_title,
                trusted,
                trusted.then(|| target.name.clone()),
            )
        }
        async fn sleep(&self, duration: Duration) {
            let cancel = {
                let mut calls = self.calls();
                calls.sleeps += 1;
                calls.virtual_elapsed += duration;
                calls.cancel_at == Some(calls.sleeps)
            };
            if cancel {
                // The caller drops the open here, as a cancelled Swift task would stop.
                std::future::pending::<()>().await;
            }
            self.advance();
            tokio::task::yield_now().await;
        }
        fn now(&self) -> Instant {
            self.start + self.calls().virtual_elapsed
        }
    }

    fn app(name: &str, id: &str) -> AppTarget {
        AppTarget {
            desktop_file: Some(PathBuf::from(format!(
                "/usr/share/applications/{id}.desktop"
            ))),
            ..AppTarget::new(name, id)
        }
    }

    fn handle(
        pid: Pid,
        target: &AppTarget,
        active: bool,
        hidden: bool,
        finished: bool,
    ) -> RunningAppHandle {
        RunningAppHandle {
            pid,
            app_id: target.id.clone(),
            name: target.name.clone(),
            is_active: active,
            is_hidden: hidden,
            is_finished_launching: finished,
        }
    }

    fn window(pid: Pid, id: &str, x: f64, y: f64, w: f64, h: f64, title: &str) -> WindowInfo {
        WindowInfo {
            title: Some(title.into()).filter(|t: &String| !t.is_empty()),
            ..WindowInfo::new(
                id,
                pid,
                title,
                airglide_core::traits::LogicalRect::new(x, y, w, h),
            )
        }
    }

    fn ws(front: Pid, name: &str, id: &str, windows: Vec<WindowInfo>) -> WorkspaceInfo {
        WorkspaceInfo {
            front_pid: front,
            front_name: name.into(),
            front_app_id: Some(id.into()),
            windows,
            running_apps: vec![],
            display_bounds: airglide_core::traits::LogicalRect::new(0.0, 0.0, 1440.0, 900.0),
        }
    }

    fn files() -> WorkspaceInfo {
        ws(10, "Files", "org.gnome.Nautilus", vec![])
    }

    fn step(running: Vec<RunningAppHandle>, workspace: WorkspaceInfo) -> Step {
        Step {
            running,
            workspace,
            content: None,
        }
    }

    async fn open(
        target: &AppTarget,
        prompt: Option<&str>,
        policy: &AppLaunchPolicy,
        driver: &MockDriver,
    ) -> Result<AppLaunchOutcome, UserIssue> {
        AppLaunchCoordinator::default()
            .open(target, prompt, policy, driver)
            .await
    }

    fn fixture_catalog() -> Vec<AppTarget> {
        let mut booth = AppTarget::new("Cheese", "org.gnome.Cheese");
        booth.aliases = vec!["webcam".into()];
        let photos = AppTarget::new("Photos", "org.gnome.Photos");
        let mut chrome = AppTarget::new("Google Chrome", "google-chrome");
        chrome.aliases = vec!["chrome".into()];
        let mut editor = AppTarget::new("Text Editor", "org.gnome.TextEditor");
        editor.aliases = vec!["text edit".into()];
        let mut kdenlive = AppTarget::new("Kdenlive 25", "org.kde.kdenlive");
        kdenlive.aliases = vec!["video editor".into()];
        let shader = AppTarget::new("Shader Tool", "dev.example.ShaderTool");
        vec![booth, photos, chrome, editor, kdenlive, shader]
    }

    fn resolved_id(prompt: &str, catalog: &[AppTarget]) -> Option<String> {
        match resolve_app_prompt(prompt, catalog, &[]) {
            AppResolution::Resolved { target, .. } => Some(target.id),
            _ => None,
        }
    }

    #[test]
    fn resolution_aliases_bundle_identity_multilingual_and_conservative_rejection() {
        let catalog = fixture_catalog();
        assert_eq!(
            resolved_id("打开 Cheese", &catalog).as_deref(),
            Some("org.gnome.Cheese")
        );
        assert_eq!(
            resolved_id("Could you please open webcam?", &catalog).as_deref(),
            Some("org.gnome.Cheese")
        );
        assert_eq!(
            resolved_id("open org.gnome.Cheese", &catalog).as_deref(),
            Some("org.gnome.Cheese")
        );
        assert_eq!(
            resolved_id("switch to chrome", &catalog).as_deref(),
            Some("google-chrome")
        );
        assert_eq!(
            resolved_id("Open the shader tool", &catalog).as_deref(),
            Some("dev.example.ShaderTool")
        );
        assert_eq!(
            resolved_id("Hey Airglide, open Text Edit app please", &catalog).as_deref(),
            Some("org.gnome.TextEditor")
        );
        assert_eq!(
            resolve_app_prompt("Can you go to 2048?", &catalog, &[]),
            AppResolution::WebDestination {
                url: "https://play2048.co".into()
            }
        );
        for prompt in [
            "Don't open Firefox",
            "Open Firefox and search",
            "Open that",
            "Open the photo",
            "不要打开 Cheese",
        ] {
            assert_eq!(
                resolve_app_prompt(prompt, &catalog, &[]),
                AppResolution::NotAnAppRequest,
                "{prompt}"
            );
        }
    }

    #[test]
    fn photos_versus_photo_booth_disambiguation_and_exact_name_failures() {
        let mut catalog = fixture_catalog();
        catalog.push(AppTarget::new("Photo Booth", "org.example.PhotoBooth"));
        assert_eq!(
            resolved_id("open Photo Booth", &catalog).as_deref(),
            Some("org.example.PhotoBooth")
        );
        assert_eq!(
            resolved_id("open Photos", &catalog).as_deref(),
            Some("org.gnome.Photos")
        );
        let ambiguous = resolve_app_prompt("open Photo", &catalog, &[]);
        let AppResolution::Ambiguous { query, candidates } = &ambiguous else {
            panic!("expected ambiguous, got {ambiguous:?}");
        };
        assert_eq!(query, "Photo");
        let ids: HashSet<&str> = candidates.iter().map(|c| c.id.as_str()).collect();
        assert!(ids.contains("org.example.PhotoBooth") && ids.contains("org.gnome.Photos"));
        assert!(ambiguous.failure_issue().is_some());
        let missing = resolve_app_prompt("open Balatro", &catalog, &[]);
        let AppResolution::Missing { query, .. } = &missing else {
            panic!("expected missing, got {missing:?}");
        };
        assert_eq!(query, "Balatro");
        assert!(missing.failure_issue().unwrap().0.contains("Balatro"));
    }

    #[tokio::test]
    async fn reuse_already_open_hidden_minimized_and_inactive_running_target() {
        let target = app("Text Editor", "org.gnome.TextEditor");
        let win = window(50, "w1", 100.0, 100.0, 800.0, 600.0, "Notes.txt");
        let visible = handle(50, &target, true, false, true);
        let front = || ws(50, "Text Editor", &target.id, vec![win.clone()]);

        let hidden = MockDriver::new(vec![
            step(vec![handle(50, &target, false, true, true)], files()),
            step(vec![visible.clone()], front()),
        ]);
        let outcome = open(&target, None, &AppLaunchPolicy::default(), &hidden)
            .await
            .unwrap();
        assert!(outcome.reused_process);
        assert_eq!(hidden.calls().unhide, [50]);
        assert!(hidden.calls().open.is_empty());
        assert!(outcome.content.is_usable());

        let background = handle(50, &target, false, false, true);
        let minimized = MockDriver::new(vec![
            step(vec![background.clone()], files()),
            step(vec![visible.clone()], front()),
        ]);
        minimized.calls().minimized.insert(50);
        let outcome = open(&target, None, &AppLaunchPolicy::default(), &minimized)
            .await
            .unwrap();
        assert!(outcome.reused_process);
        assert_eq!(minimized.calls().restore, [50]);
        assert!(minimized.calls().open.is_empty());

        let reopen = MockDriver::new(vec![
            step(vec![background], files()),
            step(vec![visible], front()),
        ]);
        let outcome = open(&target, None, &AppLaunchPolicy::default(), &reopen)
            .await
            .unwrap();
        assert!(outcome.reused_process);
        assert_eq!(reopen.calls().open.len(), 1);
        assert!(outcome.content.is_usable());
    }

    #[tokio::test]
    async fn slow_launch_and_loading_to_usable_verification() {
        let target = app("Cheese", "org.gnome.Cheese");
        let win = window(77, "w9", 200.0, 120.0, 900.0, 640.0, "Cheese");
        let front = ws(77, "Cheese", &target.id, vec![win.clone()]);
        let launched = handle(77, &target, true, false, true);
        let driver = MockDriver::new(vec![
            step(vec![], files()),
            step(vec![handle(77, &target, true, false, false)], front.clone()),
            Step {
                content: Some(WindowContentState::Loading {
                    reason: "camera preview initializing".into(),
                }),
                ..step(vec![launched.clone()], front.clone())
            },
            Step {
                content: Some(WindowContentState::Usable {
                    window: win,
                    menu_title: Some("Cheese".into()),
                    accessibility_verified: true,
                }),
                ..step(vec![launched], front)
            },
        ]);
        let policy = AppLaunchPolicy {
            poll_interval: Duration::from_millis(20),
            ..AppLaunchPolicy::default()
        };
        let outcome = open(&target, Some("打开 Cheese"), &policy, &driver)
            .await
            .unwrap();
        assert!(outcome.content.is_usable());
        assert_eq!(driver.calls().open.len(), 1);
        let loading = |reason: &str| {
            LaunchEvent::ContentStateObserved(WindowContentState::Loading {
                reason: reason.into(),
            })
        };
        assert!(outcome.events.contains(&loading("launching")));
        assert!(
            outcome
                .events
                .contains(&loading("camera preview initializing"))
        );
    }

    #[tokio::test]
    async fn browser_existing_tab_mismatch_versus_matching_tab() {
        let chrome = app("Google Chrome", "google-chrome");
        let running = handle(202, &chrome, true, false, true);
        let tab = |title: &str| {
            ws(
                202,
                "Google Chrome",
                &chrome.id,
                vec![window(202, "w11", 0.0, 25.0, 1440.0, 875.0, title)],
            )
        };
        let policy = AppLaunchPolicy {
            expected_title: Some("2048".into()),
            ..AppLaunchPolicy::default()
        };
        let mismatch = MockDriver::new(vec![step(vec![running.clone()], tab("New Tab"))]);
        let outcome = open(&chrome, None, &policy, &mismatch).await.unwrap();
        assert_eq!(
            outcome.content,
            WindowContentState::ExistingTabMismatch {
                actual_title: "New Tab".into(),
                expected_title: "2048".into()
            }
        );
        let loading = MockDriver::new(vec![
            step(vec![running.clone()], tab("Loading...")),
            step(vec![running], tab("2048")),
        ]);
        let outcome = open(&chrome, None, &policy, &loading).await.unwrap();
        assert!(outcome.content.is_usable());
        assert!(outcome.events.contains(&LaunchEvent::ContentStateObserved(
            WindowContentState::Loading {
                reason: "Loading...".into()
            }
        )));
    }

    // WorkspaceTargetingTests.testRepeatedOpensThroughOneCoordinatorLeaveNothingInFlight
    #[tokio::test]
    async fn repeated_opens_through_one_coordinator_leave_nothing_in_flight() {
        let calculator = app("Calculator", "org.gnome.Calculator");
        let notes = app("Notes", "org.gnome.Notes");
        let calc_win = window(60, "w1", 100.0, 100.0, 300.0, 400.0, "Calculator");
        let notes_win = window(70, "w2", 200.0, 100.0, 800.0, 600.0, "Notes");
        let calc_handle = handle(60, &calculator, true, false, true);
        let notes_handle = handle(70, &notes, true, false, true);
        let calc_front = ws(60, "Calculator", &calculator.id, vec![calc_win.clone()]);
        let notes_front = ws(70, "Notes", &notes.id, vec![notes_win, calc_win]);
        let coordinator = AppLaunchCoordinator::default();
        let policy = AppLaunchPolicy::default();

        // An app already running and in front is opened twice in a row, each after the last ended.
        let driver = MockDriver::new(vec![step(vec![calc_handle.clone()], calc_front.clone())]);
        for _ in 0..2 {
            let outcome = coordinator
                .open(&calculator, None, &policy, &driver)
                .await
                .unwrap();
            assert!(outcome.reused_process);
            assert!(outcome.content.is_usable());
            assert!(
                coordinator.is_idle(),
                "nothing of an ended launch stays in flight"
            );
        }
        assert!(driver.calls().open.is_empty());

        // Then another app, not running yet, launches through the same coordinator.
        let driver = MockDriver::new(vec![
            step(vec![calc_handle.clone()], calc_front),
            step(vec![notes_handle, calc_handle], notes_front),
        ]);
        let launched = coordinator
            .open(&notes, None, &policy, &driver)
            .await
            .unwrap();
        assert!(!launched.reused_process);
        assert!(launched.content.is_usable());
        assert_eq!(driver.calls().open.len(), 1);
        assert!(coordinator.is_idle());
    }

    #[tokio::test]
    async fn wrong_app_recovery_and_separate_evidence_with_in_flight_repeat() {
        let booth = app("Photo Booth", "org.example.PhotoBooth");
        let photos_win = window(101, "w5", 40.0, 40.0, 1000.0, 700.0, "Library");
        let booth_win = window(303, "w8", 120.0, 80.0, 900.0, 620.0, "Photo Booth");
        let booth_handle = handle(303, &booth, true, false, true);
        let photos_front = ws(101, "Photos", "org.gnome.Photos", vec![photos_win.clone()]);
        let booth_front = ws(303, "Photo Booth", &booth.id, vec![booth_win, photos_win]);
        let mut driver = MockDriver::new(vec![
            step(vec![], photos_front.clone()),
            step(vec![booth_handle.clone()], photos_front),
            step(vec![booth_handle], booth_front),
        ]);
        driver.open_delay = Duration::from_millis(40);
        let policy = AppLaunchPolicy {
            poll_interval: Duration::from_millis(150),
            recovery_cooldown: Duration::from_millis(100),
            ..AppLaunchPolicy::default()
        };
        let coordinator = AppLaunchCoordinator::default();
        let (first, second) = tokio::join!(
            coordinator.open(&booth, Some("打开 Photo Booth"), &policy, &driver),
            async {
                sleep(Duration::from_millis(10)).await;
                coordinator
                    .open(&booth, Some("Photo Booth"), &policy, &driver)
                    .await
            }
        );
        let (first, second) = (first.unwrap(), second.unwrap());
        assert!(first.recovered_from_wrong_app);
        assert!(first.content.is_usable());
        assert_eq!(
            driver.calls().open.len(),
            1,
            "a repeat must not launch twice"
        );
        assert!(first.events.contains(&LaunchEvent::WrongAppObserved {
            name: "Photos".into(),
            app_id: Some("org.gnome.Photos".into()),
            pid: 101,
            window_title: Some("Library".into()),
        }));
        let repeat = LaunchEvent::RepeatRequestObserved {
            prompt: "Photo Booth".into(),
            while_in_flight: true,
        };
        assert!(first.events.contains(&repeat));
        assert!(first.events.contains(&LaunchEvent::Recovered {
            from_app_id: Some("org.gnome.Photos".into()),
            to_app_id: booth.id.clone(),
            pid: 303,
        }));
        assert!(second.events.contains(&repeat));
    }

    #[tokio::test]
    async fn denied_accessibility_still_verifies_frontmost_window() {
        let notes = app("Notes", "org.gnome.Notes");
        let win = window(88, "w12", 60.0, 60.0, 700.0, 500.0, "All Notes");
        let mut driver = MockDriver::new(vec![step(
            vec![handle(88, &notes, true, false, true)],
            ws(88, "Notes", &notes.id, vec![win]),
        )]);
        driver.ax_trusted = false;
        let outcome = open(&notes, None, &AppLaunchPolicy::default(), &driver)
            .await
            .unwrap();
        let WindowContentState::Usable {
            window,
            menu_title,
            accessibility_verified,
        } = outcome.content
        else {
            panic!("expected usable");
        };
        assert_eq!(window.pid, 88);
        assert_eq!(menu_title, None);
        assert!(!accessibility_verified);
    }

    #[tokio::test]
    async fn cancellation_stops_launch_and_prevents_extra_side_effects() {
        // Rust cancels by dropping the open future: nothing runs after it is dropped.
        let target = app("Cheese", "org.gnome.Cheese");
        let win = window(77, "w9", 200.0, 120.0, 900.0, 640.0, "Cheese");
        let driver = MockDriver::new(vec![
            step(vec![], files()),
            step(
                vec![handle(77, &target, true, false, false)],
                ws(77, "Cheese", &target.id, vec![win]),
            ),
        ]);
        let policy = AppLaunchPolicy {
            timeout: Duration::from_secs(10),
            poll_interval: Duration::from_millis(25),
            ..AppLaunchPolicy::default()
        };
        driver.calls().cancel_at = Some(2);
        let stopped = tokio::time::timeout(
            Duration::from_millis(100),
            open(&target, None, &policy, &driver),
        )
        .await;
        assert!(stopped.is_err());
        assert!(driver.calls().sleeps <= 3);
        assert_eq!(driver.calls().open.len(), 1);
    }

    #[tokio::test]
    async fn missing_host_throws_actionable_error() {
        let missing = AppTarget::new("Balatro", "com.playstack.balatro");
        let driver = MockDriver::new(vec![step(vec![], files())]);
        let err = open(&missing, None, &AppLaunchPolicy::default(), &driver)
            .await
            .unwrap_err();
        assert_eq!(err.0, "Balatro isn’t installed.");
    }

    #[tokio::test]
    async fn retry_exhaustion_on_persistent_wrong_app_and_changed_target() {
        let booth = app("Photo Booth", "org.example.PhotoBooth");
        let photos_win = window(101, "w5", 40.0, 40.0, 1000.0, 700.0, "Photos");
        let photos_front = ws(101, "Photos", "org.gnome.Photos", vec![photos_win.clone()]);
        let driver = MockDriver::new(vec![step(
            vec![handle(303, &booth, false, false, true)],
            photos_front,
        )]);
        let policy = AppLaunchPolicy {
            timeout: Duration::from_millis(300),
            poll_interval: Duration::from_millis(50),
            recovery_cooldown: Duration::from_millis(100),
            max_recovery_attempts: 2,
            ..AppLaunchPolicy::default()
        };
        let err = open(&booth, None, &policy, &driver).await.unwrap_err();
        assert!(err.0.contains("Photos"));
        assert_eq!(driver.calls().activate.len(), 2, "recovery is bounded");

        // Workspace.matches: a changed front app or a moved window no longer matches, a new title
        // on the same window does.
        let click = airglide_core::actions::Action::click(0.5, 0.5);
        let w1 = window(303, "w8", 100.0, 100.0, 1000.0, 700.0, "Photo Booth");
        let retitled = window(303, "w8", 100.0, 100.0, 1000.0, 700.0, "Photo Booth - Live");
        let moved = window(303, "w8", 200.0, 100.0, 1000.0, 700.0, "Photo Booth");
        let before = ws(303, "Photo Booth", &booth.id, vec![w1.clone()]);
        assert!(before.matches(
            &ws(303, "Photo Booth", &booth.id, vec![retitled]),
            &click,
            1
        ));
        assert!(!before.matches(&ws(303, "Photo Booth", &booth.id, vec![moved]), &click, 1));
        assert!(!before.matches(
            &ws(101, "Photos", "org.gnome.Photos", vec![photos_win, w1]),
            &click,
            1
        ));
    }

    #[test]
    fn live_mac_catalog_resolution() {
        // The live catalog is this machine's desktop entries, so only the known-or-running
        // check against a fixed list runs here.
        let mut calc = AppTarget::new("Calculator", "org.gnome.Calculator");
        calc.aliases = builtin_aliases_for(&calc.id, &calc.name)
            .into_iter()
            .map(String::from)
            .collect();
        let shader = AppTarget::new("Shader Tool", "dev.example.ShaderTool");
        let installed = vec![calc, shader];
        assert!(known_or_running_match("Calculator", &installed, &[]));
        assert!(known_or_running_match("calc", &installed, &[]));
        assert!(!known_or_running_match("Shader Tool", &installed, &[]));
        assert!(!known_or_running_match("close", &installed, &[]));
        assert!(!known_or_running_match("window", &installed, &[]));
    }
    // ---- Actions (spoken "and" before an app, against the real app prompt parser) ------------

    fn spoken(prompt: &str, apps: &[&str]) -> String {
        airglide_core::actions::SpokenControlRequest::reading(
            prompt,
            |candidate| parse_app_prompt(candidate).is_some(),
            |app| apps.contains(&app.to_lowercase().as_str()),
        )
    }

    #[test]
    fn and_before_an_app_is_read_as_in() {
        use airglide_core::actions::screen_context::TargetIntent;
        use airglide_core::actions::{NamedClick, TargetQuery};
        let apps = ["calculator", "text editor", "the calculator app"];
        let click = spoken("Click 7 and Calculator", &apps);
        assert_eq!(click, "Click 7 in Calculator");
        assert_eq!(NamedClick::parse(&click).unwrap().label, "7");
        assert_eq!(
            NamedClick::parse(&click).unwrap().app.as_deref(),
            Some("Calculator")
        );
        assert_eq!(
            NamedClick::parse(&spoken("click on 7 and the Calculator app.", &apps))
                .unwrap()
                .app
                .as_deref(),
            Some("the Calculator app")
        );
        let point = spoken("Point to File and Text Editor", &apps);
        assert_eq!(point, "Point to File in Text Editor");
        let query = TargetQuery::parse(&point).unwrap();
        assert_eq!(query.intent, TargetIntent::Locate);
        assert_eq!(query.label.as_deref(), Some("File"));
        assert_eq!(query.context_hint.as_deref(), Some("Text Editor"));
        for request in [
            "click Save and close",
            "Point to Save and close",
            "Click Copy and Paste",
            "Click 7 in Calculator",
            "Show me File and Text Editor",
        ] {
            assert_eq!(spoken(request, &apps), request);
        }
        assert!(NamedClick::parse("click Save and close").is_none());
        assert_eq!(
            TargetQuery::parse("Point to Save and close")
                .unwrap()
                .label
                .as_deref(),
            Some("Save and close")
        );
        for request in [
            "Find File and Text Editor",
            "Where is File and Text Editor?",
            "Highlight File and Text Editor",
        ] {
            assert_eq!(spoken(request, &apps), request);
        }
    }

    #[test]
    fn and_before_an_app_uses_the_known_and_running_apps() {
        let mut calc = AppTarget::new("Calculator", "org.gnome.Calculator");
        calc.aliases = vec!["calc".into()];
        let files = AppTarget::new("Files", "org.gnome.Nautilus");
        let installed = vec![calc, files, AppTarget::new("Notes", "org.gnome.Notes")];
        let running = vec![RunningApp {
            pid: 7,
            app_id: "org.gnome.Notes".into(),
            name: "Notes".into(),
            is_active: false,
            is_hidden: false,
        }];
        let known = |words: &str| known_or_running_match(words, &installed, &running);
        assert!(known("Calculator"));
        assert!(known("calc"));
        assert!(known("Files"));
        for words in ["close", "window", "Waybar", "Notification Center"] {
            assert!(!known(words), "{words}");
        }
        let read = |prompt: &str| {
            airglide_core::actions::SpokenControlRequest::reading(
                prompt,
                |candidate| parse_app_prompt(candidate).is_some(),
                known,
            )
        };
        assert_eq!(read("Click 7 and Calculator."), "Click 7 in Calculator.");
        assert_eq!(read("Point to File and Notes"), "Point to File in Notes");
        for request in ["click Save and close", "Find Pages and Numbers"] {
            assert_eq!(read(request), request);
        }
    }
}
