# Build the Yugodo Windows package: yugodo.exe plus the data it reads at run time.
#
#   powershell -ExecutionPolicy Bypass -File tools\yugodo-install\package.ps1 [-NoBuild]
#
# Output (not in git): prototype\yugodo\target\package\Yugodo-windows-x64.zip
#                      (+ .sha256 and the unpacked folder Yugodo\ for inspection)
#
# Layout inside the zip (everything at the top level, because yugodo looks for
# `models` next to the exe and for scenes / workspaces / preferences.json next
# to `models`, and for motion-assets up to four folders above `models`):
#
#   yugodo.exe
#   yugodo-mcp.exe    MCP server (stdio) for AI apps, plus `register` (src/bin/yugodo-mcp.rs)
#   models\           vroid-hairsample-female only (+ SOURCES.md); never models\private
#   scenes\
#   workspaces\default\
#   motion-assets\chatvrm-idle-loop\   (the idle clip)
#   start.ps1         start + wait for the control interface (from package-files\)
#   skill\SKILL.md    how an AI drives the engine (from skill\)
#   features\         feature-pack guide for AIs + example packs (prototype\yugodo\features)
#   VERSION.txt, README.txt
#
# Only files tracked by git are copied, so private or generated files
# (models\private, cache, preferences.json, workspaces\*\characters) never get in.
# A final check fails the build if any path in the zip contains "private".

