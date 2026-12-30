# Builds crates/replay-view to WebAssembly and puts it with its JavaScript glue in pkg/, where
# worker.mjs loads it. Needs wasm-bindgen-cli at the same version as the wasm-bindgen crate in
# Cargo.lock; it says so loudly when they differ.
$ErrorActionPreference = 'Stop'
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path

cargo build --release -p replay-view --target wasm32-unknown-unknown
if ($LASTEXITCODE -ne 0) { throw "cargo exited $LASTEXITCODE" }
wasm-bindgen --target web --no-typescript --out-dir (Join-Path $PSScriptRoot 'pkg') (Join-Path $repoRoot 'target\wasm32-unknown-unknown\release\replay_view.wasm')
if ($LASTEXITCODE -ne 0) { throw "wasm-bindgen exited $LASTEXITCODE" }
