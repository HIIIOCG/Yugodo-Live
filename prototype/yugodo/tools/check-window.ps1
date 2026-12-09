# Checks a running "yugodo window" from the outside (Windows only).
#
#   1. The 3D area of the real window equals /api/window/frame.png, pixel for
#      pixel (frame.png is the 3D area only, without the interface). Up to 16
#      pixels one level apart are allowed: a redraw of the same held frame
#      can differ that much on some GPUs (HDR, multisampled).
#   2. Test input moves the view by the expected amounts: left drag rotates,
#      right drag pans, the wheel zooms, a double click resets, input over the
#      card panel does not reach the 3D view.
#   3. The interface reacts: a card opens, the panel folds and comes back,
#      F3 cycles the overlay, Ctrl+Z / Ctrl+Y undo and redo, a drag on the top
#      bar is recognised as moving the window.
#
# All input goes through POST /api/window/input, which feeds the viewer's own
# event handling. Nothing here touches the system mouse, keyboard or focus,
# so the checks can run while someone works at the computer. Moving and
# resizing the window are only checked up to the decision ("would move"),
# because the real move belongs to the system. The picture is read with
# PrintWindow, which only copies pixels.
#
# Start the viewer first, for example without taking the focus:
#   .\target\release\yugodo.exe window --focus off
# then run:
#   powershell -ExecutionPolicy Bypass -File tools\check-window.ps1
# (add -BaseUrl http://127.0.0.1:4192 for a copy started with YUGODO_PORT).
#
# Exit code 0 when every check passes, 1 otherwise. The view and the panel are
# put back as they were; the undo history gains a few steps.

param(
    [string]$BaseUrl = "http://127.0.0.1:4250"
)

$ErrorActionPreference = "Stop"

Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;
using System.Drawing;
using System.Drawing.Imaging;
using System.IO;
using System.Runtime.InteropServices;

public static class VrmWindowCheck {
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr hWnd, out RECT r);
    [DllImport("user32.dll")] static extern bool PrintWindow(IntPtr hWnd, IntPtr hdc, uint flags);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }

    // The window's client area as shown on screen (works for GPU-presented windows).
    public static Bitmap Capture(IntPtr hwnd) {
        RECT r; GetClientRect(hwnd, out r);
        int w = r.R - r.L, h = r.B - r.T;
        if (w <= 0 || h <= 0) return null;
        var bmp = new Bitmap(w, h, PixelFormat.Format32bppArgb);
        using (var g = Graphics.FromImage(bmp)) {
            IntPtr hdc = g.GetHdc();
            bool ok = PrintWindow(hwnd, hdc, 3);
            g.ReleaseHdc(hdc);
            if (!ok) { bmp.Dispose(); return null; }
        }
        return bmp;
    }

    // Pixels whose red, green or blue differ between a region of `a` and the
    // PNG, and the largest difference of one channel; -1 when the sizes differ.
    public static long Differences(Bitmap a, int x, int y, byte[] pngBytes, out string sizes, out int largest) {
        largest = 0;
        using (var stream = new MemoryStream(pngBytes))
        using (var loaded = new Bitmap(stream))
        using (var b = loaded.Clone(new Rectangle(0, 0, loaded.Width, loaded.Height), PixelFormat.Format32bppArgb)) {
            sizes = b.Width + "x" + b.Height + " at " + x + "," + y;
            if (x + b.Width > a.Width || y + b.Height > a.Height) return -1;
            long different = 0;
            BitmapData da = a.LockBits(new Rectangle(x, y, b.Width, b.Height), ImageLockMode.ReadOnly, PixelFormat.Format32bppArgb);
            BitmapData db = b.LockBits(new Rectangle(0, 0, b.Width, b.Height), ImageLockMode.ReadOnly, PixelFormat.Format32bppArgb);
            try {
                byte[] ra = new byte[b.Width * 4], rb = new byte[b.Width * 4];
                for (int row = 0; row < b.Height; row++) {
                    Marshal.Copy(da.Scan0 + row * da.Stride, ra, 0, ra.Length);
                    Marshal.Copy(db.Scan0 + row * db.Stride, rb, 0, rb.Length);
                    for (int i = 0; i < ra.Length; i += 4) {
                        int d = Math.Max(Math.Abs(ra[i] - rb[i]), Math.Max(Math.Abs(ra[i + 1] - rb[i + 1]), Math.Abs(ra[i + 2] - rb[i + 2])));
                        if (d > 0) { different++; if (d > largest) largest = d; }
                    }
                }
            } finally { a.UnlockBits(da); b.UnlockBits(db); }
            return different;
        }
    }
}
'@

[VrmWindowCheck]::SetProcessDPIAware() | Out-Null

