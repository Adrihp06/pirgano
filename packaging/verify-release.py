"""Validate the exact set of artifacts and restore executable bits lost on upload."""
import hashlib
from pathlib import Path
import shutil
import sys
import zipfile

PLATFORMS = ("linux-x64", "linux-arm64", "darwin-x64", "darwin-arm64", "win32-x64")


def sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def prepare(version):
    for platform in PLATFORMS:
        source = Path("wheels", f"dist-{platform}")
        wheel, = source.glob(f"pirgano_search-{version}-*.whl")
        binary = source / f"pirgano-{platform}"
        expected = {f"{sha256(p)}  {p.name}" for p in (wheel, binary)}
        if set((source / "SHA256SUMS").read_text().splitlines()) != expected:
            sys.exit(f"Invalid checksum manifest for {platform}")
        name = "pirgano.exe" if platform.startswith("win32") else "pirgano"
        with zipfile.ZipFile(wheel) as archive:
            script, = [p for p in archive.namelist() if p.endswith(f".data/scripts/{name}")]
            if archive.read(script) != binary.read_bytes():
                sys.exit(f"{name} differs from the wheel for {platform}")
        destination = Path("bins", platform, name)
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(binary, destination)
        destination.chmod(0o755)
        destination.with_name(name + ".sha256").write_text(f"{sha256(destination)}  {name}\n")
        Path("dist").mkdir(exist_ok=True)
        if Path("dist", wheel.name).exists():
            sys.exit(f"Duplicate wheel filename {wheel.name}")
        shutil.copyfile(wheel, Path("dist", wheel.name))


if __name__ == "__main__":
    prepare(sys.argv[1])
