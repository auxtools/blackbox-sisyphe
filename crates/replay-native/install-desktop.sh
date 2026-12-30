#!/usr/bin/env bash
# Register this build in the current user's application menu. Keep pointing
# at the same file so a rebuild updates the launcher too.
set -eu

binary=${1:-target/$(rustc -vV | awk '/^host:/ {print $2}')/release/replay-native}
if [[ ! -f $binary || ! -x $binary ]]; then
    echo "Cannot launch $binary. Run cargo build --release or pass the executable path." >&2
    exit 1
fi
binary=$(realpath -- "$binary")
cd -- "$(dirname -- "$0")"
data=${XDG_DATA_HOME:-$HOME/.local/share}

# Exec has its own quoting, then desktop entry strings escape backslashes.
exec_path=$(printf '%s' "$binary" | sed 's/["`$\\]/\\&/g; s/\\/\\\\/g; s/%/%%/g')
install -Dm644 web/icon.png "$data/icons/hicolor/256x256/apps/replay-native.png"
desktop-file-install --dir="$data/applications" \
    --set-key=Exec --set-value="\"$exec_path\" %f" replay-native.desktop
if command -v gtk-update-icon-cache >/dev/null; then
    gtk-update-icon-cache -q -f -t "$data/icons/hicolor"
fi
