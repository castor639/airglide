# Porting Airglide features to Linux

The Mac app in `Sources/Airglide` is the reference. The Linux app in this folder follows it file by file, so a feature that exists on the Mac can be found, compared and tested the same way here. It is a Cargo workspace of six crates.

## Layout

| Crate | What lives there | Where it runs |
| --- | --- | --- |
| `crates/airglide-core` | Platform-neutral logic: the session, parsers, policies, planners, stores, models and the provider client. No GTK, D-Bus, Wayland, X11 or audio crates. The traits the other crates implement live in `traits/`. | Compiled into the app and into the tests. |
| `crates/airglide-platform` | The desktop half: compositor IPC, AT-SPI, input, capture, clipboard, app launching, the Secret Service. | Linux only. |
| `crates/airglide-audio` | Microphone, level meter, sound cues, Whisper and speech output. | Linux only. |
| `crates/airglide-tools` | The local tools: charts, diagrams, clocks, drafts, playback, movie edits, selection editing. Drawing is offscreen with Cairo. | Linux only. |
| `crates/airglide-ui` | GTK 4 and libadwaita: the bar, the pointer canvas, the side desk, settings, rules, setup, movie desk and the tray. | Linux only. |
| `crates/airglide-app` | The `airglide` binary: flags, the control socket, the runtime that wires the crates together, `--doctor`. | Linux only. |
| `#[cfg(test)]` modules and `tests.rs` files beside the code, and `crates/airglide-app/tests` | Unit tests for every crate. Backends are replaced by mocks or the headless fallbacks, so no desktop is needed. | Any Linux with the build packages. |
| Desktop checks behind `airglide --test <report>`, in `crates/airglide-app/src/checks` | Checks that need a real desktop: windows, focus, AT-SPI, capture, animation. | Inside a debug build of the app, run by `desktop-checks.sh` in a nested or headless compositor. |

## Build and test

Build on a Linux with Rust (the version in `rust-toolchain.toml`, which rustup picks up by itself), `pkg-config`, a C compiler and the development files of GTK 4.14 or later, libadwaita 1.6 or later, gtk4-layer-shell, ALSA and D-Bus. From this folder:

```sh
cargo test --workspace --locked
cargo build --locked
```

The desktop checks run inside the debug build, twice, on a private D-Bus session. Start them inside a nested or headless compositor, never on the desktop you are using:

```sh
./desktop-checks.sh target/debug/airglide "$PWD"
cat checks-1.txt checks-2.txt
```

The README's Desktop checks section says how to pick checks and add one.

`./release.sh` builds the release tarball. It is described in the README.

## Rules for a port

1. **One Swift file becomes one Rust module.** The module goes to the crate its code belongs to, and its name is the Swift file name in snake_case where that reads well, otherwise the name of the part it ports (`IntentPlanner.swift` is `planning/intent.rs`). Name the Swift file in the module's `//!` comment. When a Swift file mixes both halves, the logic goes to `airglide-core` and the platform half implements a trait declared in `airglide-core/src/traits`. The table below lists every file.
2. **Keep the names.** Types keep their Swift names. Methods, functions and fields become snake_case (`runRequest` is `run_request`), enum cases stay UpperCamelCase. This is what lets call sites be compared with the Mac sources. A name that has to change goes in the table under "Names that differ", and its doc comment names the Swift one.
3. **Keep the behavior and the words.** Grammars, limits, timings, status texts and error messages match the Mac sources. Only platform words change: Command becomes Ctrl, Mac becomes Linux, Keychain becomes the Secret Service, System Settings becomes the setup window.
4. **Port the tests with the code.** Every XCTest case becomes a `#[test]` or `#[tokio::test]` with the same name in snake_case, in the crate that holds the code. Behavior that needs a desktop gets a desktop check instead.
5. **Core stays neutral.** `airglide-core` builds and tests without a display, a sound card or a session bus. If a change needs GTK, zbus or a compositor there, it belongs in another crate behind a trait.
6. **Spawn only what is installed, one argument each.** External programs are looked up on `PATH` first (`airglide_platform::which`, or `find_in_path` in `airglide-audio`) and started with each file name as its own argument, never through a shell. A missing program is a status message that names it, not a panic.
7. **Safety does not get ported away.** One input lane for the whole desktop. Check the target again right before input. Review before anything consequential. Drafts stay drafts. Keys stay in the Secret Service and never reach a file, a log or a prompt.

