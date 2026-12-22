#!/usr/bin/env bash
# 组装 灵魂流量 / SoulTraffic.app。
#
# 版本号唯一事实源是 Sources/SoulTrafficCore/Version.swift，这里读出来写进 Info.plist。
#
# 构建全部产物（命令行与 App），再组装 .app；干净工作树只跑这一条就能得到 应用与命令行工具。
#
# 用法：scripts/build-app.sh [debug|release]
#
# 环境变量：
#   UNIVERSAL=1     同时构建 arm64 与 x86_64（发布包用；默认只构本机架构）
#   BUILD_NUMBER=n  覆盖 CFBundleVersion
#   SWIFT_FLAGS=""  追加给 swift build 的参数（沙箱里跑需要）
set -euo pipefail

cd "$(dirname "$0")/.."
CONFIG="${1:-release}"
APP_NAME="SoulTraffic"
APP="build/${APP_NAME}.app"
VERSION="$(sed -n 's/.*static let version = "\(.*\)".*/\1/p' Sources/SoulTrafficCore/Version.swift | head -1)"
DEFAULT_BUILD_NUMBER="$(sed -n 's/.*buildNumber: String { "\([^"]*\)" }.*/\1/p' Sources/SoulTrafficCore/Version.swift | head -1)"
BUILD_NUMBER="${BUILD_NUMBER:-$DEFAULT_BUILD_NUMBER}"
if [ -z "$VERSION" ]; then
  echo "error: 未能从 Version.swift 读出版本号" >&2
  exit 1
fi
if [ -z "$BUILD_NUMBER" ]; then
  BUILD_NUMBER="1"
fi

# 构建开始时的源码哈希；构建成功后写进 build/source.sha256，accept.mjs 用它判断产物与源码是否一致。
SRC_HASH=""
if command -v node >/dev/null 2>&1; then
  SRC_HASH="$(node scripts/source-hash.mjs)"
else
  echo "warning: 没有 node，不写 build/source.sha256" >&2
fi

SWIFT_ARGS="-c $CONFIG"
if [ "${UNIVERSAL:-0}" = "1" ]; then
  SWIFT_ARGS="$SWIFT_ARGS --arch arm64 --arch x86_64"
fi
if [ -n "${SWIFT_FLAGS:-}" ]; then
  SWIFT_ARGS="$SWIFT_ARGS $SWIFT_FLAGS"
fi

swift build $SWIFT_ARGS
BIN_DIR="$(swift build $SWIFT_ARGS --show-bin-path)"

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN_DIR/$APP_NAME" "$APP/Contents/MacOS/$APP_NAME"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key>
    <string>${APP_NAME}</string>
    <key>CFBundleIdentifier</key>
    <string>io.github.aeeo.SoulTraffic</string>
    <key>CFBundleName</key>
    <string>${APP_NAME}</string>
    <key>CFBundleDisplayName</key>
    <string>灵魂流量</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>${VERSION}</string>
    <key>CFBundleVersion</key>
    <string>${BUILD_NUMBER}</string>
    <key>LSMinimumSystemVersion</key>
    <string>14.0</string>
    <key>LSUIElement</key>
    <true/>
    <key>LSApplicationCategoryType</key>
    <string>public.app-category.utilities</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSHumanReadableCopyright</key>
    <string>Copyright © 2026 aeeo · AGPL-3.0-only</string>
</dict>
</plist>
PLIST

# 中文显示名：Finder 与菜单栏取这里，不依赖系统语言。
mkdir -p "$APP/Contents/Resources/zh-Hans.lproj"
cat > "$APP/Contents/Resources/zh-Hans.lproj/InfoPlist.strings" <<'STRINGS'
CFBundleDisplayName = "灵魂流量";
CFBundleName = "灵魂流量";
STRINGS

node tools/icons/mac.mjs "$APP"
node tools/mac-sign.mjs "$APP"

if [ -n "$SRC_HASH" ]; then
  printf '%s\n' "$SRC_HASH" > build/source.sha256
fi

echo "built ${APP}（版本 ${VERSION}，构建号 ${BUILD_NUMBER}，架构 $(lipo -archs "$APP/Contents/MacOS/$APP_NAME")）"
echo "run:   open $APP"
echo "demo:  $APP/Contents/MacOS/$APP_NAME --demo"
echo "snap:  $APP/Contents/MacOS/$APP_NAME --demo --snapshot out.png"
