# Compiles Monkestation's tgui chat styles (tgui-panel's tgchat and chat-format SCSS, dark theme)
# and chat_crimson_grid.scss, the classes only crimson-grid has, into chat.css, nested under #chat so
# they cannot touch the rest of the page, for this viewer and for crates/replay-native's chat panel
# (its web/chat.css). The chat styles are plain SCSS with no tgui imports, so this needs only sass.
# Both copies are committed; rerun this when either game's chat styles change.
#   pwsh -NoProfile -File tools/replay-viewer/build_chat_css.ps1 <Monkestation checkout>
param([Parameter(Mandatory)][string]$Game)
$ErrorActionPreference = 'Stop'
$styles = (Resolve-Path (Join-Path $Game 'tgui\packages\tgui-panel\styles')).Path -replace '\\', '/' | ForEach-Object { "file:///$_" }
$crimson = "file:///$PSScriptRoot/chat_crimson_grid.scss" -replace '\\', '/'
$entry = Join-Path ([IO.Path]::GetTempPath()) 'replay_chat_entry.scss'
Set-Content -Path $entry -Value @"
@use 'sass:meta';
#chat {
	@include meta.load-css('$styles/tgchat/chat-dark.scss');
	@include meta.load-css('$styles/chat-format/chat-dark-theme.scss');
	@include meta.load-css('$crimson');
}
"@
try {
	$out = Join-Path $PSScriptRoot 'chat.css'
	pnpm dlx sass --no-source-map --no-error-css --style=expanded $entry $out
	if ($LASTEXITCODE -ne 0) { throw "sass exited $LASTEXITCODE" }
	Copy-Item $out (Join-Path $PSScriptRoot '..\..\crates\replay-native\web\chat.css')
} finally {
	Remove-Item $entry
}
