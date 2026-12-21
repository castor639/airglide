#!/usr/bin/env python3
"""Writes linux/THIRD-PARTY-NOTICES.txt from Cargo.lock.

Lists every crate compiled into the airglide binary for x86_64 Linux (normal dependencies only,
so build scripts and test helpers are left out) with the license texts the crate ships. A text
that appeared earlier in the file is named instead of repeated. Run it after Cargo.lock changes:

    python3 linux/scripts/third-party-notices.py

It reads the crate sources from Cargo's registry, so it runs `cargo fetch --locked` first.
"""

import json
import os
import subprocess
import sys

LINUX = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(LINUX, "THIRD-PARTY-NOTICES.txt")
TARGET = "x86_64-unknown-linux-gnu"
LICENSE_PREFIXES = ("LICENSE", "LICENCE", "COPYING", "COPYRIGHT", "NOTICE", "UNLICENSE")
RULE = "=" * 64

HEADER = """\
Airglide for Linux includes the following third-party components. Each keeps its own license.

The airglide binary links the Rust crates listed under "Rust crates" statically. It links GTK 4,
libadwaita, gtk4-layer-shell, GLib, Cairo, Pango, D-Bus and the ALSA library dynamically from the
system; they are not part of the release and keep their own licenses (GTK 4, libadwaita, GLib,
Pango, gtk4-layer-shell: LGPL-2.1-or-later; Cairo: LGPL-2.1 or MPL-1.1; ALSA library:
LGPL-2.1-or-later; libdbus: AFL-2.1 or GPL-2.0-or-later).

Airglide starts these programs as separate processes when they are installed. None of them is
part of the release; each keeps its own license.

  whisper.cpp (whisper-cli)    speech recognition         MIT
  FFmpeg (ffmpeg, ffprobe)     movie preview and export   LGPL-2.1-or-later or GPL, per build
  mpv                          media playback             GPL-2.0-or-later or LGPL-2.1-or-later
  piper                        local speech output        MIT
  eSpeak NG (espeak-ng)        local speech output        GPL-3.0-or-later
  Speech Dispatcher (spd-say)  local speech output        GPL-2.0-or-later
  PipeWire (pw-record, pw-play, pw-cli)  audio            MIT
  alsa-utils (arecord)         microphone fallback        GPL-2.0-or-later
  grim, slurp                  screen capture             MIT
  wtype                        typing                     MIT
  ydotool                      pointer and keys           AGPL-3.0-only
  wl-clipboard (wl-copy, wl-paste)  clipboard             GPL-3.0-or-later
  xclip, xsel                  clipboard on X11           GPL-2.0-or-later, MIT-style
  wlr-randr, kscreen-doctor    display layout             MIT, GPL-2.0-or-later
  Hyprland (hyprctl), Sway (swaymsg)  window control      BSD-3-Clause, MIT
  xdg-utils (xdg-open, xdg-email), GLib (gio), GTK (gtk-launch)  opening files and apps
                                                          MIT, LGPL-2.1-or-later
"""


def run(*args):
    return subprocess.run(args, cwd=LINUX, check=True, capture_output=True, text=True).stdout


def crates():
    run("cargo", "fetch", "--locked", "--target", TARGET)
    meta = json.loads(run("cargo", "metadata", "--format-version", "1", "--locked",
                          "--filter-platform", TARGET))
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    root = next(p["id"] for p in meta["packages"] if p["name"] == "airglide-app")
    seen, stack = set(), [root]
    while stack:
        current = stack.pop()
        if current in seen:
            continue
        seen.add(current)
        for dep in nodes[current]["deps"]:
            if any(kind["kind"] is None for kind in dep["dep_kinds"]):
                stack.append(dep["pkg"])
    found = [packages[i] for i in seen if packages[i]["source"]]  # workspace crates are Airglide's own
    return sorted(found, key=lambda p: (p["name"], p["version"]))


def license_files(package):
    folder = os.path.dirname(package["manifest_path"])
    names = sorted(n for n in os.listdir(folder)
                   if n.upper().startswith(LICENSE_PREFIXES) and os.path.isfile(os.path.join(folder, n)))
    if package.get("license_file") and package["license_file"] not in names:
        names.append(package["license_file"])
    texts = []
    for name in names:
        with open(os.path.join(folder, name), encoding="utf-8", errors="replace") as f:
            texts.append((name, f.read().replace("\r\n", "\n").strip() + "\n"))
    return texts


MIT_BODY = """Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
"""

# Where a crate ships no license file, the full text of its license from another crate in this file.
FULL_TEXTS = {"Apache-2.0": "Version 2.0, January 2004", "MPL-2.0": "Mozilla Public License Version 2.0"}


def main():
    listed = [(p, license_files(p)) for p in crates()]
    first_seen = {}
    for package, texts in listed:
        for file, text in texts:
            first_seen.setdefault(text, f'{file} of {package["name"]} {package["version"]}')
    out = [HEADER, "\n", RULE, "\nRust crates\n", RULE, "\n"]
    printed = set()
    for package, texts in listed:
        name = f'{package["name"]} {package["version"]}'
        license = package.get("license") or "see below"
        out.append(f'\n{RULE}\n{name}\n{package.get("repository") or "https://crates.io/crates/" + package["name"]}\n')
        out.append(f"License: {license}\n{RULE}\n")
        if not texts:
            authors = ", ".join(a.split(" <")[0] for a in package.get("authors") or []) or "its authors"
            out.append(f"This crate ships no license file and is used unmodified; its source is at the address above.\n")
            if "MIT" in license:
                out.append(f"\nUsed under the MIT license:\n\nCopyright (c) {authors}\n\n{MIT_BODY}")
            else:
                spdx, marker = next((k, v) for k, v in FULL_TEXTS.items() if k in license)
                source = next(where for text, where in first_seen.items() if marker in text)
                out.append(f"The full {spdx} text is {source}.\n")
        for file, text in texts:
            if text in printed:
                out.append(f"{file}: the same text as {first_seen[text]}.\n")
            else:
                printed.add(text)
                out.append(f"\n{text}\n")
    with open(OUT, "w", encoding="utf-8", newline="\n") as f:
        f.write("".join(out))
    print(f"wrote {OUT}: {len(listed)} crates")


if __name__ == "__main__":
    main()
