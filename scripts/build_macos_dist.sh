#!/usr/bin/env bash
set -euo pipefail

if [[ $(uname -s) != Darwin ]]; then
    echo "请在装有 Xcode Command Line Tools 的 Mac 上运行此脚本。" >&2
    exit 1
fi

scripts=$(cd "$(dirname "$0")" && pwd)
cd "$scripts/.."
dist_dir="$PWD/dist"
mkdir -p "$dist_dir"
work_dir=$(mktemp -d "$dist_dir/.macos-dist.XXXXXXXX")
trap 'rm -rf "$work_dir"' EXIT
trap 'exit 1' HUP INT TERM

package="$work_dir/package"
app="$package/Ikaros.app"
tools_path=Contents/Resources/tools/scrcpy
bash "$scripts/macos/prepare_bundle.sh" "$app"
version=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$app/Contents/Info.plist")
MACOSX_DEPLOYMENT_TARGET=$(/usr/libexec/PlistBuddy -c 'Print :LSMinimumSystemVersion' "$app/Contents/Info.plist")
export MACOSX_DEPLOYMENT_TARGET
zip_name="Ikaros-v${version}-macOS-universal-with-adb-scrcpy.zip"

echo "正在构建 macOS 通用 Release $version"
rustup component add --toolchain stable rustfmt
cargo +stable fmt --all -- --check
targets=(aarch64-apple-darwin x86_64-apple-darwin)
rustup target add "${targets[@]}"
target_dir=$(cargo metadata --locked --no-deps --format-version 1 |
    python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')
executables=()
for target in "${targets[@]}"; do
    cargo build --locked --release --target "$target" --bin ikaros
    executables+=("$target_dir/$target/release/ikaros")
done
lipo -create "${executables[@]}" -output "$app/Contents/MacOS/ikaros"
chmod 755 "$app/Contents/MacOS/ikaros"

bash "$scripts/macos/bundle_tools.sh" "$app/$tools_path" "$work_dir" "$dist_dir/.cache"
install -m 644 "$scripts/macos/使用说明.txt" "$package/使用说明.txt"
codesign --force --sign - --timestamp=none "$app"
# macOS 自带的 bsdtar 可显式标记 UTF-8 文件名，并保留可执行权限。
LC_ALL=en_US.UTF-8 COPYFILE_DISABLE=1 /usr/bin/tar --format zip -cf "$work_dir/$zip_name" \
    -C "$package" Ikaros.app 使用说明.txt

# 从 ZIP 解压后检验收件人拿到的二进制和资源，再替换上次成功的分发包。
echo "正在验证 ZIP、应用签名和双架构工具"
unzip -tq "$work_dir/$zip_name"
ditto -x -k "$work_dir/$zip_name" "$work_dir/解压 验证"
test -s "$work_dir/解压 验证/使用说明.txt"
unpacked="$work_dir/解压 验证/Ikaros.app"
codesign --verify --deep --strict --all-architectures "$unpacked"
for binary in "$unpacked/Contents/MacOS/ikaros" "$unpacked/$tools_path/"{adb,scrcpy}; do
    test -x "$binary"
    case $(lipo -archs "$binary") in
        'arm64 x86_64'|'x86_64 arm64') ;;
        *) echo "二进制缺少目标架构：$binary" >&2; exit 1 ;;
    esac
    codesign --verify --strict --all-architectures "$binary"
    otool -arch all -L "$binary" | awk '/^[[:space:]]/ && $1 !~ /^\/(usr\/lib|System\/Library)\// {
        print "发现外部动态库：" $1 > "/dev/stderr"; exit 1
    }'
done
unzip -tq "$unpacked/$tools_path/scrcpy-server"
"$unpacked/$tools_path/adb" version
"$unpacked/$tools_path/scrcpy" --version

mv -f "$work_dir/$zip_name" "$dist_dir/$zip_name"
echo "可分发的 ZIP：$dist_dir/$zip_name"
shasum -a 256 "$dist_dir/$zip_name"
