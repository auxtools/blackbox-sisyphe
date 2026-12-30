#!/usr/bin/env bash
# Linux counterpart of run_probe.ps1: records test/probe.dm under DreamDaemon,
# then checks the recording with crates/replay-format/tests/probe_world.rs.
# Meant to be run on Linux or from WSL (set BYOND_BIN if BYOND is not in
# /usr/local/byond/bin):
#
#   ./run_probe.sh
#
set -eu

BYOND_BIN="${BYOND_BIN:-/usr/local/byond/bin}"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
# a target dir on the native filesystem, not under /mnt/c
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/blackbox-sisyphe/replay-target}"
TARGET=i686-unknown-linux-gnu
# DreamMaker pointed at a .dme under /mnt/c says "does not exist", then
# "0 errors", and writes an empty world, so the world is built in a native copy
WORK="${XDG_CACHE_HOME:-$HOME/.cache}/blackbox-sisyphe/replay-probe"

cd "$REPO_ROOT"
cargo build -p replay-recorder --target "$TARGET"

rm -rf "$WORK"
mkdir -p "$WORK/test/demo"
cp "$SCRIPT_DIR/replay_recorder.dm" "$WORK/"
cp "$SCRIPT_DIR/test/probe.dme" "$SCRIPT_DIR/test/probe.dm" "$WORK/test/"
# the flick cases play an icon from the demo world, the maptext case names another and a font
cp "$SCRIPT_DIR/test/demo/thing.dmi" "$SCRIPT_DIR/test/demo/floor.dmi" "$WORK/test/demo/"
cp "$SCRIPT_DIR/test/Grand9K_Pixel.ttf" "$WORK/test/"
cd "$WORK/test"
# the .dme's include is written with a Windows separator
sed -i 's#\.\.\\replay_recorder\.dm#../replay_recorder.dm#' probe.dme
LD_LIBRARY_PATH="$BYOND_BIN:${LD_LIBRARY_PATH:-}" "$BYOND_BIN/DreamMaker" probe.dme
LD_LIBRARY_PATH="$BYOND_BIN:${LD_LIBRARY_PATH:-}" \
	REPLAY_RECORDER_DLL="$CARGO_TARGET_DIR/$TARGET/debug/libreplay_recorder.so" \
	"$BYOND_BIN/DreamDaemon" probe.dmb -trusted 2>&1 | tee dd.log
if ! grep -q 'PROBE DONE' dd.log; then
	echo "the probe world did not finish" >&2
	exit 1
fi

cd "$REPO_ROOT"
# player_view needs run_player's recording
REPLAY_PROBE_DIR="$WORK/test" cargo nextest run -p replay-format --target "$TARGET" --run-ignored all \
	-E 'not binary(player_view)'
