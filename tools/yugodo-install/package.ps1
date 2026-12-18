# Build the Yugodo Windows package: yugodo.exe plus the data it reads at run time.
#
#   powershell -ExecutionPolicy Bypass -File tools\yugodo-install\package.ps1 [-NoBuild] [-Sign]
#
# -Sign: Authenticode-sign yugodo.exe, yugodo-mcp.exe and yugodo-relay-agent.exe
#   with signtool before zipping (sha256 digest + RFC 3161 timestamp). The
#   certificate is taken from Cert:\CurrentUser\My: the one given by
#   -CertThumbprint, or else the only valid code-signing certificate with a
#   private key there. For Certum (SimplySign cloud key) SimplySign Desktop must
#   be running and logged in, or the certificate is not in the store.
#   The result is written to sign-report.txt next to the zip.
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
    [string]$OutDir,
    [switch]$Sign,
    [string]$CertThumbprint,
    [string]$TimestampUrl = 'http://time.certum.pl',
    [switch]$AllowUntrustedSigner   # tests with a self-signed certificate only
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$viewer = Join-Path $repo 'prototype\yugodo'
if (-not $OutDir) { $OutDir = Join-Path $viewer 'target\package' }
$stage = Join-Path $OutDir 'Yugodo'
$zip = Join-Path $OutDir 'Yugodo-windows-x64.zip'
# The dist profile (Cargo.toml): whole-program optimised and stripped, about 6% smaller
# yugodo.exe and 20% smaller yugodo-mcp.exe than release; takes about 4 minutes.
$exe = Join-Path $viewer 'target\dist\yugodo.exe'
$mcpExe = Join-Path $viewer 'target\dist\yugodo-mcp.exe'
# Relay agent for web chats (web-chat.ps1); see tools\yugodo-relay\README.md
$agentExe = Join-Path $repo 'tools\yugodo-relay\agent\target\release\yugodo-relay-agent.exe'

function Write-Step([string]$text) { Write-Host "[package] $text" }

function Find-SignTool {
    $cmd = Get-Command signtool.exe -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    $kits = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
    $found = Get-ChildItem -Path $kits -Filter signtool.exe -Recurse -ErrorAction SilentlyContinue |
        Where-Object { $_.DirectoryName -match '\\x64$' } | Sort-Object FullName -Descending | Select-Object -First 1
    if (-not $found) { throw 'signtool.exe not found; install the Windows SDK (Signing Tools for Desktop Apps)' }
    return $found.FullName
}

function Find-SigningCert([string]$thumb) {
    $now = Get-Date
    $all = @(Get-ChildItem Cert:\CurrentUser\My | Where-Object {
        $_.HasPrivateKey -and $_.NotBefore -le $now -and $_.NotAfter -gt $now -and
        ($_.EnhancedKeyUsageList | Where-Object { $_.ObjectId -eq '1.3.6.1.5.5.7.3.3' })
    })
    if ($thumb) {
        $t = ($thumb -replace '\s', '').ToUpper()
        $c = @($all | Where-Object { $_.Thumbprint -eq $t })
        if ($c.Count -eq 0) { throw "no valid code-signing certificate with thumbprint $t (and a private key) in Cert:\CurrentUser\My" }
        return $c[0]
    }
    if ($all.Count -eq 0) { throw 'no valid code-signing certificate with a private key in Cert:\CurrentUser\My. For Certum: start SimplySign Desktop and log in (code from the SimplySign phone app), then rerun.' }
    if ($all.Count -gt 1) { throw "several code-signing certificates in Cert:\CurrentUser\My; pick one with -CertThumbprint: $(($all | ForEach-Object { "$($_.Thumbprint) ($($_.Subject))" }) -join '; ')" }
    return $all[0]
}

