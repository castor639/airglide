//! Playback. [`tools::PlaybackTools`] is the Mac's `PlaybackTools`: selected local media,
//! frame search, field markings and the instrument and clue bookkeeping, playing through
//! mpv. [`MediaCommand`] adds what Linux players share beyond that: MPRIS2 media players on
//! the session bus (Spotify, browsers, VLC, Rhythmbox …) and an `mpv` child for files and
//! URLs, steered over its IPC socket.

pub mod media;
pub mod models;
pub mod tools;
#[cfg(test)]
mod tools_tests;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use airglide_core::{UserIssue, re};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use zbus::proxy::CacheProperties;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    Play,
    Pause,
    Toggle,
    Stop,
    Next,
    Previous,
}

#[derive(Debug, Clone, PartialEq)]
pub enum MediaCommand {
    /// The optional name picks one player ("pause spotify").
    Transport(Transport, Option<String>),
    Seek {
        seconds: f64,
        relative: bool,
        pause: bool,
    },
    /// 0…1, or a step when relative.
    Volume {
        level: f64,
        relative: bool,
    },
    Mute(bool),
    Shuffle(bool),
    /// MPRIS `LoopStatus`: `None`, `Track` or `Playlist`.
    Repeat(&'static str),
    Status,
    Players,
    Playlist(String),
    /// A local media file or an http(s) URL for mpv.
    PlayMedia(String),
    ClosePlayer,
}

const PLAYERS: &str = "spotify|firefox|chrome|chromium|brave|vlc|mpv|rhythmbox|totem|elisa|clementine|strawberry|audacious|amarok|lollypop|celluloid|haruna|cmus|quod libet";
const OBJECT: &str =
    "playback|player|music|song|track|video|clip|audio|podcast|broadcast|media|host playback";

pub const MEDIA_EXTENSIONS: [&str; 17] = [
    "mp4", "mov", "m4v", "mkv", "webm", "avi", "mp3", "m4a", "wav", "aac", "aiff", "flac", "ogg",
    "opus", "png", "jpg", "jpeg",
];

/// Seconds in "30 seconds", "two minutes", "1:30" or "90".
fn duration(amount: &str, unit: Option<&str>) -> Option<f64> {
    let value = match amount.split_once(':') {
        Some((m, s)) => {
            m.parse::<f64>().ok()? * 60.0 + s.parse::<f64>().ok().filter(|s| *s < 60.0)?
        }
        None => amount.parse::<f64>().ok().or_else(|| {
            let words = [
                "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine",
                "ten", "fifteen", "twenty", "thirty", "forty", "fifty", "sixty",
            ];
            let values = [
                0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 15.0, 20.0, 30.0, 40.0,
                50.0, 60.0,
            ];
            words.iter().position(|w| *w == amount).map(|i| values[i])
        })?,
    };
    let minutes = unit.is_some_and(|u| u.starts_with('m'));
    value
        .is_finite()
        .then_some(if minutes { value * 60.0 } else { value })
}

impl MediaCommand {
    /// The Linux player words beyond the Mac's `PlaybackCommand`, mapped onto MPRIS and mpv.
    pub fn parse(input: &str) -> Option<Self> {
        let normalized = input
            .trim()
            .replace(['’', '‘'], "'")
            .replace(['“', '”'], "\"");
        let lower = normalized.to_lowercase();
        let lower = lower.trim_matches(|c: char| ".!? ".contains(c));
        if lower.is_empty() {
            return None;
        }
        let tokens: Vec<&str> = lower.split_whitespace().collect();
        if ["don't", "dont", "never"]
            .iter()
            .any(|n| tokens.contains(n))
            || ["do not ", "explain ", "what happens "]
                .iter()
                .any(|p| lower.starts_with(p))
        {
            return None;
        }
        // shortcut: these patterns compile per call; route() runs once per request, so it is cheap enough.
        let captures = |pattern: &str| {
            regex::Regex::new(&format!(
                "^(?:(?:please|can you|could you) )?(?:{pattern})$"
            ))
            .ok()?
            .captures(lower)
            .map(|c| {
                (1..c.len())
                    .map(|i| c.get(i).map_or(String::new(), |m| m.as_str().to_string()))
                    .collect::<Vec<_>>()
            })
        };
        let player = |name: &str| {
            (!name.is_empty() && !re!(&format!("^(?:the )?(?:{OBJECT})$")).is_match(name))
                .then(|| name.trim_start_matches("the ").to_string())
        };

        let play = re!(
            r#"(?i)^(?:please )?(?:play|watch|listen to)(?: the)?(?: (?:file|video|song|track|audio|media))? +["']?((?:~/|/|https?://)[^"']+?)["']?$"#
        );
        let open = re!(
            r#"(?i)^(?:please )?(?:open|select|inspect) local (?:media|video|file) +["']?((?:~/|/|https?://)[^"']+?)["']?$"#
        );
        if let Some(path) = play
            .captures(&normalized)
            .or_else(|| open.captures(&normalized))
        {
            return Some(Self::PlayMedia(path[1].to_string()));
        }
        if let Some(c) = captures(r"(?:start|play) (?:my )?(.+?) playlist")
            .or_else(|| captures(r"(?:start|play) playlist (.+)"))
        {
            return Some(Self::Playlist(c[0].trim().to_string()));
        }
        let target = format!("(?:the )?((?:{OBJECT})|(?:{PLAYERS}))");
        if let Some(c) = captures(&format!("pause {target}")) {
            return Some(Self::Transport(Transport::Pause, player(&c[0])));
        }
        if let Some(c) = captures(&format!("(?:resume|unpause|continue) {target}"))
            .or_else(|| captures(&format!("play (?:the )?((?:music)|(?:{PLAYERS}))")))
        {
            return Some(Self::Transport(Transport::Play, player(&c[0])));
        }
        if captures(r"(?:play pause|play/pause|toggle (?:the )?(?:playback|music|play))").is_some()
        {
            return Some(Self::Transport(Transport::Toggle, None));
        }
        if let Some(c) = captures(&format!("stop {target}")) {
            return Some(Self::Transport(Transport::Stop, player(&c[0])));
        }
        if captures(
            r"(?:(?:play )?(?:the )?next (?:track|song)|skip (?:this |the )?(?:track|song))",
        )
        .is_some()
        {
            return Some(Self::Transport(Transport::Next, None));
        }
        if captures(
            r"(?:play )?(?:the )?(?:previous|last) (?:track|song)|go back (?:a|one) (?:track|song)",
        )
        .is_some()
        {
            return Some(Self::Transport(Transport::Previous, None));
        }
        let amount = r"(\d+(?:\.\d+)?|[a-z]+) ?(seconds?|secs?|s|minutes?|mins?)";
        if let Some(c) = captures(&format!(
            r"(?:skip|fast forward|jump|go|seek|move) (?:forward|ahead)(?: by)? {amount}"
        ))
        .or_else(|| captures(&format!(r"(?:fast forward|skip) {amount}")))
        {
            return Some(Self::Seek {
                seconds: duration(&c[0], Some(&c[1]))?,
                relative: true,
                pause: false,
            });
        }
        if let Some(c) = captures(&format!(
            r"(?:rewind|go back|jump back|skip back|seek back(?:ward)?)(?: by)? {amount}"
        )) {
            return Some(Self::Seek {
                seconds: -duration(&c[0], Some(&c[1]))?,
                relative: true,
                pause: false,
            });
        }
        if let Some(c) = captures(
            r"(?:seek (?:video|media|player) to|seek to|jump to|skip to) (\d+(?::\d{2})?(?:\.\d+)?)(?:s| seconds?)?( and pause)?",
        ) {
            return Some(Self::Seek {
                seconds: duration(&c[0], None)?,
                relative: false,
                pause: !c[1].is_empty(),
            });
        }
        if let Some(c) =
            captures(r"(?:set |turn )?(?:the )?volume (?:to )?(\d{1,3})(?: ?%| percent)?")
        {
            let level = c[0].parse::<f64>().ok()? / 100.0;
            return (level <= 1.0).then_some(Self::Volume {
                level,
                relative: false,
            });
        }
        if let Some(c) = captures(
            r"(?:turn (?:the )?volume|volume|turn it) (up|down)(?: by (\d{1,3})(?: ?%| percent)?)?",
        ) {
            let step = c[1].parse::<f64>().unwrap_or(10.0) / 100.0;
            return Some(Self::Volume {
                level: if c[0] == "up" { step } else { -step },
                relative: true,
            });
        }
        if let Some(c) = captures(r"(?:make it |turn it )?(louder|quieter)") {
            return Some(Self::Volume {
                level: if c[0] == "louder" { 0.1 } else { -0.1 },
                relative: true,
            });
        }
        if let Some(c) = captures(&format!(r"(mute|unmute) (?:the )?(?:{OBJECT})")) {
            return Some(Self::Mute(c[0] == "mute"));
        }
        if let Some(c) = captures(
            r"(?:turn )?shuffle (on|off)|turn (on|off) shuffle|(enable|disable) shuffle|(shuffle) (?:my |the )?(?:music|songs|playlist)",
        ) {
            let on = c
                .iter()
                .any(|v| ["on", "enable", "shuffle"].contains(&v.as_str()));
            return Some(Self::Shuffle(on));
        }
        if captures(r"(?:repeat|loop) (?:this |the )?(?:song|track|one)").is_some() {
            return Some(Self::Repeat("Track"));
        }
        if captures(r"(?:repeat|loop) (?:all|the playlist|playlist)").is_some() {
            return Some(Self::Repeat("Playlist"));
        }
        if captures(r"(?:repeat|loop) off|(?:turn off|disable) (?:repeat|looping|loop)").is_some() {
            return Some(Self::Repeat("None"));
        }
        const STATUS: [&str; 10] = [
            "check playback state",
            "playback status",
            "what is playing",
            "what's playing",
            "now playing",
            "what song is this",
            "what's this song",
            "what is this song",
            "what am i listening to",
            "check audio attribution",
        ];
        if STATUS.contains(&lower) {
            return Some(Self::Status);
        }
        if captures(r"(?:list|show) (?:the )?(?:media )?players|which (?:media )?players are (?:running|open)").is_some() {
            return Some(Self::Players);
        }
        if captures(r"close (?:the )?(?:media )?player").is_some() {
            return Some(Self::ClosePlayer);
        }
        None
    }

