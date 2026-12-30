# Records crates/replay-recorder/test/demo under a hidden DreamSeeker client, draws
# the recording with the viewer in Edge and in Playwright's Firefox, both headless, and
# diffs each against DreamSeeker's picture. Exits non-zero when any pixel differs.
# Needs pwsh 7, uv, python, wasm-bindgen-cli and the BYOND pager running (without
# it dd.exe never exits). Pictures end up in out/.
#
# -Scene player takes pictures of crates/replay-recorder/test/player instead, at its
# setup and perspective stages, in a DreamSeeker on your desktop (the hidden one draws
# no filters) and in the viewer following that player. Nothing is compared: the
# visible client draws with the graphics card, so they are for looking at.
#
# -Scene anim records crates/replay-recorder/test/playback and takes pictures of its
# animate() fade at four moments inside one tick, in both browsers, then checks each
# picture's color against when DM said the fade started (check_fade.py). Exits non-zero
# when any is off.
#
# -Scene filters records crates/replay-recorder/test/filters, an obj for each way a
# filter can be set, and checks the native viewer's picture against the browser's
# (crates/replay-native/compare.ps1) before, during and between the ticks of its
# animated filters. DreamSeeker is no reference there: the hidden one draws no filters.
# Exits non-zero when any picture differs.
#
# -Scene side is the demo scene on crates/replay-recorder/test/side, a SIDE_MAP world
# whose objects TOPDOWN_MAP would draw in the other order: it diffs DreamSeeker's picture
# against the viewers' the same way, and fails when the viewers sort by the wrong rules.
#
# -Native draws the same pictures with crates/replay-native's --still instead of the
# browsers, for the demo, side, anim and player scenes.
param(
	[ValidateSet('demo', 'player', 'anim', 'filters', 'side')][string]$Scene = 'demo',
	[switch]$Native,
	[string]$ByondBin = $env:BYOND_BIN,
	[string]$SeekerCtl = $(if ($env:SEEKER_CTL) { $env:SEEKER_CTL } else { 'seeker-ctl' })
)
$ErrorActionPreference = 'Stop'
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
# the demo scene and the side scene run the same way, on different worlds
$world = if ($Scene -eq 'side') { 'side' } else { 'demo' }
$tag = $world.ToUpper()
$demo = Join-Path $repoRoot "crates\replay-recorder\test\$world"
$out = Join-Path $PSScriptRoot 'out'
$ctl = $SeekerCtl
$session = 'replay-demo'
$port = 8765

function Run {
	& $args[0] $args[1..($args.Count - 1)]
	if ($LASTEXITCODE -ne 0) { throw "$($args -join ' ') exited $LASTEXITCODE" }
}

if ($Scene -eq 'filters') {
	if (-not $ByondBin) {
		throw 'pass -ByondBin <path to BYOND bin> or set BYOND_BIN'
	}
	$dir = Join-Path $repoRoot 'crates\replay-recorder\test\filters'
	Run cargo build -p replay-recorder
	& (Join-Path $PSScriptRoot 'build.ps1')
	Push-Location $dir
	try {
		Remove-Item -ErrorAction SilentlyContinue filters.replay, filters.json
		Run (Join-Path $ByondBin 'dm.exe') filters.dme
		$env:REPLAY_RECORDER_DLL = Join-Path $repoRoot 'target\i686-pc-windows-msvc\debug\replay_recorder.dll'
		$output = & (Join-Path $ByondBin 'dd.exe') filters.dmb -trusted -invisible 2>&1
		$output | Write-Host
		if (!($output -match 'FILTERS DONE')) { throw "the filters world did not finish (exit $LASTEXITCODE)" }
	}
	finally { Pop-Location }
	$replay = Join-Path $dir 'filters.replay'
	$compare = Join-Path $repoRoot 'crates\replay-native\compare.ps1'
	# the animation starts on the sixth tick: before it, four ticks in, and half
	# way between two of them
	$failed = 0
	foreach ($moment in @(@(3, 0), @(10, 0), @(11, 30))) {
		$more = if ($moment[1]) { @('-Ms', $moment[1]) } else { @() }
		& pwsh -NoProfile -File $compare $replay $moment[0] 0,0,24,17 @more
		if ($LASTEXITCODE -ne 0) { $failed = 1 }
	}
	exit $failed
}

