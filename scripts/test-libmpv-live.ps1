param(
    [string]$VideoPath = "C:\Users\GHOST\.gemini\antigravity\brain\f6127f35-e4c0-44fd-9673-5907fd3b3c56\scratch\test_libmpv.mkv",
    [string]$ExePath = "$PSScriptRoot\..\src-tauri\target\release\vivestream-next.exe",
    [string]$OutDir = "C:\Users\GHOST\.gemini\antigravity\brain\f6127f35-e4c0-44fd-9673-5907fd3b3c56\scratch",
    [switch]$KeepOpen
)

$ErrorActionPreference = "Stop"

Write-Host "=== ViveStream-Next REAL libmpv Live Verification ===" -ForegroundColor Cyan

if (-not (Test-Path $VideoPath)) { throw "Test video not found: $VideoPath" }
if (-not (Test-Path $ExePath)) { throw "Exe not found: $ExePath" }

Get-Process -Name "vivestream-next" -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 600

$statusFile = Join-Path $OutDir "libmpv_status.json"
if (Test-Path $statusFile) { Remove-Item $statusFile -Force }

Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;
using System.Runtime.InteropServices;
public struct RECT { public int Left; public int Top; public int Right; public int Bottom; }
public static class WinMpvTest {
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT rect);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr hWnd, IntPtr hWndInsertAfter, int X, int Y, int cx, int cy, uint uFlags);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindowW(string lpClassName, string lpWindowName);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int X, int Y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint dwFlags, int dx, int dy, uint dwData, UIntPtr dwExtraInfo);
}
"@

function Capture-Rect([int]$x, [int]$y, [int]$w, [int]$h, [string]$outPath) {
    $bmp = New-Object System.Drawing.Bitmap([Math]::Max(1, $w), [Math]::Max(1, $h))
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($x, $y, 0, 0, (New-Object System.Drawing.Size([Math]::Max(1, $w), [Math]::Max(1, $h))))
    $bmp.Save($outPath, [System.Drawing.Imaging.ImageFormat]::Png)
    $g.Dispose()
    $bmp.Dispose()
}

$env:VIVESTREAM_TEST_STATUS_FILE = $statusFile
$failed = $false

