param([Parameter(Mandatory)][string]$PackageDirectory)
$ErrorActionPreference = 'Stop'
$packages = (Resolve-Path -LiteralPath $PackageDirectory).Path
$sandbox = Join-Path ([IO.Path]::GetTempPath()) ('flashlink-ui-' + [Guid]::NewGuid().ToString('N'))
[void][IO.Directory]::CreateDirectory($sandbox)
$originalLocal = $env:LOCALAPPDATA
$originalTemp = $env:TEMP
$originalTmp = $env:TMP
$originalPath = $env:Path
$originalFrontend = $env:FLASHLINK_HOST_UI_EXE

function Test-FlashLinkLoopback([int]$ProcessId) {
    $connections = @(Get-NetTCPConnection -OwningProcess $ProcessId -State Established -ErrorAction SilentlyContinue |
        Where-Object RemoteAddress -eq '127.0.0.1')
    return $connections.Count -gt 0
}

try {
    $env:FLASHLINK_HOST_UI_EXE = $null
    $env:TEMP = Join-Path $sandbox '临时 文件'
    $env:TMP = $env:TEMP
    [void][IO.Directory]::CreateDirectory($env:TEMP)
    $setupRunner = '^' + [regex]::Escape($env:TEMP) + '\\FlashLink-setup-[^\\]+\\UI\\[^\\]+\\flashlink_host\.exe$'
    $portable = Join-Path $sandbox '便携 版本'
    Expand-Archive -LiteralPath (Join-Path $packages 'FlashLink-Windows-x64.zip') -DestinationPath $portable
    $single = Join-Path $sandbox 'FlashLink-Windows-x64.exe'
    Copy-Item -LiteralPath (Join-Path $packages 'FlashLink-Windows-x64.exe') -Destination $single
    $env:Path = "$env:SystemRoot\System32;$env:SystemRoot"
    foreach ($kind in 'portable','single') {
        $env:LOCALAPPDATA = Join-Path $sandbox "中文 用户-$kind"
        $root = Join-Path $env:LOCALAPPDATA 'FlashLink'
        $exe = if ($kind -eq 'single') { $single } else { Join-Path $portable 'FlashLink.exe' }
        # The portable host explains first launch itself. The single-file download opens
        # a separate Flutter setup window without writing to the proposed install location.
        $entry = Start-Process -FilePath $exe -WorkingDirectory $sandbox -WindowStyle Hidden -PassThru
        $null = $entry.Handle
        $intro = $null
        $until = [DateTime]::UtcNow.AddSeconds(45)
        do {
            Start-Sleep -Milliseconds 200
            if ($kind -eq 'single') {
                $intro = Get-Process -Name flashlink_host -ErrorAction SilentlyContinue | Where-Object {
                    $_.Path -match $setupRunner -and $_.MainWindowHandle -ne 0 -and $_.MainWindowTitle -eq 'FlashLink 安装与维护'
                } | Select-Object -First 1
                if ($intro -and !(Test-FlashLinkLoopback $intro.Id)) { $intro = $null }
            } else {
                $entry.Refresh()
                if ($entry.MainWindowHandle -ne 0 -and $entry.MainWindowTitle -eq 'FlashLink · 首次启动') {
                    $intro = $entry
                }
            }
        } until ($intro -or [DateTime]::UtcNow -ge $until)
        if (!$intro) { throw "$kind package did not show the expected first window" }
        if ($kind -eq 'single') {
            Start-Sleep -Milliseconds 1500
            if ($intro.HasExited -or $entry.HasExited -or !(Test-FlashLinkLoopback $intro.Id)) {
                throw 'Setup lost its connection while waiting for input'
            }
        }
        if (!$intro.CloseMainWindow() -or !$intro.WaitForExit(10000) -or !$entry.WaitForExit(10000) -or $entry.ExitCode -ne 0) {
            throw "$kind package did not cancel startup after the first window was closed"
        }
        if ($kind -eq 'single') {
            if (Test-Path -LiteralPath $root) { throw 'Cancelling setup wrote to the install directory' }
        } elseif ((Get-Item -LiteralPath (Join-Path $root 'DemoHost\first-launch.notice')).Length -ne 0 -or
            (Test-Path -LiteralPath (Join-Path $root 'DemoHost\flashlink-demo.conf'))) {
            throw 'Cancelling the portable notice provisioned the host'
        }
        Write-Output "$kind package displayed its first window; cancelling left the host unconfigured."
    }
    foreach ($kind in 'portable','single','custom') {
        $env:LOCALAPPDATA = Join-Path $sandbox "中文 用户-$kind"
        $root = Join-Path $env:LOCALAPPDATA 'FlashLink'
        $exe = if ($kind -eq 'single') { $single } else { Join-Path $portable 'FlashLink.exe' }
        if ($kind -eq 'custom') {
            $root = Join-Path $sandbox '自选 主机 🚀\FlashLink'
            [void][IO.Directory]::CreateDirectory((Join-Path $root 'Application'))
            $exe = Join-Path $root 'Application\FlashLink.exe'
            Copy-Item -LiteralPath $single -Destination $exe
            [IO.File]::WriteAllText((Join-Path $root '.flashlink-install.json'), '{"desktop":true,"menu":true,"tray":false}')
        }
        # Exercise the normal launcher, cache extraction, first frame and loopback
        # handshake without starting Sunshine, configuring displays, or requesting UAC.
        $probe = Join-Path $sandbox 'missing-engine.exe'
        $launcher = Start-Process -FilePath $exe -ArgumentList "--sunshine `"$probe`"" -WorkingDirectory $sandbox -WindowStyle Hidden -PassThru
        $uiRoot = (Join-Path $root 'UI') + '\'
        $until = [DateTime]::UtcNow.AddSeconds(45)
        $ready = $false
        $diagnostic = 'no rendered window in the isolated profile'
        do {
            Start-Sleep -Milliseconds 300
            foreach ($proc in @(Get-Process -Name flashlink_host -ErrorAction SilentlyContinue)) {
                if ($proc.Path -and $proc.Path.StartsWith($uiRoot, [StringComparison]::OrdinalIgnoreCase) -and $proc.MainWindowHandle -ne 0) {
                    $ready = Test-FlashLinkLoopback $proc.Id
                    $diagnostic = 'rendered window, no established loopback connection'
                    if ($ready) { break }
                }
            }
        } until ($ready -or [DateTime]::UtcNow -ge $until)
        if (!$ready) { throw "$kind package did not start a connected Flutter window: $diagnostic" }
        if ($launcher.HasExited -or (Test-Path -LiteralPath (Join-Path $env:LOCALAPPDATA 'FlashLink\Application\FlashLink.exe'))) {
            throw "$kind package did not run the --sunshine probe in place"
        }
        $log = Join-Path $root 'DemoHost\flashlink-sunshine.log'
        if (![IO.File]::ReadAllText($log).Contains('missing-engine.exe')) {
            throw "$kind package did not record the startup error at the expected location"
        }
        if ($kind -eq 'custom' -and (Test-Path -LiteralPath (Join-Path $env:LOCALAPPDATA 'FlashLink'))) {
            throw 'Custom installation wrote outside the chosen directory'
        }
        Write-Output "$kind package rendered the Flutter control panel and connected to the host."
    }
} finally {
    $env:LOCALAPPDATA = $originalLocal
    $env:TEMP = $originalTemp
    $env:TMP = $originalTmp
    $env:Path = $originalPath
    $env:FLASHLINK_HOST_UI_EXE = $originalFrontend
    # Only end hosts whose executable belongs to this exact test directory.
    foreach ($image in 'FlashLink','FlashLink-Windows-x64','flashlink_host') {
        foreach ($proc in @(Get-Process -Name $image -ErrorAction SilentlyContinue)) {
            if ($proc.Path -and $proc.Path.StartsWith($sandbox + '\', [StringComparison]::OrdinalIgnoreCase)) {
                $proc.Kill()
                $proc.WaitForExit()
            }
        }
    }
    $resolved = (Resolve-Path -LiteralPath $sandbox).Path
    if ([IO.Path]::GetDirectoryName($resolved) -eq [IO.Path]::GetTempPath().TrimEnd('\') -and
        [IO.Path]::GetFileName($resolved) -match '^flashlink-ui-[a-f0-9]{32}$') {
        for ($attempt = 1; $attempt -le 10; $attempt++) {
            try {
                Remove-Item -LiteralPath $resolved -Recurse -Force
                break
            } catch {
                if ($attempt -eq 10) { throw }
                Start-Sleep -Milliseconds 300
            }
        }
    }
}