    /// Opening a local file or URL needs consent (`ConversationTool.review`).
    pub fn review(&self) -> Option<String> {
        matches!(self, Self::PlayMedia(_)).then(|| "Allow access to local media".to_string())
    }
}

/// Expands `~/`, then checks the file exists and is a known media type.
pub fn media_target(raw: &str) -> Result<String, UserIssue> {
    if raw.starts_with("http://") || raw.starts_with("https://") {
        return Ok(raw.to_string());
    }
    let path = crate::expand_home(raw);
    let extension = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if !MEDIA_EXTENSIONS.contains(&extension.as_str()) {
        return Err(UserIssue::new("Choose a video, audio or image file."));
    }
    if !path.is_file() {
        return Err(UserIssue::new(format!(
            "Could not find {}.",
            path.display()
        )));
    }
    Ok(path.display().to_string())
}

// ---------------------------------------------------------------------------------------------
// mpv
// ---------------------------------------------------------------------------------------------

/// An mpv window Airglide started; it outlives the request until closed or canceled.
#[derive(Debug)]
pub struct Mpv {
    child: tokio::process::Child,
    pub socket: PathBuf,
    pub target: String,
}

impl Mpv {
    pub async fn launch(target: &str, socket: PathBuf) -> Result<Self, UserIssue> {
        Self::launch_with(
            target,
            socket,
            &[
                "--force-window=immediate",
                "--title=Airglide · ${media-title}",
            ],
        )
        .await
    }