Run cargo build -p replay-recorder
if ($Scene -ne 'anim' -and -not (Get-Command $ctl -ErrorAction SilentlyContinue)) {
	throw "seeker-ctl not found ($ctl); pass -SeekerCtl or set SEEKER_CTL (private tool, not in this repo)"
}
if ($Native) {
	# from its own folder: its x86_64 target is set there
	Push-Location (Join-Path $repoRoot 'crates\replay-native')
	try { Run cargo build --release }
	finally { Pop-Location }
	$nativeExe = Join-Path $repoRoot 'crates\replay-native\target\x86_64-pc-windows-msvc\release\replay-native.exe'
} else {
	& (Join-Path $PSScriptRoot 'build.ps1')
}
New-Item -ItemType Directory -Force $out | Out-Null

$env:REPLAY_RECORDER_DLL = Join-Path $repoRoot 'target\i686-pc-windows-msvc\debug\replay_recorder.dll'

# serves the repo root while $while runs, so a page can fetch a recording from under it
function Serve([scriptblock]$while) {
	$server = Start-Process python -ArgumentList '-I', (Join-Path $PSScriptRoot 'serve.py'), $repoRoot, $port -PassThru -WindowStyle Hidden
	try {
		for ($try = 0; $try -lt 50; $try++) {
			try { Invoke-WebRequest "http://127.0.0.1:$port/tools/replay-viewer/index.html" -UseBasicParsing | Out-Null; break }
			catch { Start-Sleep -Milliseconds 100 }
		}
		& $while
	}
	finally {
		Stop-Process -Id $server.Id
	}
}
$shot = Join-Path $PSScriptRoot 'browser_shot.py'

if ($Scene -eq 'anim') {
	$dir = Join-Path $repoRoot 'crates\replay-recorder\test\playback'
	& (Join-Path $repoRoot 'crates\replay-recorder\run_playback.ps1') -NoBuild
	if ($LASTEXITCODE -ne 0) { throw "run_playback.ps1 exited $LASTEXITCODE" }
	$anim = (Get-Content (Join-Path $dir 'playback.json') | ConvertFrom-Json).anim
	$ticks = @{}
	foreach ($line in (cargo run -q -p replay-dump -- records (Join-Path $dir 'playback.replay') --kind tick 2>$null)) {
		if ($line -match '^Tick \{ seq: (\d+), unix_ns: (\d+), world_time: ([\d.]+)') {
			$ticks[[int]$Matches[1]] = @{ ms = [double]$Matches[2] / 1e6; world = [double]$Matches[3] }
		}
	}
	$call = ($ticks.Keys | Where-Object { $ticks[$_].world -eq $anim.time } | Select-Object -First 1)
	if ($null -eq $call) { throw "no tick at world time $($anim.time)" }
	# one tile: the fading obj's, from 0
	$rect = "$($anim.x - 1),$($anim.y - 1),$($anim.x - 1),$($anim.y - 1)"
	$base = "http://127.0.0.1:$port/tools/replay-viewer/index.html?still&rect=$rect&replay=/crates/replay-recorder/test/playback/playback.replay"
	# the tick after the call, so the moments fall between two ticks the file has
	$next = $call + 1
	$moments = 0, 12, 25, 37
	if ($Native) {
		$replay = Join-Path $dir 'playback.replay'
		$before = Join-Path $out 'fade_native_before.png'
		$after = Join-Path $out 'fade_native_after.png'
		Run $nativeExe $replay --still $before --rect $rect --tick ($call - 1)
		Run $nativeExe $replay --still $after --rect $rect --tick ($call + 10)
		$shots = @()
		foreach ($ms in $moments) {
			$path = Join-Path $out "fade_native_$ms.png"
			Run $nativeExe $replay --still $path --rect $rect --tick $next --ms $ms
			$shots += "$($ticks[$next].ms - $ticks[$call].ms + $ms)=$path"
		}
		uv run -q --no-project --with pillow python -I (Join-Path $PSScriptRoot 'check_fade.py') $before $after ($anim.fade_time * 100) @shots
		exit $LASTEXITCODE
	}
	# script scope: Serve runs the block below in a scope of its own
	$script:failed = 0
	Serve {
		foreach ($browser in 'edge', 'firefox') {
			$shots = @()
			$before = Join-Path $out "fade_${browser}_before.png"
			$after = Join-Path $out "fade_${browser}_after.png"
			Run uv run -q --no-project --with playwright==1.62.0 python -I $shot $browser "$base&tick=$($call - 1)" $before 32 32
			Run uv run -q --no-project --with playwright==1.62.0 python -I $shot $browser "$base&tick=$($call + 10)" $after 32 32
			foreach ($ms in $moments) {
				$path = Join-Path $out "fade_${browser}_$ms.png"
				Run uv run -q --no-project --with playwright==1.62.0 python -I $shot $browser "$base&tick=$next&ms=$ms" $path 32 32
				$shots += "$($ticks[$next].ms - $ticks[$call].ms + $ms)=$path"
			}
			Write-Host $browser
			uv run -q --no-project --with pillow python -I (Join-Path $PSScriptRoot 'check_fade.py') $before $after ($anim.fade_time * 100) @shots
			if ($LASTEXITCODE -ne 0) { $script:failed = 1 }
		}
	}
	exit $script:failed
}
if ($Scene -eq 'player') {
	$dir = Join-Path $repoRoot 'crates\replay-recorder\test\player'
	$stages = 'setup', 'perspective'
	Run $ctl start (Join-Path $dir 'player.dme') --name $session --visible
	try {
		foreach ($stage in $stages) {
			if ($stage -ne 'setup') { Run $ctl cmd $stage --name $session }
			Run $ctl wait "PLAYER $stage" --name $session --from-start
			Run $ctl shot -o (Join-Path $out "player_${stage}_dreamseeker.png") --name $session
		}
		Run $ctl cmd finish --name $session
		Run $ctl wait 'PLAYER stopped' --name $session
	}
	finally {
		& $ctl stop --name $session
	}
	# the world records with a ckey key, so the file names its one player by alias
	$ckey = 'anon1'
	# each stage's tick: half a second after its marker, before the next stage. The page
	# shows the first tick for one the file does not have, so this stays well inside it
	$ticks = @{}
	$seq = 0
	foreach ($line in (cargo run -q -p replay-dump -- records (Join-Path $dir 'player.replay') 2>$null)) {
		if ($line -match '^Tick \{ seq: (\d+)') { $seq = [int]$Matches[1] }
		elseif ($line -match '^Marker "(\w+)"') { $ticks[$Matches[1]] = $seq + 10 }
	}
	$playerUrl = '/crates/replay-recorder/test/player'
	if ($Native) {
		foreach ($stage in $stages) {
			Run $nativeExe (Join-Path $dir 'player.replay') --still (Join-Path $out "player_${stage}_native.png") --follow $ckey --rect 0,0,8,6 --tick $ticks[$stage]
		}
		Write-Host "pictures in $out"
		exit 0
	}
	Serve {
		foreach ($stage in $stages) {
			$url = "http://127.0.0.1:$port/tools/replay-viewer/index.html?still&follow=$ckey&rect=0,0,8,6&tick=$($ticks[$stage])&replay=$playerUrl/player.replay"
			foreach ($browser in 'edge', 'firefox') {
				Run uv run -q --no-project --with playwright==1.62.0 python -I $shot $browser $url (Join-Path $out "player_${stage}_$browser.png") 288 224
			}
		}
	}
	Write-Host "pictures in $out"
	exit 0
}
Run $ctl start (Join-Path $demo "$world.dme") --name $session
try {
	Run $ctl wait "$tag settled" --name $session --from-start
	Run $ctl shot -o (Join-Path $out 'dreamseeker.png') --name $session
	Run $ctl cmd finish --name $session
	Run $ctl wait "$tag stopped" --name $session
}
finally {
	& $ctl stop --name $session
}

