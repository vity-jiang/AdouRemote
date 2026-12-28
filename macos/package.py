"""Prepare a new macOS app staging directory. Sign the completed bundle separately."""
import os
import plistlib
import re
import shutil
import struct
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ASSETS = HERE.parent / "rust" / "assets"


def app_icon():
    # Use the original 256 px PNG already embedded in the project's multi-size icon.
    ico = (ASSETS / "adou.ico").read_bytes()
    for i in range(struct.unpack_from("<H", ico, 4)[0]):
        w, h, size, pos = struct.unpack_from("<BB6xII", ico, 6 + 16 * i)
        if w == h == 0 and ico[pos:pos+8] == b"\x89PNG\r\n\x1a\n":
            png = ico[pos:pos+size]
            return struct.pack(">4sI4sI", b"icns", len(png)+16, b"ic08", len(png)+8) + png
    raise ValueError("No 256 pixel PNG in application icon")


def notices():
    cargo = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")) / "registry" / "src"
    groups = {}
    lock = (HERE / "Cargo.lock").read_text(encoding="utf-8")
    for name, version in re.findall(r'\[\[package\]\]\s+name = "(.*?)"\s+version = "(.*?)"', lock):
        path = next(cargo.glob("*/" + name + "-" + version), None)
        if not path:
            continue
        files = [p for p in path.iterdir() if p.is_file() and
                 p.name.upper().startswith(("LICENSE", "LICENCE", "NOTICE", "COPYING", "COPYRIGHT"))]
        if name == "opusic-sys":
            files.append(path / "opus" / "COPYING")
        for p in sorted(files):
            content = p.read_text(encoding="utf8", errors="replace").strip()
            groups.setdefault(content, []).append(f"{name} {version} / {p.relative_to(path).as_posix()}")
    if not any("opus/COPYING" in desc for names in groups.values() for desc in names):
        raise RuntimeError("The bundled Opus license is missing")
    return "\n\n".join("\n".join(names) + "\n\n" + text for text, names in groups.items())


def package(bundle, executable):
    info = plistlib.loads((HERE / "Info.plist").read_bytes())
    contents = bundle / "Contents"
    resources = contents / "Resources"
    resources.mkdir(parents=True, exist_ok=False)
    binary = contents / "MacOS" / info["CFBundleExecutable"]
    binary.parent.mkdir()
    shutil.copyfile(executable, binary)
    binary.chmod(0o755)
    shutil.copyfile(HERE / "Info.plist", contents / "Info.plist")
    shutil.copyfile(ASSETS / "adou.png", resources / "adou.png")
    (resources / info["CFBundleIconFile"]).write_bytes(app_icon())
    (resources / "ThirdPartyNotices.txt").write_text(notices(), encoding="utf-8")


if __name__ == "__main__":
    package(Path(sys.argv[1]), Path(sys.argv[2]))