    /// Starts mpv with extra options and waits until its IPC socket answers.
    pub async fn launch_with(
        target: &str,
        socket: PathBuf,
        options: &[&str],
    ) -> Result<Self, UserIssue> {
        let _ = std::fs::remove_file(&socket);
        let child = tokio::process::Command::new("mpv")
            .arg("--no-terminal")
            .args(options)
            .arg(format!("--input-ipc-server={}", socket.display()))
            .arg("--")
            .arg(target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    UserIssue::new("Install mpv to play local media.")
                } else {
                    UserIssue::new("Could not start mpv.")
                }
            })?;
        let mut mpv = Self {
            child,
            socket,
            target: target.to_string(),
        };
        for _ in 0..40 {
            if mpv.socket.exists() {
                return Ok(mpv);
            }
            if !mpv.is_running() {
                return Err(UserIssue::new("mpv could not play this media."));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Ok(mpv)
    }

    pub fn is_running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    pub fn stop(&mut self) {
        let _ = self.child.start_kill();
        let _ = std::fs::remove_file(&self.socket);
    }
}

impl Drop for Mpv {
    fn drop(&mut self) {
        self.stop();
    }
}

/// One JSON IPC request to mpv; returns its `data`.
async fn request(socket: &Path, command: Value) -> Result<Value, UserIssue> {
    let unavailable = || UserIssue::new("The mpv player stopped responding.");
    let stream = tokio::net::UnixStream::connect(socket)
        .await
        .map_err(|_| unavailable())?;
    let (reader, mut writer) = stream.into_split();
    let line = json!({ "command": command, "request_id": 1 }).to_string() + "\n";
    writer
        .write_all(line.as_bytes())
        .await
        .map_err(|_| unavailable())?;
    let mut lines = BufReader::new(reader).lines();
    let reply = tokio::time::timeout(Duration::from_secs(2), async {
        while let Ok(Some(line)) = lines.next_line().await {
            if let Ok(value) = serde_json::from_str::<Value>(&line)
                && value["request_id"] == 1
            {
                return Some(value);
            }
        }
        None
    })
    .await
    .ok()
    .flatten()
    .ok_or_else(unavailable)?;
    if reply["error"] != "success" {
        return Err(UserIssue::new(format!(
            "mpv: {}",
            reply["error"].as_str().unwrap_or("error")
        )));
    }
    Ok(reply["data"].clone())
}

/// Steers Airglide's mpv over its IPC socket.
pub async fn control(
    socket: &Path,
    target: &str,
    command: &MediaCommand,
) -> Result<String, UserIssue> {
    if *command == MediaCommand::Status {
        let title = request(socket, json!(["get_property", "media-title"]))
            .await
            .ok();
        let position = request(socket, json!(["get_property", "time-pos"]))
            .await
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        let length = request(socket, json!(["get_property", "duration"]))
            .await
            .ok()
            .and_then(|v| v.as_f64());
        let paused =
            request(socket, json!(["get_property", "pause"])).await.ok() == Some(Value::Bool(true));
        let title = title.as_ref().and_then(Value::as_str).unwrap_or(target);
        let time = length.map_or_else(
            || clock(position),
            |l| format!("{} / {}", clock(position), clock(l)),
        );
        return Ok(format!(
            "mpv · {} · {title} ({time})",
            if paused { "Paused" } else { "Playing" }
        ));
    }
    let mpv = mpv_request(command)
        .ok_or_else(|| UserIssue::new("mpv can't do that. Try pause, seek, volume or mute."))?;
    request(socket, mpv).await?;
    if matches!(command, MediaCommand::Seek { pause: true, .. }) {
        request(socket, json!(["set_property", "pause", true])).await?;
    }
    Ok(format!("mpv · {}", describe(command)))
}

/// The mpv IPC command for a playback command.
pub fn mpv_request(command: &MediaCommand) -> Option<Value> {
    use MediaCommand::*;
    Some(match command {
        Transport(transport, _) => match transport {
            self::Transport::Play => json!(["set_property", "pause", false]),
            self::Transport::Pause => json!(["set_property", "pause", true]),
            self::Transport::Toggle => json!(["cycle", "pause"]),
            self::Transport::Stop => json!(["stop"]),
            self::Transport::Next => json!(["playlist-next"]),
            self::Transport::Previous => json!(["playlist-prev"]),
        },
        Seek {
            seconds, relative, ..
        } => json!([
            "seek",
            seconds,
            if *relative { "relative" } else { "absolute" }
        ]),
        Volume {
            level,
            relative: false,
        } => json!(["set_property", "volume", (level * 100.0).round()]),
        Volume {
            level,
            relative: true,
        } => json!(["add", "volume", (level * 100.0).round()]),
        Mute(on) => json!(["set_property", "mute", on]),
        Shuffle(true) => json!(["playlist-shuffle"]),
        Shuffle(false) => json!(["playlist-unshuffle"]),
        Repeat(mode) => json!([
            "set_property",
            if *mode == "Track" {
                "loop-file"
            } else {
                "loop-playlist"
            },
            if *mode == "None" { "no" } else { "inf" }
        ]),
        Status | Players | Playlist(_) | PlayMedia(_) | ClosePlayer => return None,
    })
}

fn clock(seconds: f64) -> String {
    let total = seconds.max(0.0).round() as u64;
    format!("{}:{:02}", total / 60, total % 60)
}

fn describe(command: &MediaCommand) -> String {
    match command {
        MediaCommand::Transport(transport, _) => {
            format!("{transport:?}").replace("Toggle", "Play/pause")
        }
        MediaCommand::Seek {
            seconds,
            relative: true,
            ..
        } => format!(
            "Skipped {} {:.0} s",
            if *seconds < 0.0 { "back" } else { "ahead" },
            seconds.abs()
        ),
        MediaCommand::Seek { seconds, .. } => format!("Jumped to {}", clock(*seconds)),
        MediaCommand::Volume {
            level,
            relative: true,
        } => format!(
            "Volume {}{:.0}%",
            if *level < 0.0 { "−" } else { "+" },
            level.abs() * 100.0
        ),
        MediaCommand::Volume { level, .. } => format!("Volume {:.0}%", level * 100.0),
        MediaCommand::Mute(on) => (if *on { "Muted" } else { "Unmuted" }).into(),
        MediaCommand::Shuffle(on) => format!("Shuffle {}", if *on { "on" } else { "off" }),
        MediaCommand::Repeat(mode) => format!("Repeat {}", mode.to_lowercase()),
        _ => "Done".into(),
    }
}

// ---------------------------------------------------------------------------------------------
// MPRIS2
// ---------------------------------------------------------------------------------------------

const MPRIS: &str = "org.mpris.MediaPlayer2";
const MPRIS_PATH: &str = "/org/mpris/MediaPlayer2";

fn bus_error(_: zbus::Error) -> UserIssue {
    UserIssue::new("The media player did not answer over D-Bus.")
}

async fn proxy(
    conn: &zbus::Connection,
    name: &str,
    interface: &str,
) -> Result<zbus::Proxy<'static>, UserIssue> {
    zbus::proxy::Builder::<zbus::Proxy<'static>>::new(conn)
        .destination(name.to_string())
        .path(MPRIS_PATH)
        .interface(interface.to_string())
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .map_err(bus_error)
}

