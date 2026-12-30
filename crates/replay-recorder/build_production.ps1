<#
.SYNOPSIS
	Build the replay recorder library for Windows and Linux and drop it in a
	game tree. byond-tracy is linked into it.

.DESCRIPTION
	Both recorder builds share one build ID, which every replay names in its
	header. The unstripped Linux .so and the Windows .pdb plus .dll are kept
	under dist\symbols\<build id>\, so a crash or a replay from a shipped build
	leads straight to its symbols.

	The Linux half goes through WSL, which runs build_linux.sh's Debian 12
	container.

.EXAMPLE
	pwsh -NoProfile -File build_production.ps1
	pwsh -NoProfile -File build_production.ps1 -Target Windows
#>
[CmdletBinding()]
param(
	[ValidateSet('Both', 'Windows', 'Linux')]
	[string]$Target = 'Both',

	[Parameter(Mandatory)]
	[string]$Tree
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$scriptDir = $PSScriptRoot
$repoRoot = (Resolve-Path (Join-Path $scriptDir '..\..')).Path
$buildId = [string][DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
$symbols = Join-Path $scriptDir "dist\symbols\$buildId"

function Invoke-Checked {
	param([string]$What, [scriptblock]$Body)
	& $Body
	if ($LASTEXITCODE -ne 0) {
		throw "$What failed with exit code $LASTEXITCODE"
	}
}

if (-not (Test-Path -PathType Container $Tree)) {
	throw "no game tree at $Tree"
}
Write-Host "build $buildId"

if ($Target -in 'Both', 'Windows') {
	Write-Host '=== replay_recorder.dll (i686-pc-windows-msvc) ==='
	$env:REPLAY_RECORDER_BUILD_ID = $buildId
	Push-Location $repoRoot
	try {
		Invoke-Checked 'cargo build replay-recorder' { cargo build -p replay-recorder --release }
	} finally {
		Pop-Location
		Remove-Item Env:REPLAY_RECORDER_BUILD_ID
	}

	$release = Join-Path $repoRoot 'target\i686-pc-windows-msvc\release'
	New-Item -ItemType Directory -Force $symbols | Out-Null
	Copy-Item -Force (Join-Path $release 'replay_recorder.dll'), (Join-Path $release 'replay_recorder.pdb') $symbols
	$dest = Join-Path $Tree 'replay_recorder.dll'
	Copy-Item -Force (Join-Path $release 'replay_recorder.dll') $dest
	Write-Host "-> $dest, $((Get-Item $dest).Length) bytes"
	Write-Host "symbols: $symbols"
}

if ($Target -in 'Both', 'Linux') {
	Write-Host ''
	Write-Host '=== libreplay_recorder.so (i686-unknown-linux-gnu) ==='

	# built by hand rather than with `wslpath`, which resolves this tree through
	# a Docker Desktop bind mount instead of /mnt/c
	if ($scriptDir -notmatch '^([A-Za-z]):\\(.*)$') {
		throw "cannot map $scriptDir into WSL - not a local drive path"
	}
	$wslScriptDir = "/mnt/$($Matches[1].ToLower())/$($Matches[2] -replace '\\', '/')"

	# passed inside the command, since WSL does not carry this shell's
	# environment over on its own
	Invoke-Checked 'build_linux.sh' {
		wsl -e bash -lc "cd '$wslScriptDir' && REPLAY_RECORDER_BUILD_ID=$buildId ./build_linux.sh"
	}

	$dest = Join-Path $Tree 'libreplay_recorder.so'
	Copy-Item -Force (Join-Path $scriptDir 'dist\libreplay_recorder.so') $dest
	Write-Host "-> $dest, $((Get-Item $dest).Length) bytes"
}
