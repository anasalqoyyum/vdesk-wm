# Run with pwsh after cargo build --release --bins --examples.
param([switch]$Native)
$ErrorActionPreference = 'Stop'
$bin = Join-Path $PSScriptRoot '../target/release'
$runKey = 'HKCU:/Software/Microsoft/Windows/CurrentVersion/Run'
if ((Get-Item $runKey).GetValue('vdesk-wm') -or (Get-Process vdesk-wm -ErrorAction SilentlyContinue)) {
    throw 'Stop vdesk-wm and disable launch at login before testing'
}
Add-Type -AssemblyName System.Windows.Forms
Add-Type -Name Probe -Namespace Test -MemberDefinition '[DllImport("user32")] public static extern bool IsWindowVisible(System.IntPtr h);
[DllImport("user32")] public static extern bool ShowWindowAsync(System.IntPtr h,int cmd);
[DllImport("user32")] public static extern bool IsZoomed(System.IntPtr h);
[DllImport("user32")] public static extern System.IntPtr FindWindow(string cls,string title);
[DllImport("user32")] public static extern int GetWindowRgn(System.IntPtr h,System.IntPtr region);
[DllImport("gdi32")] public static extern System.IntPtr CreateRectRgn(int x,int y,int right,int bottom);
[DllImport("gdi32")] public static extern bool PtInRegion(System.IntPtr region,int x,int y);
[DllImport("gdi32")] public static extern bool DeleteObject(System.IntPtr region);
[DllImport("user32")] public static extern bool SetForegroundWindow(System.IntPtr h);
[DllImport("user32")] public static extern bool RegisterHotKey(System.IntPtr h,int id,uint mods,uint key);
[DllImport("user32")] public static extern bool UnregisterHotKey(System.IntPtr h,int id);'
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
        $children += Start-Process "$bin/examples/probe.exe" -ArgumentList child,$x,$y -PassThru -WindowStyle Hidden
    }
    $children += Start-Process "$bin/examples/probe.exe" -ArgumentList child,($screens[0].Bounds.X + 400),($screens[0].Bounds.Y + 40) -PassThru -WindowStyle Hidden
    Start-Sleep -Milliseconds 500
    $existing = $children[0].MainWindowHandle
    [Test.Probe]::ShowWindowAsync($existing,3) | Out-Null
    Start-Sleep -Milliseconds 300
    Assert-Probe ([Test.Probe]::IsZoomed($existing)) 'fixture must start maximized'
    $wm = Start-Manager
    Assert-Probe (![Test.Probe]::IsZoomed($existing)) 'restore maximized window on launch'
    $clients = Invoke-Control clients
    Assert-Probe ($clients.Count -eq $children.Count) 'fixture discovery'
    Assert-Probe (($clients | Where-Object monitor -eq $screens[0].DeviceName).Count -eq 2) 'monitor placement'
    $second = Start-Process "$bin/vdesk-wm.exe" -PassThru -WindowStyle Hidden
    if (!$second.WaitForExit(2000)) { $second.Kill(); throw 'duplicate daemon' }
    Assert-Probe ($second.ExitCode -ne 0) 'second instance reported success'
    $pair = $clients | Where-Object monitor -eq $screens[0].DeviceName | Sort-Object {$_.bounds.x}
    Assert-Probe ($pair[1].bounds.x - $pair[0].bounds.x - $pair[0].bounds.w -eq 6) 'inner gap'
    Assert-Probe ([Test.Probe]::SetForegroundWindow($pair[0].id)) 'fixture activation'
    Start-Sleep -Milliseconds 100
    $overlay = [Test.Probe]::FindWindow('vdesk-wm.border',$null)
    $region = [Test.Probe]::CreateRectRgn(0,0,0,0)
    try {
        Assert-Probe ([Test.Probe]::GetWindowRgn($overlay,$region) -gt 0) 'active border'
        Assert-Probe (![Test.Probe]::PtInRegion($region,0,0)) 'rounded corner'
        Assert-Probe ([Test.Probe]::PtInRegion($region,100,0)) 'top edge'
        Assert-Probe (![Test.Probe]::PtInRegion($region,100,100)) 'transparent interior'
    } finally {
        [Test.Probe]::DeleteObject($region) | Out-Null
    }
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
    Invoke-Control swapwindow right | Out-Null
    Start-Sleep -Milliseconds 250
    $right = Invoke-Control clients | Where-Object id -eq $pair[0].id
    Assert-Probe ($right.bounds.x -gt $left.bounds.x) 'swap'
    Invoke-Control focusnext | Out-Null
    Start-Sleep -Milliseconds 100
    Assert-Probe ((Invoke-Control clients | Where-Object focused).id -eq $pair[1].id) 'focus cycle'
    Assert-Probe (![Test.Probe]::RegisterHotKey(0,79,5,0x84)) 'normal hotkey registered'
    Assert-Probe (Invoke-Control game-mode on).manual 'game mode'
    Assert-Probe ([Test.Probe]::RegisterHotKey(0,79,5,0x84)) 'normal hotkey released'
    [Test.Probe]::UnregisterHotKey(0,79) | Out-Null
    Assert-Probe (![Test.Probe]::RegisterHotKey(0,79,5,0x85)) 'resume shortcut retained'
    Assert-Probe (!(Invoke-Control game-mode off).manual) 'game mode resume'
    Assert-Probe (![Test.Probe]::RegisterHotKey(0,79,5,0x84)) 'normal hotkey restored'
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
