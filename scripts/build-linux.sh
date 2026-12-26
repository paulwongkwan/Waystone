#!/usr/bin/env bash
set -euo pipefail

VERSION="${1:-0.1.0-beta.27}"
RAW_ARCH="${2:-$(uname -m)}"
case "$RAW_ARCH" in
  x86_64|amd64)
    ARCH_NAME="x86_64"
    DEB_ARCH="amd64"
    APPIMAGE_ARCH="x86_64"
    ;;
  aarch64|arm64)
    ARCH_NAME="aarch64"
    DEB_ARCH="arm64"
    APPIMAGE_ARCH="aarch64"
    ;;
  *)
    echo "Unsupported Linux architecture: $RAW_ARCH" >&2
    exit 1
    ;;
esac
HOST_RAW_ARCH="$(uname -m)"
case "$HOST_RAW_ARCH" in
  x86_64|amd64) HOST_ARCH="x86_64" ;;
  aarch64|arm64) HOST_ARCH="aarch64" ;;
  *) HOST_ARCH="$HOST_RAW_ARCH" ;;
esac
if [[ "$ARCH_NAME" != "$HOST_ARCH" ]]; then
  echo "Error: requested Linux architecture '$ARCH_NAME' does not match host architecture '$HOST_ARCH' (native build only)." >&2
  exit 1
fi
# Debian versions treat '-' as revision separator; use '~' for prereleases so 0.1.0~beta.9 < 0.1.0
DEB_VERSION="${VERSION//-/\~}"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
DIST_DIR="$REPO_ROOT/dist"

cd "$REPO_ROOT"

echo "Building Waystone ($VERSION) for Linux ${ARCH_NAME}..."
WAYSTONE_RELEASE_VERSION="$VERSION" cargo build --release

BIN_PATH="$REPO_ROOT/target/release/waystone"
if [[ ! -f "$BIN_PATH" ]]; then
  echo "Error: compiled binary not found at $BIN_PATH" >&2
  exit 1
fi

mkdir -p "$DIST_DIR"
WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

DESKTOP_CONTENT="[Desktop Entry]
Type=Application
Name=Waystone
GenericName=MCP Gateway & Skill Hub
Comment=Slim, native cross-platform Skill & MCP Gateway
Exec=waystone
Icon=waystone
Terminal=false
Categories=Development;Utility;
StartupWMClass=waystone
"

# 1. Portable tar.gz
TAR_NAME="Waystone-${VERSION}-linux-${ARCH_NAME}.tar.gz"
TAR_STAGE="$WORK_DIR/tar/waystone-${VERSION}-linux-${ARCH_NAME}"
mkdir -p "$TAR_STAGE"
cp "$BIN_PATH" "$TAR_STAGE/waystone"
chmod +x "$TAR_STAGE/waystone"
cp "$REPO_ROOT/assets/icon.png" "$TAR_STAGE/waystone.png"
printf '%s' "$DESKTOP_CONTENT" > "$TAR_STAGE/waystone.desktop"
tar -C "$WORK_DIR/tar" -czf "$DIST_DIR/$TAR_NAME" "waystone-${VERSION}-linux-${ARCH_NAME}"

# 2. Debian (.deb) package
DEB_NAME="Waystone-${VERSION}-linux-${DEB_ARCH}.deb"
DEB_STAGE="$WORK_DIR/deb"
mkdir -p \
  "$DEB_STAGE/DEBIAN" \
  "$DEB_STAGE/usr/bin" \
  "$DEB_STAGE/usr/share/applications" \
  "$DEB_STAGE/usr/share/icons/hicolor/256x256/apps"

cp "$BIN_PATH" "$DEB_STAGE/usr/bin/waystone"
chmod 0755 "$DEB_STAGE/usr/bin/waystone"
cp "$REPO_ROOT/assets/icon.png" "$DEB_STAGE/usr/share/icons/hicolor/256x256/apps/waystone.png"
printf '%s' "$DESKTOP_CONTENT" > "$DEB_STAGE/usr/share/applications/waystone.desktop"

cat > "$DEB_STAGE/DEBIAN/control" <<EOF
Package: waystone
Version: ${DEB_VERSION}
Section: utils
Priority: optional
Architecture: ${DEB_ARCH}
Maintainer: Waystone Contributors <noreply@github.com>
Depends: libc6, libfontconfig1, libxkbcommon0, libssl3 | libssl1.1
Description: Slim, native cross-platform Skill & MCP Gateway
 Single local proxy and control plane for Model Context Protocol (MCP)
 tools and Agent Skills across AI coding assistants.
EOF

dpkg-deb --root-owner-group --build "$DEB_STAGE" "$DIST_DIR/$DEB_NAME"

# 3. AppImage
APPIMAGE_NAME="Waystone-${VERSION}-linux-${ARCH_NAME}.AppImage"
APPDIR="$WORK_DIR/Waystone.AppDir"
mkdir -p "$APPDIR/usr/bin" "$APPDIR/usr/share/icons/hicolor/256x256/apps"
cp "$BIN_PATH" "$APPDIR/usr/bin/waystone"
chmod 0755 "$APPDIR/usr/bin/waystone"
cp "$REPO_ROOT/assets/icon.png" "$APPDIR/waystone.png"
cp "$REPO_ROOT/assets/icon.png" "$APPDIR/.DirIcon"
cp "$REPO_ROOT/assets/icon.png" "$APPDIR/usr/share/icons/hicolor/256x256/apps/waystone.png"
printf '%s' "$DESKTOP_CONTENT" > "$APPDIR/waystone.desktop"

cat > "$APPDIR/AppRun" <<'EOF'
#!/usr/bin/env bash
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
exec "$HERE/usr/bin/waystone" "$@"
EOF
chmod 0755 "$APPDIR/AppRun"

APPIMAGETOOL_BIN="$(command -v appimagetool || true)"
if [[ -z "$APPIMAGETOOL_BIN" ]]; then
  APPIMAGETOOL_BIN="$WORK_DIR/appimagetool-${APPIMAGE_ARCH}.AppImage"
  echo "Downloading appimagetool-${APPIMAGE_ARCH}.AppImage..."
  curl -fsSL -o "$APPIMAGETOOL_BIN" \
    "https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-${APPIMAGE_ARCH}.AppImage"
  chmod +x "$APPIMAGETOOL_BIN"
fi

ARCH="${APPIMAGE_ARCH}" "$APPIMAGETOOL_BIN" --appimage-extract-and-run "$APPDIR" "$DIST_DIR/$APPIMAGE_NAME"
chmod +x "$DIST_DIR/$APPIMAGE_NAME"

SUMS_FILE="SHA256SUMS.linux-${ARCH_NAME}.txt"
(cd "$DIST_DIR" && sha256sum "$APPIMAGE_NAME" "$DEB_NAME" "$TAR_NAME" > "$SUMS_FILE")
echo "Linux packaging complete:"
ls -lh "$DIST_DIR/$APPIMAGE_NAME" "$DIST_DIR/$DEB_NAME" "$DIST_DIR/$TAR_NAME"
cat "$DIST_DIR/$SUMS_FILE"
