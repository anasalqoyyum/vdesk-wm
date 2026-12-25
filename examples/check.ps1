# Run with pwsh after cargo build --release --bins --examples.
# -Border stops after the overlay checks. It hides no window and leaves the Run key alone.
param([switch]$Native, [switch]$Border)
$ErrorActionPreference = 'Stop'
$bin = Join-Path $PSScriptRoot '../target/release'
$runKey = 'HKCU:/Software/Microsoft/Windows/CurrentVersion/Run'
if ((Get-Item $runKey).GetValue('vdesk-wm') -or (Get-Process vdesk-wm -ErrorAction SilentlyContinue)) {
    throw 'Stop vdesk-wm and disable launch at login before testing'
}
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type -Name Probe -Namespace Test -MemberDefinition '[DllImport("user32")] public static extern bool IsWindowVisible(System.IntPtr h);
[DllImport("user32")] public static extern bool ShowWindowAsync(System.IntPtr h,int cmd);
[DllImport("user32")] public static extern bool IsZoomed(System.IntPtr h);
[DllImport("user32",CharSet=CharSet.Unicode)] public static extern System.IntPtr FindWindowEx(System.IntPtr parent,System.IntPtr after,string cls,string title);
[DllImport("user32")] public static extern System.IntPtr SetThreadDpiAwarenessContext(System.IntPtr context);
[DllImport("user32")] public static extern int GetDpiForWindow(System.IntPtr h);
[DllImport("user32")] public static extern bool GetWindowRect(System.IntPtr h,int[] r);
[DllImport("user32")] public static extern int GetWindowLongW(System.IntPtr h,int index);
[DllImport("user32")] public static extern bool GetLayeredWindowAttributes(System.IntPtr h,out uint key,out byte alpha,out uint flags);
[DllImport("user32")] public static extern System.IntPtr WindowFromPoint(long point);
[DllImport("user32")] public static extern System.IntPtr GetForegroundWindow();
[DllImport("user32")] public static extern bool PrintWindow(System.IntPtr h,System.IntPtr dc,uint flags);
[DllImport("user32")] public static extern bool SetForegroundWindow(System.IntPtr h);
[DllImport("user32")] public static extern bool RegisterHotKey(System.IntPtr h,int id,uint mods,uint key);
[DllImport("user32")] public static extern bool UnregisterHotKey(System.IntPtr h,int id);'
[Test.Probe]::SetThreadDpiAwarenessContext(-4) | Out-Null
$prior = $env:USERPROFILE
$folder = Join-Path $bin ('fixture-' + [guid]::NewGuid())
$config = Join-Path $folder '.config/vdesk-wm/config.json'
$settings = @{
    workspaces = @{mode = $(if ($Native) {'native'} else {'perMonitor'})}
    workspaceShortcuts = $false
    keybindings = @{'Alt+Shift+F21' = 'focusprev'; 'Alt+Shift+F22' = 'game-mode toggle'}
    windowRules = @(
        @{exe='probe.exe'; title='vdesk-wm probe'; action='tile'}
        @{action='ignore'}
    )
}
function Save-Settings {
    $settings | ConvertTo-Json -Depth 5 | Set-Content $config
    Start-Sleep -Milliseconds 400
}
function Invoke-Control {
    $result = & "$bin/vdesk-wmctl.exe" @args
    if ($LASTEXITCODE) { throw "failed $args" }
    $result | ConvertFrom-Json
}
function Start-Manager {
    $process = Start-Process "$bin/vdesk-wm.exe" -PassThru -WindowStyle Hidden
    Start-Sleep -Milliseconds 800
    if ($process.HasExited) { throw 'daemon startup failed' }
    $process
}
function Assert-Probe($ok, $reason) {
    if (!$ok) { throw $reason }
}
function Get-Overlays {
    $h = [IntPtr]::Zero
    while (($h = [Test.Probe]::FindWindowEx(0,$h,'vdesk-wm.border',[NullString]::Value)) -ne 0) {
        $r = [int[]]::new(4)
        [Test.Probe]::GetWindowRect($h,$r) | Out-Null
        [pscustomobject]@{id=$h; x=$r[0]; y=$r[1]; right=$r[2]; bottom=$r[3]; w=$r[2]-$r[0]; h=$r[3]-$r[1]; visible=[Test.Probe]::IsWindowVisible($h)}
    }
}
# Reads the overlay itself. PrintWindow leaves the premultiplied color over black.
function Get-Pixels($overlay) {
    $image = [Drawing.Bitmap]::new($overlay.w,$overlay.h)
    $graphics = [Drawing.Graphics]::FromImage($image)
    $dc = $graphics.GetHdc()
    $ok = [Test.Probe]::PrintWindow($overlay.id,$dc,2)
    $graphics.ReleaseHdc($dc)
    $graphics.Dispose()
    if (!$ok) { throw 'overlay capture' }
    $image
}
function Assert-Border($id, $corner) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    Assert-Probe ([Test.Probe]::SetForegroundWindow($id)) 'fixture activation'
    $dpi = [Test.Probe]::GetDpiForWindow($id)
    $width = [Math]::Max(1,[Math]::Floor((2 * $dpi + 48) / 96))
    $radius = [Math]::Floor(($corner * $dpi + 48) / 96)
    $frame = (Invoke-Control clients | Where-Object id -eq $id).bounds
    $left = $frame.x - $width
    $top = $frame.y - $width
    # The parts move one after another, so a single read can see a partly moved border.
    do {
        $parts = @(Get-Overlays | Where-Object visible)
        $cap = $parts | Where-Object { $_.x -eq $left -and $_.y -eq $top } | Select-Object -First 1
        $right = ($parts.right | Measure-Object -Maximum).Maximum
        $bottom = ($parts.bottom | Measure-Object -Maximum).Maximum
        $matched = $cap -and $right -eq $frame.x + $frame.w + $width -and $bottom -eq $frame.y + $frame.h + $width
    } until ($matched -or $timer.Elapsed.TotalSeconds -gt 1)
    Assert-Probe ($parts.Count -eq 4 -and $matched) 'border surrounds the focused frame'
    Assert-Probe ($cap.w -eq $frame.w + 2 * $width -and $cap.h -eq $width + $radius) 'border width and corner preference'
    Assert-Probe ((($parts | ForEach-Object { $_.w * $_.h }) | Measure-Object -Sum).Sum -lt $frame.w * $frame.h / 4) 'overlay leaves the interior free'
    foreach ($part in $parts) {
        # Layered, no activation, tool window, transparent to input and topmost.
        Assert-Probe (([Test.Probe]::GetWindowLongW($part.id,-20) -band 0x080800A8) -eq 0x080800A8) 'overlay style'
        $key = [uint32]0; $alpha = [byte]0; $flags = [uint32]0
        Assert-Probe (![Test.Probe]::GetLayeredWindowAttributes($part.id,[ref]$key,[ref]$alpha,[ref]$flags)) 'per-pixel alpha'
        $x = $part.x + [Math]::Floor($part.w / 2)
        $y = $part.y + [Math]::Floor($part.h / 2)
        $hit = [Test.Probe]::WindowFromPoint(([long]$y -shl 32) -bor ([long]$x -band 0xFFFFFFFFL))
        Assert-Probe ($hit -notin $parts.id) 'click-through'
    }
    $image = Get-Pixels $cap
    try {
        $accent = [Drawing.Color]::FromArgb(0x7A,0xA2,0xF7)
        $solid = { param($x,$y) $c = $image.GetPixel($x,$y); $c.R -eq $accent.R -and $c.G -eq $accent.G -and $c.B -eq $accent.B }
        foreach ($y in 0..($width - 1)) { Assert-Probe (& $solid 100 $y) 'solid top edge' }
        $ramp = foreach ($x in 0..($width + $radius)) { [int]$image.GetPixel($x,0).B }
        $inner = foreach ($x in $width..($width + $radius)) { [int]$image.GetPixel($x,($cap.h - 1)).B }
        if ($radius) {
            Assert-Probe ($image.GetPixel(100,$width).B -eq 0) 'transparent interior'
            Assert-Probe ($ramp[0] -eq 0) 'rounded corner'
            Assert-Probe (@($ramp | Where-Object { $_ -gt 0 -and $_ -lt $accent.B }).Count -gt 0) 'smooth outer contour'
            $partial = foreach ($y in $width..($cap.h - 1)) { $b = $image.GetPixel($y,$y).B; if ($b -gt 0 -and $b -lt $accent.B) { $b } }
            Assert-Probe ($inner[-1] -eq 0 -and $partial) 'smooth inner contour'
        } else {
            Assert-Probe (@($ramp | Where-Object { $_ -ne $accent.B }).Count -eq 0) 'square corner'
        }
    } finally {
        $image.Dispose()
    }
    Assert-Probe ([Test.Probe]::GetForegroundWindow() -eq $id) 'overlay keeps the focus'
    "Border matched after $([Math]::Round($timer.Elapsed.TotalMilliseconds)) ms, $dpi DPI, radius $radius, first row $ramp"
}
$children = @()
$wm = $null
try {
    $env:USERPROFILE = $folder
    New-Item -ItemType Directory (Split-Path $config) -Force | Out-Null
    Save-Settings
    $screens = [Windows.Forms.Screen]::AllScreens | Sort-Object DeviceName
    foreach ($screen in $screens) {
        $x = $screen.Bounds.X + 20
        $y = $screen.Bounds.Y + 40
        $children += Start-Process "$bin/examples/probe.exe" -ArgumentList child,$x,$y,$(if ($children) {3} else {0}) -PassThru -WindowStyle Hidden
    }
    $children += Start-Process "$bin/examples/probe.exe" -ArgumentList child,($screens[0].Bounds.X + 400),($screens[0].Bounds.Y + 40),1 -PassThru -WindowStyle Hidden
    Start-Sleep -Milliseconds 500
    $existing = $children[0].MainWindowHandle
    [Test.Probe]::ShowWindowAsync($existing,3) | Out-Null
    Start-Sleep -Milliseconds 300
    Assert-Probe ([Test.Probe]::IsZoomed($existing)) 'fixture must start maximized'
    $wm = Start-Manager
    Assert-Probe (![Test.Probe]::IsZoomed($existing)) 'restore maximized window on launch'
    # Later draws can hide a wrong stacking order, so check it before the first focus change.
    $lower = Get-Overlays | Where-Object { !([Test.Probe]::GetWindowLongW($_.id,-20) -band 8) }
    Assert-Probe (!$lower) 'overlay stays above the window shadow'
    $clients = Invoke-Control clients
    Assert-Probe ($clients.Count -eq $children.Count) 'fixture discovery'
    Assert-Probe (($clients | Where-Object monitor -eq $screens[0].DeviceName).Count -eq 2) 'monitor placement'
    $second = Start-Process "$bin/vdesk-wm.exe" -PassThru -WindowStyle Hidden
    if (!$second.WaitForExit(2000)) { $second.Kill(); throw 'duplicate daemon' }
    Assert-Probe ($second.ExitCode -ne 0) 'second instance reported success'
    $pair = $clients | Where-Object monitor -eq $screens[0].DeviceName | Sort-Object {$_.bounds.x}
    Assert-Probe ($pair[1].bounds.x - $pair[0].bounds.x - $pair[0].bounds.w -eq 6) 'inner gap'
    # Corner preferences are default for the first window, square for the last and small for others.
    $corners = @{}
    foreach ($child in $children) { $corners[[long]$child.MainWindowHandle] = 4 }
    $corners[[long]$children[-1].MainWindowHandle] = 0
    $corners[[long]$existing] = 8
    foreach ($client in $clients) { Assert-Border $client.id $corners[[long]$client.id] }
    Assert-Border $pair[0].id $corners[[long]$pair[0].id]
    $intermediate = $false
    $timer = [Diagnostics.Stopwatch]::StartNew()
    Invoke-Control resizewindow right 40 | Out-Null
    do {
        $left = Invoke-Control clients | Where-Object id -eq $pair[0].id
        if ($left.bounds.w -gt $pair[0].bounds.w -and $left.bounds.w -lt ($pair[0].bounds.w + 40)) { $intermediate = $true }
    } until ($left.bounds.w -eq ($pair[0].bounds.w + 40) -or $timer.Elapsed.TotalSeconds -gt 2)
    Assert-Probe $intermediate 'animation frame'
    "Resize observed after $($timer.Elapsed.TotalMilliseconds) ms"
    Assert-Probe ($left.bounds.w -eq ($pair[0].bounds.w + 40)) 'resize split'
    Assert-Border $pair[0].id $corners[[long]$pair[0].id]
    Invoke-Control swapwindow right | Out-Null
    Start-Sleep -Milliseconds 250
    $right = Invoke-Control clients | Where-Object id -eq $pair[0].id
    Assert-Probe ($right.bounds.x -gt $left.bounds.x) 'swap'
    Invoke-Control focusnext | Out-Null
    Start-Sleep -Milliseconds 100
    Assert-Probe ((Invoke-Control clients | Where-Object focused).id -eq $pair[1].id) 'focus cycle'
    Assert-Border $pair[1].id $corners[[long]$pair[1].id]
    Invoke-Control fullscreen | Out-Null
    Start-Sleep -Milliseconds 250
    Assert-Probe (!(Get-Overlays | Where-Object visible)) 'no border in fullscreen'
    Invoke-Control fullscreen | Out-Null
    Start-Sleep -Milliseconds 250
    Assert-Border $pair[1].id $corners[[long]$pair[1].id]
    Assert-Probe (![Test.Probe]::RegisterHotKey(0,79,5,0x84)) 'normal hotkey registered'
    Assert-Probe (Invoke-Control game-mode on).manual 'game mode'
    Assert-Probe (!(Get-Overlays | Where-Object visible)) 'no border in game mode'
    Assert-Probe ([Test.Probe]::RegisterHotKey(0,79,5,0x84)) 'normal hotkey released'
    [Test.Probe]::UnregisterHotKey(0,79) | Out-Null
    Assert-Probe (![Test.Probe]::RegisterHotKey(0,79,5,0x85)) 'resume shortcut retained'
    Assert-Probe (!(Invoke-Control game-mode off).manual) 'game mode resume'
    Assert-Probe (![Test.Probe]::RegisterHotKey(0,79,5,0x84)) 'normal hotkey restored'
    if ($Border) {
        $wm.Refresh()
        $cpu = $wm.CPU
        Start-Sleep -Seconds 3
        $wm.Refresh()
        "CPU seconds over 3 s $($wm.CPU-$cpu), working set $($wm.WorkingSet64) bytes"
        Invoke-Control quit | Out-Null
        Assert-Probe ($wm.WaitForExit(3000)) 'shutdown timeout'
        'Border passed'
        return
    }
    $settings.gameMode = @{autoDetect=$true; executables=@('probe.exe')}
    Save-Settings
    Assert-Probe (Invoke-Control game-mode status).automatic 'automatic game detection'
    Invoke-Control game-mode on | Out-Null
    $settings.gameMode = @{autoDetect=$false; executables=@()}
    Save-Settings
    $pause = Invoke-Control game-mode status
    Assert-Probe (!$pause.automatic -and $pause.manual) 'independent pause reasons'
    Invoke-Control game-mode off | Out-Null
    $expected = '"' + (Resolve-Path "$bin/vdesk-wm.exe").Path + '"'
    $settings.launchAtLogin = $true
    $settings.showTrayIcon = $true
    Save-Settings
    Assert-Probe ((Get-Item $runKey).GetValue('vdesk-wm') -eq $expected) 'startup registration'
    Assert-Probe (Invoke-Control status).tray 'tray enable'
    '{"layout":{"innerGap":-1}}' | Set-Content $config
    Start-Sleep -Milliseconds 450
    $status = Invoke-Control status
    Assert-Probe ($status.error -and $status.tray) 'rejected config'
    $settings.launchAtLogin = $false
    $settings.showTrayIcon = $false
    Save-Settings
    Assert-Probe (!(Invoke-Control status).tray) 'tray disable'
    Assert-Probe ($null -eq (Get-Item $runKey).GetValue('vdesk-wm')) 'startup removal'
    [Test.Probe]::ShowWindowAsync($existing,3) | Out-Null
    Start-Sleep -Milliseconds 300
    Invoke-Control reload | Out-Null
    Assert-Probe ([Test.Probe]::IsZoomed($existing)) 'manual maximize after launch'
    [Test.Probe]::ShowWindowAsync($existing,4) | Out-Null
    Start-Sleep -Milliseconds 300
    Invoke-Control reload | Out-Null
    $wm.Refresh()
    $cpu = $wm.CPU
    Start-Sleep -Seconds 3
    $wm.Refresh()
    "CPU seconds over 3 s $($wm.CPU-$cpu), working set $($wm.WorkingSet64) bytes"
    if (!$Native) {
        Assert-Probe ([Test.Probe]::SetForegroundWindow($pair[1].id)) 'fixture refocus'
        Invoke-Control togglefloating | Out-Null
        Assert-Probe (Invoke-Control clients | Where-Object id -eq $pair[1].id).floating 'floating'
        Invoke-Control togglefloating | Out-Null
        Invoke-Control fullscreen | Out-Null
        Assert-Probe (Invoke-Control clients | Where-Object id -eq $pair[1].id).fullscreen 'fullscreen'
        Invoke-Control fullscreen | Out-Null
        Invoke-Control movetoworkspace 2 | Out-Null
        Start-Sleep -Milliseconds 100
        Assert-Probe (![Test.Probe]::IsWindowVisible($pair[1].id)) 'move to workspace'
        Invoke-Control workspace 2 --monitor 1 | Out-Null
        Start-Sleep -Milliseconds 100
        Assert-Probe ([Test.Probe]::IsWindowVisible($pair[1].id)) 'workspace reveal'
        Assert-Probe (Invoke-Control clients | Where-Object id -eq $pair[1].id).focused 'workspace focus'
        Invoke-Control workspace 1 --monitor 1 | Out-Null
        $times = foreach ($i in 1..20) {
            $n = 1 + $i % 2
            $t = [Diagnostics.Stopwatch]::StartNew()
            Invoke-Control workspace $n --monitor 1 | Out-Null
            $t.Stop()
            $t.Elapsed.TotalMilliseconds
        }
        $times = $times | Sort-Object
        "CLI switch ms median $($times[9]), p95 $($times[18])"
        Invoke-Control workspace 3 --monitor 1 | Out-Null
        $active = Invoke-Control workspaces | Where-Object active
        foreach ($space in $active) {
            Assert-Probe ($space.number -eq (1 + 2 * [int]($space.monitor -eq 1))) 'monitor isolation'
        }
        foreach ($client in $clients) {
            Assert-Probe ([Test.Probe]::IsWindowVisible($client.id) -eq ($client.monitor -ne $screens[0].DeviceName)) 'actual visibility'
        }
        $wm.Kill()
        $wm.WaitForExit()
        Invoke-Control recover | Out-Null
        foreach ($client in $clients) { Assert-Probe ([Test.Probe]::IsWindowVisible($client.id)) 'crash recovery' }
        $wm = Start-Manager
        Invoke-Control workspace 2 --monitor 1 | Out-Null
    }
    Invoke-Control quit | Out-Null
    Assert-Probe ($wm.WaitForExit(3000)) 'shutdown timeout'
    foreach ($client in $clients) { Assert-Probe ([Test.Probe]::IsWindowVisible($client.id)) 'shutdown recovery' }
    'Passed'
} finally {
    if ($expected -and (Get-Item $runKey).GetValue('vdesk-wm') -eq $expected) {
        Remove-ItemProperty -LiteralPath $runKey -Name 'vdesk-wm'
    }
    $env:USERPROFILE = $prior
    if ($wm -and !$wm.HasExited) { $wm.Kill(); $wm.WaitForExit() }
    foreach ($child in $children) { if (!$child.HasExited) { $child.Kill() } }
}
