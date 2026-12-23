#!/usr/bin/env bash
set -e

if [[ $(uname -s) != Darwin || $(uname -m) != arm64 ]]; then
    echo "本地安装仅支持 Apple 芯片的 Mac。" >&2
    exit 1
fi

# 获取项目根目录
ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
DIST_DIR="$ROOT_DIR/dist"
APP_NAME="Ikaros.app"
APP_DIR="$DIST_DIR/$APP_NAME"

echo "=================================================="
echo "🚀 开始打包 macOS 应用程序: $APP_NAME"
echo "=================================================="

# 1. 编译 Release 优化版本
echo "📦 正在编译 Apple Silicon (arm64) Release 版本..."
target=aarch64-apple-darwin
cargo build --release --target "$target" --bin ikaros --manifest-path "$ROOT_DIR/Cargo.toml"

# 2. 装配应用程序目录、元数据、图标与可执行文件
echo "📁 正在装配应用程序..."
icon="$ROOT_DIR/assets/AppIcon.icns"
if [[ ! -f "$icon" || "$ROOT_DIR/assets/icon_1024.png" -nt "$icon" ||
      "$ROOT_DIR/scripts/generate_icon.py" -nt "$icon" ||
      "$ROOT_DIR/scripts/macos/render_iconset.swift" -nt "$icon" ]]; then
    python3 "$ROOT_DIR/scripts/generate_icon.py"
fi
rm -rf "$APP_DIR"
bash "$ROOT_DIR/scripts/macos/prepare_bundle.sh" "$APP_DIR"
install -m 755 "$ROOT_DIR/target/$target/release/ikaros" "$APP_DIR/Contents/MacOS/ikaros"

# 投屏与录屏始终使用和分发包一致的内置客户端、服务端和 adb。
work_dir=$(mktemp -d "$DIST_DIR/.macos-tools.XXXXXXXX")
trap 'rm -rf "$work_dir"' EXIT
bash "$ROOT_DIR/scripts/macos/bundle_tools.sh" "$APP_DIR/Contents/Resources/tools/scrcpy" "$work_dir" "$DIST_DIR/.cache"
codesign --force --sign - --timestamp=none "$APP_DIR"
codesign --verify --deep --strict --all-architectures "$APP_DIR"

# 3. 生成可双击快速启动的终端脚本（作为轻量替代方案）
echo "🔗 生成辅助启动脚本..."
cat << 'EOF' > "$DIST_DIR/启动Ikaros.command"
#!/usr/bin/env bash
DIR="$(cd "$(dirname "$0")" && pwd)"
open "$DIR/Ikaros.app"
EOF
chmod +x "$DIST_DIR/启动Ikaros.command"

# 4. 拷贝安装至 /Applications (本地应用程序)
echo "✨ 正在安装到 /Applications (本地应用程序)..."
if [ -w "/Applications" ]; then
    rm -rf "/Applications/$APP_NAME"
    cp -R "$APP_DIR" "/Applications/$APP_NAME"
    echo "🎉 成功安装到系统应用程序: /Applications/$APP_NAME"
elif [ -w "$HOME/Applications" ]; then
    mkdir -p "$HOME/Applications"
    rm -rf "$HOME/Applications/$APP_NAME"
    cp -R "$APP_DIR" "$HOME/Applications/$APP_NAME"
    echo "🎉 成功安装到用户应用程序: $HOME/Applications/$APP_NAME"
fi

# 5. 清理编译缓存，仅保留最新应用产物
echo "🧹 清理 Cargo 编译缓存..."
cargo clean --manifest-path "$ROOT_DIR/Cargo.toml"

echo "=================================================="
echo "✅ 打包完成！"
echo "📦 独立应用包: $APP_DIR"
echo "💡 您现在可以："
echo "   1. 在 Launchpad（启动台）或 Spotlight (Cmd+Space) 搜索 'Ikaros' 直接回车打开；"
echo "   2. 在 Finder 中直接双击 /Applications/$APP_NAME 启动；"
echo "   3. 将 $APP_NAME 拖拽固定到 Dock 栏方便一键启动。"
echo "=================================================="
