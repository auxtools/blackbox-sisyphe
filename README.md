# blackbox-sisyphe

Records what a BYOND 516 server's map looks like every tick (plus chat, player views, animations,
particles, and icons) and plays the recording back on the desktop or in a browser.

(why the name: "blackbox" fits way too well for this, but it's also super generic... and a friend
wanted a Limbus Company reference, so fuck it, we get both)

| Component | What it is |
|---|---|
| [`crates/replay-recorder`](crates/replay-recorder/README.md) | 32-bit DLL / `.so` that loads into DreamDaemon 516.1687 or 516.1694 and writes `.replay` files, plus its DM interface (`replay_recorder.dm`) |
| [`crates/replay-format`](crates/replay-format/Cargo.toml) | File format encoder, decoder, and state checker ([format spec](docs/replay_format.md)) |
| [`crates/replay-dump`](crates/replay-dump/Cargo.toml) | CLI to inspect, check, and repack `.replay` files (including shared icon packs) |
| [`crates/replay-view`](crates/replay-view/Cargo.toml) | Seeks recordings and answers what a map rectangle shows, used by both viewers |
| [`crates/replay-native`](crates/replay-native/README.md) | Desktop and WebGPU/WebGL2 browser viewer written in Rust with wgpu and egui |
| [`crates/inline-hook`](crates/inline-hook/README.md) | 32-bit x86 mid-function register-logging hook used by the Linux recorder |
| [`tools/replay-viewer`](tools/replay-viewer/README.md) | Earlier WebGL2 browser reference viewer, local static server, and picture-diff test scripts |
| [`docs/replay_format.md`](docs/replay_format.md) | Replay file format specification (v4 to v8) |

The root workspace (`Cargo.toml`) is 32-bit x86 (`i686-pc-windows-msvc` and
`i686-unknown-linux-gnu`), matching BYOND's DreamDaemon. `crates/replay-native` is built from its
own folder on a 64-bit host toolchain or `wasm32-unknown-unknown`, because a full round's
snapshots and decoded icons can pass the 4 GiB limit of a 32-bit process.

## Prebuilt releases

Each [release](https://github.com/auxtools/blackbox-sisyphe/releases) carries:

- **Recorder (Windows, 32-bit):** `replay_recorder.dll`, `replay_recorder.pdb`, `replay-dump.exe`
- **Recorder (Linux, 32-bit, Debian bookworm / glibc 2.36 ceiling):** `libreplay_recorder.so`,
  `libreplay_recorder.so.dwp`, `replay-dump`, `replay-dump.dwp`
- **DM interface & notices:** `replay_recorder.dm`, `THIRD-PARTY-LICENSES.txt`
- **Viewer (desktop, 64-bit):** `replay-native-windows-x86_64.exe` (Windows) and
  `replay-native-linux-x86_64` (Linux)
- **Viewer (web, WebGPU/WebGL2):** `replay-web.tar.gz` (ready-to-host static `web/` directory
  with compiled WASM in `pkg/`)

Every release file has a GitHub artifact attestation, so you can check it came from this repo's CI:

```sh
gh attestation verify libreplay_recorder.so -R auxtools/blackbox-sisyphe
```

## Building and testing

Root 32-bit workspace:

```sh
cargo build --release -p replay-recorder -p replay-dump
cargo build --release -p replay-recorder -p replay-dump --target i686-unknown-linux-gnu
cargo nextest run --workspace
cargo +nightly fmt
```

Linux builds of `replay-recorder` need a 32-bit C++ toolchain (`gcc-multilib g++-multilib` on
Debian), because `replay-recorder` and `byond-tracy` compile C++.

Desktop viewer (`crates/replay-native`, 64-bit):

```sh
cd crates/replay-native
cargo build --release
cargo nextest run
```

Linux builds of `replay-native` need GTK 3 and WebKitGTK 4.1 development files (`libgtk-3-dev` and
`libwebkit2gtk-4.1-dev` on Debian/Ubuntu).

Web viewer (`crates/replay-native`, WebAssembly):

```sh
cd crates/replay-native
./build_web.sh        # or: pwsh -NoProfile -File build_web.ps1
```

Needs `wasm-bindgen-cli` matching the pinned `wasm-bindgen` version in
`crates/replay-native/Cargo.toml`.

### Checks not run in CI

- `crates/replay-recorder/run_probe.*` and `run_playback.*` need a local BYOND 516.1687 or
  516.1694 install (`BYOND_BIN`).
- `crates/replay-recorder/run_player.ps1`, `run_stress.ps1`, and `tools/replay-viewer/check_demo.ps1`
  also drive `seeker-ctl`, a private headless DreamSeeker controller not included in this repo.

## License

MPL-2.0. See [`LICENSE`](LICENSE) and [`THIRD-PARTY-LICENSES.txt`](THIRD-PARTY-LICENSES.txt) for
vendored renderer, font, and image attributions.