#[derive(Debug, Clone)]
pub struct PlayerInfo {
    pub bus_name: String,
    pub identity: String,
    pub status: String,
}

/// Running MPRIS players with their names and playback status.
pub async fn players(conn: &zbus::Connection) -> Result<Vec<PlayerInfo>, UserIssue> {
    let names = zbus::fdo::DBusProxy::new(conn)
        .await
        .map_err(bus_error)?
        .list_names()
        .await
        .map_err(|_| UserIssue::new("Could not list media players."))?;
    let mut players = vec![];
    for name in names
        .iter()
        .map(|n| n.to_string())
        .filter(|n| n.starts_with(&format!("{MPRIS}.")))
    {
        let identity = match proxy(conn, &name, MPRIS).await {
            Ok(root) => root
                .get_property::<String>("Identity")
                .await
                .unwrap_or_default(),
            Err(_) => continue,
        };
        let status = match proxy(conn, &name, &format!("{MPRIS}.Player")).await {
            Ok(player) => player
                .get_property::<String>("PlaybackStatus")
                .await
                .unwrap_or_default(),
            Err(_) => continue,
        };
        let identity = if identity.is_empty() {
            name.trim_start_matches(&format!("{MPRIS}.")).to_string()
        } else {
            identity
        };
        players.push(PlayerInfo {
            bus_name: name,
            identity,
            status,
        });
    }
    Ok(players)
}

