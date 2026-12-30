#!/usr/bin/env bash
# Linux counterpart of run_playback.ps1: records test/playback/playback.dm under
# DreamDaemon, then runs replay-view's tests that read the recording. Meant to
# be run on Linux or from WSL (set BYOND_BIN if BYOND is not in
# /usr/local/byond/bin):
#
#   ./run_playback.sh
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
WORK="${XDG_CACHE_HOME:-$HOME/.cache}/blackbox-sisyphe/replay-playback"

cd "$REPO_ROOT"
cargo build -p replay-recorder --target "$TARGET"

rm -rf "$WORK"
mkdir -p "$WORK/test/playback"
cp "$SCRIPT_DIR/replay_recorder.dm" "$WORK/"
cp "$SCRIPT_DIR"/test/playback/playback.{dme,dm} "$SCRIPT_DIR"/test/playback/*.dmi "$WORK/test/playback/"
cd "$WORK/test/playback"
# the .dme's include is written with a Windows separator
sed -i 's#\.\.\\\.\.\\replay_recorder\.dm#../../replay_recorder.dm#' playback.dme
LD_LIBRARY_PATH="$BYOND_BIN:${LD_LIBRARY_PATH:-}" "$BYOND_BIN/DreamMaker" playback.dme
# a frame ends with every piece, so the seeking tests have places to start
LD_LIBRARY_PATH="$BYOND_BIN:${LD_LIBRARY_PATH:-}" \
	REPLAY_RECORDER_DLL="$CARGO_TARGET_DIR/$TARGET/debug/libreplay_recorder.so" REPLAY_FRAME_BYTES=1 \
	"$BYOND_BIN/DreamDaemon" playback.dmb -trusted 2>&1 | tee dd.log
if ! grep -q 'PLAYBACK DONE' dd.log; then
	echo "the playback world did not finish" >&2
	exit 1
fi

cd "$REPO_ROOT"
# the viewer's tests are plain Rust, so they run on the host target here
REPLAY_PLAYBACK_DIR="$WORK/test/playback" cargo nextest run -p replay-view \
	--target x86_64-unknown-linux-gnu --run-ignored all -E 'not test(profile_a_real_round)'
