#!/bin/sh
set -eu
cd "$(dirname "$0")"
id=io.github.neuralProcessor314.Airglide
data=${XDG_DATA_HOME:-"$HOME/.local/share"}
dest="$data/airglide"
bin="$HOME/.local/bin"
test -f lib/airglide-core || { echo 'Run this installer from the built package.' >&2; exit 1; }
mkdir -p "$dest" "$bin" "$data/applications" "$data/icons/hicolor/scalable/apps"
if [ -e "$bin/airglide" ] && [ "$(readlink "$bin/airglide" || true)" != "$dest/airglide" ]; then
    echo "Another launcher already exists at $bin/airglide" >&2
    exit 1
fi
cp -R lib *.py *.svg airglide setup-voice.sh README.md LICENSE "$dest/"
chmod +x "$dest/airglide" "$dest/lib/airglide-core" "$dest/setup-voice.sh"
ln -sfn "$dest/airglide" "$bin/airglide"
cp airglide.svg "$data/icons/hicolor/scalable/apps/$id.svg"
# Quote paths for desktop entries, including home directories with spaces.
python3 - "$id.desktop" "$dest/airglide" "$data/applications/$id.desktop" <<'PY'
from pathlib import Path
import sys
source, launcher, output = sys.argv[1:]
for char in ('\\', '"', '$', chr(96)):
    launcher = launcher.replace(char, '\\' + char)
launcher = launcher.replace('\\', '\\\\').replace('%', '%%')
Path(output).write_text(Path(source).read_text().replace('Exec=airglide', f'Exec="{launcher}"'))
PY
echo "Installed Airglide in your app menu and at $bin/airglide."
