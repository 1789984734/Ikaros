#!/usr/bin/env python3
"""从唯一主图 assets/icon_1024.png 生成 macOS 多分辨率图标包。"""

from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory


def create_mac_icon() -> None:
    scripts_dir = Path(__file__).resolve().parent
    assets_dir = scripts_dir.parent / "assets"
    master_png = assets_dir / "icon_1024.png"
    icns_path = assets_dir / "AppIcon.icns"
    renderer = scripts_dir / "macos" / "render_iconset.swift"

    with TemporaryDirectory(prefix=".ikaros-icon-", dir=assets_dir) as temporary:
        temporary_dir = Path(temporary)
        iconset_dir = temporary_dir / "AppIcon.iconset"
        iconset_dir.mkdir()
        subprocess.run(
            ["xcrun", "swift", renderer, master_png, iconset_dir],
            check=True,
        )
        generated_icns = temporary_dir / "AppIcon.icns"
        subprocess.run(
            ["iconutil", "-c", "icns", str(iconset_dir), "-o", str(generated_icns)],
            check=True,
        )
        generated_icns.replace(icns_path)

    print(f"✅ 已从主图生成 macOS 图标包：{icns_path}")


if __name__ == "__main__":
    create_mac_icon()
