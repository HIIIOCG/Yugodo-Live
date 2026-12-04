# Checks transparent mode on the real screen (Windows only).
#
# frame.png only shows the picture the viewer drew; whether the desktop
# shows through depends on how Windows composes the window (an opaque copy
# to the window, or the window's own system surface, showed a black box
# although frame.png was right). This script reads the screen itself:
#
#   1. Transparent mode on (control API). The screen where the window is is
#      read twice: with the viewer, and with the viewer hidden for a moment.
#      Where the picture is transparent (frame.png alpha 0) the two must be
#      the same: whatever is behind the window shows through, never black
#      (windows behind that move make some differ; -Differences marks them).
#   2. Where the picture is opaque, the screen shows the picture.
#   3. The window keeps its size and place over a few seconds of idle motion.
#   4. Transparent mode off: the normal window's 3D area on screen equals
#      frame.png (opaque, nothing shows through).
#   5. (Before 4.) The window is dragged with the middle button (test input
#      that may move the window: `window_moves`) half past each edge of the
#      desktop and back. It must stay on the desktop with a steady size, the
#      characters must keep their size and place (frame.png is the matching
#      part of the picture before), and frames must not get slower.
#   6. (Also before 4.) Left half past the top edge, transparent mode off
#      and on again; then on again from a broken normal window (nearly off
#      the desktop, as big as a screen, zoomed right in on the face): the
#      whole picture must be in the work area and shown whole, frames
#      normal, and the size as at first wherever the normal window was fine.
#   7. (Also before 4.) A long drag with each button, one move a frame
#      (GET /api/window/frames): no frame over twice the median, the turn
#      (left) or the move (middle) the same way by about the same each
#      frame, and turning leaves the window as it is.
#      -SkipEdges leaves 5, 6 and 7 out. They move the window and change the
#      view: use a test window.
#
# A magenta window that never takes the focus is put behind the viewer, so
# the saved picture shows the window over magenta where nothing else is in
# between. Nothing here touches the system mouse, keyboard or focus; the
# screen is only read. Hiding and showing the viewer does not activate it.
#
#   powershell -ExecutionPolicy Bypass -File tools\check-transparent.ps1 [-BaseUrl http://127.0.0.1:4192]
param(
    [string]$BaseUrl = "http://127.0.0.1:4191",
    [int]$Samples = 20,
    [string]$Picture = "",
    # Optional: save where the transparent part differs (red marks only).
    [string]$Differences = "",
    # Leave out step 5 (it really moves the window, through test input).
    [switch]$SkipEdges
)
$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type -ReferencedAssemblies System.Windows.Forms, System.Drawing -TypeDefinition @"
using System; using System.Drawing; using System.Runtime.InteropServices; using System.Windows.Forms;
public class CheckBackdrop : Form {
    protected override bool ShowWithoutActivation { get { return true; } }
    // WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW: never takes the focus, not on the taskbar.
    protected override CreateParams CreateParams { get { var p = base.CreateParams; p.ExStyle |= 0x08000000 | 0x80; return p; } }
}
public static class CheckWin {
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int cmd);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int w, int hh, uint flags);
    public static Bitmap Screen(int x, int y, int w, int h) {
        var bmp = new Bitmap(w, h);
        using (var g = Graphics.FromImage(bmp)) { g.CopyFromScreen(x, y, 0, 0, bmp.Size); }
        return bmp;
    }
    // Compares two screen reads and a picture with alpha (every 3rd pixel).
    // Returns: transparent pixels, of them the same in both reads, of them
    // black only with the viewer; opaque pixels, of them like the picture.
    // Where transparent pixels differ is marked red in `marks` (when given).
    public static int[] Compare(Bitmap shown, Bitmap hidden, Bitmap frame, int ox, int oy, int tolerance, Bitmap marks) {
        int clear = 0, same = 0, blackened = 0, solid = 0, like = 0;
        for (int y = 0; y < frame.Height; y += 3) {
            for (int x = 0; x < frame.Width; x += 3) {
                int sx = x + ox, sy = y + oy;
                if (sx >= shown.Width || sy >= shown.Height) continue;
                Color f = frame.GetPixel(x, y), a = shown.GetPixel(sx, sy);
                if (f.A == 0 && hidden != null) {
                    Color b = hidden.GetPixel(sx, sy);
                    clear++;
                    if (Math.Abs(a.R - b.R) <= tolerance && Math.Abs(a.G - b.G) <= tolerance && Math.Abs(a.B - b.B) <= tolerance) same++;
                    else {
                        if (a.R < 12 && a.G < 12 && a.B < 12) blackened++;
                        if (marks != null) marks.SetPixel(sx, sy, Color.Red);
                    }
                } else if (f.A == 255) {
                    solid++;
                    if (Math.Abs(a.R - f.R) <= tolerance && Math.Abs(a.G - f.G) <= tolerance && Math.Abs(a.B - f.B) <= tolerance) like++;
                }
            }
        }
        return new int[] { clear, same, blackened, solid, like };
    }
    // The same characters in two pictures, `after` showing the part of
    // `before` at (ax, ay) (every 2nd pixel where either is opaque). Returns:
    // pixels compared, of them alike (alpha and colour).
    public static int[] CompareShifted(Bitmap before, Bitmap after, int ax, int ay, int tolerance) {
        int n = 0, like = 0;
        for (int y = 0; y < after.Height; y += 2) {
            for (int x = 0; x < after.Width; x += 2) {
                int bx = x + ax, by = y + ay;
                if (bx < 0 || by < 0 || bx >= before.Width || by >= before.Height) continue;
                Color a = after.GetPixel(x, y), b = before.GetPixel(bx, by);
                if (a.A < 200 && b.A < 200) continue;
                n++;
                if (Math.Abs(a.A - b.A) <= 20 && Math.Abs(a.R - b.R) <= tolerance && Math.Abs(a.G - b.G) <= tolerance && Math.Abs(a.B - b.B) <= tolerance) like++;
            }
        }
        return new int[] { n, like };
    }
}
"@
[CheckWin]::SetProcessDPIAware() | Out-Null
if (-not $Picture) { $Picture = Join-Path $env:TEMP "yugodo-check-transparent.png" }

