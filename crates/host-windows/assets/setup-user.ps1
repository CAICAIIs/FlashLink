# Only run in the interactive account. Dynamic paths are data, never PowerShell source.
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
try {
    $root = $env:FLASHLINK_SETUP_ROOT
    $exe = [IO.Path]::Combine($root, 'Application\FlashLink.exe')
    $mode = $env:FLASHLINK_SETUP_MODE
    if ($mode -eq 'stop') {
        # Pin handles before comparing image paths, never kill by name alone.
        $prefix = [IO.Path]::Combine($root, 'UI') + '\'
        $engine = [IO.Path]::Combine($root, 'Engines\Current\Sunshine')
        $images = @($exe, "$engine\FlashLinkStream.exe", "$engine\wan_bridge.exe")
        foreach ($name in 'FlashLink','flashlink_host','FlashLinkStream','wan_bridge') {
            foreach ($process in @(Get-Process -Name $name -ErrorAction SilentlyContinue)) {
                try { $null = $process.Handle; $image = $process.Path } catch { continue }
                if (!$image) { continue }
                if ($images -notcontains $image -and !($name -eq 'flashlink_host' -and
                    $image.StartsWith($prefix,[StringComparison]::OrdinalIgnoreCase))) { continue }
                if (!$process.WaitForExit(500)) {
                    if ($name -eq 'FlashLink') {
                        throw '主机尚未退出，请从系统托盘退出 FlashLink 后重试。'
                    }
                    $process.Kill()
                    if (!$process.WaitForExit(5000)) { throw "无法停止 $name" }
                }
            }
        }
        exit 0
    }

    $reg = [Microsoft.Win32.Registry]::CurrentUser
    $arp = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\FlashLink'
    $uninstall = $mode -eq 'remove'
    if (!$uninstall) {
        $key = $reg.CreateSubKey($arp)
        $key.SetValue('DisplayName','FlashLink')
        $key.SetValue('DisplayVersion',$env:FLASHLINK_SETUP_VERSION)
        $key.SetValue('Publisher','FlashLink')
        $key.SetValue('DisplayIcon',('"' + $exe + '",0'))
        $key.SetValue('InstallLocation',$root)
        $key.SetValue('UninstallString',('"' + $exe + '" --uninstall'))
        $key.SetValue('ModifyPath',('"' + $exe + '" --repair'))
        $key.Close()
    }
    $run = $reg.CreateSubKey('Software\Microsoft\Windows\CurrentVersion\Run')
    if (!$uninstall -and $env:FLASHLINK_SETUP_TRAY -eq '1') {
        $run.SetValue('FlashLink',('"' + $exe + '" --tray'))
    } elseif ($run.GetValue('FlashLink') -eq ('"' + $exe + '" --tray')) {
        $run.DeleteValue('FlashLink',$false)
    }
    $run.Close()
    # WScript.Shell converts link and target paths through the ANSI code page.
    # Shell.Application and IPersistFile keep both paths in UTF-16, even when
    # the user's profile and TEMP directory contain non-ANSI characters.
    $shell = New-Object -ComObject Shell.Application
    function Set-FlashLinkShortcut($folder, $label, $arguments, $enabled) {
        $directory = [Environment]::GetFolderPath($folder)
        if (!$directory) { throw "无法定位 Windows 快捷方式目录 $folder" }
        $path = [IO.Path]::Combine($directory, "$label.lnk")
        if ($uninstall -or !$enabled) {
            if ([IO.File]::Exists($path)) {
                $link = $shell.NameSpace($directory).ParseName("$label.lnk").GetLink()
                if ($link.Path -eq $exe) { [IO.File]::Delete($path) }
            }
            return
        }
        # Shell.Application edits existing files. Start with a blank shell
        # link, then save the completed shortcut to its final location.
        $name = [Guid]::NewGuid().ToString('N') + '.lnk'
        $temp = [IO.Path]::GetTempPath()
        $stage = [IO.Path]::Combine($temp, $name)
        try {
            $class = [Type]::GetTypeFromCLSID([Guid]'00021401-0000-0000-C000-000000000046')
            $blank = [Activator]::CreateInstance($class)
            $save = [Runtime.InteropServices.ComTypes.IPersistFile].GetMethod('Save')
            $save.Invoke($blank, @($stage, $true))
            $link = $shell.NameSpace($temp).ParseName($name).GetLink()
            $link.Path = $exe
            $link.Arguments = $arguments
            $link.WorkingDirectory = [IO.Path]::GetDirectoryName($exe)
            $link.Save($path)
        } finally {
            [IO.File]::Delete($stage)
        }
    }
    Set-FlashLinkShortcut 'DesktopDirectory' 'FlashLink' '' ($env:FLASHLINK_SETUP_DESKTOP -eq '1')
    Set-FlashLinkShortcut 'Programs' 'FlashLink' '' ($env:FLASHLINK_SETUP_MENU -eq '1')
    Set-FlashLinkShortcut 'Programs' '卸载 FlashLink' '--uninstall' ($env:FLASHLINK_SETUP_MENU -eq '1')
    if ($uninstall) {
        $key = $reg.OpenSubKey($arp)
        if ($key -and $key.GetValue('InstallLocation') -eq $root) {
            $key.Close()
            $reg.DeleteSubKey($arp,$false)
        }
    }
} catch {
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 1
}