/// The named player, else the playing one, else (for play) a paused one, else the first.
pub fn choose<'a>(
    players: &'a [PlayerInfo],
    target: Option<&str>,
    prefer_paused: bool,
) -> Result<&'a PlayerInfo, UserIssue> {
    if let Some(target) = target {
        let target = target.to_lowercase();
        return players
            .iter()
            .find(|p| {
                p.bus_name.to_lowercase().contains(&target)
                    || p.identity.to_lowercase().contains(&target)
            })
            .ok_or_else(|| UserIssue::new(format!("No running {target} player found.")));
    }
    let with = |status: &str| players.iter().find(|p| p.status == status);
    let preferred = if prefer_paused {
        with("Paused").or_else(|| with("Playing"))
    } else {
        with("Playing").or_else(|| with("Paused"))
    };
    preferred.or(players.first()).ok_or_else(|| {
        UserIssue::new("No media player is running. Start one, or say “play ~/Music/song.mp3”.")
    })
}

fn metadata_summary(metadata: &HashMap<String, zbus::OwnedVariant>) -> String {
    let text = |key: &str| {
        metadata
            .get(key)
            .and_then(|v| <&str>::try_from(v).ok())
            .map(str::to_string)
    };
    let artists = metadata
        .get("xesam:artist")
        .and_then(|v| Vec::<String>::try_from(v.clone()).ok())
        .map(|a| a.join(", "))
        .filter(|a| !a.is_empty());
    match (artists, text("xesam:title")) {
        (Some(artist), Some(title)) => format!("{artist} – {title}"),
        (None, Some(title)) => title,
        _ => "Unknown track".into(),
    }
}

