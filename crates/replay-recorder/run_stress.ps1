# Records test/stress under a hidden DreamSeeker client -Runs times and prints
# each run's tick cost line and per-kind record table from replay-dump stats,
# so a recorder change can be timed and checked for writing the same records.
# -Linux hosts the world on WSL's DreamDaemon with libreplay_recorder.so
# instead, and the same client joins it. Release builds, since debug timings
# say nothing. Needs pwsh 7 and the BYOND pager running.
param(
	[switch]$Linux,
	[int]$Runs = 3,
	[int]$Port = 53718,
	[string]$SeekerCtl = $(if ($env:SEEKER_CTL) { $env:SEEKER_CTL } else { 'seeker-ctl' })
)

$ErrorActionPreference = 'Stop'
# clear any host RUSTFLAGS so release builds use .cargo/config.toml's target flags
$env:RUSTFLAGS = $null
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$stressDir = Join-Path $PSScriptRoot 'test\stress'
$release = Join-Path $repoRoot 'target\i686-pc-windows-msvc\release'
$ctl = $SeekerCtl
if (-not (Get-Command $ctl -ErrorAction SilentlyContinue)) {
	throw "seeker-ctl not found ($ctl); pass -SeekerCtl or set SEEKER_CTL (private tool, not in this repo)"
}
$dump = Join-Path $release 'replay-dump.exe'
$session = 'replay-stress'
$replay = Join-Path $stressDir $(if ($Linux) { 'stress-linux.replay' } else { 'stress.replay' })

function Run {
	& $args[0] $args[1..($args.Count - 1)]
	if ($LASTEXITCODE -ne 0) { throw "$($args -join ' ') exited $LASTEXITCODE" }
}

# run_stress.sh, the WSL side. WSL's sccache is broken on this machine, so it
# is switched off for the run.
function WslCommand([string]$what) {
	$script = (wsl -e wslpath -a ($PSScriptRoot -replace '\\', '/')).Trim() + '/run_stress.sh'
	"export RUSTC_WRAPPER= CARGO_BUILD_RUSTC_WRAPPER= RUSTFLAGS=; bash $script $what"
}

function WaitLog([string]$line) {
	for ($i = 0; $i -lt 800; $i++) {
		if (wsl -e bash -lc ("grep -q '$line' " + '"${XDG_CACHE_HOME:-$HOME/.cache}/blackbox-sisyphe/replay-stress/dd.log" 2>/dev/null && echo yes')) { return }
		Start-Sleep -Milliseconds 500
	}
	throw "the world never said $line"
}

Run cargo build --release -p replay-dump
if ($Linux) {
	Run wsl -e bash -lc (WslCommand build)
}
else {
	Run cargo build --release -p replay-recorder
	$env:REPLAY_RECORDER_DLL = Join-Path $release 'replay_recorder.dll'
}

# a cancelled run skips its finally and leaves its client behind
& $ctl stop --name $session 2>$null

$failed = $false
for ($run = 1; $run -le $Runs; $run++) {
	Remove-Item -ErrorAction SilentlyContinue $replay
	if ($Linux) {
		wsl -e bash -lc 'rm -f "${XDG_CACHE_HOME:-$HOME/.cache}/blackbox-sisyphe/replay-stress/dd.log"'
		$host_ = Start-Process wsl -ArgumentList '-e', 'bash', '-lc', "`"$(WslCommand "host $Port")`"" -PassThru -WindowStyle Hidden
		try {
			# the recording starts once the client logs in, so this only waits for the port
			WaitLog 'World opened on network port'
			Run $ctl start --url "byond://127.0.0.1:$Port" --name $session
			WaitLog 'STRESS stopped'
		}
		finally {
			& $ctl stop --name $session
			# stopping wsl.exe leaves DreamDaemon running inside WSL
			wsl -e pkill -f 'DreamDaemon stress.dmb'
			Stop-Process -Id $host_.Id -ErrorAction SilentlyContinue
		}
		$target = (wsl -e wslpath -a ($replay -replace '\\', '/')).Trim()
		Run wsl -e bash -lc ('cp "${XDG_CACHE_HOME:-$HOME/.cache}/blackbox-sisyphe/replay-stress/test/stress/stress.replay" ' + "'$target'")
	}
	else {
		Run $ctl start (Join-Path $stressDir 'stress.dme') --name $session
		try {
			Run $ctl wait 'STRESS stopped' --name $session --from-start --timeout 200
		}
		finally {
			& $ctl stop --name $session
		}
	}
	"run $run of $Runs"
	& $dump stats $replay
	if ($LASTEXITCODE -ne 0) { $failed = $true }
}
if ($failed) { exit 1 }
