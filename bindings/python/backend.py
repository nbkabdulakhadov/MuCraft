"""Makes the wheel: the package with the shared library in it.

MUCRAFT_LIB names the library (without it, that in target/release), and
MUCRAFT_PLATFORM the platform tag of the wheel (without it, this computer's).
The version is that of Cargo.toml. Needs nothing but Python.
"""

import base64
import hashlib
import os
import pathlib
import re
import sys
import sysconfig
import zipfile

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parent.parent


def _metadata(version):
    project = (HERE / "pyproject.toml").read_text("utf-8")

    def of(name):
        return re.search(rf'^{name} = "(.*)"$', project, re.M).group(1)

    lines = [
        "Metadata-Version: 2.4",
        f"Name: {of('name')}",
        f"Version: {version}",
        f"Summary: {of('description')}",
        "License-Expression: MIT",
        "License-File: LICENSE",
        "License-File: THIRD_PARTY.md",
        "Project-URL: Source, https://github.com/nbkabdulakhadov/MuCraft",
        f"Requires-Python: {of('requires-python')}",
        "Description-Content-Type: text/markdown",
        "",
        (HERE / "README.md").read_text("utf-8"),
    ]
    return "\n".join(lines).encode()


def build_wheel(wheel_directory, config_settings=None, metadata_directory=None):
    name = {"win32": "mucraft.dll", "darwin": "libmucraft.dylib"}.get(sys.platform, "libmucraft.so")
    lib = pathlib.Path(os.environ.get("MUCRAFT_LIB") or ROOT / "target" / "release" / name)
    if not lib.is_file():
        raise SystemExit(f"no {lib}: cargo build --release -p mucraft-capi")
    platform = os.environ.get("MUCRAFT_PLATFORM") or re.sub(r"[-.]", "_", sysconfig.get_platform())
    version = re.search(r'^version = "(.*)"$', (ROOT / "Cargo.toml").read_text("utf-8"), re.M).group(1)
    tag, info = f"py3-none-{platform}", f"mucraft-{version}.dist-info"
    files = {f"mucraft/{p.name}": p.read_bytes() for p in sorted((HERE / "src" / "mucraft").iterdir()) if p.suffix == ".py" or p.name == "py.typed"}
    files[f"mucraft/{lib.name}"] = lib.read_bytes()
    files[f"{info}/METADATA"] = _metadata(version)
    files[f"{info}/WHEEL"] = f"Wheel-Version: 1.0\nGenerator: mucraft\nRoot-Is-Purelib: false\nTag: {tag}\n".encode()
    for p in ("LICENSE", "THIRD_PARTY.md"):
        files[f"{info}/licenses/{p}"] = (ROOT / p).read_bytes()

    def digest(data):
        return base64.urlsafe_b64encode(hashlib.sha256(data).digest()).rstrip(b"=").decode()

    record = "".join(f"{n},sha256={digest(d)},{len(d)}\n" for n, d in files.items())
    files[f"{info}/RECORD"] = f"{record}{info}/RECORD,,\n".encode()
    wheel = f"mucraft-{version}-{tag}.whl"
    with zipfile.ZipFile(os.path.join(wheel_directory, wheel), "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
        for n, d in files.items():
            # The same input makes the same file.
            entry = zipfile.ZipInfo(n, (2020, 1, 1, 0, 0, 0))
            entry.compress_type, entry.external_attr = zipfile.ZIP_DEFLATED, 0o644 << 16
            z.writestr(entry, d)
    return wheel


def build_sdist(sdist_directory, config_settings=None):
    raise SystemExit("there is no source distribution: the library is written in Rust, see the repository")


if __name__ == "__main__":
    print(build_wheel(sys.argv[1] if len(sys.argv) > 1 else "."))
