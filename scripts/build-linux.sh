#!/usr/bin/env bash
# Unified Linux (x86_64) release build & packaging script for StreamTV.
# Builds the optimized release binary (`< 10 MiB`), portable `.tar.xz`, `.deb` (when dpkg-deb
# is available), and `.AppImage` (when appimagetool is available), plus SHA-256 checksums.
#
# Usage:
#   ./scripts/build-linux.sh
#   ./scripts/build-linux.sh --target deb --skip-tests
#   ./scripts/build-linux.sh --version 0.1.0 --target all
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

VERSION=""
TARGET="all"
SKIP_TESTS=0
SKIP_BUILD=0
SKIP_SIZE_GATE=0
ARCH="$(dpkg --print-architecture 2>/dev/null || uname -m)"
[ "$ARCH" = "x86_64" ] && DEB_ARCH="amd64" || DEB_ARCH="$ARCH"
UNAME_ARCH="$(uname -m)"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --version)        VERSION="$2"; shift 2 ;;
    --target)         TARGET="$2"; shift 2 ;;
    --skip-tests)     SKIP_TESTS=1; shift ;;
    --skip-build)     SKIP_BUILD=1; shift ;;
    --skip-size-gate) SKIP_SIZE_GATE=1; shift ;;
    -h|--help)
      sed -n '2,12p' "$0"
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      exit 2
      ;;
  esac
done

