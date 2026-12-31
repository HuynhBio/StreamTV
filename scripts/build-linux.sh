#!/usr/bin/env bash
# Unified Linux (x86_64 / aarch64) release build & packaging script for StreamTV.
# Supports popular Linux distributions:
#   - Debian / Ubuntu / Linux Mint / Pop!_OS (.deb)
#   - Fedora / RHEL / Rocky / Alma / openSUSE (.rpm)
#   - Arch Linux / Manjaro / EndeavourOS / CachyOS (.pkg.tar.zst)
#   - Cross-distro AppImage (.AppImage) & universal portable tarball (.tar.xz)
#   - Alpine Linux / Void Linux / NixOS (binary + portable .tar.xz + install-user.sh)
#
# Usage:
#   ./scripts/build-linux.sh
#   ./scripts/build-linux.sh --install-deps
#   ./scripts/build-linux.sh --target deb|rpm|arch|appimage|tarball|binary|all
#   ./scripts/build-linux.sh --version 0.1.0 --skip-tests
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

VERSION=""
TARGET="all"
SKIP_TESTS=0
SKIP_BUILD=0
SKIP_SIZE_GATE=0
INSTALL_DEPS=0

UNAME_ARCH="$(uname -m)"
case "$UNAME_ARCH" in
  x86_64)        DEB_ARCH="amd64" ;;
  aarch64|arm64) DEB_ARCH="arm64" ;;
  *)             DEB_ARCH="$(dpkg --print-architecture 2>/dev/null || echo "$UNAME_ARCH")" ;;
esac

while [[ $# -gt 0 ]]; do
  case "$1" in
    --version)        VERSION="$2"; shift 2 ;;
    --target)         TARGET="$2"; shift 2 ;;
    --install-deps)   INSTALL_DEPS=1; shift ;;
    --skip-tests)     SKIP_TESTS=1; shift ;;
    --skip-build)     SKIP_BUILD=1; shift ;;
    --skip-size-gate) SKIP_SIZE_GATE=1; shift ;;
    -h|--help)
      sed -n '2,15p' "$0"
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      exit 2
      ;;
  esac
done

case "$TARGET" in
  all|binary|tarball|deb|rpm|arch|appimage) ;;
  *)
    echo "ERROR: unsupported --target '$TARGET' (expected: all|binary|tarball|deb|rpm|arch|appimage)" >&2
    exit 2
    ;;
esac

if [ -z "$VERSION" ]; then
  VERSION="$(sed -nE 's/^version[[:space:]]*=[[:space:]]*"([^"]+)".*/\1/p' Cargo.toml | head -n1)"
  VERSION="${VERSION:-0.1.0}"
fi

# Detect Linux distribution family via /etc/os-release
DISTRO_ID="unknown"
DISTRO_LIKE=""
DISTRO_NAME="Linux"
if [ -r /etc/os-release ]; then
  # shellcheck disable=SC1091
  . /etc/os-release
  DISTRO_ID="${ID:-unknown}"
  DISTRO_LIKE="${ID_LIKE:-}"
  DISTRO_NAME="${PRETTY_NAME:-${NAME:-Linux}}"
fi

distro_family() {
  case " ${DISTRO_ID} ${DISTRO_LIKE} " in
    *" debian "*|*" ubuntu "*|*" linuxmint "*|*" pop "*) echo "debian" ;;
    *" fedora "*|*" rhel "*|*" centos "*|*" rocky "*|*" almalinux "*) echo "fedora" ;;
    *" suse "*|*" opensuse"*) echo "opensuse" ;;
    *" arch "*|*" manjaro "*|*" endeavouros "*|*" cachyos "*) echo "arch" ;;
    *" alpine "*) echo "alpine" ;;
    *" void "*) echo "void" ;;
    *" nixos "*) echo "nixos" ;;
    *) echo "unknown" ;;
  esac
}

FAMILY="$(distro_family)"

print_dep_hint() {
  case "$FAMILY" in
    debian)
      echo "  Debian/Ubuntu/Mint: sudo apt-get update && sudo apt-get install -y build-essential pkg-config libmpv-dev libmpv2 libvulkan1 libxkbcommon-dev libwayland-dev libxcb1-dev xz-utils dpkg-dev"
      ;;
    fedora)
      echo "  Fedora/RHEL/Rocky:  sudo dnf install -y gcc pkgconf-pkg-config mpv-libs mpv-libs-devel vulkan-loader libxkbcommon-devel wayland-devel libxcb-devel xz rpm-build"
      ;;
    opensuse)
      echo "  openSUSE:           sudo zypper install -y gcc pkg-config libmpv2 mpv-devel libvulkan1 libxkbcommon-devel wayland-devel libxcb-devel xz rpm-build"
      ;;
    arch)
      echo "  Arch/Manjaro:       sudo pacman -S --needed base-devel pkgconf mpv vulkan-icd-loader libxkbcommon wayland libxcb xz"
      ;;
    alpine)
      echo "  Alpine Linux:       sudo apk add build-base pkgconf mpv-dev vulkan-loader libxkbcommon-dev wayland-dev libxcb-dev xz"
      ;;
    void)
      echo "  Void Linux:         sudo xbps-install -S base-devel pkg-config mpv-devel vulkan-loader libxkbcommon-devel wayland-devel libxcb-devel xz"
      ;;
    nixos)
      echo "  NixOS:              nix-shell -p pkg-config mpv vulkan-loader libxkbcommon wayland libxcb xz"
      ;;
    *)
      echo "  Install: pkg-config, libmpv, vulkan loader, libxkbcommon-dev, wayland-dev, libxcb-dev, xz"
      ;;
  esac
}

