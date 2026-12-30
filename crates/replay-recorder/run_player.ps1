# Records test/player under a hidden DreamSeeker client, walks it through its
# stages, then checks the recording with
# crates/replay-format/tests/player_view.rs. -Linux hosts the world on WSL's
# DreamDaemon with libreplay_recorder.so instead, and the same client joins it.
# Needs pwsh 7 and the BYOND pager running (without it dd.exe never exits).
param(
	[switch]$Linux,
	[int]$Port = 53717,
	[string]$SeekerCtl = $(if ($env:SEEKER_CTL) { $env:SEEKER_CTL } else { 'seeker-ctl' })
)

$ErrorActionPreference = 'Stop'
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$playerDir = Join-Path $PSScriptRoot 'test\player'
$ctl = $SeekerCtl
if (-not (Get-Command $ctl -ErrorAction SilentlyContinue)) {
	throw "seeker-ctl not found ($ctl); pass -SeekerCtl or set SEEKER_CTL (private tool, not in this repo)"
}
$session = 'replay-player'
$stages = 'perspective', 'flicks', 'unrelay', 'unimage', 'reimage', 'animimage', 'imagebulk', 'imageadd', 'imagedrop', 'visimage', 'visdrop', 'screenorder', 'swap'

function Run {
	& $args[0] $args[1..($args.Count - 1)]
	if ($LASTEXITCODE -ne 0) { throw "$($args -join ' ') exited $LASTEXITCODE" }
}

# run_player.sh, the WSL side: it builds and hosts the world, or runs the test.
# WSL's sccache is broken on this machine, so it is switched off for the run.
function WslCommand([string]$what) {
	$script = (wsl -e wslpath -a ($PSScriptRoot -replace '\\', '/')).Trim() + '/run_player.sh'
	"export RUSTC_WRAPPER= CARGO_BUILD_RUSTC_WRAPPER=; bash $script $what"
}

if ($Linux) {
	# hosts in the background; its log is the only way to see the world's stage lines
	wsl -e bash -lc 'rm -f "${XDG_CACHE_HOME:-$HOME/.cache}/blackbox-sisyphe/replay-player/dd.log"'
	$host_ = Start-Process wsl -ArgumentList '-e', 'bash', '-lc', "`"$(WslCommand "host $Port")`"" -PassThru -WindowStyle Hidden
	$wait = {
		param($line)
		for ($i = 0; $i -lt 600; $i++) {
			if (wsl -e bash -lc ("grep -q '$line' " + '"${XDG_CACHE_HOME:-$HOME/.cache}/blackbox-sisyphe/replay-player/dd.log" 2>/dev/null && echo yes')) { return }
			Start-Sleep -Milliseconds 500
		}
		throw "the world never said $line"
	}
	& $wait 'PLAYER recording'
	Run $ctl start --url "byond://127.0.0.1:$Port" --name $session
}
else {
	Run cargo build -p replay-recorder
	$env:REPLAY_RECORDER_DLL = Join-Path $repoRoot 'target\i686-pc-windows-msvc\debug\replay_recorder.dll'
	Remove-Item -ErrorAction SilentlyContinue (Join-Path $playerDir 'player.replay'), (Join-Path $playerDir 'player.json')
	Run $ctl start (Join-Path $playerDir 'player.dme') --name $session
	$wait = { param($line) Run $ctl wait $line --name $session --from-start }
}
try {
	& $wait 'PLAYER setup'
	foreach ($stage in $stages) {
		Run $ctl cmd $stage --name $session
		& $wait "PLAYER $stage"
	}
	Run $ctl cmd finish --name $session
	& $wait 'PLAYER stopped'
}
finally {
	& $ctl stop --name $session
	if ($Linux) {
		# stopping wsl.exe leaves DreamDaemon running inside WSL
		wsl -e pkill -f 'DreamDaemon player.dmb'
		Stop-Process -Id $host_.Id -ErrorAction SilentlyContinue
	}
}

if ($Linux) {
	wsl -e bash -lc (WslCommand check)
	exit $LASTEXITCODE
}
$env:REPLAY_PLAYER_DIR = $playerDir
cargo nextest run -p replay-format --run-ignored all --test player_view
exit $LASTEXITCODE
