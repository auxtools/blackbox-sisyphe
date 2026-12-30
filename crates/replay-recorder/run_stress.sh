#!/usr/bin/env bash
# Linux side of run_stress.ps1 -Linux, which runs it from Windows:
#
#   run_stress.sh build         builds the recorder (release) and test/stress in a native copy
#   run_stress.sh host <port>   hosts that copy on DreamDaemon with libreplay_recorder.so,
#                               logging to ${XDG_CACHE_HOME:-~/.cache}/blackbox-sisyphe/replay-stress/dd.log
set -eu

BYOND_BIN="${BYOND_BIN:-/usr/local/byond/bin}"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
# a target dir on the native filesystem, not under /mnt/c
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/blackbox-sisyphe/replay-target}"
TARGET=i686-unknown-linux-gnu
# DreamMaker pointed at a .dme under /mnt/c says "does not exist", then
# "0 errors", and writes an empty world, so the world is built in a native copy
WORK="${XDG_CACHE_HOME:-$HOME/.cache}/blackbox-sisyphe/replay-stress"

case "${1:-}" in
build)
	cd "$REPO_ROOT"
	cargo build --release -p replay-recorder --target "$TARGET"
	rm -rf "$WORK"
	mkdir -p "$WORK/test/stress"
	cp "$SCRIPT_DIR/replay_recorder.dm" "$WORK/"
	cp "$SCRIPT_DIR"/test/stress/stress.{dme,dm} "$SCRIPT_DIR"/test/stress/*.dmi "$WORK/test/stress/"
	cd "$WORK/test/stress"
	# the .dme's include is written with a Windows separator
	sed -i 's#\.\.\\\.\.\\replay_recorder\.dm#../../replay_recorder.dm#' stress.dme
	"$BYOND_BIN/DreamMaker" stress.dme
	;;
host)
	cd "$WORK/test/stress"
	rm -f stress.replay
	REPLAY_RECORDER_DLL="$CARGO_TARGET_DIR/$TARGET/release/libreplay_recorder.so" \
		"$BYOND_BIN/DreamDaemon" stress.dmb "$2" -trusted > "$WORK/dd.log" 2>&1
	;;
*)
	echo "usage: run_stress.sh build | host <port>" >&2
	exit 2
	;;
esac