# 1. Build
# This is the release package: build.rs stamps the channel into both exes
# (src/build_info.rs). release = the label "Yugodo vX.Y.Z" + release word and
# ports 4191-4206; without it a build is the development version (4250-4265).
if (-not $NoBuild) {
    Write-Step 'cargo build --profile dist (prototype\yugodo), YUGODO_CHANNEL=release'
    Push-Location $viewer
    $oldChannel = $env:YUGODO_CHANNEL
    try {
        $env:YUGODO_CHANNEL = 'release'
        & cargo build --profile dist --bin yugodo --bin yugodo-mcp
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed (exit $LASTEXITCODE); fix the build or rerun with -NoBuild to package the existing exe" }
    } finally { $env:YUGODO_CHANNEL = $oldChannel; Pop-Location }
    Write-Step 'cargo build --release (tools\yugodo-relay\agent)'
    # The crate folder itself: its target\ does not exist yet on a fresh clone.
    Push-Location (Join-Path $repo 'tools\yugodo-relay\agent')
    try {
        & cargo build --release
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed for the relay agent (exit $LASTEXITCODE)" }
    } finally { Pop-Location }
}
if (-not (Test-Path $exe)) { throw "missing $exe; build it first" }
if (-not (Test-Path $mcpExe)) { throw "missing $mcpExe; build it first (cargo build --profile dist --bin yugodo --bin yugodo-mcp)" }
if (-not (Test-Path $agentExe)) { throw "missing $agentExe; build it first (cargo build --release in tools\yugodo-relay\agent)" }
# Never ship a development or test build (also with -NoBuild).
# The label is UTF-8 (正式版); Windows PowerShell 5.1 would decode it with the
# console code page (950 on a zh-TW PC) and break the JSON.
$oldOutEnc = [Console]::OutputEncoding
try {
    [Console]::OutputEncoding = [System.Text.Encoding]::UTF8
    $identity = (& $mcpExe --identity | Out-String) | ConvertFrom-Json
} finally { [Console]::OutputEncoding = $oldOutEnc }
if ($identity.channel -ne 'release') { throw "$mcpExe is a '$($identity.channel)' build (commit $($identity.commit)); rebuild with YUGODO_CHANNEL=release (run without -NoBuild)" }
Write-Step "build: version $($identity.version), channel $($identity.channel), commit $($identity.commit)"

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
# Scenes left out of the package (they stay in the dev repo for tests):
# shapespark-example-room has Unsplash / IKEA textures and ipoly3d-concert-stage has no licence file,
# so neither may be redistributed; hubs-surrounded-lake (7.5 MB) is left out to keep the download small.
$unlicensedScenes = '^prototype/yugodo/scenes/(shapespark-example-room|ipoly3d-concert-stage|hubs-surrounded-lake)/'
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

