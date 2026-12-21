//! Command-line flags (the macOS app's launch arguments plus Linux remote control).

use std::path::PathBuf;

use clap::Parser;

use crate::ipc::IpcCommand;

/// Airglide for Linux: a desktop assistant you talk or type to.
#[derive(Debug, Parser)]
#[command(name = "airglide", version)]
pub struct Cli {
    /// Play the built-in offline preview right after launch
    #[arg(long)]
    pub demo: bool,
    /// Use the local planner (llama.cpp server on localhost) instead of a cloud model
    #[arg(long)]
    pub local: bool,
    /// Show a preview card on the second monitor (the primary one when there is only one)
    #[arg(long)]
    pub side_desk_preview: bool,
    /// Open Movie Studio with this video
    #[arg(long, value_name = "PATH")]
    pub movie: Option<PathBuf>,
    /// whisper.cpp GGML model for offline speech recognition
    #[arg(long, value_name = "MODEL_PATH")]
    pub whisper: Option<PathBuf>,
    /// Whisper language: en, de, auto, …
    #[arg(long, value_name = "LANG")]
    pub whisper_lang: Option<String>,
    /// Replay this WAV instead of the microphone (deterministic dictation tests)
    #[arg(long, value_name = "WAV_PATH")]
    pub voice_file: Option<PathBuf>,
    /// Opt-in OpenAI-compatible transcription endpoint; microphone audio leaves this machine
    #[arg(long, value_name = "URL")]
    pub stt_endpoint: Option<String>,
    /// Print a readiness report for this desktop and exit (no window needed)
    #[arg(long)]
    pub doctor: bool,
    /// Show or hide the running Airglide
    #[arg(long, group = "remote")]
    pub toggle: bool,
    /// Expand or fold the command bar of the running Airglide (for a global keybind)
    #[arg(long, group = "remote")]
    pub toggle_command: bool,
    /// Stop all tasks of the running Airglide
    #[arg(long, group = "remote")]
    pub stop: bool,
    /// Quit the running Airglide
    #[arg(long, group = "remote")]
    pub quit: bool,
    /// Debug logging (RUST_LOG overrides it)
    #[arg(short, long)]
    pub verbose: bool,
    /// Write how long each request takes to FILE (default: the Airglide data folder's timings.log)
    #[arg(long, value_name = "FILE", num_args = 0..=1)]
    pub timings: Option<Option<PathBuf>>,
    /// With --timings, also write the words typed, heard and replied
    #[arg(long)]
    pub timings_text: bool,
    /// Write one line to standard error for each step a request takes, to see where one stopped
    #[arg(long)]
    pub request_report: bool,
    /// The listening pause for this run, 200–2000 ms (default 800)
    #[arg(long, value_name = "MS")]
    pub pause_ms: Option<String>,
    /// The hold before unfinished words move to the command field, 1000–30000 ms (default 8000)
    #[arg(long, value_name = "MS")]
    pub hold_ms: Option<String>,
    /// The shorter pause after a built-in command complete as said, from 300 ms (default 400); at
    /// or above the pause it is off
    #[arg(long, value_name = "MS")]
    pub command_pause_ms: Option<String>,
    /// Write a line to standard error around each key Airglide sends: target, front app and keyboard owner
    #[arg(long)]
    pub key_report: bool,
    /// Run the desktop checks, write the results to REPORT and quit (debug builds only)
    #[cfg(debug_assertions)]
    #[arg(long, value_name = "REPORT", conflicts_with = "remote")]
    pub test: Option<PathBuf>,
    /// With --test, let animations run at their real pace
    #[cfg(debug_assertions)]
    #[arg(long, requires = "test")]
    pub animate: bool,
    /// With --test, keep Airglide's windows in screenshots so a screen recording shows them (as on
    /// Windows; Linux never leaves them out yet, so this changes nothing)
    #[cfg(debug_assertions)]
    #[arg(long, requires = "test")]
    pub recordable: bool,
    /// The window the desktop checks act on (debug builds only)
    #[cfg(debug_assertions)]
    #[arg(long, value_name = "TITLE", hide = true)]
    pub check_fixture: Option<String>,
}

