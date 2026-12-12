# Install on a disposable GitHub-hosted runner and launch outside the checkout.
$ErrorActionPreference = "Stop"
if ($env:GITHUB_ACTIONS -ne "true") { throw "Run this installer test on a clean CI runner." }

$setup = Get-Item "$PSScriptRoot/../src-tauri/target/release/bundle/nsis/*-setup.exe"
$install = Start-Process -FilePath $setup.FullName -ArgumentList "/S" -Wait -PassThru
if ($install.ExitCode -ne 0) { throw "Installer failed with code $($install.ExitCode)" }

$env:NAVEMIX_HOME = Join-Path $env:RUNNER_TEMP "practice"
$exe = Join-Path $env:LOCALAPPDATA "NaveMix/navemix-desktop.exe"
$app = Start-Process -FilePath $exe -WorkingDirectory $env:RUNNER_TEMP -PassThru
try {
    $deadline = (Get-Date).AddSeconds(45)
    do {
        if ($app.HasExited) { throw "NaveMix exited with code $($app.ExitCode)" }
        if ((Get-Date) -gt $deadline) { throw "Timed out waiting for the board" }
        Start-Sleep -Milliseconds 500
        $socket = Get-NetTCPConnection -State Listen -LocalAddress 127.0.0.1 -OwningProcess $app.Id -ErrorAction SilentlyContinue
        $app.Refresh()
    } until ($socket -and $app.MainWindowHandle -ne 0)

    $url = "http://127.0.0.1:$($socket.LocalPort)"
    $board = Invoke-WebRequest "$url/" -TimeoutSec 10
    if ($board.Content -notmatch 'src="(/assets/[^"]+\.js)"') { throw "No embedded mixer" }
    $null = Invoke-WebRequest "$url$($Matches[1])" -TimeoutSec 10
    $network = Invoke-RestMethod "$url/api/network/info" -TimeoutSec 10
    $state = Invoke-RestMethod "$url/api/state" -TimeoutSec 10
    if ($network.desktop -ne "host" -or $network.lan_exposed -or !$state.live.tracks.Count) {
        throw "The desktop should open a local practice mix"
    }
} finally {
    if (!$app.HasExited) { $app.Kill($true) }
}