param(
    [switch]$NoBuild,
    [string]$OutDir
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$viewer = Join-Path $repo 'prototype\yugodo'
if (-not $OutDir) { $OutDir = Join-Path $viewer 'target\package' }
$stage = Join-Path $OutDir 'Yugodo'
$zip = Join-Path $OutDir 'Yugodo-windows-x64.zip'
$exe = Join-Path $viewer 'target\release\yugodo.exe'
$mcpExe = Join-Path $viewer 'target\release\yugodo-mcp.exe'
# Relay agent for web chats (web-chat.ps1); see tools\yugodo-relay\README.md
$agentExe = Join-Path $repo 'tools\yugodo-relay\agent\target\release\yugodo-relay-agent.exe'

function Write-Step([string]$text) { Write-Host "[package] $text" }

# 1. Build
if (-not $NoBuild) {
    Write-Step 'cargo build --release (prototype\yugodo)'
    Push-Location $viewer
    try {
        & cargo build --release
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed (exit $LASTEXITCODE); fix the build or rerun with -NoBuild to package the existing exe" }
    } finally { Pop-Location }
    Write-Step 'cargo build --release (tools\yugodo-relay\agent)'
    # The crate folder itself: its target\ does not exist yet on a fresh clone.
    Push-Location (Join-Path $repo 'tools\yugodo-relay\agent')
    try {
        & cargo build --release
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed for the relay agent (exit $LASTEXITCODE)" }
    } finally { Pop-Location }
}
if (-not (Test-Path $exe)) { throw "missing $exe; build it first" }
if (-not (Test-Path $mcpExe)) { throw "missing $mcpExe; build it first (cargo build --release builds both)" }
if (-not (Test-Path $agentExe)) { throw "missing $agentExe; build it first (cargo build --release in tools\yugodo-relay\agent)" }

# 2. Fresh staging folder
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force $stage | Out-Null

# 3. Copy git-tracked data files, mapping repo paths to package paths
$map = @(
    # Release ships one character only (decided 2026-12-03): the CC0 VRoid hair sample.
    # The other models stay in the dev repo for testing.
    @{ From = 'prototype/yugodo/models/vroid-hairsample-female/'; To = 'models/vroid-hairsample-female/' },
    @{ From = 'prototype/yugodo/models/SOURCES.md';   To = 'models/SOURCES.md' },
    @{ From = 'prototype/yugodo/scenes/';             To = 'scenes/' },
    @{ From = 'prototype/yugodo/workspaces/default/'; To = 'workspaces/default/' },
    @{ From = 'prototype/motion-assets/chatvrm-idle-loop/'; To = 'motion-assets/chatvrm-idle-loop/' },
    @{ From = 'prototype/motion-assets/SOURCES.md';     To = 'motion-assets/SOURCES.md' }
)
# Scenes whose licence does not allow redistribution (see prototype/yugodo/scenes/SOURCES.md):
# shapespark-example-room has Unsplash / IKEA textures, ipoly3d-concert-stage has no licence file.
$unlicensedScenes = '^prototype/yugodo/scenes/(shapespark-example-room|ipoly3d-concert-stage)/'
$count = 0
foreach ($m in $map) {
    $listed = & git -C $repo -c core.quotepath=off ls-files -- $m.From
    if ($LASTEXITCODE -ne 0) { throw "git ls-files failed for $($m.From)" }
    foreach ($rel in $listed) {
        if (-not $rel) { continue }
        if ($rel -match '(^|/)private(/|$)') { throw "refusing to package a private file: $rel" }
        if ($rel -match $unlicensedScenes) { continue }  # kept in the dev repo for testing, not redistributable
        $src = Join-Path $repo ($rel -replace '/', '\')
        if (-not (Test-Path -LiteralPath $src -PathType Leaf)) { continue }  # deleted in the working tree
        $dstRel = $m.To + $rel.Substring($m.From.Length)
        if ($m.From -notmatch '/$') { $dstRel = $m.To }
        $dst = Join-Path $stage ($dstRel -replace '/', '\')
        New-Item -ItemType Directory -Force (Split-Path $dst) | Out-Null
        Copy-Item -LiteralPath $src -Destination $dst
        $count++
    }
}
Copy-Item -LiteralPath $exe -Destination (Join-Path $stage 'yugodo.exe')
Copy-Item -LiteralPath $mcpExe -Destination (Join-Path $stage 'yugodo-mcp.exe')
Copy-Item -LiteralPath $agentExe -Destination (Join-Path $stage 'yugodo-relay-agent.exe')
# Feature packs ("add a feature in one sentence"): the AI guide and example packs.
# Copied from the working tree (only .md / .json at the top level) so new packs
# are included before they are committed.
$featSrc = Join-Path $viewer 'features'
if (Test-Path $featSrc) {
    New-Item -ItemType Directory -Force (Join-Path $stage 'features') | Out-Null
    Get-ChildItem -LiteralPath $featSrc -File | Where-Object { $_.Extension -in '.md', '.json' } | ForEach-Object {
        Copy-Item -LiteralPath $_.FullName -Destination (Join-Path $stage 'features')
        $count++
    }
}
# start.ps1 (launch + wait for the control interface) and the AI skill
Copy-Item -Path (Join-Path $PSScriptRoot 'package-files\*') -Destination $stage -Recurse
New-Item -ItemType Directory -Force (Join-Path $stage 'skill') | Out-Null
Copy-Item -Path (Join-Path $PSScriptRoot 'skill\*') -Destination (Join-Path $stage 'skill') -Recurse
Write-Step "copied yugodo.exe, yugodo-mcp.exe, start.ps1, skill and $count data files"

# 4. VERSION.txt / README.txt
$commit = (& git -C $repo rev-parse --short HEAD).Trim()
$dirty = if ((& git -C $repo status --porcelain -- prototype/yugodo/src) ) { ' (+ uncommitted changes in prototype/yugodo/src)' } else { '' }
$exeTime = (Get-Item $exe).LastWriteTime.ToString('yyyy-MM-dd HH:mm')
# Line 2 is the version: install.ps1 reports it and yugodo-mcp compares it with the latest release.
$cargoVersion = ((Get-Content (Join-Path $repo 'prototype\yugodo\Cargo.toml') | Select-String '^version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value)
@(
    'Yugodo Windows x64 package',
    "version $cargoVersion",
    "built from commit $commit$dirty",
    "exe built $exeTime, packaged $(Get-Date -Format 'yyyy-MM-dd HH:mm')"
) | Set-Content -Encoding ASCII (Join-Path $stage 'VERSION.txt')
@(
    'Yugodo - Windows x64',
    '',
    'Start: double click yugodo.exe, or run (waits until it answers, prints JSON with pid and port):',
    '  powershell -NoProfile -ExecutionPolicy Bypass -File start.ps1',
    '',
    'skill\SKILL.md tells an AI (Claude Code, Codex) how to control the engine.',
    '',
    'yugodo-mcp.exe is an MCP server (stdio) for AI apps (Claude, ChatGPT, Codex):',
    '  yugodo-mcp.exe register     add it to the MCP settings of the AI apps installed here',
    '  yugodo-mcp.exe unregister   take it out again (--dry-run shows what would change)',
    '  yugodo-mcp.exe serve --http [--port 4210]   MCP over HTTP on 127.0.0.1 at /mcp/<token>',
    '                              (token in mcp-token.txt; file paths, close and input are off)',
    '',
    'Control interface (loopback only): http://127.0.0.1:4191/',
    '  GET /api/window  -> state; the "port" field tells which port this window took',
    '  (a second window takes 4192, and so on up to 4206).',
    '',
    'Keep models, scenes, workspaces and motion-assets next to yugodo.exe.',
    'Your own models go in models\private\ (not part of this package).'
) | Set-Content -Encoding ASCII (Join-Path $stage 'README.txt')

# 5. Zip (forward-slash entry names, no base folder)
if (Test-Path $zip) { Remove-Item -Force $zip }
Add-Type -AssemblyName System.IO.Compression.FileSystem
[System.IO.Compression.ZipFile]::CreateFromDirectory($stage, $zip, [System.IO.Compression.CompressionLevel]::Optimal, $false)

# 6. Check: no private files, the required entries are there
Add-Type -AssemblyName System.IO.Compression
$archive = [System.IO.Compression.ZipFile]::OpenRead($zip)
try {
    $names = @($archive.Entries | ForEach-Object { $_.FullName -replace '\\', '/' })
} finally { $archive.Dispose() }
$bad = @($names | Where-Object { $_ -match '(^|/)private(/|$)' })
if ($bad.Count -gt 0) { Remove-Item -Force $zip; throw "private files ended up in the zip: $($bad -join ', ')" }
foreach ($need in @('yugodo.exe', 'yugodo-mcp.exe', 'yugodo-relay-agent.exe', 'web-chat.ps1', 'start.ps1', 'skill/SKILL.md', 'features/README.md', 'features/gaming-chair.json', 'workspaces/default/workspace.json', 'motion-assets/chatvrm-idle-loop/idle_loop.vrma')) {
    if ($names -notcontains $need) { throw "zip is missing $need" }
}
$scenesBad = @($names | Where-Object { $_ -match '^scenes/(shapespark-example-room|ipoly3d-concert-stage)/' })
if ($scenesBad.Count -gt 0) { Remove-Item -Force $zip; throw "unlicensed scenes ended up in the zip: $($scenesBad -join ', ')" }
$vrms = @($names | Where-Object { $_ -like 'models/*.vrm' })
if ($vrms.Count -ne 1 -or $vrms[0] -ne 'models/vroid-hairsample-female/HairSample_Female.vrm') { throw "zip must hold only HairSample_Female.vrm, got: $($vrms -join ', ')" }

$hash = (Get-FileHash -Algorithm SHA256 $zip).Hash.ToLower()
"$hash  Yugodo-windows-x64.zip" | Set-Content -Encoding ASCII "$zip.sha256"
$mb = [math]::Round((Get-Item $zip).Length / 1MB, 1)
Write-Step "ok: $zip ($mb MB, $($names.Count) entries)"
Write-Step "sha256 $hash"
