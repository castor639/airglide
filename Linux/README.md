# Airglide for Linux

## Quick start

From a graphical Linux session, choose the package matching your machine. Run `uname -m` to check the architecture.

| System | x86_64 | aarch64 |
| --- | --- | --- |
| Ubuntu, Debian, Mint, Fedora, Rocky, Arch, openSUSE and other glibc desktops | `airglide-linux-x64.tar.gz` | `airglide-linux-arm64.tar.gz` |
| Alpine and other musl desktops | `airglide-linux-musl-x64.tar.gz` | `airglide-linux-musl-arm64.tar.gz` |

Build from the repository root using the .NET 10 SDK and `sh Linux/build.sh`, or get the archives from the **airglide-linux** artifact of a successful Linux workflow run. To cross-publish, pass a target such as `sh Linux/build.sh linux-arm64`. The archives bundle the .NET runtime. The desktop supplies GTK and Python.

Install the dependencies below. For an x86-64 glibc desktop, run the following from the directory containing your archive. For other systems substitute the matching package name.

```sh
tar -xzf airglide-linux-x64.tar.gz
cd airglide-linux-x64
./airglide --check
./airglide --demo
```

Use `./airglide` for normal startup. Run `./install.sh` for a per-user application menu entry and a launcher in `~/.local/bin`. Both launchers work from directories containing spaces. Run the app as your desktop user.

## Desktop dependencies

Use your distribution's **system Python 3.9+**, PyGObject, GTK 3 with introspection, librsvg, ICU, OpenSSL, fonts and a session D-Bus. Install AT-SPI for accessible controls and text focus checks. The commands include xdotool for X11.

| Distribution family | Packages |
| --- | --- |
| Ubuntu, Debian, Mint, Pop!_OS | `sudo apt install python3-gi gir1.2-gtk-3.0 gir1.2-atspi-2.0 at-spi2-core librsvg2-common xdotool` |
| Fedora, Rocky, AlmaLinux | `sudo dnf install python3-gobject gtk3 at-spi2-core librsvg2 libicu openssl-libs xdotool` (xdotool may require EPEL on Enterprise Linux) |
| Arch, EndeavourOS, Manjaro | `sudo pacman -S --needed python-gobject gtk3 at-spi2-core librsvg icu openssl xdotool` |
| openSUSE Tumbleweed | `sudo zypper install python3-gobject typelib-1_0-Gtk-3_0 typelib-1_0-Atspi-2_0 librsvg-2-2 libicu-devel libopenssl3 xdotool` |
| Alpine | `doas apk add python3 py3-gobject3 gtk+3.0 at-spi2-core librsvg icu-libs icu-data-full libstdc++ libgcc libssl3 xdotool font-dejavu` |

**Wayland** needs the desktop's xdg-desktop-portal backend, PipeWire and GStreamer 1.0 with its introspection data, base plugins and PipeWire plugin. On Ubuntu or Debian install `gir1.2-gstreamer-1.0 gstreamer1.0-plugins-base gstreamer1.0-pipewire xdg-desktop-portal` and your desktop's backend, such as `xdg-desktop-portal-gnome` or `xdg-desktop-portal-kde`. A screenshot-only fallback uses the interactive Screenshot portal when streaming plugins are missing. Its availability and saved-file behavior depend on the desktop.

## First session

Start offline. Try these requests in order.

- `calculate 42*7`
- `bar chart titled Visits with Mon 12, Tue 28, Wed 19`
- `make it a pie chart`
- `email the chart to alex@example.org` saves an unsent .eml
- `draw a clock`, then `add fine ticks`, then `save clock as Meridian`
- `start live diagram`, then `add to diagram research`, then `export diagram as png`

**Chart clipboard** reads a copied table locally. Files go to the desktop Downloads folder under `Airglide`, or to `AIRGLIDE_OUTPUT` when set. Open a result with its file button.

For conversation, open **Settings → Model**. Choose OpenAI compatible, Anthropic, Gemini or Custom JSON. Enter the model ID and endpoint. Local OpenAI-compatible servers can use a loopback URL such as `http://127.0.0.1:8080/v1/chat/completions`. Remote endpoints require HTTPS. The custom request has `model`, `prompt` and `image` fields. Set the response path to the field holding the action or leave it blank for a direct action object.

