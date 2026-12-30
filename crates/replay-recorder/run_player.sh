#!/usr/bin/env bash
# Linux side of run_player.ps1 -Linux, which runs it from Windows:
#
#   run_player.sh host <port>   builds test/player and hosts it on DreamDaemon with
#                               libreplay_recorder.so, logging to ${XDG_CACHE_HOME:-~/.cache}/blackbox-sisyphe/replay-player/dd.log
#   run_player.sh check         runs crates/replay-format/tests/player_view.rs on
#                               the recording that left behind
set -eu

BYOND_BIN="${BYOND_BIN:-/usr/local/byond/bin}"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
# a target dir on the native filesystem, not under /mnt/c
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/blackbox-sisyphe/replay-target}"
TARGET=i686-unknown-linux-gnu
# DreamMaker pointed at a .dme under /mnt/c says "does not exist", then
# "0 errors", and writes an empty world, so the world is built in a native copy
WORK="${XDG_CACHE_HOME:-$HOME/.cache}/blackbox-sisyphe/replay-player"

case "${1:-}" in
host)
	cd "$REPO_ROOT"
	cargo build -p replay-recorder --target "$TARGET"
	rm -rf "$WORK"
	mkdir -p "$WORK/test/player"
	cp "$SCRIPT_DIR/replay_recorder.dm" "$WORK/"
	cp "$SCRIPT_DIR"/test/player/player.{dme,dm} "$SCRIPT_DIR"/test/player/*.dmi "$SCRIPT_DIR"/test/player/*.ttf "$WORK/test/player/"
	cd "$WORK/test/player"
	# the .dme's include is written with a Windows separator
	sed -i 's#\.\.\\\.\.\\replay_recorder\.dm#../../replay_recorder.dm#' player.dme
	"$BYOND_BIN/DreamMaker" player.dme
	REPLAY_RECORDER_DLL="$CARGO_TARGET_DIR/$TARGET/debug/libreplay_recorder.so" \
		"$BYOND_BIN/DreamDaemon" player.dmb "$2" -trusted > "$WORK/dd.log" 2>&1
	;;
check)
	cd "$REPO_ROOT"
	REPLAY_PLAYER_DIR="$WORK/test/player" cargo nextest run -p replay-format --target "$TARGET" \
		--run-ignored all --test player_view
	;;
*)
	echo "usage: run_player.sh host <port> | check" >&2
	exit 2
	;;
esac