/// Runs one command against an MPRIS player. `muted` keeps volumes to restore on unmute.
pub async fn mpris(
    command: &MediaCommand,
    muted: &std::sync::Mutex<HashMap<String, f64>>,
) -> Result<String, UserIssue> {
    let conn = zbus::Connection::session()
        .await
        .map_err(|_| UserIssue::new("The desktop session bus is unavailable."))?;
    let all = players(&conn).await?;
    if *command == MediaCommand::Players {
        if all.is_empty() {
            return Ok("No media players are running.".into());
        }
        let list: Vec<String> = all
            .iter()
            .map(|p| format!("{} ({})", p.identity, p.status.to_lowercase()))
            .collect();
        return Ok(format!("Media players: {}", list.join(", ")));
    }
    let (target, prefer_paused) = match command {
        MediaCommand::Transport(transport, target) => (
            target.as_deref(),
            matches!(transport, Transport::Play | Transport::Toggle),
        ),
        _ => (None, false),
    };
    let chosen = choose(&all, target, prefer_paused)?;
    let player = proxy(&conn, &chosen.bus_name, &format!("{MPRIS}.Player")).await?;
    let name = chosen.identity.as_str();
    let call = |method: &'static str| call(&player, name, method);
    match command {
        MediaCommand::Transport(transport, _) => {
            let method = match transport {
                Transport::Play => "Play",
                Transport::Pause => "Pause",
                Transport::Toggle => "PlayPause",
                Transport::Stop => "Stop",
                Transport::Next => "Next",
                Transport::Previous => "Previous",
            };
            call(method).await?;
            Ok(format!("{name} · {}", describe(command)))
        }
        MediaCommand::Seek {
            seconds,
            relative,
            pause,
        } => {
            let micros = (seconds * 1e6).round() as i64;
            if *relative {
                player
                    .call_method("Seek", &(micros,))
                    .await
                    .map_err(|_| UserIssue::new(format!("{name} can't seek.")))?;
            } else {
                let metadata: HashMap<String, zbus::OwnedVariant> =
                    player.get_property("Metadata").await.map_err(bus_error)?;
                let track = metadata
                    .get("mpris:trackid")
                    .and_then(|v| zbus::OwnedObjectPath::try_from(v.clone()).ok());
                match track {
                    Some(track) => player
                        .call_method("SetPosition", &(track, micros))
                        .await
                        .map(|_| ()),
                    None => {
                        let position: i64 = player.get_property("Position").await.unwrap_or(0);
                        player
                            .call_method("Seek", &(micros - position,))
                            .await
                            .map(|_| ())
                    }
                }
                .map_err(|_| UserIssue::new(format!("{name} can't seek.")))?;
            }
            if *pause {
                call("Pause").await?;
            }
            Ok(format!("{name} · {}", describe(command)))
        }
        MediaCommand::Volume { level, relative } => {
            let current: f64 = player.get_property("Volume").await.unwrap_or(1.0);
            let target = if *relative { current + level } else { *level }.clamp(0.0, 1.0);
            set(&player, name, "Volume", target).await?;
            Ok(format!("{name} · Volume {:.0}%", target * 100.0))
        }
        MediaCommand::Mute(on) => {
            let current: f64 = player.get_property("Volume").await.unwrap_or(1.0);
            let restore = {
                let mut saved = muted.lock().unwrap_or_else(|e| e.into_inner());
                if *on {
                    saved.insert(chosen.bus_name.clone(), current);
                    0.0
                } else {
                    saved.remove(&chosen.bus_name).unwrap_or(0.6)
                }
            };
            set(&player, name, "Volume", restore).await?;
            Ok(format!("{name} · {}", describe(command)))
        }
        MediaCommand::Shuffle(on) => {
            set(&player, name, "Shuffle", *on).await?;
            Ok(format!("{name} · {}", describe(command)))
        }
        MediaCommand::Repeat(mode) => {
            set(&player, name, "LoopStatus", *mode).await?;
            Ok(format!("{name} · {}", describe(command)))
        }
        MediaCommand::Status => {
            let metadata: HashMap<String, zbus::OwnedVariant> =
                player.get_property("Metadata").await.unwrap_or_default();
            let position: i64 = player.get_property("Position").await.unwrap_or(0);
            let length = metadata.get("mpris:length").and_then(|v| {
                i64::try_from(v)
                    .ok()
                    .or_else(|| u64::try_from(v).ok().map(|l| l as i64))
            });
            let time = length.map_or_else(
                || clock(position as f64 / 1e6),
                |l| {
                    format!(
                        "{} / {}",
                        clock(position as f64 / 1e6),
                        clock(l as f64 / 1e6)
                    )
                },
            );
            Ok(format!(
                "{name} · {} · {} ({time})",
                chosen.status,
                metadata_summary(&metadata)
            ))
        }
        MediaCommand::Playlist(wanted) => {
            let lists = proxy(&conn, &chosen.bus_name, &format!("{MPRIS}.Playlists")).await?;
            let reply = lists
                .call_method("GetPlaylists", &(0u32, 100u32, "Alphabetical", false))
                .await
                .map_err(|_| {
                    UserIssue::new(format!("{name} doesn't share its playlists over MPRIS."))
                })?;
            let playlists: Vec<(zbus::OwnedObjectPath, String, String)> =
                reply.body().deserialize().map_err(bus_error)?;
            let wanted_lower = wanted.to_lowercase();
            let (path, title, _) = playlists
                .iter()
                .find(|(_, title, _)| title.to_lowercase() == wanted_lower)
                .or_else(|| {
                    playlists
                        .iter()
                        .find(|(_, title, _)| title.to_lowercase().contains(&wanted_lower))
                })
                .ok_or_else(|| {
                    UserIssue::new(format!("No playlist named “{wanted}” in {name}."))
                })?;
            lists
                .call_method("ActivatePlaylist", &(path,))
                .await
                .map_err(|_| UserIssue::new(format!("{name} could not start {title}.")))?;
            Ok(format!("{name} · Playing {title}"))
        }
        MediaCommand::Players | MediaCommand::PlayMedia(_) | MediaCommand::ClosePlayer => {
            Err(UserIssue::new("Unsupported playback command."))
        }
    }
}