$diff = Join-Path $PSScriptRoot 'diff_pictures.py'
if ($Native) {
	$picture = Join-Path $out 'native.png'
	Run $nativeExe (Join-Path $demo "$world.replay") --still $picture --tick last --rect '0,0,6,6'
	uv run -q --no-project --with pillow python -I $diff (Join-Path $out 'dreamseeker.png') $picture (Join-Path $out 'compare_native.png')
	exit $LASTEXITCODE
}

# the page fetches the recording from the demo's own folder
$demoUrl = "/crates/replay-recorder/test/$world"
$url = "http://127.0.0.1:$port/tools/replay-viewer/index.html?still&tick=last&rect=0,0,6,6&replay=$demoUrl/$world.replay"
$viewer = Join-Path $out 'viewer.png'
$firefox = Join-Path $out 'firefox.png'
Serve {
	Remove-Item -ErrorAction SilentlyContinue $viewer, $firefox
	# 1.62.0: the version whose Firefox build is already downloaded here
	Run uv run -q --no-project --with playwright==1.62.0 python -I $shot edge $url $viewer
	Run uv run -q --no-project --with playwright==1.62.0 python -I $shot firefox $url $firefox
}

$failed = 0
foreach ($browser in @(@('Edge', $viewer, 'compare.png'), @('Firefox', $firefox, 'compare_firefox.png'))) {
	Write-Host $browser[0]
	uv run -q --no-project --with pillow python -I $diff (Join-Path $out 'dreamseeker.png') $browser[1] (Join-Path $out $browser[2])
	if ($LASTEXITCODE -ne 0) { $failed = 1 }
}
exit $failed
