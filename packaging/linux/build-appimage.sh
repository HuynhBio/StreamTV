#!/usr/bin/env bash
# Builds a Linux x86_64 AppImage for StreamTV.
# Requires: cargo, appimagetool (on PATH)
set -euo pipefail

VERSION="${1:-0.1.1}"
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

APPDIR="$ROOT/dist/StreamTV.AppDir"
rm -rf "$APPDIR"
mkdir -p "$APPDIR/usr/bin" \
         "$APPDIR/usr/share/applications" \
         "$APPDIR/usr/share/icons/hicolor/scalable/apps"

install -m755 "$ROOT/target/release/streamtv" "$APPDIR/usr/bin/streamtv"
install -m644 "$ROOT/packaging/linux/streamtv.desktop" "$APPDIR/usr/share/applications/streamtv.desktop"
install -m644 "$ROOT/packaging/linux/streamtv.desktop" "$APPDIR/streamtv.desktop"
install -m644 "$ROOT/assets/logo.svg" "$APPDIR/usr/share/icons/hicolor/scalable/apps/streamtv.svg"
install -m644 "$ROOT/assets/logo.svg" "$APPDIR/streamtv.svg"

cat > "$APPDIR/AppRun" <<'EOF'
#!/usr/bin/env bash
HERE="$(dirname "$(readlink -f "$0")")"
exec "$HERE/usr/bin/streamtv" "$@"
EOF
chmod +x "$APPDIR/AppRun"

UNAME_ARCH="$(uname -m)"
OUT="$ROOT/dist/StreamTV-${VERSION}-${UNAME_ARCH}.AppImage"
ARCH="${UNAME_ARCH}" appimagetool "$APPDIR" "$OUT"
APP_BYTES=$(stat -c%s "$OUT")
echo "AppImage ready: $OUT (${APP_BYTES} B)"
if [ "$APP_BYTES" -ge "$MAX_BYTES" ]; then
  echo "ERROR: AppImage (${APP_BYTES} B) exceeds 10 MiB budget" >&2
  exit 1
fi