install_distro_deps() {
  local sudo_cmd=""
  if [ "$(id -u)" -ne 0 ] && command -v sudo >/dev/null 2>&1; then
    sudo_cmd="sudo"
  fi
  echo "==> Installing system dependencies for ${DISTRO_NAME} (family: ${FAMILY})..."
  case "$FAMILY" in
    debian)
      $sudo_cmd apt-get update
      $sudo_cmd apt-get install -y build-essential pkg-config libmpv-dev libmpv2 libvulkan1 libxkbcommon-dev libwayland-dev libxcb1-dev xz-utils dpkg-dev
      ;;
    fedora)
      $sudo_cmd dnf install -y gcc pkgconf-pkg-config mpv-libs vulkan-loader libxkbcommon-devel wayland-devel libxcb-devel xz rpm-build
      ;;
    opensuse)
      $sudo_cmd zypper --non-interactive install gcc pkg-config libmpv2 libvulkan1 libxkbcommon-devel wayland-devel libxcb-devel xz rpm-build
      ;;
    arch)
      $sudo_cmd pacman -S --needed --noconfirm base-devel pkgconf mpv vulkan-icd-loader libxkbcommon wayland libxcb xz
      ;;
    alpine)
      $sudo_cmd apk add build-base pkgconf mpv-dev vulkan-loader libxkbcommon-dev wayland-dev libxcb-dev xz
      ;;
    void)
      $sudo_cmd xbps-install -Sy base-devel pkg-config mpv-devel vulkan-loader libxkbcommon-devel wayland-devel libxcb-devel xz
      ;;
    *)
      echo "ERROR: automatic --install-deps is not implemented for '${DISTRO_ID}'." >&2
      print_dep_hint >&2
      exit 1
      ;;
  esac
}

echo "========================================"
echo " StreamTV Linux Build (v${VERSION}, ${UNAME_ARCH})"
echo " Distro: ${DISTRO_NAME} (${FAMILY})"
echo " Target: ${TARGET}"
echo "========================================"

if [ "$INSTALL_DEPS" -eq 1 ]; then
  install_distro_deps
fi

if [ "$SKIP_BUILD" -eq 0 ] && command -v pkg-config >/dev/null 2>&1; then
  missing=()
  for lib in xkbcommon wayland-client xcb; do
    pkg-config --exists "$lib" 2>/dev/null || missing+=("$lib")
  done
  if [ "${#missing[@]}" -gt 0 ]; then
    echo "WARNING: missing pkg-config dev libraries: ${missing[*]}" >&2
    print_dep_hint >&2
    echo "  Tip: re-run with --install-deps to install automatically." >&2
  fi
fi

if [ "$SKIP_TESTS" -eq 0 ]; then
  echo ""
  echo "[1/7] Running unit tests (cargo test)..."
  cargo test
else
  echo ""
  echo "[1/7] Skipping unit tests (--skip-tests)."
fi

if [ "$SKIP_BUILD" -eq 0 ]; then
  echo ""
  echo "[2/7] Building optimized release binary (cargo build --release)..."
  cargo build --release
else
  echo ""
  echo "[2/7] Skipping release build (--skip-build)."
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

# 3. Universal portable .tar.xz (Ubuntu, Debian, Fedora, Arch, openSUSE, Alpine, Void, NixOS)
if [[ "$TARGET" == "all" || "$TARGET" == "tarball" ]]; then
  echo ""
  echo "[3/7] Building universal Linux portable tarball (.tar.xz)..."
  STAGE="$DIST_DIR/StreamTV-${VERSION}-linux-${UNAME_ARCH}"
  rm -rf "$STAGE"
  mkdir -p "$STAGE"
  install -m755 "$BIN" "$STAGE/streamtv"
  install -m644 "$ROOT/packaging/linux/streamtv.desktop" "$STAGE/streamtv.desktop"
  install -m644 "$ROOT/assets/logo.svg" "$STAGE/streamtv.svg"
  install -m644 "$ROOT/LICENSE" "$STAGE/LICENSE"
  install -m644 "$ROOT/THIRD_PARTY_NOTICES.md" "$STAGE/THIRD_PARTY_NOTICES.md"
  printf 'Portable mode enabled for StreamTV.\n' > "$STAGE/streamtv.portable"
  cat > "$STAGE/install-user.sh" <<'EOF'
