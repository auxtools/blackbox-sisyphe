#!/usr/bin/env bash
# Build libreplay_recorder.so (byond-tracy is linked into it) in a Debian 12
# container. Debian 12 is the point:
# it pins glibc at 2.36, so the .so runs on Debian 12 and anything newer. One
# built in the Arch WSL distro can need a newer glibc than a server has.
#
#   ./build_linux.sh
#
# REPLAY_RECORDER_BUILD_ID names the symbols folder and goes in every replay's
# header; build_production.ps1 sets it so the Windows and Linux builds share
# one. Unset, this makes its own.
# Everything below the IN_DOCKER guard runs inside the container.
set -eu

BUILDER_TAG="${BUILDER_TAG:-replay-recorder-linux-builder}"
CARGO_VOLUME="${CARGO_VOLUME:-replay-recorder-linux-cargo}"
TARGET_VOLUME="${TARGET_VOLUME:-replay-recorder-linux-target}"

if [ "${IN_DOCKER:-0}" != "1" ]; then
	# a variable, not a function, because the last run is an `exec`. rootless
	# podman maps container uids onto subuids; keep-id maps `--user` back to you
	USERNS_ARGS=()
	if command -v docker >/dev/null 2>&1; then
		DOCKER=docker
	elif command -v podman >/dev/null 2>&1; then
		DOCKER=podman
		USERNS_ARGS=(--userns=keep-id)
	else
		echo "neither docker nor podman found on PATH" >&2
		exit 1
	fi

	SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
	REPO_DIR="$(cd "$SCRIPT_DIR/../.." && pwd)"
	DIST_DIR="${DIST_DIR:-$SCRIPT_DIR/dist}"
	mkdir -p "$DIST_DIR"

	# worked out here rather than by build.rs inside the container, which would
	# be running git on a checkout it does not own. Same rule as
	# stamp_git_commit in build.rs; keep the two in step
	if GIT_COMMIT="$(git -C "$SCRIPT_DIR" rev-parse --short=12 HEAD 2>/dev/null)"; then
		if [ -n "$(git -C "$SCRIPT_DIR" status --porcelain -- \
			':(top,glob)crates/**/*.rs' ':(top,glob)crates/**/*.h' \
			':(top,glob)crates/**/*.cpp' ':(top,glob)crates/**/Cargo.toml' \
			':(top)Cargo.toml')" ]; then
			GIT_COMMIT="$GIT_COMMIT+dirty"
		fi
	else
		GIT_COMMIT=unknown
	fi
	BUILD_ID="${REPLAY_RECORDER_BUILD_ID:-$(date +%s)}"
	echo "Stamping replay-recorder $GIT_COMMIT, build $BUILD_ID"

	# toolchain in its own image so apt and `rustup target add` happen once,
	# and re-running is a layer-cache hit
	echo "Preparing builder image $BUILDER_TAG"
	"$DOCKER" build -t "$BUILDER_TAG" - <<-'DOCKERFILE'
		# Same Rust as CI, so the container builds with a fixed toolchain.
		FROM docker.io/library/rust:1.99.1-bookworm

		# g++-multilib for the 32-bit C++ hooks the cc crate builds and for
		# linking i686 at all; binutils for objdump, readelf and strip.
		RUN apt-get update && apt-get install -y --no-install-recommends \
			g++-multilib binutils \
			&& rm -rf /var/lib/apt/lists/*

		RUN rustup target add i686-unknown-linux-gnu
	DOCKERFILE

	# the registry and the build tree live in volumes, so a rebuild is
	# incremental and nothing crosses the bind mount
	# podman, unlike docker, fails on a volume that already exists
	for VOLUME in "$CARGO_VOLUME" "$TARGET_VOLUME"; do
		"$DOCKER" volume inspect "$VOLUME" >/dev/null 2>&1 || "$DOCKER" volume create "$VOLUME" >/dev/null
	done
	"$DOCKER" run --rm --user 0:0 "${USERNS_ARGS[@]}" \
		-v "$CARGO_VOLUME:/cargo" -v "$TARGET_VOLUME:/target" \
		"$BUILDER_TAG" chown "$(id -u):$(id -g)" /cargo /target

	exec "$DOCKER" run --rm -i "${USERNS_ARGS[@]}" \
		--user "$(id -u):$(id -g)" \
		-v "$REPO_DIR:/src" \
		-v "$CARGO_VOLUME:/cargo" \
		-v "$TARGET_VOLUME:/target" \
		-v "$DIST_DIR:/dist" \
		-e HOME=/tmp \
		-e IN_DOCKER=1 \
		-e REPLAY_RECORDER_GIT_COMMIT="$GIT_COMMIT" \
		-e REPLAY_RECORDER_BUILD_ID="$BUILD_ID" \
		-e CARGO_HOME=/cargo \
		-e CARGO_TARGET_DIR=/target \
		-w /src \
		"$BUILDER_TAG" bash -s <"$0"
fi

# --target is not optional here: the workspace's .cargo/config.toml pins
# i686-pc-windows-msvc, and passing it explicitly is what overrides that
cargo build -p replay-recorder -p replay-dump --target i686-unknown-linux-gnu --release

mkdir -p "/dist/symbols/$REPLAY_RECORDER_BUILD_ID"
for NAME in libreplay_recorder.so; do
	SO="/target/i686-unknown-linux-gnu/release/$NAME"

	echo
	echo "=== $NAME shared library dependencies ==="
	ldd "$SO"

	# the highest glibc version any symbol asks for is the oldest distro this
	# can run on
	echo
	echo -n "highest glibc version required: "
	objdump -T "$SO" | grep -o 'GLIBC_[0-9.]*' | sort -uV | tail -1

	# The unstripped copy goes under the build ID every replay names in its
	# header, and is never overwritten. gdb also checks the ELF build ID from
	# the workspace's --build-id link flag, so it refuses a mismatched file.
	cp "$SO" "/dist/symbols/$REPLAY_RECORDER_BUILD_ID/$NAME"
	strip --strip-all -o "/dist/$NAME" "$SO"

	echo
	echo "shipped (stripped): dist/$NAME, $(stat -c %s "/dist/$NAME") bytes"
	echo "symbols:            dist/symbols/$REPLAY_RECORDER_BUILD_ID/$NAME"
done

# replay-dump runs the post-round repack from cron on the same server, so it
# gets the same glibc ceiling as the library
DUMP=/target/i686-unknown-linux-gnu/release/replay-dump
echo
echo -n "replay-dump highest glibc version required: "
objdump -T "$DUMP" | grep -o 'GLIBC_[0-9.]*' | sort -uV | tail -1
strip --strip-all -o /dist/replay-dump "$DUMP"
echo "shipped (stripped): dist/replay-dump, $(stat -c %s /dist/replay-dump) bytes"