$script:failed = 0
function Check([string]$name, [bool]$ok, [string]$detail) {
    if ($ok) { Write-Output ("PASS  {0}  ({1})" -f $name, $detail) }
    else { Write-Output ("FAIL  {0}  ({1})" -f $name, $detail); $script:failed++ }
}
function Status { Invoke-RestMethod -Uri "$BaseUrl/api/window" }
function Send([string]$path) { Invoke-RestMethod -Method Post -Uri "$BaseUrl$path" | Out-Null; Start-Sleep -Milliseconds 300 }
function Near([double]$a, [double]$b, [double]$tolerance) { [math]::Abs($a - $b) -le $tolerance }

# Queue test input and wait until the window has carried all of it out.
function Inject($events) {
    $body = ConvertTo-Json -InputObject @($events) -Depth 6 -Compress
    Invoke-RestMethod -Method Post -Uri "$BaseUrl/api/window/input" -ContentType "application/json" -Body ([Text.Encoding]::UTF8.GetBytes($body)) | Out-Null
    for ($i = 0; $i -lt 200; $i++) {
        Start-Sleep -Milliseconds 50
        if ((Status).ui.input_pending -eq 0) { break }
    }
    Start-Sleep -Milliseconds 150
}
function Drag($x0, $y0, $x1, $y1, $steps, $button) {
    Inject @(@{ type = "drag"; from = @($x0, $y0); to = @($x1, $y1); steps = $steps; button = $button })
}
function Click($x, $y) { Inject @(@{ type = "click"; x = $x; y = $y }) }
function Key([string]$key, [bool]$ctrl = $false, [bool]$shift = $false) { Inject @(@{ type = "key"; key = $key; ctrl = $ctrl; shift = $shift }) }

$status = Status
if (-not $status.open) { Write-Output "FAIL  no yugodo window answers at $BaseUrl"; exit 1 }
$process = Get-Process -Id $status.pid -ErrorAction SilentlyContinue
if (-not $process -or $process.MainWindowHandle -eq 0) { Write-Output "FAIL  cannot find the window of process $($status.pid)"; exit 1 }
$h = $process.MainWindowHandle

Check "window is open and drawing" ($status.visible -and $status.fps -gt 1) ("{0}x{1}, {2} fps, {3}" -f $status.width, $status.height, $status.fps, $status.adapter)
$scale = [double]$status.scale_factor
$startModel = $status.model
$startView = $status.view
$startUi = $status.ui
if ($startUi.overlay -ne "off") { Send "/api/window/overlay?mode=off" }

$vp = $status.viewport
$x0 = [int]($vp[0] + $vp[2] / 2); $y0 = [int]($vp[1] + $vp[3] / 2)

# --- rotate: 0.4 degrees per logical pixel; right lowers yaw, down raises pitch.
Send "/api/window/view?reset=1&preset=body"
Drag $x0 $y0 ($x0 + 350) ($y0 + 175) 7 "left"
$view = (Status).view
$expectYaw = (360 - 350 / $scale * 0.4) % 360
$expectPitch = 175 / $scale * 0.4
Check "left drag rotates" ((Near $view.yaw $expectYaw 0.5) -and (Near $view.pitch $expectPitch 0.5)) ("yaw {0:N2} (expected {1:N2}), pitch {2:N2} (expected {3:N2})" -f $view.yaw, $expectYaw, $view.pitch, $expectPitch)

# --- pan: the picture follows the pointer, so the target moves left and up.
Send "/api/window/view?reset=1&preset=body"
Drag $x0 $y0 ($x0 + 200) ($y0 + 100) 4 "right"
$view = (Status).view
$px = [double]$view.pan[0]; $py = [double]$view.pan[1]; $pz = [double]$view.pan[2]
$ratioOk = ($py -gt 0) -and (Near ($px / $py) -2.0 0.05)
Check "right drag moves the picture" (($px -lt 0) -and $ratioOk -and (Near $pz 0 0.0001)) ("pan {0:N4}, {1:N4}, {2:N4}" -f $px, $py, $pz)
Check "right drag leaves the angle alone" ((Near $view.yaw 0 0.01) -and (Near $view.pitch 0 0.01)) ("yaw {0:N2}, pitch {1:N2}" -f $view.yaw, $view.pitch)

# --- zoom: one notch is a factor of 0.9.
Send "/api/window/view?reset=1&preset=body"
Inject @(@{ type = "move"; x = $x0; y = $y0 }, @{ type = "frame" }, @{ type = "wheel"; notches = 2 })
$view = (Status).view
Check "wheel zooms in" (Near $view.distance 0.81 0.001) ("distance {0:N4} (expected 0.8100)" -f $view.distance)
Inject @(@{ type = "wheel"; notches = -5 })
$view = (Status).view
Check "wheel zooms out" (Near $view.distance (0.81 / [math]::Pow(0.9, 5)) 0.001) ("distance {0:N4} (expected 1.3717)" -f $view.distance)

# --- moving without a button changes nothing.
Inject @(@{ type = "move"; x = $x0 - 100; y = $y0 - 100 }, @{ type = "frame" }, @{ type = "move"; x = $x0 + 100; y = $y0 + 100 })
$after = (Status).view
Check "plain movement changes nothing" ((Near $after.distance $view.distance 0.0001) -and (Near $after.yaw 0 0.01)) ("distance {0:N4}" -f $after.distance)

