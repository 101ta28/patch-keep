"""Package a reviewed x64 build for an offline Windows acceptance test."""
import argparse
import hashlib
import os
import struct
import tempfile
import zipfile
from pathlib import Path

root = Path(__file__).resolve().parents[2]
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--bin-dir", type=Path, default=root / "target/release")
parser.add_argument("--phase", choices=("phase1", "phase2", "phase3", "phase4"), default="phase1")
args = parser.parse_args()
output = root / "target" / args.phase / "patchkeep-windows-x64.zip"
files = {
    **{f"manager/{s}": root / "windows" / s for s in ("State.ps1", "WinRM.ps1")},
    "runner/Provider.ps1": root / "windows/Provider.ps1",
    "runner/runner.example.toml": root / "windows/runner.example.toml",
    "setup/Register-RunnerTasks.ps1": root / "windows/Register-RunnerTasks.ps1",
    "single-device.toml": root / "policies/single-device.toml",
}
if args.phase in ("phase2", "phase3", "phase4"):
    files["fleet.toml"] = root / "policies/fleet.toml"
    files["packages/installer.example.toml"] = root / "packages/installer.example.toml"

binaries = [("manager", "patchkeep.exe"), ("runner", "patchkeep-runner.exe")]
if args.phase == "phase4":
    files["docs/phase-4-manual.png"] = root / "docs/phase-4-manual.png"
if args.phase in ("phase3", "phase4"):
    files["docs/phase-3-console.png"] = root / "docs/phase-3-console.png"
    binaries.append(("manager", "patchkeep-console.exe"))
for folder, exe in binaries:
    path = args.bin_dir / exe
    with path.open("rb") as binary:
        if binary.read(2) != b"MZ":
            raise ValueError(f"{path} is not a PE image")
        binary.seek(60)
        binary.seek(struct.unpack("<I", binary.read(4))[0])
        if binary.read(6) != b"PE\0\0\x64\x86":
            raise ValueError(f"{path} is not an AMD64 PE image")
    files[f"{folder}/{exe}"] = path
for pattern in ("docs/phase-*.md", "docs/adr/*.md", "scripts/phase0/*.ps1",
                "scripts/phase1/Test-ProviderFixtures.ps1", "docs/evidence/mock-validation.json"):
    for path in root.glob(pattern):
        files[path.relative_to(root).as_posix()] = path

output.parent.mkdir(parents=True, exist_ok=True)
with tempfile.TemporaryDirectory(dir=output.parent) as staging:
    package = Path(staging) / output.name
    manifest = []
    with zipfile.ZipFile(package, "w", zipfile.ZIP_DEFLATED) as archive:
        for name, path in sorted(files.items()):
            data = path.read_bytes()
            archive.writestr(name, data)
            manifest.append(f"{hashlib.sha256(data).hexdigest()}  {name}\n")
        archive.writestr("SHA256SUMS", "".join(manifest))
    os.replace(package, output)
print(f"{hashlib.sha256(output.read_bytes()).hexdigest()}  {output}")