if [ -z "$VERSION" ]; then
  VERSION="$(sed -nE 's/^version[[:space:]]*=[[:space:]]*"([^"]+)".*/\1/p' Cargo.toml | head -n1)"
  VERSION="${VERSION:-0.1.0}"
fi

echo "========================================"
echo " StreamTV Linux Build (v${VERSION}, ${UNAME_ARCH})"
echo " Target: ${TARGET}"
echo "========================================"

if [ "$SKIP_BUILD" -eq 0 ] && command -v pkg-config >/dev/null 2>&1; then
  missing=()
  for lib in xkbcommon wayland-client xcb; do
    pkg-config --exists "$lib" 2>/dev/null || missing+=("$lib")
  done
  if [ "${#missing[@]}" -gt 0 ]; then
    echo "WARNING: missing pkg-config dev libraries: ${missing[*]}" >&2
    echo "  Ubuntu/Debian: sudo apt install libmpv-dev libmpv2 libvulkan1 libxkbcommon-dev libwayland-dev libxcb1-dev pkg-config" >&2
    echo "  Arch Linux:    sudo pacman -S mpv vulkan-icd-loader libxkbcommon wayland libxcb" >&2
    echo "  Fedora:        sudo dnf install mpv-libs vulkan-loader libxkbcommon-devel wayland-devel libxcb-devel" >&2
  fi
fi

if [ "$SKIP_TESTS" -eq 0 ]; then
  echo ""
  echo "[1/5] Running unit tests (cargo test)..."
  cargo test
else
  echo ""
  echo "[1/5] Skipping unit tests (--skip-tests)."
fi

if [ "$SKIP_BUILD" -eq 0 ]; then
  echo ""
  echo "[2/5] Building optimized release binary (cargo build --release)..."
  cargo build --release
else
  echo ""
  echo "[2/5] Skipping release build (--skip-build)."
fi

BIN="$ROOT/target/release/streamtv"
if [ ! -f "$BIN" ]; then
  echo "ERROR: missing release binary: $BIN" >&2
  exit 1
fi

BIN_BYTES="$(stat -c%s "$BIN")"
MAX_BYTES=$((10 * 1024 * 1024))
BIN_MIB="$(awk -v b="$BIN_BYTES" 'BEGIN { printf "%.2f", b / 1048576 }')"
echo ""
echo "streamtv binary: ${BIN_BYTES} B (${BIN_MIB} MiB)"
if [ "$SKIP_SIZE_GATE" -eq 0 ] && [ "$BIN_BYTES" -ge "$MAX_BYTES" ]; then
  echo "ERROR: size gate failed — streamtv (${BIN_MIB} MiB) exceeds 10 MiB budget (pass --skip-size-gate to override)." >&2
  exit 1
fi

DIST_DIR="$ROOT/dist"
mkdir -p "$DIST_DIR"
ARTIFACTS=()

# Copy standalone binary
DIST_BIN="$DIST_DIR/streamtv-${VERSION}-linux-${UNAME_ARCH}"
install -m755 "$BIN" "$DIST_BIN"
ARTIFACTS+=("$DIST_BIN")

# Portable .tar.xz (universal Linux archive, no distro-specific packager required)
if [[ "$TARGET" == "all" || "$TARGET" == "tarball" ]]; then
  echo ""
  echo "[3/5] Building universal Linux portable tarball (.tar.xz)..."
  STAGE="$DIST_DIR/StreamTV-${VERSION}-linux-${UNAME_ARCH}"
  rm -rf "$STAGE"
  mkdir -p "$STAGE"
  install -m755 "$BIN" "$STAGE/streamtv"
  install -m644 "$ROOT/packaging/linux/streamtv.desktop" "$STAGE/streamtv.desktop"
  install -m644 "$ROOT/assets/logo.svg" "$STAGE/streamtv.svg"
  install -m644 "$ROOT/LICENSE" "$STAGE/LICENSE"
  install -m644 "$ROOT/THIRD_PARTY_NOTICES.md" "$STAGE/THIRD_PARTY_NOTICES.md"
  printf 'Portable mode enabled for StreamTV.\n' > "$STAGE/streamtv.portable"

  TAR_OUT="$DIST_DIR/StreamTV-${VERSION}-linux-${UNAME_ARCH}.tar.xz"
  rm -f "$TAR_OUT"
  XZ_OPT="-9e" tar -C "$DIST_DIR" -cJf "$TAR_OUT" "$(basename "$STAGE")"
  ARTIFACTS+=("$TAR_OUT")
else
  echo ""
  echo "[3/5] Skipping tarball (target=${TARGET})."
fi

# Debian/Ubuntu .deb
if [[ "$TARGET" == "all" || "$TARGET" == "deb" ]]; then
  echo ""
  echo "[4/5] Building Debian package (.deb)..."
  if command -v dpkg-deb >/dev/null 2>&1; then
    SKIP_BUILD=1 "$ROOT/packaging/linux/build-deb.sh" "$VERSION" "$DEB_ARCH"
    DEB_OUT="$DIST_DIR/streamtv_${VERSION}_${DEB_ARCH}.deb"
    [ -f "$DEB_OUT" ] && ARTIFACTS+=("$DEB_OUT")
  elif [ "$TARGET" = "deb" ]; then
    echo "ERROR: dpkg-deb not found on PATH." >&2
    exit 1
  else
    echo "  dpkg-deb not found — skipping .deb package."
  fi
else
  echo ""
  echo "[4/5] Skipping .deb package (target=${TARGET})."
fi

# AppImage
if [[ "$TARGET" == "all" || "$TARGET" == "appimage" ]]; then
  echo ""
  echo "[5/5] Building AppImage..."
  if command -v appimagetool >/dev/null 2>&1; then
    SKIP_BUILD=1 "$ROOT/packaging/linux/build-appimage.sh" "$VERSION"
    APP_OUT="$DIST_DIR/StreamTV-${VERSION}-${UNAME_ARCH}.AppImage"
    [ -f "$APP_OUT" ] && ARTIFACTS+=("$APP_OUT")
  elif [ "$TARGET" = "appimage" ]; then
    echo "ERROR: appimagetool not found on PATH." >&2
    exit 1
  else
    echo "  appimagetool not found — skipping AppImage."
  fi
else
  echo ""
  echo "[5/5] Skipping AppImage (target=${TARGET})."
fi

SUM_FILE="$DIST_DIR/SHA256SUMS-linux.txt"
: > "$SUM_FILE"
echo ""
echo "=== Linux Build Summary ==="
for f in "${ARTIFACTS[@]}"; do
  sz="$(stat -c%s "$f")"
  mib="$(awk -v b="$sz" 'BEGIN { printf "%.2f", b / 1048576 }')"
  name="$(basename "$f")"
  sha="$(sha256sum "$f" | awk '{print $1}')"
  printf '%s  %s\n' "$sha" "$name" >> "$SUM_FILE"
  printf '  %-44s %12d B (%6s MiB)\n' "$name" "$sz" "$mib"
done
echo "Checksums written to: $SUM_FILE"
