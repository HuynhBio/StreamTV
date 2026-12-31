#!/usr/bin/env bash
# Builds a Debian/Ubuntu .deb package for StreamTV.
# Requires: cargo, dpkg-deb
set -euo pipefail

VERSION="${1:-0.1.1}"
ARCH="${2:-amd64}"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$ROOT"

if [ "${SKIP_BUILD:-0}" != "1" ]; then
  cargo build --release
fi

BIN_BYTES=$(stat -c%s "$ROOT/target/release/streamtv")
MAX_BYTES=$((10 * 1024 * 1024))
echo "streamtv binary size: ${BIN_BYTES} B"
if [ "$BIN_BYTES" -ge "$MAX_BYTES" ]; then
  echo "ERROR: streamtv binary (${BIN_BYTES} B) exceeds 10 MiB budget" >&2
  exit 1
fi

PKG_DIR="$ROOT/dist/streamtv_${VERSION}_${ARCH}"
rm -rf "$PKG_DIR"
mkdir -p "$PKG_DIR/DEBIAN" \
         "$PKG_DIR/usr/bin" \
         "$PKG_DIR/usr/share/applications" \
         "$PKG_DIR/usr/share/icons/hicolor/scalable/apps"

install -m755 "$ROOT/target/release/streamtv" "$PKG_DIR/usr/bin/streamtv"
install -m644 "$ROOT/packaging/linux/streamtv.desktop" "$PKG_DIR/usr/share/applications/streamtv.desktop"
install -m644 "$ROOT/assets/logo.svg" "$PKG_DIR/usr/share/icons/hicolor/scalable/apps/streamtv.svg"

cat > "$PKG_DIR/DEBIAN/control" <<EOF
Package: streamtv
Version: ${VERSION}
Section: video
Priority: optional
Architecture: ${ARCH}
Depends: libmpv2 | libmpv1, libvulkan1, libxkbcommon0
Recommends: ffmpeg
Maintainer: Nguyễn Nhật Huỳnh
Description: Standalone GPU-accelerated IPTV desktop player
 Fast native IPTV player built with Rust, GPUI, and libmpv supporting
 M3U/M3U8/TXT playlists, failover mirrors, XMLTV EPG, Catch-up, Xtream Codes,
 and stream recording on Wayland and X11.
EOF

OUT="$ROOT/dist/streamtv_${VERSION}_${ARCH}.deb"
dpkg-deb -Zxz -z9 --build --root-owner-group "$PKG_DIR" "$OUT"
DEB_BYTES=$(stat -c%s "$OUT")
echo "Debian package ready: $OUT (${DEB_BYTES} B)"
if [ "$DEB_BYTES" -ge "$MAX_BYTES" ]; then
  echo "ERROR: .deb package (${DEB_BYTES} B) exceeds 10 MiB budget" >&2
  exit 1
fi