## Swift files and Rust modules

Paths are relative to `crates/`. A Swift file with more than one module lists the logic first.

| Swift | Rust |
| --- | --- |
| `AccessSetup.swift` | `airglide-ui/src/windows/access_setup.rs` |
| `Action.swift` | `airglide-core/src/actions/action.rs` |
| `ActionExecution.swift` | `airglide-core/src/actions/execution.rs`, `airglide-platform/src/input.rs` |
| `AirglideApp.swift` | `airglide-app/src/main.rs`, `airglide-app/src/runtime.rs`, `airglide-ui/src/windows/command_panel.rs`, `airglide-ui/src/tray.rs` |
| `AppTargeting.swift` | `airglide-core/src/traits/desktop.rs` (`AppTarget`, `AppResolution`), `airglide-platform/src/apps.rs` |
| `BorderlessHosting.swift` | none: it works around AppKit resizing hosted SwiftUI views, which GTK does not do |
| `Calculator.swift` | `airglide-core/src/tools.rs` (`evaluate`) |
| `ChartArt.swift` | `airglide-tools/src/visual/chart.rs`, route overlays in `airglide-tools/src/visual/vector.rs` |
| `ChatCompletionFields.swift` | `ChatCompletionFields` in `airglide-core/src/providers/client.rs` |
| `Client.swift` | `airglide-core/src/providers/client.rs`, `Settings` in `airglide-core/src/models/mod.rs` |
| `CountPhrase.swift` | `CountPhrase` in `airglide-core/src/text.rs` |
| `CoachingOverlay.swift` | `airglide-core/src/presentation/coaching.rs`, `airglide-ui/src/widgets/canvas.rs` |
| `ControlObservation.swift` | `airglide-core/src/traits/desktop.rs` (`ControlState`), `airglide-platform/src/a11y.rs` |
| `Controls.swift` | `airglide-ui/src/windows/command_panel.rs`, `airglide-ui/src/widgets/glide_mark.rs`, `airglide-ui/src/widgets/glass.rs` |
| `ConversationTool.swift` | `airglide-core/src/tools.rs`, `route` in `airglide-tools/src/lib.rs`, `CommandPhrase` in `airglide-core/src/text.rs` |
| `Desktop.swift` | `airglide-core/src/actions/execution.rs` (`DesktopExecutor`), `airglide-platform/src/capture.rs` |
| `DisplayTopology.swift` | `airglide-core/src/actions/topology.rs`, `airglide-platform/src/desktop/` |
| `DrawingArt.swift`, `DrawingDesk.swift`, `DrawingWindow.swift` | `LiveDrawing` in `airglide-core/src/tools.rs`, drawings in `airglide-tools/src/lib.rs`, `airglide-ui/src/windows/drawing.rs` |
| `EditingHosts.swift` | `airglide-tools/src/editing_hosts.rs` |
| `EditingTools.swift` | `airglide-tools/src/editing.rs` |
| `ElevenLabs.swift` | `airglide-audio/src/elevenlabs.rs`, `VoiceSettings` in `airglide-core/src/voice/preferences.rs` |
| `EmailAddress.swift` | `airglide-tools/src/email_address.rs` |
| `EventTriggers.swift` | `airglide-core/src/rules/triggers.rs` |
| `FocusedEdit.swift` | `airglide-tools/src/editing.rs`, `TextSelection` in `airglide-core/src/traits/desktop.rs` |
| `HumanControl.swift` | `airglide-core/src/voice/human_control.rs` |
| `IntentPlanner.swift` | `airglide-core/src/planning/intent.rs`, `PlanLoopGuard` in `airglide-core/src/planning/loop_guard.rs` |
| `Interruption.swift` | `airglide-core/src/voice/interruption.rs` |
| `LocalProcess.swift` | `which` in `airglide-platform/src/detect.rs` and `find_in_path` in `airglide-audio/src/lib.rs`; each caller starts its own program |
| `LocalSpeech.swift` | `airglide-audio/src/stt.rs` |
| `MacTools.swift` | `DesktopCommand` in `airglide-core/src/tools.rs`, `LinuxToolExecutor` in `airglide-tools/src/lib.rs` |
| `MarkPresentation.swift` | `airglide-core/src/presentation/mark.rs` |
| `Models.swift` | `airglide-core/src/models/mod.rs` |
| `ModelReply.swift` | `airglide-core/src/providers/model_reply.rs` |
| `Motion.swift` | `Flight` in `airglide-core/src/presentation/mark.rs`, `airglide-ui/src/widgets/glide_mark.rs` |
| `MovieEdit.swift` | `airglide-tools/src/movie.rs` |
| `MovieStudio.swift` | `airglide-tools/src/movie.rs`, `airglide-ui/src/windows/movie_desk.rs`, `airglide-app/src/movie_desk.rs` |
| `MultimodalGrounding.swift` | `airglide-core/src/actions/grounding.rs` |
| `NativeControls.swift` | `airglide-core/src/actions/screen_context.rs`, `airglide-platform/src/a11y.rs` |
| `PermissionsState.swift` | `airglide-core/src/presentation/permissions.rs`, `airglide-platform/src/permissions.rs` |
| `PlaybackMedia.swift` | `airglide-tools/src/playback/media.rs` |
| `PlaybackModels.swift` | `airglide-tools/src/playback/models.rs` |
| `PlaybackTools.swift` | `airglide-tools/src/playback/tools.rs`, `airglide-tools/src/playback.rs` |
| `Preferences.swift` | `airglide-core/src/models/store.rs`, `airglide-ui/src/windows/settings.rs`, `airglide-platform/src/vault.rs` |
| `ProductivityModels.swift` | `airglide-tools/src/productivity/models.rs` |
| `ProductivityTools.swift` | `airglide-tools/src/productivity/tools.rs`, `airglide-tools/src/productivity.rs` |
| `ProfileSetup.swift` | `airglide-core/src/models/profile_setup.rs` |
| `ProviderCatalog.swift` | `airglide-core/src/providers/catalog.rs` |
| `ProviderLimits.swift` | `airglide-core/src/providers/limits.rs` |
| `RecoveryPolicy.swift` | `airglide-core/src/planning/recovery.rs` |
| `RequestReport.swift` | `airglide-core/src/request_report.rs` |
| `Reply.swift` | `airglide-core/src/presentation/reply.rs`, `airglide-ui/src/widgets/reply.rs` |
| `ReviewPolicy.swift` | `airglide-core/src/planning/review.rs` |
| `Rule.swift` | `airglide-core/src/rules/rule.rs` |
| `RuleEngine.swift` | `airglide-core/src/rules/engine.rs` |
| `RulesView.swift` | `airglide-ui/src/windows/rules.rs` |
| `ScreenContext.swift` | `airglide-core/src/actions/screen_context.rs`, `airglide-platform/src/capture.rs` |
| `SelectionImport.swift` | `airglide-tools/src/selection_import.rs` |
| `Session.swift` | `airglide-core/src/session/` (`mod.rs`, `run.rs`, `voice.rs`, `close.rs`, `demo.rs`) |
| `Shortcuts.swift` | `airglide-core/src/actions/shortcuts.rs`, `tab_shape` in `airglide-platform/src/a11y.rs` |
| `SideDesk.swift` | `airglide-core/src/actions/topology.rs`, `airglide-ui/src/windows/side_desk.rs` |
| `SoundMonitor.swift` | `airglide-core/src/voice/cues.rs`, `airglide-audio/src/monitor.rs` |
| `Speech.swift` | `airglide-core/src/traits/media.rs`, `airglide-audio/src/capture.rs`, `airglide-audio/src/stt.rs` |
| `SpeechMarker.swift` | `airglide-core/src/voice/marker.rs` |
| `SpeechOutput.swift` | `airglide-core/src/voice/preferences.rs`, `airglide-audio/src/tts.rs` |
| `SpokenNumbers.swift` | `airglide-core/src/spoken_numbers.rs` |
| `TaskMemory.swift` | `airglide-core/src/planning/memory.rs` |
| `Timings.swift` | `airglide-core/src/timings.rs` |
| `VisualDiagram.swift` | `airglide-tools/src/visual/diagram.rs` |
| `VisualTools.swift` | `airglide-tools/src/visual/mod.rs`, `airglide-tools/src/visual/capture.rs`, `airglide-tools/src/visual/vector.rs` |
| `VoiceChannel.swift` | `airglide-core/src/voice/channel.rs` |
| `VoiceEndpoint.swift` | `airglide-core/src/voice/endpoint.rs` |
| `VoicePreferences.swift` | `airglide-ui/src/windows/settings.rs` |
| `Worker.swift` | `airglide-core/src/workers/worker.rs`, `assignment.rs`, `lane.rs` |
| `WorkerCoordinator.swift` | `airglide-core/src/workers/coordinator.rs`, `airglide-core/src/workers/state.rs` |
| `Workspace.swift` | `airglide-core/src/traits/desktop.rs` (`WorkspaceInfo`, `WindowInfo`), `Attempt` in `airglide-core/src/planning/loop_guard.rs`, `airglide-platform/src/desktop/` |

