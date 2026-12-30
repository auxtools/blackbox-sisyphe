# Draws one tick of a recording with the native viewer's --still and with the browser
# viewer in headless Edge, and compares the two pictures. The browser is the only reference
# for plane masters, relays, render targets, KEEP_TOGETHER and filters on a real round.
#
#   pwsh -File crates/replay-native/compare.ps1 <recording> <tick> <x0,y0,x1,y1> [-Follow ckey] [-Z level] [-Ms n] [-SheetLimit] [-Maptext]
#
# Both draw the same subset: no particles (the page draws none, so --no-particles), and no
# maptext (?maptext=0, --no-maptext) unless -Maptext. The two
# draw text with different rasterizers, so -Maptext is for a game's pixel fonts, which both
# draw without smoothing; text in the default font will differ. Without -Follow, both draw
# through the borrowed player's own plane masters (?cube= and --player-planes): the page's
# built-in planes are not kept up to date with the games' own. A pixel counts as different only past 16 of 255 in some channel,
# seeker's own rule for two renderers. Exits non-zero on any difference. It also exits
# non-zero when the page's shader failed to compile (the page then draws the picture without
# that filter and would match a viewer that draws none), or when the two viewers' notes about
# filters they skipped differ.
# Pictures end up in tools/replay-viewer/out/. Needs pwsh 7, uv and python; the WebAssembly
# has to be built (tools/replay-viewer/build.ps1).
param(
	[Parameter(Mandatory)][string]$Recording,
	[Parameter(Mandatory)][int]$Tick,
	[Parameter(Mandatory)][string]$Rect,
	[string]$Follow,
	[int]$Z = 0,
	[int]$Tolerance = 16,
	# milliseconds into the tick, for what animate() moves
	[int]$Ms = 0,
	# leave out the icons the page leaves out, a sheet over 4096 px
	[switch]$SheetLimit,
	# draw maptext on both sides
	[switch]$Maptext
)
$ErrorActionPreference = 'Stop'
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$viewer = Join-Path $repoRoot 'tools\replay-viewer'
$out = Join-Path $viewer 'out'
$port = 8766
New-Item -ItemType Directory -Force $out | Out-Null

function Run {
	& $args[0] $args[1..($args.Count - 1)]
	if ($LASTEXITCODE -ne 0) { throw "$($args -join ' ') exited $LASTEXITCODE" }
}

# the notes about filters, with their counts cut off: the two viewers have to skip the same ones
function Filter-Notes($lines) {
	$lines | ForEach-Object { $_ -replace '^note: ', '' -replace ' \(x\d+\)$', '' } | Where-Object { $_ -match '\bfilter' } | Sort-Object -Unique
}

Push-Location $PSScriptRoot
try { Run cargo build --release }
finally { Pop-Location }
$exe = Join-Path $PSScriptRoot 'target\x86_64-pc-windows-msvc\release\replay-native.exe'

# the page fetches the recording from under the server's root: one from elsewhere gets a
# hard link there, which copies nothing
$full = (Resolve-Path $Recording).Path
if (-not $full.StartsWith($repoRoot, [StringComparison]::OrdinalIgnoreCase)) {
	$linked = Join-Path $repoRoot "target\compare\$(Split-Path $full -Leaf)"
	New-Item -ItemType Directory -Force (Split-Path $linked) | Out-Null
	if (-not (Test-Path $linked)) { New-Item -ItemType HardLink -Path $linked -Target $full | Out-Null }
	$full = $linked
}
$url = '/' + $full.Substring($repoRoot.Length + 1).Replace('\', '/')

$name = "compare_$($Tick)_$($Rect.Replace(',', '-'))$(if ($Follow) { "_$Follow" })$(if ($Ms) { "_ms$Ms" })$(if ($Maptext) { '_maptext' })"
$native = Join-Path $out "$name.native.png"
$browser = Join-Path $out "$name.edge.png"

$nativeArgs = @($full, '--still', $native, '--tick', $Tick, '--rect', $Rect, '--z', $Z)
$nativeArgs += if ($Follow) { @('--follow', $Follow) } else { @('--player-planes') }
if ($Ms) { $nativeArgs += @('--ms', $Ms) }
if ($SheetLimit) { $nativeArgs += '--browser-sheet-limit' }
if (-not $Maptext) { $nativeArgs += '--no-maptext' }
# the page draws no particles
$nativeArgs += '--no-particles'
$nativeLog = & $exe @nativeArgs 2>&1 | ForEach-Object { "$_" }
if ($LASTEXITCODE -ne 0) { throw "$exe exited $LASTEXITCODE" }
$nativeLog | Write-Host

$query = "still&tick=$Tick&rect=$Rect&z=$Z&replay=$url"
if (-not $Maptext) { $query += '&maptext=0' }
if ($Ms) { $query += "&ms=$Ms" }
$query += if ($Follow) { "&follow=$Follow" } else { '&cube=' }
$x0, $y0, $x1, $y1 = $Rect.Split(',') | ForEach-Object { [int]$_ }
$width = ($x1 - $x0 + 1) * 32
$height = ($y1 - $y0 + 1) * 32

$server = Start-Process python -ArgumentList '-I', (Join-Path $viewer 'serve.py'), $repoRoot, $port -PassThru -WindowStyle Hidden
try {
	for ($try = 0; $try -lt 50; $try++) {
		try { Invoke-WebRequest "http://127.0.0.1:$port/tools/replay-viewer/index.html" -UseBasicParsing | Out-Null; break }
		catch { Start-Sleep -Milliseconds 100 }
	}
	$pageLog = Run uv run -q --no-project --with playwright==1.62.0 python -I (Join-Path $viewer 'browser_shot.py') edge "http://127.0.0.1:$port/tools/replay-viewer/index.html?$query" $browser $width $height
}
finally {
	Stop-Process -Id $server.Id
}

uv run -q --no-project --with pillow python -I (Join-Path $viewer 'diff_pictures.py') $browser $native (Join-Path $out "$name.compare.png") --tolerance $Tolerance
$same = $LASTEXITCODE
$differ = Compare-Object @(Filter-Notes $pageLog) @(Filter-Notes $nativeLog)
if ($differ) {
	Write-Host "the viewers skip different filters (<= page only, => native only):"
	$differ | ForEach-Object { Write-Host "$($_.SideIndicator) $($_.InputObject)" }
	exit 1
}
exit $same
