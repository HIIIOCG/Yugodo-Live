# Yugodo one-line installer (the deterministic version of install.md).
#
# The recommended way for everyone, including AI assistants that can run commands:
#
#   irm https://raw.githubusercontent.com/HIIIOCG/Yugodo-Live/main/install.ps1 | iex
#
# Local test (this file is UTF-8 without BOM, made for `irm | iex`; Windows
# PowerShell 5.1 misreads it with -File, and a BOM breaks iex):
#
#   Get-Content -Raw -Encoding UTF8 .\install.ps1 | iex
#
# What it does, with no questions asked:
#   1. checks 64-bit Windows 10/11
#   2. downloads the release zip (+ .sha256) and checks it
#   3. unpacks into %LOCALAPPDATA%\Yugodo (keeps models\private, preferences)
#      and writes install-language.txt (zh-TW or en, the same choice as the
#      summary): the window's tutorial starts in that language, while the
#      interface itself still starts in English.
#      When run from inside a packaged app that virtualizes AppData (for
#      example an AI inside the Claude desktop app from the Microsoft Store),
#      files written there only exist inside that app; then it installs to
#      %USERPROFILE%\Yugodo instead. An existing %USERPROFILE%\Yugodo is reused.
#   4. copies the skill to ~\.claude\skills\yugodo, ~\.codex\skills\yugodo and
#      ~\.gemini\skills\yugodo (Gemini CLI's user skills folder) when those exist
#   5. `yugodo-mcp.exe register`: writes the MCP entry for Claude desktop,
#      Codex / ChatGPT desktop, Claude Code and Gemini CLI when installed (backs up first)
#   6. opens the window (start.ps1, no focus stealing) unless one from this
#      install is already open
#   7. prints a summary (Chinese on a Chinese Windows, English otherwise) and
#      one line `YUGODO_RESULT {json}` written straight to stdout, never wrapped
# Nothing needs administrator rights. It never closes a running Yugodo or AI app:
# when something is in the way it says what the user should do and stops.
#
# Settings (environment variables): YUGODO_PACKAGE (zip path or URL),
# YUGODO_HOME (install folder), YUGODO_MCP=0 (skip MCP), YUGODO_NO_OPEN=1
# (do not open the window), YUGODO_SKILL_DIR (one skill folder instead),
# YUGODO_LANG=zh|en (summary language).
#
# Everything runs inside a script block and ends with `return`, never `exit`:
# under `iex`, exit would close the user's PowerShell window.

& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'   # Invoke-WebRequest is very slow with the progress bar in 5.1
    $releaseUrl = 'https://github.com/HIIIOCG/Yugodo-Live/releases/latest/download/Yugodo-windows-x64.zip'
    $result = [ordered]@{ ok = $false; home = $null; version = $null; mcp = @(); window = $null; skills = @(); notes = @() }

    $zh = if ($env:YUGODO_LANG) { $env:YUGODO_LANG -like 'zh*' } else { ((Get-UICulture).Name -like 'zh*') -or ((Get-Culture).Name -like 'zh*') }
    function L([string]$chinese, [string]$english) { if ($zh) { $chinese } else { $english } }
    function Say([string]$text) { Write-Host "[Yugodo] $text" }
    function Finish([string]$why) {
        if ($why) { $result.error = $why; Write-Host ''; Write-Host ('[Yugodo] ' + (L '沒有裝完：' 'Not finished: ') + $why) -ForegroundColor Yellow }
        Write-Host ''
        # Straight to stdout: Write-Host output collected through Out-String is
        # wrapped at the console width, which breaks one-line JSON parsing.
        [Console]::Out.WriteLine('YUGODO_RESULT ' + ($result | ConvertTo-Json -Compress -Depth 6))
    }

    # 1. Environment ------------------------------------------------------------
    if (-not [Environment]::Is64BitOperatingSystem -or [Environment]::OSVersion.Version.Major -lt 10) {
        return Finish (L '目前只支援 64 位元的 Windows 10 或 11（Mac 版還在做）。' 'Only 64-bit Windows 10 or 11 is supported for now (a Mac version is in the works).')
    }
    # Is AppData virtualized for this process? Packaged (MSIX) apps such as the
    # Claude desktop app redirect AppData writes of everything they start into
    # %LOCALAPPDATA%\Packages\<app>\LocalCache. Asking Windows for a package
    # identity does not catch it (the child has none), so write a probe and look.
    $virtualized = $false
    try {
        $probeName = 'yugodo-probe-' + [guid]::NewGuid().ToString('N')
        $probe = Join-Path $env:LOCALAPPDATA $probeName
        New-Item -ItemType Directory -Force $probe | Out-Null
        $virtualized = [bool](Get-ChildItem (Join-Path $env:LOCALAPPDATA 'Packages') -Directory -ErrorAction SilentlyContinue |
            Where-Object { Test-Path (Join-Path $_.FullName "LocalCache\Local\$probeName") } | Select-Object -First 1)
        Remove-Item -LiteralPath $probe -Force -ErrorAction SilentlyContinue
    } catch {}
    $localDest = Join-Path $env:LOCALAPPDATA 'Yugodo'
    $userDest = Join-Path $env:USERPROFILE 'Yugodo'
    $dest = if ($env:YUGODO_HOME) { $env:YUGODO_HOME }
        elseif (Test-Path (Join-Path $userDest 'yugodo.exe')) { $userDest }
        elseif ($virtualized) { $userDest }
        else { $localDest }
    if ($virtualized -and -not $env:YUGODO_HOME) {
        $result.notes += "AppData is virtualized for this process (packaged app); installed to $dest so it is visible outside that app"
    }
    $result.home = $dest
    Say ((L '安裝位置：' 'Install folder: ') + $dest)

    # Something from this install still running? Then the files cannot be replaced.
    # vrm-view: the window's file name in older packages.
    $busy = @(Get-Process yugodo, vrm-view, yugodo-mcp -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -and $_.Path.StartsWith($dest, [StringComparison]::OrdinalIgnoreCase) })
    $windowRunning = [bool]($busy | Where-Object { $_.ProcessName -in 'yugodo', 'vrm-view' })

    # 2. Download and check -------------------------------------------------------
    $pkg = if ($env:YUGODO_PACKAGE) { $env:YUGODO_PACKAGE } else { $releaseUrl }
    $work = Join-Path $env:TEMP ('yugodo-install-' + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Force $work | Out-Null
    try {
        if ($pkg -match '^https?://') {
            [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
            $zip = Join-Path $work 'Yugodo-windows-x64.zip'
            Say (L '下載中（約 14 MB）…' 'Downloading (about 14 MB)...')
            try { Invoke-WebRequest -UseBasicParsing $pkg -OutFile $zip } catch {
                return Finish ((L '下載失敗：' 'Download failed: ') + $_.Exception.Message + (L '。請確認網路，或稍後再試。' '. Check the internet connection, or try again later.'))
            }
            try { Invoke-WebRequest -UseBasicParsing "$pkg.sha256" -OutFile "$zip.sha256" } catch {
                return Finish (L '找不到安裝檔的檢查碼（.sha256），為了安全沒有安裝。' 'The checksum (.sha256) for the package is missing, so nothing was installed, to be safe.')
            }
        } else {
            if (-not (Test-Path -LiteralPath $pkg)) { return Finish ((L '找不到安裝檔：' 'Package not found: ') + $pkg) }
            $zip = (Resolve-Path -LiteralPath $pkg).Path
        }
        $sha = "$zip.sha256"
        if (Test-Path -LiteralPath $sha) {
            $want = ((Get-Content -LiteralPath $sha -TotalCount 1) -split '\s+')[0].ToLower()
            $got = (Get-FileHash -Algorithm SHA256 -LiteralPath $zip).Hash.ToLower()
            if ($want -ne $got) { return Finish (L '安裝檔的檢查碼不對（檔案壞了或被換過），沒有安裝。請再試一次。' 'The package checksum does not match (damaged or replaced), so nothing was installed. Please try again.') }
            Say (L '檢查碼正確' 'Checksum OK')
        } else {
            $result.notes += 'no .sha256 next to the local package; not checked'
        }

        # 3. Unpack -------------------------------------------------------------------
        # The same build already installed (pasted twice)? Then nothing to replace,
        # even with the window open.
        $versionFile = Join-Path $dest 'VERSION.txt'
        $zipVersion = $null
        try {
            Add-Type -AssemblyName System.IO.Compression.FileSystem
            $archive = [IO.Compression.ZipFile]::OpenRead($zip)
            try {
                $entry = $archive.GetEntry('VERSION.txt')
                if ($entry) { $r = New-Object IO.StreamReader($entry.Open()); $zipVersion = $r.ReadToEnd(); $r.Close() }
            } finally { $archive.Dispose() }
        } catch {}
        $sameBuild = $zipVersion -and (Test-Path $versionFile) -and (Test-Path (Join-Path $dest 'yugodo-mcp.exe')) -and
            (((Get-Content -Raw $versionFile) -replace '\s+$', '') -eq ($zipVersion -replace '\s+$', ''))
        if ($windowRunning -and -not $sameBuild) {
            return Finish (L '舊版 Yugodo 視窗還開著。請在視窗裡按 Ctrl+S 存檔、關掉視窗，再貼一次同一行指令。' 'An older Yugodo window is still open. Press Ctrl+S in it to save, close it, then paste the same line again.')
        }
        foreach ($p in @($busy | Where-Object { $_.ProcessName -eq 'yugodo-mcp' })) {
            if ($sameBuild) { break }
            # An AI app is using the old MCP server. A running exe can be renamed
            # (not overwritten), so move it aside; the app keeps the old copy until restarted.
            $old = Join-Path $dest 'yugodo-mcp.exe'
            if (Test-Path $old) {
                $aside = "$old.old-$(Get-Date -Format 'yyyyMMddHHmmss')"
                try { Move-Item -LiteralPath $old -Destination $aside -Force; $result.notes += "old yugodo-mcp.exe moved to $aside" } catch {
                    return Finish (L '有 AI App 正在使用舊版的 Yugodo 連線程式。請完全結束 Claude／ChatGPT／Codex／Gemini CLI 等 App，再貼一次同一行指令。' 'An AI app is using the old Yugodo connector. Fully quit Claude / ChatGPT / Codex / Gemini CLI, then paste the same line again.')
                }
            }
            break
        }
        if ($sameBuild) {
            Say (L '這個版本已經裝好了，不用重新解壓' 'This version is already installed; nothing to unpack')
            $result.notes += 'same build already installed; not unpacked again'
        } else {
            New-Item -ItemType Directory -Force $dest | Out-Null
            try { Expand-Archive -LiteralPath $zip -DestinationPath $dest -Force } catch {
                return Finish ((L '解壓縮失敗：' 'Unpacking failed: ') + $_.Exception.Message + (L '。如果有 Yugodo 視窗或 AI App 開著，請關掉後再貼一次。' '. If a Yugodo window or an AI app is open, close it and paste the line again.'))
            }
            # Older packages named the window vrm-view.exe: remove it so only yugodo.exe is left.
            Remove-Item -LiteralPath (Join-Path $dest 'vrm-view.exe') -Force -ErrorAction SilentlyContinue
            Say (L '已解壓' 'Unpacked')
        }
        if (Test-Path $versionFile) { $result.version = [string](Get-Content $versionFile | Select-Object -Skip 1 -First 1) }
    } finally {
        Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
    }
    # The language this install was made in, for the window's tutorial.
    try {
        [IO.File]::WriteAllText((Join-Path $dest 'install-language.txt'), $(if ($zh) { 'zh-TW' } else { 'en' }), (New-Object Text.UTF8Encoding $false))
    } catch { $result.notes += 'could not write install-language.txt: ' + $_.Exception.Message }

    # 4. Skill ----------------------------------------------------------------------
    $skillDirs = if ($env:YUGODO_SKILL_DIR) { @($env:YUGODO_SKILL_DIR) } else {
        # Gemini CLI reads Agent Skills from ~\.gemini\skills\<name>\SKILL.md, same format.
        # (gemini on PATH but never started yet: no ~\.gemini, still install for it)
        @('.claude', '.codex', '.gemini') | Where-Object { (Test-Path (Join-Path $env:USERPROFILE $_)) -or
            ($_ -eq '.gemini' -and (Get-Command gemini -ErrorAction SilentlyContinue)) } |
            ForEach-Object { Join-Path $env:USERPROFILE "$_\skills\yugodo" }
    }
    foreach ($d in $skillDirs) {
        try {
            New-Item -ItemType Directory -Force $d | Out-Null
            Copy-Item (Join-Path $dest 'skill\*') $d -Recurse -Force
            $result.skills += $d
        } catch { $result.notes += "skill not copied to ${d}: $($_.Exception.Message)" }
    }

    # 5. MCP registration -------------------------------------------------------------
    $mcpExe = Join-Path $dest 'yugodo-mcp.exe'
    if ($env:YUGODO_MCP -ne '0' -and (Test-Path $mcpExe)) {
        Say (L '把 Yugodo 登記到電腦上的 AI App…' 'Registering Yugodo with the AI apps on this PC...')
        $out = & $mcpExe register | Out-String
        try {
            $reg = $out | ConvertFrom-Json
            $result.mcp = @($reg.apps | ForEach-Object { [ordered]@{ app = $_.app; status = $_.status; error = $_.error } })
        } catch { $result.notes += "register output not understood: $out" }
    }

    # 6. Window ---------------------------------------------------------------------
    $window = $null
    foreach ($port in 4191..4206) {
        try {
            $w = Invoke-RestMethod -UseBasicParsing -TimeoutSec 1 "http://127.0.0.1:$port/api/window"
            $proc = Get-Process -Id $w.pid -ErrorAction SilentlyContinue
            if ($proc -and $proc.Path -and $proc.Path.StartsWith($dest, [StringComparison]::OrdinalIgnoreCase)) { $window = [ordered]@{ port = $port; pid = $w.pid; model = $w.model; label = $w.label; opened = $false }; break }
        } catch {}
    }
    if (-not $window -and $env:YUGODO_NO_OPEN -ne '1') {
        Say (L '開啟 Yugodo 視窗…' 'Opening the Yugodo window...')
        # Output to a file, not a pipe: the window process would inherit the pipe
        # and we would wait until the window closes.
        $startOut = Join-Path $env:TEMP ("yugodo-start-" + [guid]::NewGuid().ToString('N') + '.txt')
        # Out of sight, as an icon in the notification area: the user sees the character in the
        # chat's Yugodo panel, whose corner button (or the tray menu) shows the window.
        $env:YUGODO_START_HIDDEN = '1'
        $p = Start-Process powershell -ArgumentList '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', ('"' + (Join-Path $dest 'start.ps1') + '"') `
            -WindowStyle Hidden -PassThru -RedirectStandardOutput $startOut
        $p.WaitForExit()
        Remove-Item Env:YUGODO_START_HIDDEN -ErrorAction SilentlyContinue
        $line = Get-Content $startOut -Encoding UTF8 -ErrorAction SilentlyContinue | Where-Object { $_ -match '^\s*\{' } | Select-Object -Last 1
        Remove-Item $startOut -ErrorAction SilentlyContinue
        $s = $null; try { $s = $line | ConvertFrom-Json } catch {}
        if ($s -and $s.ok) {
            $window = [ordered]@{ port = $s.port; pid = $s.pid; model = $s.model; label = $s.label; opened = $true }
        } else {
            $result.window = $s
            $why = if ($s -and $s.error) { $s.error } else { "start.ps1: $line" }
            return Finish ((L 'Yugodo 裝好了，但視窗沒有開起來（' 'Yugodo is installed, but the window did not open (') + $why +
                (L '）。常見原因是顯示卡驅動太舊，請更新顯示卡驅動後，連按兩下 ' '). The usual cause is an old graphics driver: update it, then double-click ') + "$dest\yugodo.exe" + (L '。' '.'))
        }
    }
    $result.window = $window
    $result.ok = $true

    # 7. Summary ----------------------------------------------------------------------
    $names = @{ 'claude-desktop' = (L 'Claude 桌面 App' 'Claude desktop app'); 'codex' = (L 'Codex／ChatGPT 桌面 App' 'Codex / ChatGPT desktop app'); 'claude-code' = 'Claude Code'; 'gemini' = 'Gemini CLI' }
    Write-Host ''
    Write-Host ('[Yugodo] ' + (L '安裝完成' 'Installed')) -ForegroundColor Green
    Write-Host ('  ' + (L '位置：' 'Folder: ') + $dest)
    if ($window -and $window.opened) { Write-Host ('  ' + (L "視窗：已在背景開啟（埠 $($window.port)，角色 $($window.model)）；在聊天裡開 Yugodo 面板就看得到，按工作列右下角的 Yugodo 圖示可以顯示視窗" "Window: running in the background (port $($window.port), character $($window.model)); open the Yugodo panel in the chat to see it, or click the Yugodo icon at the right end of the taskbar to show the window")) }
    elseif ($window) { Write-Host ('  ' + (L "視窗：已開啟（埠 $($window.port)，角色 $($window.model)）" "Window: open (port $($window.port), character $($window.model))")) }
    $restart = @($result.mcp | Where-Object { $_.status -in 'added', 'updated' } | ForEach-Object { $names[$_.app] })
    $failed = @($result.mcp | Where-Object { $_.status -eq 'error' })
    if ($restart.Count) {
        Write-Host ('  ' + (L '已登記到：' 'Registered with: ') + ($restart -join (L '、' ', ')))
        Write-Host ('  ' + (L '請把這些 App「完全結束」再重新打開（Claude 桌面 App 要從右下角系統匣按 Quit），' 'Fully quit these apps and open them again (Claude desktop: right-click its tray icon, then Quit),')) -ForegroundColor Cyan
        Write-Host ('  ' + (L '然後開一個新的對話，直接說「把鏡頭拉近」「換成我的角色」就能操作 Yugodo。' 'then in a new chat just say "zoom in" or "use my character" to drive Yugodo.')) -ForegroundColor Cyan
        if ($restart -contains 'Gemini CLI') {
            Write-Host ('  ' + (L 'Gemini CLI：結束後重新執行 gemini；它問要不要信任這個資料夾時選「信任」，不然 MCP 工具不會載入。' 'Gemini CLI: quit and run gemini again; when it asks whether to trust the folder, choose trust, or the MCP tools will not load.')) -ForegroundColor Cyan
        }
    } elseif (@($result.mcp | Where-Object { $_.status -eq 'unchanged' }).Count) {
        Write-Host ('  ' + (L 'AI App 的登記本來就是最新的，不用重開。' 'The AI apps were already registered; no restart needed.'))
    } elseif ($env:YUGODO_MCP -ne '0') {
        Write-Host ('  ' + (L '沒有找到 Claude、ChatGPT、Codex 桌面 App、Claude Code 或 Gemini CLI，所以沒有登記。裝好其中一個後再貼一次這一行即可。' 'No Claude, ChatGPT, Codex desktop app, Claude Code or Gemini CLI found, so nothing was registered. Install one of them and paste this line again.'))
    }
    foreach ($f in $failed) { Write-Host ('  ' + $names[$f.app] + (L ' 登記失敗：' ' registration failed: ') + $f.error) -ForegroundColor Yellow }
    Write-Host ('  ' + (L '自己的角色檔（.vrm）放進：' 'Put your own character (.vrm) in: ') + "$dest\models\private\")
    Write-Host ('  ' + (L '之後要再開：連按兩下 ' 'To open it again later: double-click ') + "$dest\yugodo.exe")
    Write-Host ('  ' + (L '直播軟體（OBS）：加「視窗擷取」選標題結尾是「Yugodo」的視窗；要透明背景可以改用 Spout（OBS 要裝 Spout2 外掛，叫 AI 幫你開）。' 'Streaming software (OBS): add a Window Capture and pick the window whose title ends in "Yugodo"; for a transparent background use Spout instead (needs the Spout2 plugin for OBS; ask your AI to turn it on).'))
    Finish $null
}