function Status { Invoke-RestMethod -Uri "$BaseUrl/api/window" }
$failed = 0
function Report([bool]$ok, [string]$what, [string]$detail) {
    if ($ok) { "PASS  $what  ($detail)" } else { "FAIL  $what  ($detail)"; $script:failed++ }
}
function Percent($part, $all) { "{0:P1}" -f ($part / [math]::Max($all, 1)) }

# The viewer's window: the process that answers on this port.
$port = ([Uri]$BaseUrl).Port
$owner = (Get-NetTCPConnection -LocalPort $port -State Listen -ErrorAction SilentlyContinue | Select-Object -First 1).OwningProcess
$proc = Get-Process -Id $owner -ErrorAction SilentlyContinue
if (-not $proc -or $proc.MainWindowHandle -eq 0) { throw "no viewer window answers on $BaseUrl" }
$h = $proc.MainWindowHandle
function Rect { $r = New-Object CheckWin+RECT; [CheckWin]::GetWindowRect($h, [ref]$r) | Out-Null; $r }
function Frame {
    $file = Join-Path $env:TEMP "yugodo-check-frame.png"
    Invoke-WebRequest "$BaseUrl/api/window/frame.png" -OutFile $file -UseBasicParsing | Out-Null
    $bytes = [IO.File]::ReadAllBytes($file)
    New-Object System.Drawing.Bitmap (New-Object IO.MemoryStream (, $bytes))
}

$before = Status
Invoke-RestMethod -Method Post "$BaseUrl/api/window/transparent?on=1" | Out-Null
Invoke-RestMethod -Method Post "$BaseUrl/api/window/pin?on=1" | Out-Null
Start-Sleep -Seconds 2
$st = Status
Report ($st.ui.transparent -eq $true) "transparent mode is on" "transparent=$($st.ui.transparent) pinned=$($st.ui.pinned)"

