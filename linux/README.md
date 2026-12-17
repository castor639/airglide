# Airglide for Linux

A native GTK 4 port of the Mac app for x86_64 Linux on Wayland. Built and tested on Hyprland 0.57. The code also has paths for Sway, KDE Plasma, GNOME and X11, but none of them has been tested. This independent MIT port uses the original Airglide artwork and two animated strokes.

## What works

- Airglide floats above your windows as the two animated strokes and a command bar. Type a request and press **Enter**, or press **Ctrl+D** in the bar to talk. **Esc** folds the bar, stops work or hides an idle assistant. **Ctrl+Alt+G** shows Airglide and opens or folds the bar from anywhere, see [The shortcut](#the-shortcut).
- The tray icon (a StatusNotifierItem, so your bar needs a tray) has listening, spoken replies, stop, preferences, rules, setup and permissions, the demo and quit.
- “Calculate 84 * 36”, “make a bar chart with Live 2, Fixture 44, Partial 20”, “make it a pie chart”, diagrams, clocks, notes and unsent email drafts work offline. Files go to an `Airglide` folder in your Pictures, Documents and Videos folders.
- Exact commands such as “close this tab”, “open a new tab”, “next tab”, “go back”, “scroll down”, “copy that”, “undo”, “press enter” and “find invoice on this page” work without a model, in the app in front, after the same review as other input. Tab commands outside a web browser or file manager ask first, since Ctrl+T and Ctrl+Tab may do something else there. “Find the Subscribe button on this page” points at the button instead of opening Find.
- “Point to …” and “click … in …” find controls by name through AT-SPI, the Linux accessibility bus. Apps that don't publish their controls there, which includes many Electron and game windows, can't be clicked by name.
- With a model, Airglide can read the screen, answer, point, and with **Allow desktop actions with individual approval** on, click, type, scroll and press keys after a review. Without screen context a model with actions on still presses listed controls and keys and types in the app in front, and can bring the app it needs forward. A model that turns down pictures is asked once more without one and sent none for the rest of the run.
- Several assistants can run side by side, up to three. Say “meanwhile …” or use `/parallel`. Approved input runs one at a time.
- `--movie <file>` opens the movie desk: cut, adjust, export with ffmpeg.
- Try `/demo` or `airglide --demo` for an offline preview.

## Requirements

The binary needs GTK 4.14 or later, libadwaita 1.6 or later, gtk4-layer-shell, PipeWire or ALSA, the AT-SPI bus and a Secret Service provider such as GNOME Keyring or KWallet for saved keys. Without a Secret Service Airglide runs, but cannot save keys. On Arch:

```sh
sudo pacman -S --needed gtk4 libadwaita gtk4-layer-shell at-spi2-core pipewire gnome-keyring
```

The rest are separate programs Airglide uses when they are installed. `airglide --doctor` shows which ones it found.

| For | Install |
| --- | --- |
| screenshots for a model | `grim` |
| typing and keys | `wtype` |
| pointer and clicks | `ydotool`, with `ydotoold` running and access to `/dev/uinput` |
| clipboard | `wl-clipboard` |
| voice | `whisper-cli` from [whisper.cpp](https://github.com/ggml-org/whisper.cpp) and a GGML model such as `ggml-base.en.bin` |
| spoken replies without ElevenLabs | `piper`, `espeak-ng` or `spd-say` |
| playback and spoken replies | `mpv`, or `pw-play` from PipeWire |
| the movie desk | `ffmpeg` and `ffprobe` |

## Install

Download `Airglide-Linux-x86_64.tar.gz` from the release, then

```sh
tar -xzf Airglide-Linux-x86_64.tar.gz
cp -r airglide/bin airglide/share ~/.local/
airglide --doctor
airglide
```

`~/.local/bin` has to be on your `PATH`. To start Airglide with your session, enable the user unit that came with it:

```sh
systemctl --user enable --now airglide.service
```

Tray → **Setup & Permissions…** shows what this desktop allows and what is missing. To remove Airglide, delete the files you copied. Settings stay in `~/.config/airglide`.

## The shortcut

**Ctrl+Alt+G**, the same as on Windows (Cmd+Option+G on the Mac), runs `airglide --toggle-command`. Where the desktop has the XDG GlobalShortcuts portal, Airglide asks it for Ctrl+Alt+G at launch and the desktop may ask you to confirm. Otherwise bind it yourself.

On Hyprland, copy the drop-in, which also blurs the bar and turns off the open animation of the pointer canvas:

```sh
cp ~/.local/share/airglide/hyprland-airglide.conf ~/.config/hypr/airglide.conf
echo 'source = ~/.config/hypr/airglide.conf' >> ~/.config/hypr/hyprland.conf
```

On another desktop, bind Ctrl+Alt+G to the command `airglide --toggle-command` in its keyboard settings. The other remote commands are `airglide --toggle` (show or hide), `--stop` (stop all tasks) and `--quit`.

## Voice

Set **Whisper Model Path** under **Preferences… → Voice** to a GGML model, or start Airglide with `--whisper <model>`, for example `airglide --whisper ~/models/ggml-base.en.bin`. The language code there, or `--whisper-lang de` or `auto`, picks another language. Speech stays on this machine. `--stt-endpoint <url>` sends it to an OpenAI-compatible transcription endpoint instead, and then the audio leaves this machine. `--voice-file <wav>` replays a mono 16 kHz WAV instead of the microphone.

Spoken replies use ElevenLabs when you save a key under **Preferences… → Voice**, and then Airglide sends its replies to ElevenLabs. With **Use Linux speech when ElevenLabs key is missing** on, it uses piper, espeak-ng or spd-say instead.

## Connect a model

Open **Preferences…** from the tray. Choose a provider, enter the complete URL, a model ID and an optional key, then save. Keys are kept in the Secret Service per profile and URL, never in a file. HTTPS is required outside loopback.

- **OpenAI compatible** uses chat completions with image input.
- **Anthropic Messages** and **Gemini** use their own APIs.
- **Linux tools · Chat Completions** uses a text-only chat completions endpoint for charts, documents, calculations and reviewed desktop actions. `--local` picks the profile for `http://127.0.0.1:8080/v1/chat/completions`, such as a llama.cpp server.
- **Custom JSON** takes a request template and a response path.

A vision model gets a screenshot of the display you are on, the names of the front window's controls and recent context.

## Build from source

Install Rust with rustup, which picks the version in `rust-toolchain.toml`, and the development files of the libraries above plus `pkg-config` and a C compiler. On Arch, `base-devel` and the packages above are enough. From this folder:

```sh
cargo build --locked --release
./target/release/airglide
```

To build the tarball of a release, clone the repository fresh, check out the release's commit and run

```sh
./release.sh
```

It builds with `--locked --release`, removes the paths of the build machine from the binary, and writes `release/Airglide-Linux-x86_64.tar.gz` with its SHA-256 in `release/SHA256SUMS-linux.txt`. File dates in the tarball are the date of the last commit. The same commit built with the same toolchain on Debian 13 gives the same tarball byte for byte, which is how the release workflow checks it, so the SHA-256 can be compared with the one in the release notes.

How the code maps to the Mac sources, and how to test it, is in [PORTING.md](PORTING.md).

## Timings

`airglide --timings` writes how long each request takes to `~/.local/share/airglide/timings.log`, in the line format of the Windows app: marks from typing or hearing to the reply, each model call with its host, tokens and sizes, the screen captures, control reads and key reads inside each task, and a summary per request. `--timings <file>` writes somewhere else. The words typed, heard and replied stay out of the file unless you add `--timings-text`.

`--pause-ms <ms>` sets how long Airglide waits after the last spoken word (200–2000, default 800), `--hold-ms <ms>` how long unfinished words wait for the rest before they move to the command field (1000–30000, default 8000), and `--command-pause-ms <ms>` the shorter pause after a built-in command complete as said, such as "show my files" (from 300, default 400; at or above the pause it is off). Each lasts one run, so testers can measure with real voices how short each can be; `--timings` records which pause applied to each spoken request.

`--request-report` writes one line to standard error for each step a request takes, such as a return before its task, what waits being dropped or an assistant closing, so a run shows where a request stopped. Request words are cut to 40 characters.

## Desktop checks

Checks that need a real desktop are in `crates/airglide-app/src/checks/`, one file per feature group, like the `*Checks.cs` files of the Windows app. A debug build runs them with `airglide --test <report>` and writes a `PASS`, `SKIP` or `FAIL` line per check to the report. They act on a small GTK window the app starts itself (`--check-fixture`), keep their settings and files in a temporary folder and never read your keys. Only a fixture key is written to the Secret Service and removed again. A run ends with `All selected checks passed.` only when every check passed.

Don't run them on the desktop you are using. `desktop-checks.sh` runs them twice on a private D-Bus session with its own keyring and accessibility bus, then times one plain start with `--timings`. Start it inside a nested or headless compositor, as CI does with a headless Sway in `.github/workflows/linux.yml`:

```sh
cargo build --locked
./desktop-checks.sh target/debug/airglide /tmp    # writes /tmp/checks-1.txt, /tmp/checks-2.txt and /tmp/timings-cold-start.txt
AIRGLIDE_CHECKS=focus ./desktop-checks.sh         # only the checks whose name contains "focus"
```

`--animate` lets animations run at their real pace and `--recordable` keeps Airglide's windows in screenshots for a screen recording. A new feature adds its check as an `async fn(Rc<Desk>) -> Result<()>` in its group's file, lists it in `SUITE` in `checks/mod.rs`, reports with `check(condition, "what was proven")` or `skip("why it could not run here")`, and closes every window it opens.

## Components

Airglide uses the MIT license in LICENSE. The Rust crates compiled into the binary keep their own licenses, listed with their texts in THIRD-PARTY-NOTICES.txt. GTK 4, libadwaita and gtk4-layer-shell are linked from the system under the LGPL. whisper.cpp, ffmpeg, mpv and the other tools run as separate programs.
