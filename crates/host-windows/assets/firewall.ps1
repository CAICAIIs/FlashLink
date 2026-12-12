$ErrorActionPreference = 'Stop'
try {
    [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
    $env:PSModulePath = "$PSHOME\Modules"
    $gui = __GUI__
    $engine = __ENGINE__
    $service = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'FlashLink Stream\sunshine.exe'
    $bases = @(__BASES__)
    $tcp = @($bases | ForEach-Object { ($_-5),$_,($_+21) })
    $udp = @($bases | ForEach-Object { ($_+9),($_+10),($_+11) })
    $rules = @(
        @{ Name='FlashLink.Nearby.UDP'; Program=$gui; Protocol='UDP'; LocalPort=@(47980) },
        @{ Name='FlashLink.Approval.TCP'; Program=$gui; Protocol='TCP'; LocalPort=@($bases | ForEach-Object { $_ - 8 }) },
        @{ Name='FlashLink.Stream.TCP'; Program=$engine; Protocol='TCP'; LocalPort=$tcp },
        @{ Name='FlashLink.Stream.UDP'; Program=$engine; Protocol='UDP'; LocalPort=$udp },
        @{ Name='FlashLink.Service.TCP'; Program=$service; Protocol='TCP'; LocalPort=$tcp },
        @{ Name='FlashLink.Service.UDP'; Program=$service; Protocol='UDP'; LocalPort=$udp }
    )
    foreach ($rule in $rules) {
        $old = Get-NetFirewallRule -Name $rule.Name -ErrorAction SilentlyContinue
        if ($old) {
            if ($old.Action -ne 'Allow' -or $old.DisplayName -ne $rule.Name) { exit 3 }
            $old | Remove-NetFirewallRule
        }
        New-NetFirewallRule @rule -DisplayName $rule.Name -Direction Inbound -Profile Private -RemoteAddress LocalSubnet -Action Allow | Out-Null
    }
    $blocked = Get-NetFirewallRule | Where-Object { $_.Enabled -eq 'True' -and $_.Action -eq 'Block' -and $_.Direction -eq 'Inbound' -and $_.Profile -match 'Private|Any' } | Get-NetFirewallApplicationFilter | Where-Object { $_.Program -in @($gui,$engine,$service) }
    if ($blocked) { exit 3 }
    if (-not (Get-NetConnectionProfile | Where-Object NetworkCategory -eq 'Private')) { exit 2 }
    exit 0
} catch {
    [Console]::Out.WriteLine($_.Exception.Message)
    exit 1
}
