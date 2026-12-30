#!/usr/bin/env bash
# Linux-host twin of build_production.ps1: build the replay recorder for
# Windows and Linux and drop it in a game tree. byond-tracy is linked into it.
#
# Both builds share one build ID, which every replay names in its header. The
# unstripped .so and the .pdb plus .dll are kept under dist/symbols/<build id>/.
#
# The .dll goes through `cargo win` (~/.local/bin/cargo-win: clang-cl and
# lld-link against msvc-wine's MSVC and SDK, ml.exe under Wine). The .so goes
# through build_linux.sh's Debian 12 container, for glibc 2.36.
#
#   bash build_production.sh --tree /path/to/game-tree
#   bash build_production.sh --target windows --tree /path/to/game-tree
set -euo pipefail

target=both
tree=""
while [ $# -gt 0 ]; do
	case "$1" in
		--target) target="$2"; shift 2 ;;
		--tree) tree="$2"; shift 2 ;;
		*) echo "unknown argument: $1" >&2; exit 2 ;;
	esac
done
case "$target" in
	both | windows | linux) ;;
	*) echo "--target must be both, windows or linux, not $target" >&2; exit 2 ;;
esac
if [ -z "$tree" ] || [ ! -d "$tree" ]; then
	echo "pass --tree <existing game tree directory>" >&2
	exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="$(cd "$SCRIPT_DIR/../.." && pwd)"
export REPLAY_RECORDER_BUILD_ID="$(date +%s)"
symbols="$SCRIPT_DIR/dist/symbols/$REPLAY_RECORDER_BUILD_ID"
echo "build $REPLAY_RECORDER_BUILD_ID"

# plain cp, no -p: the Windows partition must not get Linux permission data
copy_to_tree() {
	cp "$1" "$tree/$2"
	echo "-> $tree/$2, $(stat -c %s "$tree/$2") bytes"
}

if [ "$target" != linux ]; then
	echo "=== replay_recorder.dll (i686-pc-windows-msvc) ==="
	# cargo config is cwd-scoped, so run from the root for its target pin
	(cd "$REPO_DIR" && cargo win build -p replay-recorder --release)
	release="$REPO_DIR/target/i686-pc-windows-msvc/release"
	mkdir -p "$symbols"
	cp "$release/replay_recorder.dll" "$release/replay_recorder.pdb" "$symbols/"
	copy_to_tree "$release/replay_recorder.dll" replay_recorder.dll
	echo "symbols: $symbols"
fi

if [ "$target" != windows ]; then
	echo
	echo "=== libreplay_recorder.so (i686-unknown-linux-gnu) ==="
	bash "$SCRIPT_DIR/build_linux.sh"
	copy_to_tree "$SCRIPT_DIR/dist/libreplay_recorder.so" libreplay_recorder.so
fi