Modules with no Swift file: `airglide-app/src/doctor.rs` and `ipc.rs` (`--doctor` and the control socket for `--toggle-command` and the other remote flags), `airglide-platform/src/detect.rs` (which session this is), `airglide-platform/src/clipboard.rs`, `airglide-ui/src/overlay/` (layer shell, X11 and the GNOME fallback), `airglide-audio/src/wav.rs` and `airglide-core/src/text.rs` (Foundation string behavior Rust lacks).

## Names that differ

Some Mac names would collide with Rust, with a crate in use, or describe a Mac part. These are the Linux names.

| Mac | Linux |
| --- | --- |
| `Provider` enum, `.chat`, `.tools` | `ProviderKind`, `OpenAICompatible`, `LocalProcess` (shown as "Linux tools · Chat Completions") |
| `ModelProfile` | `ProviderProfile` |
| `ModelCandidate` | `ModelSpec` |
| `ProfileSetupModel` | `ProfileSetup` |
| `MacCommand` | `DesktopCommand` |
| `MacTools` | `LinuxToolExecutor`, behind the `ToolExecutor` trait |
| the `macTools` route | `LocalTools` |
| `ConversationTool` | `ToolCategory`, and `route` in `airglide-tools` |
| `Desktop` | `DesktopExecutor`, over the `DesktopBackend`, `ScreenCaptureBackend` and `InputInjector` traits |
| `Workspace` | `WorkspaceInfo` |
| `NativeControl` | `ControlElement` |
| `ControlObservation` | `ControlState` |
| `Vault` on Keychain | `LinuxSecretVault` on the Secret Service, behind the `SecretVault` trait |
| `UserDefaults` | `ConfigStore`, JSON files in `$XDG_CONFIG_HOME/airglide` |
| `Speech`, `SpeechBackend` | the `DictationEngine` trait |
| `SpeechOutput` | `LinuxSpeechSynthesizer`, behind the `SpeechSynthesizer` trait |
| `LocalProcess` (running ffmpeg or whisper-cli) | `which` or `find_in_path`, then `std::process::Command` with one argument per file name |
| `TransportError` | `TransportError` in `airglide-core`, `retryable` on ElevenLabs failures |
| `Controls`, `CommandPanel` | `CommandPanel` |
| `GlideMark` view | `GlideMarkWidget` |
| `Reply` view | `ReplyView` |
| `MovieStudio` window | `MovieDeskWindow` |
| `SideDesk` window | `SideDeskWindow` |
| status item menu | `AirglideTray`, a StatusNotifierItem |
| `CGPoint`, `CGSize`, `CGRect` | `LogicalPoint`, `LogicalSize`, `LogicalRect`; normalized ones are `NormalizedPoint`, `NormalizedRect` |
| `throws` with `UserIssue` | `Result<_, UserIssue>` |
| `async`, `Task.checkCancellation()` | `async fn` on Tokio, cancelled by dropping the future or a generation check |
| `@MainActor` | the GTK main thread; the engine sends `UiEvent`s to it through `UiEventSink` |
| `Codable` | `serde` with the same field names |
