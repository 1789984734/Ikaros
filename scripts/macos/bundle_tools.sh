#!/usr/bin/env bash
set -euo pipefail

tools_dir=${1:?需要包内工具目录}
work_dir=${2:?需要本次构建的临时目录}
cache_dir=${3:?需要下载缓存目录}
script_dir=$(cd "$(dirname "$0")" && pwd)
notices_dir="$(dirname "$(dirname "$tools_dir")")/ThirdPartyNotices"

# 校验值随版本更新，分别取自 scrcpy 的 doc/macos.md 和 app/deps/adb_macos.sh。
scrcpy_version=v5.0.1
release_url="https://github.com/Genymobile/scrcpy/releases/download/$scrcpy_version"
arm_package="scrcpy-macos-aarch64-$scrcpy_version"
intel_package="scrcpy-macos-x86_64-$scrcpy_version"
platform_tools_zip=platform-tools_r37.0.1-darwin.zip

mkdir -p "$cache_dir" "$tools_dir" "$notices_dir"
download_dir=$(mktemp -d "$cache_dir/.download.XXXXXXXX")
trap 'rm -rf "$download_dir"' EXIT
trap 'exit 1' HUP INT TERM

matches_sha256() {
    local hash
    hash=$(shasum -a 256 < "$1") && [[ ${hash%% *} == "$2" ]]
}

cache_archive() {
    local url=$1 expected=$2 filename=${1##*/}
    if [[ -f "$cache_dir/$filename" ]] && matches_sha256 "$cache_dir/$filename" "$expected"; then
        return
    fi
    echo "正在下载 $filename"
    curl --fail --location --silent --show-error --retry 3 "$url" -o "$download_dir/$filename"
    if ! matches_sha256 "$download_dir/$filename" "$expected"; then
        echo "$filename 的 SHA-256 校验失败" >&2
        return 1
    fi
    mv -f "$download_dir/$filename" "$cache_dir/$filename"
}

cache_archive "$release_url/$arm_package.tar.gz" 33611e51977a8289e2e124b220f727895181ef2eb9060e0987a4dc2db9cf0d6b
cache_archive "$release_url/$intel_package.tar.gz" 31a5467a9e907f162b093267cbbab1276b15c6e709c2ea8159566a8d165beb50
cache_archive "https://dl.google.com/android/repository/$platform_tools_zip" ee39ad5967e95c2a07f04dbcbde96b1a0c916ba376096db5d2f498b7727a5d1d

for package in "$arm_package" "$intel_package"; do
    tar -xzf "$cache_dir/$package.tar.gz" -C "$work_dir"
done
arm="$work_dir/$arm_package"
intel="$work_dir/$intel_package"

# 两份发行包共用 Google 已签名的通用 adb 和同一个 Android 服务端。
cmp "$arm/adb" "$intel/adb"
cmp "$arm/scrcpy-server" "$intel/scrcpy-server"
install -m 755 "$arm/adb" "$tools_dir/adb"
codesign --verify --strict --all-architectures "$tools_dir/adb"
lipo -create "$arm/scrcpy" "$intel/scrcpy" -output "$tools_dir/scrcpy"
chmod 755 "$tools_dir/scrcpy"
codesign --force --sign - --identifier com.genymobile.scrcpy --timestamp=none "$tools_dir/scrcpy"
install -m 644 "$arm/scrcpy-server" "$arm/"*.png "$arm/scrcpy.1" "$arm/LICENSE" "$tools_dir"

install -m 644 "$script_dir/notices/"*.txt "$notices_dir"
install -m 644 "$arm/LICENSE" "$notices_dir/scrcpy-LICENSE.txt"
unzip -p "$cache_dir/$platform_tools_zip" platform-tools/NOTICE.txt > "$notices_dir/Android-Platform-Tools-NOTICE.txt"
