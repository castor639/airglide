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

Use `./airglide` for normal startup. The first start opens a welcome window that shows what your desktop allows. Run `./install.sh` for a per-user application menu entry and a launcher in `~/.local/bin`. Both launchers work from directories containing spaces. Run the app as your desktop user.

Click the mark to type a request, or press Ctrl+Alt+G to show or hide Airglide from any app. Right-click the mark or the tray icon for models, rules, permissions, settings and **Stop All**.

## Desktop dependencies

Use your distribution's **system Python 3.9+**, PyGObject, pycairo, GTK 3 with introspection, librsvg, ICU, OpenSSL, fonts and a session D-Bus. AT-SPI lets Airglide find and press named controls in other apps. X11 input needs no extra tool.

| Distribution family | Packages |
| --- | --- |
| Ubuntu, Debian, Mint, Pop!_OS | `sudo apt install python3-gi python3-gi-cairo gir1.2-gtk-3.0 gir1.2-atspi-2.0 at-spi2-core librsvg2-common '^libicu[0-9]+$'` |
| Fedora, Rocky, AlmaLinux | `sudo dnf install python3-gobject gtk3 at-spi2-core librsvg2 libicu openssl-libs` |
| Arch, EndeavourOS, Manjaro | `sudo pacman -S --needed python-gobject python-cairo gtk3 at-spi2-core librsvg icu openssl` |
| openSUSE Tumbleweed | `sudo zypper install python3-gobject typelib-1_0-Gtk-3_0 typelib-1_0-Atspi-2_0 librsvg-2-2 libicu-devel libopenssl3 libXtst6` |
| Alpine | `doas apk add python3 py3-gobject3 py3-cairo gtk+3.0 at-spi2-core librsvg icu-libs icu-data-full libstdc++ libgcc libssl3 font-dejavu` |

pycairo draws the pointer and highlights over other apps. On X11 these also need a compositor, which most full desktops already run. With a plain window manager such as i3 or Openbox, start one such as picom. Everything else works without it.

The rest is optional. These are the Ubuntu and Debian names.

| For | Packages |
| --- | --- |
| Screen capture and input on Wayland | `gir1.2-gstreamer-1.0 gstreamer1.0-plugins-base gstreamer1.0-pipewire xdg-desktop-portal` and your desktop's backend, such as `xdg-desktop-portal-gnome` or `xdg-desktop-portal-kde` |
| Microphone | `pulseaudio-utils` |
| Installing speech recognition | `curl cmake make g++` |
| Spoken replies | `espeak-ng gir1.2-gstreamer-1.0 gstreamer1.0-plugins-base gstreamer1.0-plugins-good` |
| Saving API keys | `libsecret-tools` and an unlocked keyring |
| Movie editor | `ffmpeg` |
| Playing exports in the movie editor | `gir1.2-gstreamer-1.0 gstreamer1.0-plugins-good gstreamer1.0-libav` |

Without the Wayland streaming plugins, Airglide falls back to the interactive Screenshot portal. Its availability and saved-file behavior depend on the desktop.

## First session

Start offline. Try these requests in order.

- `Can you hear me?`
- `calculate 42*7`
- `bar chart titled Visits with Mon 12, Tue 28, Wed 19`, then `make it a pie chart`
- `draft the chart for alex@example.org` saves an unsent .eml
- `draw a clock`, then `add fine ticks`, then `save clock as Meridian`
- `start live diagram`, then `add to diagram research`, then `export diagram as png`
- `write a note saying Hello`, then `show my files`
- `Meanwhile, calculate 5*5` starts a second assistant beside the first

Select a table in another app and ask `chart selected table` to chart it. Files go to the desktop Downloads folder under `Airglide`, or to `AIRGLIDE_OUTPUT` when set. Clocks and movie exports go to `~/Airglide`.

For open-ended requests, connect a model. Right-click the mark, open **Settings…** and choose **+ Add Model**. Pick a provider such as OpenAI compatible, Anthropic, Gemini or Custom JSON, then enter the endpoint, API key and model ID. **Test model** checks them before you save. Local OpenAI-compatible servers can use a loopback URL such as `http://127.0.0.1:8080/v1/chat/completions`. Remote endpoints require HTTPS. The custom request has `model`, `prompt` and `image` fields. Set the response path to the field holding the action or leave it blank for a direct action object.

**Share screen context with this model** sends a picture of your screen, app names and the names of visible controls with your requests to that model. **Allow desktop actions** lets it click, scroll and type. Requests to any model include recent conversation.

