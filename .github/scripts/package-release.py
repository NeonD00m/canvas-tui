"""Package a native Cargo release executable and smoke-test its archive."""

import subprocess
import sys
import tarfile
import tempfile
import tomllib
import zipfile
from pathlib import Path


def verify_executable(executable, version):
    def run_flag(flag):
        return subprocess.run(
            [executable, flag], check=True, capture_output=True, text=True, timeout=15
        ).stdout.strip()

    reported_version = run_flag("--version")
    if reported_version != f"canvas-tui {version}":
        raise SystemExit(f"Unexpected version from the extracted binary: {reported_version}")
    if "--version" not in run_flag("--help"):
        raise SystemExit("The extracted binary did not print the expected help")


def package(target):
    with Path("Cargo.toml").open("rb") as manifest:
        version = tomllib.load(manifest)["package"]["version"]

    windows = target.endswith("-windows-msvc")
    binary = "canvas-tui.exe" if windows else "canvas-tui"
    executable = Path("target", target, "release", binary)
    files = (executable, Path("LICENSE-MIT"), Path("LICENSE-APACHE"))
    expected_names = sorted(path.name for path in files)

    dist = Path("dist")
    dist.mkdir(exist_ok=True)
    extension = ".zip" if windows else ".tar.gz"
    archive_path = dist / f"canvas-tui-v{version}-{target}{extension}"
    with tempfile.TemporaryDirectory() as temp:
        if windows:
            with zipfile.ZipFile(archive_path, "w", zipfile.ZIP_DEFLATED) as archive:
                for path in files:
                    archive.write(path, path.name)
            with zipfile.ZipFile(archive_path) as archive:
                if sorted(archive.namelist()) != expected_names:
                    raise SystemExit(f"Unexpected contents of {archive_path}")
                archive.extractall(temp)
        else:
            with tarfile.open(archive_path, "w:gz") as archive:
                for path in files:
                    archive.add(path, arcname=path.name)
            with tarfile.open(archive_path, "r:gz") as archive:
                if sorted(archive.getnames()) != expected_names:
                    raise SystemExit(f"Unexpected contents of {archive_path}")
                archive.extractall(temp, filter="data")

        verify_executable(Path(temp) / binary, version)
    print(f"Verified {archive_path}")


if __name__ == "__main__":
    package(sys.argv[1])
