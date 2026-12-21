first linux build of airglide, an early beta for x86_64 linux on wayland. it is a native gtk 4 port of the mac app. built and tested on hyprland 0.57. the code has paths for sway, kde plasma, gnome and x11, but none of them has been tested.

the mac app is in the [latest mac release](https://github.com/castor639/airglide/releases/latest).

**install**

1. install gtk 4.14 or later, libadwaita 1.6 or later, gtk4-layer-shell, pipewire and a secret service such as gnome keyring. on arch: `sudo pacman -S --needed gtk4 libadwaita gtk4-layer-shell at-spi2-core pipewire gnome-keyring`.
2. download `Airglide-Linux-x86_64.tar.gz`, then `tar -xzf Airglide-Linux-x86_64.tar.gz` and `cp -r airglide/bin airglide/share ~/.local/`.
3. run `airglide --doctor` to see what your desktop offers and which helper programs are missing, then run `airglide`.
4. on hyprland, copy `~/.local/share/airglide/hyprland-airglide.conf` to `~/.config/hypr/airglide.conf` and add `source = ~/.config/hypr/airglide.conf` to `hyprland.conf`. that binds ctrl+alt+g and blurs the bar.

the tarball has the `airglide` binary, its desktop file and icons, a systemd user unit (`systemctl --user enable --now airglide.service`) and the hyprland drop-in. whisper, ffmpeg and the input tools are not in it; airglide uses them when they are installed. the readme lists which program does what.

**what works**

- the two animated strokes and the command bar float above your windows. enter sends, ctrl+d talks, esc folds the bar or stops work.
- ctrl+alt+g, the same as on windows, shows airglide and opens or folds the bar. where the desktop has the global shortcuts portal airglide asks it for the key; on hyprland the drop-in binds it.
- "calculate 84 * 36", "make a bar chart with live 2, fixture 44, partial 20", "make it a pie chart", diagrams, clocks, notes and unsent email drafts work with no model. files go to an `Airglide` folder in pictures, documents and videos.
- "point to …" and "click … in …" find controls by name through at-spi.
- up to three assistants side by side with "meanwhile …" or `/parallel`. approved input runs one at a time.
- voice with whisper.cpp on this machine: set the model under preferences, voice, or start with `--whisper <model>`.
- spoken replies with an elevenlabs key, or piper, espeak-ng or spd-say when "use linux speech when elevenlabs key is missing" is on.
- `--movie <file>` opens the movie desk: cut, adjust, export with ffmpeg.

**needs a model**

anything that has to read your screen, summaries, and charts from a description instead of numbers you say. pick a provider under preferences in the tray. keys stay in the secret service.

**known limits**

- only hyprland 0.57 was tested.
- apps that don't publish their controls on the accessibility bus, which includes many electron apps, can't be clicked by name.
- clicks and pointer moves need `ydotool` with `ydotoold` running and access to `/dev/uinput`. typing needs `wtype`.
- the tray needs a bar with a status notifier tray.
- without a secret service airglide runs, but can't save keys.
- spoken replies with elevenlabs on send the replies to elevenlabs. `--stt-endpoint` sends your speech to that endpoint.

**check the tarball**

the tarball is built from the `linux` folder by `linux/release.sh` in debian 13 with rust 1.99.1, the version in `linux/rust-toolchain.toml`. the same sources give the same tarball byte for byte, so you can clone the repository, run the script there and compare.

sha256 of `Airglide-Linux-x86_64.tar.gz`: `TO FILL IN AT RELEASE with the SHA-256 the release workflow prints`