# --- double click resets.
Inject @(@{ type = "double_click"; x = $x0; y = $y0 })
$view = (Status).view
Check "double click resets the view" ((Near $view.distance 1 0.0001) -and (Near $view.yaw 0 0.01)) ("distance {0:N4}, yaw {1:N2}" -f $view.distance, $view.yaw)

# --- input over the card panel stays out of the 3D view. The drag lands near
# the bottom of the panel, which is empty unless a card is open there.
if ($status.ui.right_panel) {
    $panelX = [int]($vp[0] + $vp[2] + 120); $panelY = [int]($vp[1] + $vp[3] - 40)
    Drag $panelX $panelY ($panelX + 60) ($panelY - 30) 4 "left"
    Inject @(@{ type = "wheel"; notches = 3 })
    $view = (Status).view
    Check "panel input does not reach the 3D view" ((Near $view.yaw 0 0.01) -and (Near $view.distance 1 0.0001)) ("yaw {0:N2}, distance {1:N4}" -f $view.yaw, $view.distance)
}

# --- the interface: overlay, panel fold, top bar, undo / redo.
Key "F3"; $o1 = (Status).ui.overlay
Key "F3"; $o2 = (Status).ui.overlay
Key "F3"; $o3 = (Status).ui.overlay
Check "F3 cycles the overlay" ($o1 -eq "brief" -and $o2 -eq "detailed" -and $o3 -eq "off") "$o1, $o2, $o3"

$open0 = (Status).ui.right_panel
Key "j" $true; $open1 = (Status).ui.right_panel
Key "j" $true; $open2 = (Status).ui.right_panel
Check "Ctrl+J folds and unfolds the card panel" (($open1 -ne $open0) -and ($open2 -eq $open0)) "$open0 -> $open1 -> $open2"

$drags = (Status).ui.window_drags
Drag ([int](300 * $scale)) ([int](17 * $scale)) ([int](420 * $scale)) ([int](60 * $scale)) 6 "left"
$ui = (Status).ui
Check "dragging the top bar would move the window" ($ui.window_drag -eq "move" -and $ui.window_drags -gt $drags) ("{0}, {1} -> {2}" -f $ui.window_drag, $drags, $ui.window_drags)

Send "/api/window/view?reset=1&preset=body&yaw=30"
Send "/api/window/view?yaw=60"
Key "z" $true; $u1 = (Status).view.yaw
Key "y" $true; $u2 = (Status).view.yaw
Check "Ctrl+Z / Ctrl+Y undo and redo" ((Near $u1 30 0.01) -and (Near $u2 60 0.01)) ("yaw after undo {0:N1}, after redo {1:N1}" -f $u1, $u2)

# --- the real window shows what the control interface reports. The animation
# is held for this, so both pictures show the same frame.
Send "/api/window/animation?run=0"
Send "/api/window/view?reset=1&preset=body&yaw=320&pitch=8&dist=0.9"
Start-Sleep -Milliseconds 300
$vp = (Status).viewport
$bitmap = [VrmWindowCheck]::Capture($h)
if ($null -eq $bitmap) {
    Check "window picture can be captured" $false "PrintWindow returned nothing"
} else {
    $client = New-Object System.Net.WebClient
    $png = $client.DownloadData("$BaseUrl/api/window/frame.png")
    $sizes = ""
    $largest = 0
    $different = [VrmWindowCheck]::Differences($bitmap, $vp[0], $vp[1], $png, [ref]$sizes, [ref]$largest)
    $bitmap.Dispose()
    # The window draws the held frame again and again, and on some GPUs a
    # redraw of the same frame (HDR, multisampled) can come out one level
    # different on a few pixels. More than that, or a larger difference, is
    # a real mismatch.
    $ok = ($different -eq 0) -or ($different -gt 0 -and $different -le 16 -and $largest -le 1)
    Check "3D area of the window equals /api/window/frame.png" $ok ("{0}, {1} differing pixels, largest difference {2}" -f $sizes, $different, $largest)
}

# --- put things back as they were.
Send "/api/window/animation?run=1"
Send ("/api/window/view?reset=1&preset={0}&yaw={1}&pitch={2}&dist={3}&panx={4}&pany={5}&panz={6}" -f $startView.preset, $startView.yaw, $startView.pitch, $startView.distance, $startView.pan[0], $startView.pan[1], $startView.pan[2])
if ($startUi.overlay -ne "off") { Send "/api/window/overlay?mode=$($startUi.overlay)" }
$final = Status
Check "model unchanged" ($final.model -eq $startModel) $final.model

if ($script:failed -eq 0) { Write-Output "ALL CHECKS PASSED"; exit 0 }
Write-Output ("{0} CHECK(S) FAILED" -f $script:failed)
exit 1
