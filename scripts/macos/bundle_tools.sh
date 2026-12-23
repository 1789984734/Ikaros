#!/usr/bin/env bash
set -euo pipefail

tools_dir=${1:?需要包内工具目录}
work_dir=${2:?需要本次构建的临时目录}
cache_dir=${3:?需要下载缓存目录}
script_dir=$(cd "$(dirname "$0")" && pwd)
notices_dir="$(dirname "$(dirname "$tools_dir")")/ThirdPartyNotices"

# 校验值随版本更新，分别取自 scrcpy 的 doc/macos.md 和 app/deps/adb_macos.sh。
scrcpy_version=$(<"$script_dir/../../crates/ikaros-app/scrcpy.version")
release_url="https://github.com/Genymobile/scrcpy/releases/download/$scrcpy_version"
scrcpy_package="scrcpy-macos-aarch64-$scrcpy_version"
platform_tools_zip=platform-tools_r37.0.4-darwin.zip

mkdir -p "$tools_dir" "$notices_dir"
bash "$script_dir/../cache_archive.sh" "$cache_dir" "$release_url/$scrcpy_package.tar.gz" d17e8898825532316eb8b15fb1cd2a2c23059d621b1d5ff5918469c7b2ecf454
bash "$script_dir/../cache_archive.sh" "$cache_dir" "https://dl.google.com/android/repository/$platform_tools_zip" afc79bd65189cd57bbd55ee86cecbf5ceac7df986eb44c089fe20b2797112045

tar -xzf "$cache_dir/$scrcpy_package.tar.gz" -C "$work_dir"
arm="$work_dir/$scrcpy_package"

# 官方包中的 adb 包含两种架构。提取 arm64 切片并保留 Google 的原始签名。
lipo "$arm/adb" -thin arm64 -output "$tools_dir/adb"
codesign --verify --strict --all-architectures "$tools_dir/adb"
install -m 755 "$arm/scrcpy" "$tools_dir/scrcpy"
codesign --force --sign - --identifier com.genymobile.scrcpy --timestamp=none "$tools_dir/scrcpy"
install -m 644 "$arm/scrcpy-server" "$arm/"*.png "$arm/scrcpy.1" "$arm/LICENSE" "$tools_dir"

install -m 644 "$script_dir/notices/"*.txt "$notices_dir"
install -m 644 "$arm/LICENSE" "$notices_dir/scrcpy-LICENSE.txt"
unzip -p "$cache_dir/$platform_tools_zip" platform-tools/NOTICE.txt > "$notices_dir/Android-Platform-Tools-NOTICE.txt"
