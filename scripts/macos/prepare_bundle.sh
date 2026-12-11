#!/usr/bin/env bash
set -euo pipefail

script_dir="$(cd "$(dirname "$0")" && pwd)"
root_dir="$(cd "$script_dir/../.." && pwd)"
contents="${1:?请传入应用包路径}/Contents"

# cargo pkgid 的片段可能是 version 或 package@version。
package_id="$(cargo pkgid --locked --manifest-path "$root_dir/Cargo.toml" -p ikaros-app)"
version="${package_id##*#}"
version="${version##*@}"

mkdir -p "$contents/MacOS" "$contents/Resources"
install -m 644 "$root_dir/assets/AppIcon.icns" "$contents/Resources/AppIcon.icns"
install -m 644 "$script_dir/Info.plist" "$contents/Info.plist"
plutil -insert CFBundleShortVersionString -string "$version" "$contents/Info.plist"
