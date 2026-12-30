# Builds the viewer to WebAssembly and puts it with its JavaScript glue in web/pkg/, where
# web/index.html and web/worker.js load it. Serve web/ with tools/replay-viewer/serve.py.
# Needs wasm-bindgen-cli at the same version as the wasm-bindgen crate in Cargo.lock.
$ErrorActionPreference = 'Stop'
# a RUSTFLAGS set in the shell replaces .cargo/config.toml's, SIMD included
$env:RUSTFLAGS = $null
Push-Location $PSScriptRoot
try {
	cargo build --release --target wasm32-unknown-unknown
	if ($LASTEXITCODE -ne 0) { throw "cargo exited $LASTEXITCODE" }
	wasm-bindgen --target web --no-typescript --out-dir web/pkg target/wasm32-unknown-unknown/release/replay-native.wasm
	if ($LASTEXITCODE -ne 0) { throw "wasm-bindgen exited $LASTEXITCODE" }
} finally {
	Pop-Location
}