impl Cli {
    /// The remote-control command to send to a running instance, if one was asked for.
    pub fn remote(&self) -> Option<IpcCommand> {
        [
            (self.toggle, IpcCommand::Toggle),
            (self.toggle_command, IpcCommand::ToggleCommand),
            (self.stop, IpcCommand::Stop),
            (self.quit, IpcCommand::Quit),
        ]
        .into_iter()
        .find_map(|(set, command)| set.then_some(command))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Cli {
        Cli::try_parse_from(std::iter::once("airglide").chain(args.iter().copied()))
            .expect("valid flags")
    }

    #[test]
    fn launch_flags() {
        let cli = parse(&[
            "--demo",
            "--local",
            "--side-desk-preview",
            "--movie",
            "/v/trip.mp4",
            "--whisper",
            "/m/ggml-base.bin",
            "--whisper-lang",
            "de",
            "--voice-file",
            "/t/hello.wav",
            "--stt-endpoint",
            "http://localhost:9000/v1/audio/transcriptions",
            "-v",
        ]);
        assert!(cli.demo && cli.local && cli.side_desk_preview && cli.verbose && !cli.doctor);
        assert_eq!(cli.movie, Some(PathBuf::from("/v/trip.mp4")));
        assert_eq!(cli.whisper, Some(PathBuf::from("/m/ggml-base.bin")));
        assert_eq!(cli.whisper_lang.as_deref(), Some("de"));
        assert_eq!(cli.voice_file, Some(PathBuf::from("/t/hello.wav")));
        assert_eq!(
            cli.stt_endpoint.as_deref(),
            Some("http://localhost:9000/v1/audio/transcriptions")
        );
        assert_eq!(cli.remote(), None);
    }

    #[test]
    fn doctor_and_remote_flags() {
        assert!(parse(&["--doctor"]).doctor);
        assert_eq!(parse(&["--toggle"]).remote(), Some(IpcCommand::Toggle));
        assert_eq!(
            parse(&["--toggle-command"]).remote(),
            Some(IpcCommand::ToggleCommand)
        );
        assert_eq!(parse(&["--stop"]).remote(), Some(IpcCommand::Stop));
        assert_eq!(parse(&["--quit"]).remote(), Some(IpcCommand::Quit));
        assert!(
            Cli::try_parse_from(["airglide", "--stop", "--quit"]).is_err(),
            "one remote command at a time"
        );
        assert!(
            Cli::try_parse_from(["airglide", "--movie"]).is_err(),
            "--movie needs a path"
        );
        assert!(Cli::try_parse_from(["airglide", "--nope"]).is_err());
    }

    #[test]
    fn timings_flags_follow_windows() {
        assert_eq!(parse(&[]).timings, None);
        assert_eq!(parse(&["--timings"]).timings, Some(None));
        assert_eq!(parse(&["--timings", "--demo"]).timings, Some(None));
        let named = parse(&["--timings", "/t/t.log", "--timings-text"]);
        assert_eq!(named.timings, Some(Some(PathBuf::from("/t/t.log"))));
        assert!(named.timings_text);
        assert!(!parse(&[]).key_report);
        assert!(parse(&["--key-report"]).key_report);
    }

    #[test]
    fn listening_timing_flags() {
        let cli = parse(&[
            "--pause-ms",
            "500",
            "--hold-ms",
            "4000",
            "--command-pause-ms",
            "450",
        ]);
        assert_eq!(cli.pause_ms.as_deref(), Some("500"));
        assert_eq!(cli.hold_ms.as_deref(), Some("4000"));
        assert_eq!(cli.command_pause_ms.as_deref(), Some("450"));
        assert!(parse(&["--request-report"]).request_report);
        let none = parse(&[]);
        assert!(
            none.pause_ms.is_none() && none.hold_ms.is_none() && none.command_pause_ms.is_none()
        );
        assert!(!none.request_report);
    }

    #[cfg(debug_assertions)]
    #[test]
    fn test_flags() {
        let cli = parse(&["--test", "/t/checks.txt", "--animate", "--recordable"]);
        assert_eq!(cli.test, Some(PathBuf::from("/t/checks.txt")));
        assert!(cli.animate && cli.recordable);
        assert!(
            Cli::try_parse_from(["airglide", "--animate"]).is_err(),
            "--animate needs --test"
        );
        assert!(Cli::try_parse_from(["airglide", "--test", "/t/c.txt", "--quit"]).is_err());
    }
}