Settings live in `$XDG_CONFIG_HOME/airglide/settings.json` (normally `~/.config/airglide/settings.json`). The API key stays in memory unless you select keyring storage. This requires `secret-tool` (Debian package `libsecret-tools`) and an unlocked Secret Service provider. Keys are scoped to the provider and endpoint. **New** clears the in-memory conversation. Requests to a configured model include recent model conversation history.

## Desktop support

| Capability | X11 | Wayland |
| --- | --- | --- |
| Window and local previews | GTK 3 | GTK 3 |
| Screen context | GDK root capture | ScreenCast portal, one selected monitor |
| Click, scroll and key input | xdotool | RemoteDesktop portal with explicit permission |
| Named buttons and typing checks | AT-SPI | AT-SPI |
| Launch apps | Exact installed menu name through GIO | Same |

**Share screen** applies to one request. Review each image before sending it. Screen guidance appears on a marked screenshot in the conversation. Enable **Settings → Desktop & voice → Allow desktop actions after review** for input. Focus the desired app before switching to Airglide. Try `open Firefox`, `new tab`, `type hello` or `click Save`. Each action needs approval. A visual request can take up to six approved actions. The target is checked again after approval. Typing requires an accessible, focused, editable, non-password field. The app declines ambiguous targets or changes at the click position. Use Escape or Stop to cancel a model request.

Desktop integrations vary. Some Wayland compositors provide screen sharing without RemoteDesktop, and some apps do not expose their controls through AT-SPI. In those cases leave desktop control off for screen guidance. Windows-specific automation, global overlays, continuous listening, rules, parallel workers and the full movie editor are outside this port.

## Voice

For spoken answers install `espeak-ng` or `spd-say`, then enable **Speak answers aloud**. For input install a recorder providing `parec`, `pw-record` or `arecord`. On Debian and Ubuntu, `sudo apt install espeak-ng pulseaudio-utils` covers playback and PulseAudio-compatible recording.

To set up local recognition, use an existing [whisper.cpp](https://github.com/ggml-org/whisper.cpp) `whisper-cli` on PATH and choose its model in Settings. Alternatively, install curl, CMake, make, a C++ compiler and sha256sum. Run `sh setup-voice.sh` from the extracted package. This downloads pinned whisper.cpp source and the multilingual quantized tiny model, verifies their SHA-256 hashes, and installs them under the per-user Airglide data directory. Restart Airglide.

Press **Talk**, speak, then press **Finish**. Recording stops at 60 seconds. Transcription runs locally and submits the resulting text like a typed request. For a multilingual model, set a language code such as `ko` or `en`. A larger model can improve recognition.

## Development and tests

The Linux worker compiles the existing `Windows/Core` sources with a Linux prompt and renderer. GTK communicates over a private subprocess pipe. Only the GTK process can approve input. The packaged app has no local network listener.

Run `dotnet test Windows/Tests` with the .NET 8 runtime available. After building the Linux package, the following commands test the actual installer in a disposable x86-64 environment. Change the base image to match a row in [the Linux workflow](../.github/workflows/linux.yml). Use the musl build for Alpine.

```sh
printf 'FROM ubuntu:24.04\nCOPY container.sh /tmp/\nRUN sh /tmp/container.sh\n' |
  docker build -t airglide-test -f - Linux/tests
docker run --rm --network=none -v "$PWD:/src:ro" airglide-test sh /src/Linux/tests/run.sh
sh Linux/tests/vm.sh airglide-test
```

The last command requires Linux x86-64, Docker and KVM. It copies the chosen distribution's filesystem and the archive into a disposable ext4 disk. QEMU boots a common Debian cloud kernel, runs the tests as an unprivileged user and powers off. The guest has loopback only. These tests cover userspace compatibility, not every vendor kernel or physical desktop. Ubuntu and Debian tests also run a GTK receiver under Openbox and a native Wayland startup check under Weston.