Settings live in `$XDG_DATA_HOME/Airglide` (normally `~/.local/share/Airglide`). API keys go to your desktop keyring. Without a keyring, a key lasts until you quit Airglide.

## Desktop support

| Capability | X11 | Wayland |
| --- | --- | --- |
| Windows, charts and previews | GTK 3 | GTK 3 |
| Screen capture | X server | ScreenCast portal, one selected monitor |
| Click, scroll and key input | X server | RemoteDesktop portal with explicit permission |
| Pressing named controls and typing checks | AT-SPI | AT-SPI |
| Pointing at named controls | Yes | No |
| Minimizing, maximizing and switching windows | Yes | No |
| Ctrl+Alt+G from any app | Yes | Add a shortcut for `airglide --toggle` in your desktop's keyboard settings |
| Keeping the bar above other windows | Yes | No. Ctrl+Alt+G brings it forward |
| Stopping everything with a double Escape | Yes | Use **Stop All** |

On Wayland the desktop decides where the bar goes. Drag the mark to move it. When a request acts in another app, the bar steps aside so that app gets the keyboard back, then returns with the result.

Requests act on the app you were using. Try `open Firefox`, `scroll down`, `point to Save in Text Editor`, `click Save in Text Editor` or `type hello`. Opening an app, scrolling, pointing and clicking a control in an app you name happen at once. Typing, pressing keys, undoing and closing a window show a review first. Choose **Allow once** (Alt+A) or **Decline** (Alt+D or Escape). Sending, deleting, paying, installing, terminals, password fields and system settings ask every time. [The Windows guide](../Windows/README.md#try-it-offline) describes the shared commands in more detail.

Desktop integrations vary. Some Wayland compositors provide screen sharing without RemoteDesktop, and some apps do not expose their controls through AT-SPI.

## Voice

Open **Permissions…** from the right-click menu and press **Install** next to Speech files. This downloads pinned [whisper.cpp](https://github.com/ggml-org/whisper.cpp) source and the multilingual quantized tiny model, verifies their SHA-256 hashes, builds the recognizer and puts both in `~/.local/share/airglide/voice`. It can take a few minutes. `sh setup-voice.sh` does the same from a terminal.

Press the microphone button, or Ctrl+D in Airglide, and speak. Airglide runs each request when you pause and keeps listening until you press it again. Recognition runs on your computer. A larger `ggml-*.bin` model in the same folder improves it. You can also start with `./airglide --whisper MODEL --whisper-lang ko` to choose the model and language.

For spoken replies, open **Settings…**, then **Voice…**. Turn on **Speak replies** and the local speech option below it, or enter an ElevenLabs key.

## Movie editor

Run `./airglide --movie clip.mp4` and type an edit. The editor opens with the first one. You can also ask `open the editor` and choose a video.

- `move the playhead to two seconds`, then `cut there`
- `set saturation to 150`, then `actually go back`
- `export this as Solar Flare`

**Play** plays the last export in the editor. Without GStreamer's video decoders it opens in `ffplay` or your video player instead. **Show Export** opens the finished file's folder.

## Development and tests

A GTK process draws the windows. `airglide-core` compiles the existing `Windows/Core` sources with the Linux host in `Linux/Host`. Python helpers handle accessibility, screen capture and media. They talk over private pipes, and the packaged app has no local network listener.

Run `dotnet test Windows/Tests` with the .NET 8 runtime available. After building the Linux package, the following commands test the actual installer in a disposable x86-64 environment. Change the base image to match a row in [the Linux workflow](../.github/workflows/linux.yml). Use the musl build for Alpine.

```sh
printf 'FROM ubuntu:24.04\nCOPY container.sh /tmp/\nRUN sh /tmp/container.sh\n' |
  docker build -t airglide-test -f - Linux/tests
docker run --rm --network=none -v "$PWD:/src:ro" airglide-test sh /src/Linux/tests/run.sh
sh Linux/tests/vm.sh airglide-test
```

The last command requires Linux x86-64, Docker and KVM. It copies the chosen distribution's filesystem and the archive into a disposable ext4 disk. QEMU boots a common Debian cloud kernel, runs the tests as an unprivileged user and powers off. The guest has loopback only. These tests cover userspace compatibility, not every vendor kernel or physical desktop. Ubuntu and Debian tests also run GTK 3 and GTK 4 receivers under Openbox and a native Wayland startup check under Weston.
