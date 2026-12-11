"""Build the private, per-machine Sunshine runtime carried by the FlashLink host."""
import hashlib
import io
import os
from pathlib import Path
import shutil
import re
import subprocess
import tempfile
import uuid
import xml.etree.ElementTree as ET
import zipfile


WIX = "http://schemas.microsoft.com/wix/2006/wi"
UPGRADE_CODE = "0056B5CF-8B48-4CF1-9982-9DC41078E5EE"
ENGINE = "Sunshine/FlashLinkStream.exe"
RUNNER = "Sunshine/tools/sunshinesvc.exe"
RESERVED = re.compile(r"^(?:CON|PRN|AUX|NUL|COM[1-9¹²³]|LPT[1-9¹²³])(?:\.|$)", re.IGNORECASE)

def product_code(version, files):
    # A rebuilt binary can differ within the same release number. Give that
    # payload an upgrade identity so Installer will replace the previous files.
    payload = hashlib.sha256()
    for name, data in sorted(files.items()):
        payload.update(name.encode() + b"\0" + hashlib.sha256(data).digest())
    return "{" + str(uuid.uuid5(uuid.UUID(UPGRADE_CODE), f"{version}:{payload.hexdigest()}")).upper() + "}"


def service_files(archive):
    # SunshineSvc resolves sunshine.exe one directory above tools. The portable
    # ZIP's compatibility launcher has the same name and opens the Flutter UI.
    files = {}
    with zipfile.ZipFile(io.BytesIO(archive)) as package:
        for entry in package.infolist():
            name = entry.filename
            if entry.is_dir():
                continue
            if name == ENGINE:
                relative = "sunshine.exe"
            elif name == RUNNER or name.startswith("Sunshine/assets/") or (
                    name.startswith("Sunshine/") and name.count("/") == 1 and name.lower().endswith(".dll")):
                relative = name.removeprefix("Sunshine/")
            else:
                continue
            parts = relative.split("/")
            if any(not part or RESERVED.match(part) or part.endswith((" ", ".")) or any(c in part for c in '\\:<>"|?*')
                   or not part.isprintable() for part in parts):
                raise ValueError(f"Invalid service runtime member: {name}")
            if relative in files:
                raise ValueError(f"Duplicate service runtime member: {name}")
            files[relative] = package.read(entry)
    for required in ("sunshine.exe", "tools/sunshinesvc.exe", "zlib1.dll", "assets/desktop.png"):
        if not files.get(required):
            raise ValueError(f"Missing service runtime member: {required}")
    if len({name.casefold() for name in files}) != len(files):
        raise ValueError("Service runtime contains colliding Windows paths")
    # The machine runtime only offers the same desktop entry as the user host.
    assets = Path(__file__).parent / "assets"
    files["assets/apps.json"] = (assets / "desktop-apps.json").read_bytes()
    files["machine-stream.conf"] = (assets / "machine-stream.conf").read_bytes()
    return files


def build_msi(archive, version, wix_bin=None):
    files = service_files(archive)
    if wix_bin is None:
        wix_bin = Path(os.environ["WIX"]) / "bin" if os.environ.get("WIX") else None
    candle = shutil.which("candle.exe", path=str(wix_bin) if wix_bin else None)
    light = shutil.which("light.exe", path=str(wix_bin) if wix_bin else None)
    if not candle or not light:
        raise ValueError("Windows packaging requires WiX 3.14. Set WIX to its installation directory.")
    with tempfile.TemporaryDirectory() as temp:
        work = Path(temp)
        root = ET.Element("Wix", xmlns=WIX)
        product_id = product_code(version, files)
        product = ET.SubElement(root, "Product", Id=product_id, Name="FlashLink Stream Runtime",
                                Language="1033", Version=version, Manufacturer="FlashLink",
                                UpgradeCode=UPGRADE_CODE)
        ET.SubElement(product, "Package", InstallerVersion="500", Compressed="yes",
                      InstallScope="perMachine", Platform="x64")
        # One product identity per published build allows repair/reinstall of the same version.
        ET.SubElement(product, "MajorUpgrade", AllowSameVersionUpgrades="yes",
                      DowngradeErrorMessage="A newer FlashLink runtime is installed.")
        ET.SubElement(product, "MediaTemplate", EmbedCab="yes")
        drive = ET.SubElement(product, "Directory", Id="TARGETDIR", Name="SourceDir")
        program_files = ET.SubElement(drive, "Directory", Id="ProgramFiles64Folder")
        install = ET.SubElement(program_files, "Directory", Id="RuntimeDir", Name="FlashLink Stream")
        feature = ET.SubElement(product, "Feature", Id="Runtime", Title="Streaming engine", Level="1")
        directories = {"": install}

        def identifier(prefix, path):
            return prefix + hashlib.sha256(path.encode()).hexdigest()[:32]

        for relative, contents in sorted(files.items()):
            source = work / "payload" / relative
            source.parent.mkdir(parents=True, exist_ok=True)
            source.write_bytes(contents)
            parent = ""
            for part in relative.split("/")[:-1]:
                folder = f"{parent}/{part}".lstrip("/")
                if folder not in directories:
                    directories[folder] = ET.SubElement(directories[parent], "Directory",
                                                        Id=identifier("D", folder), Name=part)
                parent = folder
            component_id = identifier("C", relative)
            component = ET.SubElement(directories[parent], "Component", Id=component_id, Guid="*", Win64="yes")
            ET.SubElement(component, "File", Id=identifier("F", relative), Source=str(source), KeyPath="yes")
            if relative == "tools/sunshinesvc.exe":
                # Activation belongs to the host after the console owner and enrollment are provisioned.
                ET.SubElement(component, "ServiceInstall", Id="InstallStreamService", Name="FlashLinkStream",
                              DisplayName="FlashLink Stream", Type="ownProcess", Start="disabled",
                              ErrorControl="normal", Vital="yes")
                ET.SubElement(component, "ServiceControl", Id="RemoveStreamService", Name="FlashLinkStream",
                              Stop="uninstall", Remove="uninstall", Wait="yes")
            ET.SubElement(feature, "ComponentRef", Id=component_id)
        ET.ElementTree(root).write(work / "runtime.wxs", encoding="utf-8", xml_declaration=True)
        subprocess.run([candle, "-nologo", "-arch", "x64", "runtime.wxs"], cwd=work, check=True)
        subprocess.run([light, "-nologo", "-o", "runtime.msi", "runtime.wixobj"], cwd=work, check=True)
        return (work / "runtime.msi").read_bytes()