#!/usr/bin/env bash
# Installs StreamTV for the current user (~/.local/bin + desktop menu entry).
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
mkdir -p "$HOME/.local/bin" "$HOME/.local/share/applications" "$HOME/.local/share/icons/hicolor/scalable/apps"
install -m755 "$HERE/streamtv" "$HOME/.local/bin/streamtv"
install -m644 "$HERE/streamtv.desktop" "$HOME/.local/share/applications/streamtv.desktop"
install -m644 "$HERE/streamtv.svg" "$HOME/.local/share/icons/hicolor/scalable/apps/streamtv.svg"
echo "Installed StreamTV to ~/.local/bin/streamtv"
EOF
  chmod +x "$STAGE/install-user.sh"

  TAR_OUT="$DIST_DIR/StreamTV-${VERSION}-linux-${UNAME_ARCH}.tar.xz"
  rm -f "$TAR_OUT"
  XZ_OPT="-9e" tar -C "$DIST_DIR" -cJf "$TAR_OUT" "$(basename "$STAGE")"
  ARTIFACTS+=("$TAR_OUT")
else
  echo ""
  echo "[3/7] Skipping tarball (target=${TARGET})."
fi

# 4. Debian / Ubuntu / Mint / Pop!_OS (.deb)
if [[ "$TARGET" == "all" || "$TARGET" == "deb" ]]; then
  echo ""
  echo "[4/7] Building Debian/Ubuntu package (.deb)..."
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
  echo "[4/7] Skipping .deb package (target=${TARGET})."
fi

# 5. Fedora / RHEL / Rocky / Alma / openSUSE (.rpm)
if [[ "$TARGET" == "all" || "$TARGET" == "rpm" ]]; then
  echo ""
  echo "[5/7] Building Fedora/RHEL/openSUSE package (.rpm)..."
  if command -v rpmbuild >/dev/null 2>&1; then
    SKIP_BUILD=1 "$ROOT/packaging/linux/build-rpm.sh" "$VERSION" "1"
    RPM_OUT="$(find "$DIST_DIR" -maxdepth 1 -name "streamtv-${VERSION}-1.*.rpm" | head -n1)"
    [ -n "$RPM_OUT" ] && [ -f "$RPM_OUT" ] && ARTIFACTS+=("$RPM_OUT")
  elif [ "$TARGET" = "rpm" ]; then
    echo "ERROR: rpmbuild not found on PATH (install rpm-build / rpm)." >&2
    exit 1
  else
    echo "  rpmbuild not found — skipping .rpm package."
  fi
else
  echo ""
  echo "[5/7] Skipping .rpm package (target=${TARGET})."
fi

# 6. Arch Linux / Manjaro / EndeavourOS / CachyOS (.pkg.tar.zst)
if [[ "$TARGET" == "all" || "$TARGET" == "arch" ]]; then
  echo ""
  echo "[6/7] Building Arch Linux package (.pkg.tar.zst)..."
  if command -v makepkg >/dev/null 2>&1 && [ "$(id -u)" -ne 0 ]; then
    ARCH_STAGE="$DIST_DIR/archpkg"
    rm -rf "$ARCH_STAGE"
    mkdir -p "$ARCH_STAGE"
    cp "$ROOT/packaging/linux/PKGBUILD" "$ARCH_STAGE/PKGBUILD"
    sed -i -E "s/^pkgver=.*/pkgver=${VERSION}/" "$ARCH_STAGE/PKGBUILD"
    (cd "$ARCH_STAGE" && SKIP_BUILD=1 PKGDEST="$DIST_DIR" makepkg -f --noconfirm --nodeps)
    ARCH_OUT="$(find "$DIST_DIR" -maxdepth 1 -name "streamtv-${VERSION}-*-${UNAME_ARCH}.pkg.tar.*" | head -n1)"
    [ -n "$ARCH_OUT" ] && [ -f "$ARCH_OUT" ] && ARTIFACTS+=("$ARCH_OUT")
  elif [ "$TARGET" = "arch" ]; then
    echo "ERROR: makepkg not available (or running as root, which makepkg forbids)." >&2
    exit 1
  else
    echo "  makepkg not available (or running as root) — skipping Arch .pkg.tar.zst."
  fi
else
  echo ""
  echo "[6/7] Skipping Arch package (target=${TARGET})."
fi

# 7. Cross-distro AppImage
if [[ "$TARGET" == "all" || "$TARGET" == "appimage" ]]; then
  echo ""
  echo "[7/7] Building AppImage..."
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
  echo "[7/7] Skipping AppImage (target=${TARGET})."
fi

SUM_FILE="$DIST_DIR/SHA256SUMS-linux.txt"
: > "$SUM_FILE"
echo ""
echo "=== Linux Build Summary (${DISTRO_NAME}) ==="
for f in "${ARTIFACTS[@]}"; do
  sz="$(stat -c%s "$f")"
  mib="$(awk -v b="$sz" 'BEGIN { printf "%.2f", b / 1048576 }')"
  name="$(basename "$f")"
  sha="$(sha256sum "$f" | awk '{print $1}')"
  printf '%s  %s\n' "$sha" "$name" >> "$SUM_FILE"
  printf '  %-46s %12d B (%6s MiB)\n' "$name" "$sz" "$mib"
done
echo "Checksums written to: $SUM_FILE"