async fn call(player: &zbus::Proxy<'_>, name: &str, method: &'static str) -> Result<(), UserIssue> {
    player
        .call_method(method, &())
        .await
        .map(|_| ())
        .map_err(|_| UserIssue::new(format!("{name} refused {method}.")))
}

async fn set<T: serde::Serialize + zbus::Type>(
    player: &zbus::Proxy<'_>,
    name: &str,
    property: &'static str,
    value: T,
) -> Result<(), UserIssue> {
    player
        .set_property(property, value)
        .await
        .map_err(|_| UserIssue::new(format!("{name} does not allow changing {property}.")))
}

/// Where Airglide's mpv IPC socket for one worker lives.
pub fn socket_path(worker: uuid::Uuid) -> PathBuf {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .unwrap_or_else(std::env::temp_dir);
    base.join(format!("airglide-mpv-{}.sock", worker.simple()))
}

pub fn is_media_file(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| MEDIA_EXTENSIONS.contains(&e.to_string_lossy().to_lowercase().as_str()))
}

#[cfg(test)]
mod tests {
    use super::MediaCommand::*;
    use super::*;

    #[test]
    fn parses_transport_and_targets() {
        assert_eq!(
            MediaCommand::parse("Pause Spotify."),
            Some(Transport(super::Transport::Pause, Some("spotify".into())))
        );
        assert_eq!(
            MediaCommand::parse("pause the music"),
            Some(Transport(super::Transport::Pause, None))
        );
        assert_eq!(
            MediaCommand::parse("pause"),
            None,
            "a bare pause belongs to the assistant"
        );
        assert_eq!(
            MediaCommand::parse("resume playback"),
            Some(Transport(super::Transport::Play, None))
        );
        assert_eq!(
            MediaCommand::parse("play spotify"),
            Some(Transport(super::Transport::Play, Some("spotify".into())))
        );
        assert_eq!(
            MediaCommand::parse("stop music"),
            Some(Transport(super::Transport::Stop, None))
        );
        assert_eq!(
            MediaCommand::parse("next song"),
            Some(Transport(super::Transport::Next, None))
        );
        assert_eq!(
            MediaCommand::parse("skip this track"),
            Some(Transport(super::Transport::Next, None))
        );
        assert_eq!(
            MediaCommand::parse("play the previous track"),
            Some(Transport(super::Transport::Previous, None))
        );
        assert_eq!(
            MediaCommand::parse("toggle playback"),
            Some(Transport(super::Transport::Toggle, None))
        );
        assert_eq!(MediaCommand::parse("don't pause the music"), None);
    }

