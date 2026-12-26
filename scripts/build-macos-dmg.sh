#!/usr/bin/env bash
set -euo pipefail

VERSION="${1:-0.1.0-beta.26}"
BASE_VER="${VERSION%%[-+]*}"
if [[ "$VERSION" =~ ^([0-9]+\.[0-9]+\.[0-9]+)-beta\.([0-9]+) ]]; then
  BUNDLE_NUM="${BASH_REMATCH[1]}.${BASH_REMATCH[2]}"
elif [[ "$VERSION" =~ ^([0-9]+\.[0-9]+\.[0-9]+)-rc\.([0-9]+) ]]; then
  BUNDLE_NUM="${BASH_REMATCH[1]}.$((1000 + 10#${BASH_REMATCH[2]}))"
elif [[ "$VERSION" =~ ^([0-9]+\.[0-9]+\.[0-9]+)-[^0-9]*([0-9]+) ]]; then
  BUNDLE_NUM="${BASH_REMATCH[1]}.${BASH_REMATCH[2]}"
else
  BUNDLE_NUM="${BASE_VER}.9999"
fi
xml_escape() {
  local s="$1"
  s="${s//&/&amp;}"
  s="${s//</&lt;}"
  s="${s//>/&gt;}"
  s="${s//\"/&quot;}"
  s="${s//\'/&apos;}"
  printf '%s' "$s"
}
VERSION_XML="$(xml_escape "$VERSION")"
BUNDLE_NUM_XML="$(xml_escape "$BUNDLE_NUM")"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
DIST_DIR="$REPO_ROOT/dist"
APP_NAME="Waystone.app"
APP_DIR="$DIST_DIR/$APP_NAME"
TARGET="aarch64-apple-darwin"

cd "$REPO_ROOT"

echo "Building Waystone ($VERSION) for $TARGET..."
rustup target add "$TARGET" >/dev/null 2>&1 || true
WAYSTONE_RELEASE_VERSION="$VERSION" cargo build --release --target "$TARGET"

BIN_PATH="$REPO_ROOT/target/$TARGET/release/waystone"
if [[ ! -f "$BIN_PATH" ]]; then
  echo "Error: compiled binary not found at $BIN_PATH" >&2
  exit 1
fi

rm -rf "$APP_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"
cp "$BIN_PATH" "$APP_DIR/Contents/MacOS/waystone"
chmod +x "$APP_DIR/Contents/MacOS/waystone"

# Build Waystone.icns from assets/icon.png
WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

ICONSET_DIR="$WORK_DIR/Waystone.iconset"
mkdir -p "$ICONSET_DIR"
SRC_ICON="$REPO_ROOT/assets/icon.png"

sips -z 16 16     "$SRC_ICON" --out "$ICONSET_DIR/icon_16x16.png" >/dev/null
sips -z 32 32     "$SRC_ICON" --out "$ICONSET_DIR/icon_16x16@2x.png" >/dev/null
sips -z 32 32     "$SRC_ICON" --out "$ICONSET_DIR/icon_32x32.png" >/dev/null
sips -z 64 64     "$SRC_ICON" --out "$ICONSET_DIR/icon_32x32@2x.png" >/dev/null
sips -z 128 128   "$SRC_ICON" --out "$ICONSET_DIR/icon_128x128.png" >/dev/null
sips -z 256 256   "$SRC_ICON" --out "$ICONSET_DIR/icon_128x128@2x.png" >/dev/null
sips -z 256 256   "$SRC_ICON" --out "$ICONSET_DIR/icon_256x256.png" >/dev/null
sips -z 512 512   "$SRC_ICON" --out "$ICONSET_DIR/icon_256x256@2x.png" >/dev/null
sips -z 512 512   "$SRC_ICON" --out "$ICONSET_DIR/icon_512x512.png" >/dev/null
sips -z 1024 1024 "$SRC_ICON" --out "$ICONSET_DIR/icon_512x512@2x.png" >/dev/null
iconutil -c icns "$ICONSET_DIR" -o "$APP_DIR/Contents/Resources/Waystone.icns"

cat > "$APP_DIR/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>en</string>
    <key>CFBundleDisplayName</key>
    <string>Waystone</string>
    <key>CFBundleExecutable</key>
    <string>waystone</string>
    <key>CFBundleIconFile</key>
    <string>Waystone</string>
    <key>CFBundleIdentifier</key>
    <string>com.waystone.gateway</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>Waystone</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>$VERSION_XML</string>
    <key>CFBundleVersion</key>
    <string>$BUNDLE_NUM_XML</string>
    <key>LSMinimumSystemVersion</key>
    <string>13.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
</dict>
</plist>
EOF

echo "Ad-hoc signing Waystone.app..."
codesign --force --deep --sign - "$APP_DIR"
codesign --verify --deep --strict "$APP_DIR"

DMG_NAME="Waystone-${VERSION}-macos-arm64.dmg"
DMG_PATH="$DIST_DIR/$DMG_NAME"
rm -f "$DMG_PATH"

STAGE_DIR="$WORK_DIR/dmg-stage"
mkdir -p "$STAGE_DIR"
cp -R "$APP_DIR" "$STAGE_DIR/"
ln -s /Applications "$STAGE_DIR/Applications"

echo "Packaging $DMG_NAME..."
hdiutil create -volname "Waystone" -srcfolder "$STAGE_DIR" -ov -format UDZO "$DMG_PATH" >/dev/null

(cd "$DIST_DIR" && shasum -a 256 "$DMG_NAME" > SHA256SUMS.macos.txt)
echo "macOS DMG build complete:"
ls -lh "$DMG_PATH"
cat "$DIST_DIR/SHA256SUMS.macos.txt"
