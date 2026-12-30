# Records test/playback/playback.dm under a real DreamDaemon, then runs
# replay-view's tests that read the recording (seeking, following a player,
# chat, the native viewer's read-in cache). Needs pwsh 7 and the BYOND pager running (without it dd.exe never
# exits).
param(
	[string]$ByondBin = $env:BYOND_BIN,
	[switch]$NoBuild
)

$ErrorActionPreference = 'Stop'
if (-not $ByondBin) {
	throw 'pass -ByondBin <path to BYOND bin> or set BYOND_BIN'
}
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$testDir = Join-Path $PSScriptRoot 'test\playback'

if (!$NoBuild) {
	cargo build -p replay-recorder
	if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

Push-Location $testDir
try {
	Remove-Item -ErrorAction SilentlyContinue playback.replay, playback.json
	& (Join-Path $ByondBin 'dm.exe') playback.dme
	if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
	$env:REPLAY_RECORDER_DLL = Join-Path $repoRoot 'target\i686-pc-windows-msvc\debug\replay_recorder.dll'
	# a frame ends with every piece, so the seeking tests have places to start
	$env:REPLAY_FRAME_BYTES = '1'
	$output = & (Join-Path $ByondBin 'dd.exe') playback.dmb -trusted -invisible 2>&1
	$output | Write-Host
	if (!($output -match 'PLAYBACK DONE')) {
		Write-Error "the playback world did not finish (exit $LASTEXITCODE)"
		exit 1
	}
}
finally {
	Pop-Location
}

$env:REPLAY_PLAYBACK_DIR = $testDir
# (profile_a_real_round wants a whole real round, not this world; the cache
# feature brings in the read-in cache's test)
cargo nextest run -p replay-view --features cache --run-ignored all -E 'not test(profile_a_real_round)'
exit $LASTEXITCODE