    #[test]
    fn parses_seek_volume_modes() {
        assert_eq!(
            MediaCommand::parse("skip ahead 30 seconds"),
            Some(Seek {
                seconds: 30.0,
                relative: true,
                pause: false
            })
        );
        assert_eq!(
            MediaCommand::parse("go back ten seconds"),
            Some(Seek {
                seconds: -10.0,
                relative: true,
                pause: false
            })
        );
        assert_eq!(
            MediaCommand::parse("fast forward 2 minutes"),
            Some(Seek {
                seconds: 120.0,
                relative: true,
                pause: false
            })
        );
        assert_eq!(
            MediaCommand::parse("seek video to 1:30 and pause"),
            Some(Seek {
                seconds: 90.0,
                relative: false,
                pause: true
            })
        );
        assert_eq!(
            MediaCommand::parse("set the volume to 40%"),
            Some(Volume {
                level: 0.4,
                relative: false
            })
        );
        assert_eq!(
            MediaCommand::parse("turn the volume down"),
            Some(Volume {
                level: -0.1,
                relative: true
            })
        );
        assert_eq!(
            MediaCommand::parse("volume up by 20 percent"),
            Some(Volume {
                level: 0.2,
                relative: true
            })
        );
        assert_eq!(MediaCommand::parse("volume to 300"), None);
        assert_eq!(MediaCommand::parse("mute the video"), Some(Mute(true)));
        assert_eq!(MediaCommand::parse("unmute audio"), Some(Mute(false)));
        assert_eq!(MediaCommand::parse("turn shuffle on"), Some(Shuffle(true)));
        assert_eq!(MediaCommand::parse("disable shuffle"), Some(Shuffle(false)));
        assert_eq!(
            MediaCommand::parse("repeat this song"),
            Some(Repeat("Track"))
        );
        assert_eq!(MediaCommand::parse("repeat off"), Some(Repeat("None")));
        assert_eq!(MediaCommand::parse("What's playing?"), Some(Status));
        assert_eq!(MediaCommand::parse("list media players"), Some(Players));
        assert_eq!(
            MediaCommand::parse("start my focus playlist"),
            Some(Playlist("focus".into()))
        );
        assert_eq!(
            MediaCommand::parse("play ~/Videos/Trip.mp4"),
            Some(PlayMedia("~/Videos/Trip.mp4".into()))
        );
        assert_eq!(
            MediaCommand::parse("open local media \"/tmp/a b.mkv\""),
            Some(PlayMedia("/tmp/a b.mkv".into()))
        );
        assert_eq!(
            MediaCommand::parse("play https://example.com/live.m3u8"),
            Some(PlayMedia("https://example.com/live.m3u8".into()))
        );
        assert_eq!(
            PlayMedia("x".into()).review().as_deref(),
            Some("Allow access to local media")
        );
        assert_eq!(MediaCommand::parse("close the player"), Some(ClosePlayer));
        assert_eq!(MediaCommand::parse("open firefox"), None);
    }

    #[test]
    fn mpv_requests_and_targets() {
        assert_eq!(
            mpv_request(&Transport(super::Transport::Toggle, None)),
            Some(json!(["cycle", "pause"]))
        );
        assert_eq!(
            mpv_request(&Seek {
                seconds: -10.0,
                relative: true,
                pause: false
            }),
            Some(json!(["seek", -10.0, "relative"]))
        );
        assert_eq!(
            mpv_request(&Volume {
                level: 0.4,
                relative: false
            }),
            Some(json!(["set_property", "volume", 40.0]))
        );
        assert_eq!(
            mpv_request(&Repeat("Track")),
            Some(json!(["set_property", "loop-file", "inf"]))
        );
        assert_eq!(mpv_request(&Status), None);
        assert!(media_target("/tmp/notes.txt").is_err());
        assert!(media_target("/definitely/missing.mp4").is_err());
        assert_eq!(media_target("https://x.org/a").unwrap(), "https://x.org/a");
        let players = vec![
            PlayerInfo {
                bus_name: "org.mpris.MediaPlayer2.firefox.instance_1".into(),
                identity: "Mozilla Firefox".into(),
                status: "Paused".into(),
            },
            PlayerInfo {
                bus_name: "org.mpris.MediaPlayer2.spotify".into(),
                identity: "Spotify".into(),
                status: "Playing".into(),
            },
        ];
        assert_eq!(choose(&players, None, false).unwrap().identity, "Spotify");
        assert_eq!(
            choose(&players, None, true).unwrap().identity,
            "Mozilla Firefox"
        );
        assert_eq!(
            choose(&players, Some("firefox"), false).unwrap().identity,
            "Mozilla Firefox"
        );
        assert!(choose(&players, Some("vlc"), false).is_err());
        assert!(choose(&[], None, false).is_err());
        assert_eq!(clock(95.4), "1:35");
    }
}
