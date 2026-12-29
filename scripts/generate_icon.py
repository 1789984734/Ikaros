#!/usr/bin/env python3
"""在 macOS 上从 assets/icon_1024.png 生成多分辨率应用图标。"""

import argparse
from pathlib import Path
import struct
import subprocess
from tempfile import TemporaryDirectory

SCRIPTS = Path(__file__).resolve().parent
ASSETS = SCRIPTS.parent / "assets"
MASTER = ASSETS / "icon_1024.png"


def create_mac_icon() -> None:
    icns_path = ASSETS / "AppIcon.icns"
    renderer = SCRIPTS / "macos" / "render_iconset.swift"

    with TemporaryDirectory(prefix=".ikaros-icon-", dir=ASSETS) as temporary:
        temporary_dir = Path(temporary)
        iconset_dir = temporary_dir / "AppIcon.iconset"
        iconset_dir.mkdir()
        subprocess.run(
            ["xcrun", "swift", renderer, MASTER, iconset_dir],
            check=True,
        )
        generated_icns = temporary_dir / "AppIcon.icns"
        subprocess.run(
            ["iconutil", "-c", "icns", str(iconset_dir), "-o", str(generated_icns)],
            check=True,
        )
        generated_icns.replace(icns_path)

    print(f"✅ 已从主图生成 macOS 图标包：{icns_path}")


def create_windows_icon() -> None:
    sizes = (16, 20, 24, 32, 40, 48, 64, 96, 128, 256)
    header = struct.pack("<HHH", 0, 1, len(sizes))
    entry = struct.Struct("<BBBBHHII")
    offset = len(header) + entry.size * len(sizes)
    directory = bytearray()
    images = bytearray()
    with TemporaryDirectory(prefix=".ikaros-icon-", dir=ASSETS) as temporary:
        png = Path(temporary) / "icon.png"
        for size in sizes:
            subprocess.run(
                ["sips", "-Z", str(size), MASTER, "--out", png],
                check=True, stdout=subprocess.DEVNULL,
            )
            data = png.read_bytes()
            # ICO 目录用单字节表示宽高，0 代表 256 像素。
            side = size if size < 256 else 0
            directory.extend(entry.pack(side, side, 0, 0, 1, 32, len(data), offset))
            images.extend(data)
            offset += len(data)
        icon = Path(temporary) / "AppIcon.ico"
        icon.write_bytes(header + directory + images)
        icon.replace(ASSETS / icon.name)
    print(f"✅ 已从主图生成 Windows 图标包：{ASSETS / 'AppIcon.ico'}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--windows", action="store_true", help="生成 Windows ICO，默认生成 macOS ICNS")
    if parser.parse_args().windows:
        create_windows_icon()
    else:
        create_mac_icon()
