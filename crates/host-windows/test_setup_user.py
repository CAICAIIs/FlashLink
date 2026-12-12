"""Exercise setup-user.ps1 in Windows PowerShell 5.1 with no live user integrations."""

import base64
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


SCRIPT = Path(__file__).parent / "assets" / "setup-user.ps1"
ARP = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\FlashLink"
RUN = r"Software\Microsoft\Windows\CurrentVersion\Run"
DESKTOP = r"DesktopDirectory\FlashLink.lnk"
MENU = r"Programs\FlashLink.lnk"
REMOVE = r"Programs\卸载 FlashLink.lnk"

# Read back the saved fixture links using a fresh shell object.
# HKCU is an in-memory map that survives install, in-place changes and removal.
HARNESS = r"""
$ErrorActionPreference = 'Stop'
if ($PSVersionTable.PSVersion.ToString(2) -ne '5.1') { throw 'Expected Windows PowerShell 5.1' }
class FixtureKey {
    [hashtable] $Values = @{}
    [void] SetValue($name, $value) { $this.Values[$name] = $value }
    [object] GetValue($name) { return $this.Values[$name] }
    [void] DeleteValue($name, $required) { $this.Values.Remove($name) }
    [void] Close() {}
}
class FixtureHive {
    [hashtable] $Keys = @{}
    [FixtureKey] CreateSubKey($name) {
        if (!$this.Keys.ContainsKey($name)) { $this.Keys[$name] = [FixtureKey]::new() }
        return $this.Keys[$name]
    }
    [FixtureKey] OpenSubKey($name) { return $this.Keys[$name] }
    [void] DeleteSubKey($name, $required) { $this.Keys.Remove($name) }
}
$hive = [FixtureHive]::new()
$base = [Environment]::CurrentDirectory
$folders = @{
    'DesktopDirectory' = [IO.Path]::Combine($base, 'DesktopDirectory')
    'Programs' = [IO.Path]::Combine($base, 'Programs')
}
$setup = {
__SCRIPT__
}
function Invoke-FixtureSetup($mode, $root, $desktop, $menu, $tray) {
    $env:FLASHLINK_SETUP_MODE = $mode
    $env:FLASHLINK_SETUP_ROOT = $root
    $env:FLASHLINK_SETUP_DESKTOP = $desktop
    $env:FLASHLINK_SETUP_MENU = $menu
    $env:FLASHLINK_SETUP_TRAY = $tray
    & $setup
    $shell = New-Object -ComObject Shell.Application
    $links = @{}
    foreach ($folder in $folders.Values) {
        foreach ($path in [IO.Directory]::GetFiles($folder, '*.lnk')) {
            $shortcut = $shell.NameSpace($folder).ParseName([IO.Path]::GetFileName($path)).GetLink()
            $links[$path.Substring($base.Length+1)] = @(
                $shortcut.Path, $shortcut.Arguments, $shortcut.WorkingDirectory
            )
        }
    }
    $keys = @{}
    foreach ($name in $hive.Keys.Keys) { $keys[$name] = $hive.Keys[$name].Values }
    ConvertTo-Json -InputObject @{links=$links; keys=$keys} -Compress -Depth 5
}
$location = $env:FLASHLINK_SETUP_ROOT
Invoke-FixtureSetup install $location 1 1 1
Invoke-FixtureSetup remove ($location + '-other') 0 0 0
Invoke-FixtureSetup install $location 0 1 0
[IO.File]::Delete([IO.Path]::Combine($location, 'Application\FlashLink.exe'))
Invoke-FixtureSetup remove $location 0 0 0
"""


@unittest.skipUnless(os.name == "nt", "Requires Windows PowerShell and Shell.Application")
class SetupUserTest(unittest.TestCase):
    def test_shortcuts_registry_and_ownership(self):
        script = SCRIPT.read_text(encoding="utf-8-sig")
        # Fail closed if a production integration point changes. Exclude the
        # process-handling branch entirely, even if a developer has a live host.
        start = script.index("    if ($mode -eq 'stop')")
        end = script.index("    $reg = [Microsoft.Win32.Registry]::CurrentUser", start)
        script = script[:start] + script[end:]
        for source, replacement in [
            ("[Microsoft.Win32.Registry]::CurrentUser", "$hive"),
            ("[Environment]::GetFolderPath($folder)", "$folders[$folder]"),
        ]:
            self.assertEqual(script.count(source), 1)
            script = script.replace(source, replacement)
        self.assertNotRegex(script.lower(), r"registry|hkcu|hklm|getfolderpath|get-process|\.kill\(")

        with tempfile.TemporaryDirectory(prefix="闪连 用户 🪟-") as temp:
            base = Path(temp).resolve()
            for name in ("DesktopDirectory", "Programs"):
                (base / name).mkdir()
            root = base / "中文 用户 🚀 O'Neil" / "FlashLink"
            exe = root / "Application" / "FlashLink.exe"
            exe.parent.mkdir(parents=True)
            exe.touch()
            env = dict(os.environ, TEMP=str(base), TMP=str(base), FLASHLINK_SETUP_ROOT=str(root),
                       FLASHLINK_SETUP_VERSION="1.2.3")
            powershell = Path(os.environ["SystemRoot"]) / "System32/WindowsPowerShell/v1.0/powershell.exe"
            source = HARNESS.replace("__SCRIPT__", script)
            encoded = base64.b64encode(source.encode("utf-16-le")).decode()
            run = subprocess.run([powershell, "-NoProfile", "-NonInteractive", "-EncodedCommand", encoded],
                                 env=env, cwd=base, creationflags=subprocess.CREATE_NO_WINDOW,
                                 capture_output=True, timeout=30)
            self.assertEqual(run.returncode, 0, run.stderr.decode(errors="replace"))
            installed, foreign, changed, removed = map(json.loads, run.stdout.decode("utf-8-sig").splitlines())
            self.assertEqual(list(base.glob("*.lnk")), [])

        self.assertEqual(installed["keys"][ARP], {
            "DisplayName": "FlashLink", "DisplayVersion": "1.2.3", "Publisher": "FlashLink",
            "InstallLocation": str(root), "DisplayIcon": f'"{exe}",0',
            "UninstallString": f'"{exe}" --uninstall', "ModifyPath": f'"{exe}" --repair',
        })
        self.assertEqual(installed["keys"][RUN]["FlashLink"], f'"{exe}" --tray')
        self.assertEqual(installed["links"], {
            path: [str(exe), "--uninstall" if path == REMOVE else "", str(exe.parent)]
            for path in (DESKTOP, MENU, REMOVE)
        })
        self.assertEqual(foreign, installed)
        self.assertEqual(set(changed["links"]), {MENU, REMOVE})
        self.assertEqual(changed["keys"][RUN], {})
        self.assertEqual(removed, {"links": {}, "keys": {RUN: {}}})


if __name__ == "__main__":
    unittest.main()