$r = Rect
$backdrop = New-Object CheckBackdrop
$backdrop.FormBorderStyle = "None"; $backdrop.ShowInTaskbar = $false; $backdrop.StartPosition = "Manual"
$backdrop.BackColor = [System.Drawing.Color]::FromArgb(255, 0, 255)
$backdrop.Location = New-Object System.Drawing.Point(($r.L - 200), ($r.T - 200))
$backdrop.Size = New-Object System.Drawing.Size(($r.R - $r.L + 400), ($r.B - $r.T + 400))
$backdrop.Show()
try {
    [System.Windows.Forms.Application]::DoEvents()
    Start-Sleep -Milliseconds 800

    # 3. Size and place while idle.
    $rects = @()
    for ($i = 0; $i -lt $Samples; $i++) {
        $r = Rect
        $rects += "$($r.L),$($r.T) $($r.R - $r.L)x$($r.B - $r.T)"
        Start-Sleep -Milliseconds 150
    }
    $unique = @($rects | Select-Object -Unique)

    # 1 and 2. With the viewer, without it, and its picture (motion held,
    # so the picture and the screen are the same moment).
    Invoke-RestMethod -Method Post "$BaseUrl/api/window/animation?run=0" | Out-Null
    Start-Sleep -Milliseconds 500
    $r = Rect; $w = $r.R - $r.L; $hh = $r.B - $r.T
    $vp = (Status).viewport
    $frame = Frame
    $shown = [CheckWin]::Screen($r.L, $r.T, $w, $hh)
    $wide = [CheckWin]::Screen($r.L - 40, $r.T - 40, $w + 80, $hh + 80)
    $wide.Save($Picture); $wide.Dispose()
    [CheckWin]::ShowWindow($h, 0) | Out-Null          # SW_HIDE
    Start-Sleep -Milliseconds 400
    $hidden = [CheckWin]::Screen($r.L, $r.T, $w, $hh)
    [CheckWin]::ShowWindow($h, 4) | Out-Null          # SW_SHOWNOACTIVATE
    $marks = $null
    if ($Differences) { $marks = New-Object System.Drawing.Bitmap $w, $hh }
    $c = [CheckWin]::Compare($shown, $hidden, $frame, $vp[0], $vp[1], 10, $marks)
    if ($marks) { $marks.Save($Differences); $marks.Dispose() }
    $frame.Dispose(); $shown.Dispose(); $hidden.Dispose()
    Invoke-RestMethod -Method Post "$BaseUrl/api/window/animation?run=1" | Out-Null
    # Windows behind that move (another viewer, a video) differ between the
    # two reads although they show through, so this allows some difference;
    # -Differences shows where.
    Report ($c[0] -gt 0 -and $c[1] / $c[0] -gt 0.9) "what is behind shows through the transparent part" ("same as without the window: " + (Percent $c[1] $c[0]) + " of $($c[0]) samples")
    Report ($c[2] / [math]::Max($c[0], 1) -lt 0.005) "no black behind the characters" ("turned black: " + (Percent $c[2] $c[0]))
    Report ($c[3] -gt 0 -and $c[4] / $c[3] -gt 0.8) "the characters are on screen as drawn" ("like frame.png: " + (Percent $c[4] $c[3]) + " of $($c[3]) samples ")
    Report ($unique.Count -eq 1) "the window keeps its size and place while idle" (($unique | Select-Object -First 4) -join " | ")

    # 5. Dragged (middle button, injected) half past each edge of the
    # desktop and back: the window stays on the desktop, keeps its size
    # once there, the characters keep their size and place on the desktop
    # (the window's picture is the matching part of the picture before), and
    # frames take no longer than before.
    if (-not $SkipEdges) {
        Invoke-RestMethod -Method Post "$BaseUrl/api/window/animation?run=0" | Out-Null
        Start-Sleep -Milliseconds 600
        $desk = [System.Windows.Forms.Screen]::AllScreens | ForEach-Object { $_.Bounds }
        $dl = ($desk | Measure-Object -Property Left -Minimum).Minimum
        $dt = ($desk | Measure-Object -Property Top -Minimum).Minimum
        $dr = ($desk | Measure-Object -Property Right -Maximum).Maximum
        $db = ($desk | Measure-Object -Property Bottom -Maximum).Maximum
        $st = Status
        $picture0 = $st.ui.float_picture
        $r0 = Rect
        # The picture's centre on the desktop.
        $centre0 = @(($r0.L - $picture0[2] + $picture0[0] / 2), ($r0.T - $picture0[3] + $picture0[1] / 2))
        $reference = Frame
        $refAt = @($picture0[2], $picture0[3])
        $frame0 = $st.perf.frame_ms
        function DragBy([double]$dx, [double]$dy) {
            $vp = (Status).viewport
            $x = $vp[0] + $vp[2] / 2; $y = $vp[1] + $vp[3] / 2
            $events = @(
                @{ type = "window_moves"; allow = $true },
                @{ type = "drag"; from = @($x, $y); to = @(($x + $dx), ($y + $dy)); button = "middle"; steps = 24 },
                @{ type = "window_moves"; allow = $false }
            )
            $body = ConvertTo-Json -InputObject $events -Depth 5 -Compress
            Invoke-RestMethod -Method Post "$BaseUrl/api/window/input" -ContentType "application/json" -Body $body | Out-Null
            for ($i = 0; $i -lt 100; $i++) { Start-Sleep -Milliseconds 50; if ((Status).ui.input_pending -eq 0) { break } }
            Start-Sleep -Milliseconds 800
        }
        $targets = [ordered]@{
            left   = @(($dl + 80), $centre0[1])
            right  = @(($dr - 80), $centre0[1])
            top    = @($centre0[0], ($dt + 80))
            bottom = @($centre0[0], ($db - 80))
        }
        $here = $centre0
        foreach ($edge in $targets.Keys) {
            $to = $targets[$edge]
            DragBy ($to[0] - $here[0]) ($to[1] - $here[1])
            $here = $to
            $rects = @()
            for ($i = 0; $i -lt $Samples; $i++) { $r = Rect; $rects += "$($r.L),$($r.T) $($r.R - $r.L)x$($r.B - $r.T)"; Start-Sleep -Milliseconds 100 }
            $u = @($rects | Select-Object -Unique)
            $r = Rect
            $st = Status
            $p = $st.ui.float_picture
            $inside = $r.L -gt $dl - 64 -and $r.T -gt $dt - 64 -and $r.R -lt $dr + 64 -and $r.B -lt $db + 64
            Report ($u.Count -eq 1 -and $inside) "dragged to the $edge edge: the window stays on the desktop (within one 64-pixel step) and keeps its size" (($u | Select-Object -First 3) -join " | ")
            $centre = @(($r.L - $p[2] + $p[0] / 2), ($r.T - $p[3] + $p[1] / 2))
            $moved = [math]::Abs($centre[0] - $to[0]) + [math]::Abs($centre[1] - $to[1])
            Report ($p[0] -eq $picture0[0] -and $p[1] -eq $picture0[1] -and $moved -le 2) "dragged to the $edge edge: the characters keep their size and follow the drag" ("picture $($p[0])x$($p[1]) (was $($picture0[0])x$($picture0[1])), centre off by $moved px")
            $after = Frame
            $c = [CheckWin]::CompareShifted($reference, $after, $p[2] - $refAt[0], $p[3] - $refAt[1], 12)
            $after.Dispose()
            Report ($c[0] -gt 0 -and $c[1] / $c[0] -gt 0.95) "dragged to the $edge edge: the window shows the same characters, same size" ("like before: " + (Percent $c[1] $c[0]) + " of $($c[0]) samples")
            $ms = $st.perf.frame_ms
            Report ($ms -le [math]::Max($frame0 * 1.5, $frame0 + 4)) "dragged to the $edge edge: frame time" ("$ms ms (before $frame0 ms)")
        }
        DragBy ($centre0[0] - $here[0]) ($centre0[1] - $here[1])
        $r = Rect
        # (The centre is a half pixel for an odd size: one pixel either way.)
        $off = [math]::Abs($r.L - $r0.L) + [math]::Abs($r.T - $r0.T)
        Report ($off -le 1 -and ($r.R - $r.L) -eq ($r0.R - $r0.L) -and ($r.B - $r.T) -eq ($r0.B - $r0.T)) "dragged back: the window is where it was" ("$($r.L),$($r.T) $($r.R - $r.L)x$($r.B - $r.T) (was $($r0.L),$($r0.T) $($r0.R - $r0.L)x$($r0.B - $r0.T))")
        $reference.Dispose()

        # Characters made bigger than the screen (wheel): the window stops
        # at the desktop's edges instead of growing past them.
        $vp = (Status).viewport
        $wheel = @(@{ type = "move"; x = $vp[0] + $vp[2] / 2; y = $vp[1] + $vp[3] / 2 }, @{ type = "wheel"; notches = 14 })
        Invoke-RestMethod -Method Post "$BaseUrl/api/window/input" -ContentType "application/json" -Body (ConvertTo-Json -InputObject $wheel -Compress) | Out-Null
        Start-Sleep -Seconds 2
        $rects = @()
        for ($i = 0; $i -lt $Samples; $i++) { $r = Rect; $rects += "$($r.L),$($r.T) $($r.R - $r.L)x$($r.B - $r.T)"; Start-Sleep -Milliseconds 100 }
        $u = @($rects | Select-Object -Unique)
        $r = Rect; $st = Status; $p = $st.ui.float_picture
        $inside = $r.L -gt $dl - 64 -and $r.T -gt $dt - 64 -and $r.R -lt $dr + 64 -and $r.B -lt $db + 64
        Report ($u.Count -eq 1 -and $inside -and $p[1] -gt ($db - $dt)) "characters bigger than the screen: the window stays on the desktop (within one 64-pixel step)" ("picture $($p[0])x$($p[1]), window $(($u | Select-Object -First 3) -join ' | '), $($st.perf.frame_ms) ms")
        $wheel[1].notches = -14
        Invoke-RestMethod -Method Post "$BaseUrl/api/window/input" -ContentType "application/json" -Body (ConvertTo-Json -InputObject $wheel -Compress) | Out-Null
        Start-Sleep -Seconds 1

        # 6. Transparent mode starts from where it last ended (the normal
        # window is put there). Never a broken start: left half past the top
        # edge, then off and on again; and from a broken normal window (off
        # the desktop, zoomed right in). Each time the whole picture must be
        # in the work area, shown whole, and frames normal; in the first case
        # also the same size as before.
        function Restart-Transparent {
            Invoke-RestMethod -Method Post "$BaseUrl/api/window/transparent?on=0" | Out-Null
            Start-Sleep -Seconds 1
            if ($args.Count -gt 0) { & $args[0] }
            Invoke-RestMethod -Method Post "$BaseUrl/api/window/transparent?on=1" | Out-Null
            Start-Sleep -Seconds 2
            $rects = @()
            for ($i = 0; $i -lt 10; $i++) { $r = Rect; $rects += "$($r.L),$($r.T) $($r.R - $r.L)x$($r.B - $r.T)"; Start-Sleep -Milliseconds 100 }
            $r = Rect; $st = Status
            $work = [System.Windows.Forms.Screen]::FromRectangle((New-Object System.Drawing.Rectangle $r.L, $r.T, ($r.R - $r.L), ($r.B - $r.T))).WorkingArea
            [pscustomobject]@{
                Steady = @($rects | Select-Object -Unique).Count -eq 1
                Inside = $r.L -ge $work.Left -and $r.T -ge $work.Top -and $r.R -le $work.Right -and $r.B -le $work.Bottom
                Whole = $st.ui.float_picture[2] -eq 0 -and $st.ui.float_picture[3] -eq 0 -and ($r.R - $r.L) -eq $st.ui.float_picture[0] -and ($r.B - $r.T) -eq $st.ui.float_picture[1]
                Picture = $st.ui.float_picture
                Rect = "$($r.L),$($r.T) $($r.R - $r.L)x$($r.B - $r.T) in work area $($work.Left),$($work.Top) $($work.Width)x$($work.Height)"
                Ms = $st.perf.frame_ms
            }
        }
        $r = Rect; $p = (Status).ui.float_picture
        $mid = @(($r.L - $p[2] + $p[0] / 2), ($r.T - $p[3] + $p[1] / 2))
        DragBy 0 (($dt + 40) - $mid[1])
        $s = Restart-Transparent
        Report ($s.Steady -and $s.Inside -and $s.Whole -and $s.Picture[0] -eq $picture0[0] -and $s.Picture[1] -eq $picture0[1]) "left at the top edge, on again: whole, on the work area, same size" ("$($s.Rect), picture $($s.Picture -join ',') (was $($picture0[0])x$($picture0[1]))")
        Report ($s.Ms -le [math]::Max($frame0 * 1.5, $frame0 + 4)) "left at the top edge, on again: frame time" ("$($s.Ms) ms (before $frame0 ms)")
        # A broken normal window: nearly off the desktop, the view zoomed
        # right in on the face, the window made as big as a screen.
        $normal = $null
        $s = Restart-Transparent {
            $script:normal = Rect
            Invoke-RestMethod -Method Post "$BaseUrl/api/window/view?preset=face&dist=0.2" | Out-Null
            [CheckWin]::SetWindowPos($h, [IntPtr]::Zero, ($dl - 3000), ($dt - 2500), 3600, 2000, 0x14) | Out-Null
            Start-Sleep -Seconds 1
        }
        Report ($s.Steady -and $s.Inside -and $s.Whole) "from a broken normal window: whole, on the work area" ("$($s.Rect), picture $($s.Picture -join ',')")
        Report ($s.Ms -le [math]::Max($frame0 * 1.5, $frame0 + 4)) "from a broken normal window: frame time" ("$($s.Ms) ms (before $frame0 ms)")
        $s = Restart-Transparent {
            Invoke-RestMethod -Method Post "$BaseUrl/api/window/view?reset=1&preset=body" | Out-Null
            [CheckWin]::SetWindowPos($h, [IntPtr]::Zero, $script:normal.L, $script:normal.T, ($script:normal.R - $script:normal.L), ($script:normal.B - $script:normal.T), 0x14) | Out-Null
            Start-Sleep -Seconds 1
        }
        Report ($s.Steady -and $s.Inside -and $s.Whole -and $s.Picture[0] -eq $picture0[0] -and $s.Picture[1] -eq $picture0[1]) "normal window put right again: same size as at first" ("$($s.Rect), picture $($s.Picture -join ',')")

        # 7. Long drags, one move a frame (GET /api/window/frames has each
        # frame): left turns the view, right opens the menu, middle moves the
        # window. No frame may take more than twice the median, the turn or
        # the move must go the same way by about the same each frame, and
        # turning must not change the window.
        Invoke-RestMethod -Method Post "$BaseUrl/api/window/animation?run=0" | Out-Null
        Start-Sleep -Milliseconds 500
        foreach ($button in @("left", "right", "middle")) {
            $since = (@((Invoke-RestMethod "$BaseUrl/api/window/frames").frames) | Select-Object -Last 1).t_ms
            $vp = (Status).viewport
            $x = $vp[0] + $vp[2] / 2; $y = $vp[1] + $vp[3] / 2
            $events = @(@{ type = "window_moves"; allow = $true }, @{ type = "drag"; from = @($x, $y); to = @(($x + 600), ($y + 90)); button = $button; steps = 120 }, @{ type = "window_moves"; allow = $false })
            Invoke-RestMethod -Method Post "$BaseUrl/api/window/input" -ContentType "application/json" -Body (ConvertTo-Json -InputObject $events -Depth 5 -Compress) | Out-Null
            for ($i = 0; $i -lt 100; $i++) { Start-Sleep -Milliseconds 50; if ((Status).ui.input_pending -eq 0) { break } }
            Start-Sleep -Milliseconds 300
            $all = @((Invoke-RestMethod "$BaseUrl/api/window/frames").frames | Where-Object { $_.t_ms -gt $since })
            # The frames of the drag (a right drag only opens the menu, so
            # for it the frames while the moves were carried out).
            $drag = @($all | Where-Object { $_.dragging })
            $during = if ($button -eq "right") { @($all | Select-Object -Skip 4 | Select-Object -First 110) } else { @($drag | Select-Object -Skip 1) }
            $dts = @($during | ForEach-Object { $_.dt_ms } | Sort-Object)
            $median = $dts[[int]($dts.Count / 2)]
            $slow = @($dts | Where-Object { $_ -gt 2 * $median })
            Report ($dts.Count -ge 100 -and $slow.Count -eq 0) "$button drag: no frame over twice the median" ("$($dts.Count) frames, median $([math]::Round($median, 2)) ms, longest $([math]::Round(($dts | Measure-Object -Maximum).Maximum, 2)) ms, $($slow.Count) over")
            if ($button -eq "left") {
                $steps = @(); for ($i = 1; $i -lt $drag.Count; $i++) { $d = $drag[$i].yaw - $drag[$i - 1].yaw; if ($d -gt 180) { $d -= 360 }; if ($d -lt -180) { $d += 360 }; $steps += $d }
                $what = "turn"
            } elseif ($button -eq "middle") {
                $steps = @(); for ($i = 1; $i -lt $drag.Count; $i++) { $steps += $drag[$i].centre[0] - $drag[$i - 1].centre[0] }
                $what = "move"
            } else { $steps = @() }
            if ($steps.Count) {
                $moving = @($steps | Where-Object { $_ -ne 0 })
                $typical = (@($moving | ForEach-Object { [math]::Abs($_) } | Sort-Object))[[int]($moving.Count / 2)]
                $sameWay = @($moving | Where-Object { [math]::Sign($_) -ne [math]::Sign($moving[0]) }).Count -eq 0
                $even = @($moving | Where-Object { [math]::Abs($_) -gt 1.6 * $typical -or [math]::Abs($_) -lt 0.4 * $typical }).Count
                Report ($moving.Count -ge 100 -and $sameWay -and $even -eq 0) "$button drag: the $what is smooth" ("$($moving.Count) steps of about $([math]::Round($typical, 2)), uneven $even, same way $sameWay")
            }
            if ($button -eq "left") {
                $rects = @($drag | ForEach-Object { $_.window -join ',' } | Select-Object -Unique)
                Report ($rects.Count -eq 1) "left drag: turning does not change the window" (($rects | Select-Object -First 3) -join ' | ')
            }
            if ($button -eq "right") {
                # Close the menu it opened (a click beside it, on nothing).
                Invoke-RestMethod -Method Post "$BaseUrl/api/window/input" -ContentType "application/json" -Body '[{"type":"key","key":"Escape"},{"type":"click","x":2,"y":2}]' | Out-Null
                Start-Sleep -Milliseconds 500
            }
            if ($button -eq "middle") { DragBy -600 -90 }
        }
        Invoke-RestMethod -Method Post "$BaseUrl/api/window/view?reset=1&preset=body" | Out-Null
        Invoke-RestMethod -Method Post "$BaseUrl/api/window/animation?run=1" | Out-Null
        Invoke-RestMethod -Method Post "$BaseUrl/api/window/animation?run=1" | Out-Null
    }

    # 4. The normal window: its 3D area on screen is the picture, opaque.
    Invoke-RestMethod -Method Post "$BaseUrl/api/window/transparent?on=0" | Out-Null
    Start-Sleep -Seconds 1
    [System.Windows.Forms.Application]::DoEvents()
    $st = Status
    Report ($st.ui.transparent -eq $false) "transparent mode is off again" "transparent=$($st.ui.transparent)"
    $r = Rect
    $frame = Frame
    $shown = [CheckWin]::Screen($r.L, $r.T, $r.R - $r.L, $r.B - $r.T)
    $c = [CheckWin]::Compare($shown, $null, $frame, $st.viewport[0], $st.viewport[1], 10, $null)
    $frame.Dispose(); $shown.Dispose()
    Report ($c[3] -gt 0 -and $c[4] / $c[3] -gt 0.95) "the normal window is opaque" ("like frame.png: " + (Percent $c[4] $c[3]) + " of $($c[3]) samples")
} finally {
    [CheckWin]::ShowWindow($h, 4) | Out-Null
    $backdrop.Close()
    Invoke-RestMethod -Method Post "$BaseUrl/api/window/animation?run=1" | Out-Null
    Invoke-RestMethod -Method Post "$BaseUrl/api/window/transparent?on=0" | Out-Null
    if (-not $before.ui.pinned) { Invoke-RestMethod -Method Post "$BaseUrl/api/window/pin?on=0" | Out-Null }
}
"picture: $Picture"
if ($failed -eq 0) { "ALL CHECKS PASSED" } else { "$failed CHECK(S) FAILED"; exit 1 }
