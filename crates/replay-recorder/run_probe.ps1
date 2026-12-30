# Records test/probe.dm under a real DreamDaemon, then checks the recording
# with crates/replay-format/tests/probe_world.rs. Needs pwsh 7 and the BYOND
# pager running (without it dd.exe never exits).
param(
	[string]$ByondBin = $env:BYOND_BIN,
	[switch]$NoBuild
)

$ErrorActionPreference = 'Stop'
if (-not $ByondBin) {
	throw 'pass -ByondBin <path to BYOND bin> or set BYOND_BIN'
}
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$testDir = Join-Path $PSScriptRoot 'test'

if (!$NoBuild) {
	cargo build -p replay-recorder
	if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

Push-Location $testDir
try {
	Remove-Item -ErrorAction SilentlyContinue probe.replay, probe.json
	& (Join-Path $ByondBin 'dm.exe') probe.dme
	if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
	$env:REPLAY_RECORDER_DLL = Join-Path $repoRoot 'target\i686-pc-windows-msvc\debug\replay_recorder.dll'
	$output = & (Join-Path $ByondBin 'dd.exe') probe.dmb -trusted -invisible 2>&1
	$output | Write-Host
	if (!($output -match 'PROBE DONE')) {
		Write-Error "the probe world did not finish (exit $LASTEXITCODE)"
		exit 1
	}
}
finally {
	Pop-Location
}

$env:REPLAY_PROBE_DIR = $testDir
# player_view needs run_player's recording
cargo nextest run -p replay-format --run-ignored all -E 'not binary(player_view)'
exit $LASTEXITCODE