# 3b. Authenticode signing (before VERSION.txt and the zip, so the zip holds the signed exes)
$signReport = Join-Path $OutDir 'sign-report.txt'
$toSign = @('yugodo.exe', 'yugodo-mcp.exe', 'yugodo-relay-agent.exe') | ForEach-Object { Join-Path $stage $_ }
if ($Sign) {
    $signtool = Find-SignTool
    $cert = Find-SigningCert $CertThumbprint
    Write-Step "signing with $($cert.Subject) (thumbprint $($cert.Thumbprint), valid to $($cert.NotAfter.ToString('yyyy-MM-dd')))"
    & $signtool sign /sha1 $cert.Thumbprint /s My /fd sha256 /tr $TimestampUrl /td sha256 /d 'Yugodo Live' /du 'https://github.com/HIIIOCG/Yugodo-Live' @toSign
    if ($LASTEXITCODE -ne 0) { throw "signtool sign failed (exit $LASTEXITCODE)" }
    $lines = @("signer: $($cert.Subject)", "issuer: $($cert.Issuer)", "thumbprint: $($cert.Thumbprint)", "valid to: $($cert.NotAfter.ToString('yyyy-MM-dd'))", "timestamp: $TimestampUrl", '')
    foreach ($f in $toSign) {
        $sig = Get-AuthenticodeSignature -LiteralPath $f
        $lines += "$(Split-Path -Leaf $f): $($sig.Status) ($($sig.StatusMessage)); timestamped by $(if ($sig.TimeStamperCertificate) { $sig.TimeStamperCertificate.Subject } else { 'none' })"
        if (-not $sig.SignerCertificate -or $sig.SignerCertificate.Thumbprint -ne $cert.Thumbprint) { throw "$f is not signed with $($cert.Thumbprint)" }
        if ($sig.Status -ne 'Valid' -and -not $AllowUntrustedSigner) { throw "$f signature is $($sig.Status): $($sig.StatusMessage)" }
        if (-not $sig.TimeStamperCertificate) { throw "$f has no timestamp; the signature would stop being valid when the certificate expires" }
    }
    $lines | Set-Content -Encoding ASCII $signReport
    $lines | ForEach-Object { Write-Step $_ }
} else {
    'unsigned (package.ps1 ran without -Sign)' | Set-Content -Encoding ASCII $signReport
    Write-Step 'not signed (pass -Sign to Authenticode-sign the exes)'
}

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
    'skill\SKILL.md tells an AI (Claude Code, Codex, Gemini CLI) how to control the engine.',
    '',
    'yugodo-mcp.exe is an MCP server (stdio) for AI apps (Claude, ChatGPT, Codex, Gemini CLI):',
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
# Built with Windows' own bsdtar, not .NET ZipFile: winget's archive check
# (pure_zip, run by `winget install --manifest`) rejects the zips .NET writes
# ("Archive scan detected malware"), and accepts bsdtar's. See
# docs/LOG/2026-12-08_winget-pr.md.
if (Test-Path $zip) { Remove-Item -Force $zip }
$bsdtar = Join-Path $env:SystemRoot 'System32\tar.exe'
if (-not (Test-Path $bsdtar)) { throw "Windows tar.exe not found at $bsdtar" }
$top = @(Get-ChildItem -LiteralPath $stage -Force | ForEach-Object { $_.Name })
$zipFull = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($zip)
Push-Location $stage
try {
    & $bsdtar -a -c -f $zipFull @top
    if ($LASTEXITCODE -ne 0) { throw "tar.exe failed with exit code $LASTEXITCODE" }
} finally { Pop-Location }

# 6. Check: no private files, the required entries are there
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem
$archive = [System.IO.Compression.ZipFile]::OpenRead($zipFull)
try {
    $names = @($archive.Entries | ForEach-Object { $_.FullName -replace '\\', '/' })
} finally { $archive.Dispose() }
$bad = @($names | Where-Object { $_ -match '(^|/)private(/|$)' })
if ($bad.Count -gt 0) { Remove-Item -Force $zip; throw "private files ended up in the zip: $($bad -join ', ')" }
foreach ($need in @('yugodo.exe', 'yugodo-mcp.exe', 'yugodo-relay-agent.exe', 'web-chat.ps1', 'start.ps1', 'skill/SKILL.md', 'features/README.md', 'features/QUICK.md', 'features/gaming-chair.json', 'workspaces/default/workspace.json', 'motion-assets/chatvrm-idle-loop/idle_loop.vrma')) {
    if ($names -notcontains $need) { throw "zip is missing $need" }
}
$scenesBad = @($names | Where-Object { $_ -match '^scenes/(shapespark-example-room|ipoly3d-concert-stage|hubs-surrounded-lake)/' })
if ($scenesBad.Count -gt 0) { Remove-Item -Force $zip; throw "left-out scenes ended up in the zip: $($scenesBad -join ', ')" }
$vrms = @($names | Where-Object { $_ -like 'models/*.vrm' })
if ($vrms.Count -ne 1 -or $vrms[0] -ne 'models/vroid-hairsample-female/HairSample_Female.vrm') { throw "zip must hold only HairSample_Female.vrm, got: $($vrms -join ', ')" }

$hash = (Get-FileHash -Algorithm SHA256 $zip).Hash.ToLower()
"$hash  Yugodo-windows-x64.zip" | Set-Content -Encoding ASCII "$zip.sha256"
$mb = [math]::Round((Get-Item $zip).Length / 1MB, 1)
Write-Step "ok: $zip ($mb MB, $($names.Count) entries)"
Write-Step "sha256 $hash"