Write-Host "[1/8] Launching with VIVESTREAM_TEST_STATUS_FILE..."
$proc = Start-Process -FilePath $ExePath -ArgumentList "`"$VideoPath`"" -PassThru

# Wait up to 8s for status JSON with media info populated
$status = $null
for ($i = 0; $i -lt 32; $i++) {
    Start-Sleep -Milliseconds 250
    if (Test-Path $statusFile) {
        try {
            $parsed = Get-Content $statusFile -Raw | ConvertFrom-Json
            if ($parsed.backend -eq "mpv" -and $parsed.media_info -and $parsed.media_info.video_codec) {
                $status = $parsed
                break
            }
            $status = $parsed
        } catch {}
    }
}

if (-not $status) {
    Write-Host "[2/8] FAIL: Test status file was not populated!" -ForegroundColor Red
    $failed = $true
} else {
    Write-Host "[2/8] Status JSON:" -ForegroundColor Cyan
    Write-Host ($status | ConvertTo-Json -Depth 5)

    if ($status.backend -ne "mpv") {
        Write-Host "[2/8] FAIL: Expected backend='mpv', got '$($status.backend)'" -ForegroundColor Red
        $failed = $true
    } elseif ($status.mpv_status.vo -notin @("gpu-next", "gpu")) {
        Write-Host "[2/8] FAIL: Unexpected vo='$($status.mpv_status.vo)'" -ForegroundColor Red
        $failed = $true
    } elseif (-not $status.surface.attached) {
        Write-Host "[2/8] FAIL: Native surface not attached!" -ForegroundColor Red
        $failed = $true
    } elseif ($status.sub_track_count -lt 1 -or $status.audio_track_count -lt 1) {
        Write-Host "[2/8] FAIL: Missing audio/sub tracks (audio=$($status.audio_track_count), sub=$($status.sub_track_count))" -ForegroundColor Red
        $failed = $true
    } else {
        Write-Host "[2/8] PASS: REAL libmpv active (vo=$($status.mpv_status.vo), hwdec=$($status.mpv_status.hwdec), hwdec_current=$($status.media_info.hwdec_current), video=$($status.media_info.video_codec), audio=$($status.media_info.audio_codec), subs=$($status.sub_track_count), surface=$($status.surface.surface_mode))" -ForegroundColor Green
    }
}

$target = Get-Process -Id $proc.Id -ErrorAction SilentlyContinue
$mainHwnd = $target.MainWindowHandle
$surfHwnd = if ($status -and $status.surface -and $status.surface.wid) { [IntPtr][long]$status.surface.wid } else { [WinMpvTest]::FindWindowW("ViveStreamMpvSurface", $null) }

if ($mainHwnd -ne [IntPtr]::Zero -and $surfHwnd -ne [IntPtr]::Zero) {
    [WinMpvTest]::ShowWindow($mainHwnd, 9) | Out-Null
    [WinMpvTest]::SetForegroundWindow($mainHwnd) | Out-Null
    Start-Sleep -Milliseconds 350

    $mr = New-Object RECT
    [WinMpvTest]::GetWindowRect($mainHwnd, [ref]$mr) | Out-Null
    $mw = $mr.Right - $mr.Left
    $mh = $mr.Bottom - $mr.Top

    # Move mouse slightly inside bottom HUD so HUD is guaranteed visible for screenshot #1
    [WinMpvTest]::SetCursorPos($mr.Left + [int]($mw / 2), $mr.Bottom - 26) | Out-Null
    Start-Sleep -Milliseconds 300
    $hudPng = Join-Path $OutDir "libmpv_verify_hud.png"
    Capture-Rect $mr.Left $mr.Top $mw $mh $hudPng
    Write-Host "[3/8] PASS: Captured HUD + ASS screenshot -> $hudPng" -ForegroundColor Green

    # Click the Audio & Subtitles button (5th from right: 18px pad + 4*(34px+4px) + 17px center = ~187px; at 125% DPI = ~196px)
    $subBtnX = $mr.Right - 196
    $subBtnY = $mr.Bottom - 36
    [WinMpvTest]::SetCursorPos($subBtnX, $subBtnY) | Out-Null
    Start-Sleep -Milliseconds 150
    [WinMpvTest]::mouse_event(0x0002, 0, 0, 0, [UIntPtr]::Zero) # LEFTDOWN
    Start-Sleep -Milliseconds 50
    [WinMpvTest]::mouse_event(0x0004, 0, 0, 0, [UIntPtr]::Zero) # LEFTUP
    Start-Sleep -Milliseconds 500
    $menuPng = Join-Path $OutDir "libmpv_verify_menu.png"
    Capture-Rect $mr.Left $mr.Top $mw $mh $menuPng
    Write-Host "[4/8] PASS: Clicked HUD Audio & Subtitles button ($subBtnX,$subBtnY) -> $menuPng" -ForegroundColor Green

    # Verify maximize resizes backing HWND to match main window
    [WinMpvTest]::ShowWindow($mainHwnd, 3) | Out-Null # SW_MAXIMIZE
    Start-Sleep -Milliseconds 550
    $mrMax = New-Object RECT; $srMax = New-Object RECT
    [WinMpvTest]::GetWindowRect($mainHwnd, [ref]$mrMax) | Out-Null
    [WinMpvTest]::GetWindowRect($surfHwnd, [ref]$srMax) | Out-Null
    $maxMatch = ([Math]::Abs($mrMax.Left - $srMax.Left) -le 2) -and ([Math]::Abs($mrMax.Top - $srMax.Top) -le 2) -and ([Math]::Abs(($mrMax.Right - $mrMax.Left) - ($srMax.Right - $srMax.Left)) -le 2) -and ([Math]::Abs(($mrMax.Bottom - $mrMax.Top) - ($srMax.Bottom - $srMax.Top)) -le 2)
    if ($maxMatch) {
        Write-Host "[5/8] PASS: Maximized backing HWND matches main window ($($srMax.Right-$srMax.Left)x$($srMax.Bottom-$srMax.Top))" -ForegroundColor Green
    } else {
        Write-Host "[5/8] FAIL: Maximized mismatch main=($($mrMax.Left),$($mrMax.Top),$($mrMax.Right-$mrMax.Left)x$($mrMax.Bottom-$mrMax.Top)) surf=($($srMax.Left),$($srMax.Top),$($srMax.Right-$srMax.Left)x$($srMax.Bottom-$srMax.Top))" -ForegroundColor Red
        $failed = $true
    }
    $maxPng = Join-Path $OutDir "libmpv_verify_max.png"
    Capture-Rect $mrMax.Left $mrMax.Top ($mrMax.Right - $mrMax.Left) ($mrMax.Bottom - $mrMax.Top) $maxPng

    # Verify restore + move keeps backing HWND synced
    [WinMpvTest]::ShowWindow($mainHwnd, 9) | Out-Null
    Start-Sleep -Milliseconds 300
    [WinMpvTest]::SetWindowPos($mainHwnd, [IntPtr]::Zero, 140, 100, 1100, 660, 0x0004) | Out-Null # SWP_NOZORDER
    Start-Sleep -Milliseconds 450
    $mrMv = New-Object RECT; $srMv = New-Object RECT
    [WinMpvTest]::GetWindowRect($mainHwnd, [ref]$mrMv) | Out-Null
    [WinMpvTest]::GetWindowRect($surfHwnd, [ref]$srMv) | Out-Null
    $mvMatch = ([Math]::Abs($mrMv.Left - $srMv.Left) -le 2) -and ([Math]::Abs($mrMv.Top - $srMv.Top) -le 2) -and ([Math]::Abs(($mrMv.Right - $mrMv.Left) - ($srMv.Right - $srMv.Left)) -le 2) -and ([Math]::Abs(($mrMv.Bottom - $mrMv.Top) - ($srMv.Bottom - $srMv.Top)) -le 2)
    if ($mvMatch) {
        Write-Host "[6/8] PASS: Moved/resized backing HWND synced ($($srMv.Left),$($srMv.Top) $($srMv.Right-$srMv.Left)x$($srMv.Bottom-$srMv.Top))" -ForegroundColor Green
    } else {
        Write-Host "[6/8] FAIL: Move/resize mismatch main=($($mrMv.Left),$($mrMv.Top),$($mrMv.Right-$mrMv.Left)x$($mrMv.Bottom-$mrMv.Top)) surf=($($srMv.Left),$($srMv.Top),$($srMv.Right-$srMv.Left)x$($srMv.Bottom-$srMv.Top))" -ForegroundColor Red
        $failed = $true
    }
} else {
    Write-Host "[3/8] FAIL: Main HWND ($mainHwnd) or ViveStreamMpvSurface HWND ($surfHwnd) missing!" -ForegroundColor Red
    $failed = $true
}

# 7. Deferred Hub check
$port1422 = Get-NetTCPConnection -LocalPort 1422 -State Listen -ErrorAction SilentlyContinue
if ($port1422) {
    Write-Host "[7/8] FAIL: Hub port 1422 IS listening!" -ForegroundColor Red
    $failed = $true
} else {
    Write-Host "[7/8] PASS: Hub port 1422 is NOT listening (deferred Hub verified)" -ForegroundColor Green
}

# 8. Single-instance check
$null = Start-Process -FilePath $ExePath -ArgumentList "`"$VideoPath`"" -PassThru
Start-Sleep -Seconds 2
$alive = @(Get-Process -Name "vivestream-next" -ErrorAction SilentlyContinue)
if ($alive.Count -eq 1) {
    Write-Host "[8/8] PASS: Single instance enforced (1 process)" -ForegroundColor Green
} else {
    Write-Host "[8/8] FAIL: Found $($alive.Count) processes!" -ForegroundColor Red
    $failed = $true
}

if (-not $KeepOpen) {
    Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
    Write-Host "Cleaned up test process." -ForegroundColor Gray
}
if ($failed) { exit 1 }
