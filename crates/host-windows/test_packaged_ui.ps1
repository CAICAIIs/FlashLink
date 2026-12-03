param([Parameter(Mandatory)][string]$PackageDirectory)
$ErrorActionPreference = 'Stop'
$packages = (Resolve-Path -LiteralPath $PackageDirectory).Path
$sandbox = Join-Path ([IO.Path]::GetTempPath()) ('flashlink-ui-' + [Guid]::NewGuid().ToString('N'))
[void][IO.Directory]::CreateDirectory($sandbox)
$originalLocal = $env:LOCALAPPDATA
$originalPath = $env:Path
$originalFrontend = $env:FLASHLINK_HOST_UI_EXE
try {
    $env:FLASHLINK_HOST_UI_EXE = $null
    $portable = Join-Path $sandbox 'portable'
    Expand-Archive -LiteralPath (Join-Path $packages 'FlashLink-Windows-x64.zip') -DestinationPath $portable
    $env:Path = "$env:SystemRoot\System32;$env:SystemRoot"
    foreach ($kind in 'portable','single') {
        $env:LOCALAPPDATA = Join-Path $sandbox "profile-$kind"
        $exe = if ($kind -eq 'single') { Join-Path $packages 'FlashLink-Windows-x64.exe' } else { Join-Path $portable 'FlashLink.exe' }
        # Exercise the normal launcher, cache extraction, first frame and loopback
        # handshake without starting Sunshine, configuring displays, or requesting UAC.
        $probe = Join-Path $sandbox 'missing-engine.exe'
        $null = Start-Process -FilePath $exe -ArgumentList "--sunshine `"$probe`"" -WorkingDirectory $packages -WindowStyle Hidden -PassThru
        $uiRoot = (Join-Path $env:LOCALAPPDATA 'FlashLink\UI') + '\'
        $until = [DateTime]::UtcNow.AddSeconds(45)
        $ready = $false
        $diagnostic = 'no rendered window in the isolated profile'
        do {
            Start-Sleep -Milliseconds 300
            foreach ($proc in @(Get-Process -Name flashlink_host -ErrorAction SilentlyContinue)) {
                if ($proc.Path -and $proc.Path.StartsWith($uiRoot, [StringComparison]::OrdinalIgnoreCase) -and $proc.MainWindowHandle -ne 0) {
                    $connections = @(Get-NetTCPConnection -OwningProcess $proc.Id -State Established -ErrorAction SilentlyContinue -ErrorVariable connectionError |
                        Where-Object RemoteAddress -eq '127.0.0.1')
                    $ready = $connections.Count -gt 0
                    $diagnostic = "rendered window, no established loopback connection. $connectionError"
                    if ($ready) { break }
                }
            }
        } until ($ready -or [DateTime]::UtcNow -ge $until)
        if (!$ready) { throw "$kind package did not start a connected Flutter window: $diagnostic" }
        Write-Output "$kind package rendered the Flutter control panel and connected to the host."
    }
} finally {
    $env:LOCALAPPDATA = $originalLocal
    $env:Path = $originalPath
    $env:FLASHLINK_HOST_UI_EXE = $originalFrontend
    # The single-file launcher moves to the isolated Application directory. Only
    # end hosts whose executable belongs to this exact test directory.
    foreach ($image in 'FlashLink','flashlink_host') {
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
