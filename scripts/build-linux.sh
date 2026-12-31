#!/usr/bin/env bash
# Minimal Linux build script for StreamTV: checks system/Rust dependencies
# (with optional --install-deps for popular distros) and builds a maximally
# size-optimized target/release/streamtv using the pinned nightly toolchain
# (`rust-toolchain.toml` + `-Z build-std=std,panic_abort` + `panic_immediate_abort`).
#
# Usage:
#   ./scripts/build-linux.sh
#   ./scripts/build-linux.sh --install-deps
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

INSTALL_DEPS=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --install-deps) INSTALL_DEPS=1; shift ;;
    -h|--help)
      sed -n '2,9p' "$0"
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      exit 2
      ;;
  esac
done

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

case " ${DISTRO_ID} ${DISTRO_LIKE} " in
  *" debian "*|*" ubuntu "*|*" linuxmint "*|*" pop "*) FAMILY="debian" ;;
  *" fedora "*|*" rhel "*|*" centos "*|*" rocky "*|*" almalinux "*) FAMILY="fedora" ;;
  *" suse "*|*" opensuse"*) FAMILY="opensuse" ;;
  *" arch "*|*" manjaro "*|*" endeavouros "*|*" cachyos "*) FAMILY="arch" ;;
  *" alpine "*) FAMILY="alpine" ;;
  *" void "*) FAMILY="void" ;;
  *" nixos "*) FAMILY="nixos" ;;
  *) FAMILY="unknown" ;;
esac

print_dep_hint() {
  case "$FAMILY" in
    debian)   echo "  sudo apt-get update && sudo apt-get install -y build-essential pkg-config libmpv-dev libmpv2 libvulkan1 libxkbcommon-dev libwayland-dev libxcb1-dev libssl-dev libsqlite3-dev" ;;
    fedora)   echo "  sudo dnf install -y gcc pkgconf-pkg-config mpv-libs mpv-libs-devel vulkan-loader libxkbcommon-devel wayland-devel libxcb-devel openssl-devel sqlite-devel" ;;
    opensuse) echo "  sudo zypper install -y gcc pkg-config libmpv2 mpv-devel libvulkan1 libxkbcommon-devel wayland-devel libxcb-devel libopenssl-devel sqlite3-devel" ;;
    arch)     echo "  sudo pacman -S --needed base-devel pkgconf mpv vulkan-icd-loader libxkbcommon wayland libxcb openssl sqlite" ;;
    alpine)   echo "  sudo apk add build-base pkgconf mpv-dev vulkan-loader libxkbcommon-dev wayland-dev libxcb-dev openssl-dev sqlite-dev" ;;
    void)     echo "  sudo xbps-install -S base-devel pkg-config mpv-devel vulkan-loader libxkbcommon-devel wayland-devel libxcb-devel openssl-devel sqlite-devel" ;;
    nixos)    echo "  nix-shell -p pkg-config mpv vulkan-loader libxkbcommon wayland libxcb openssl sqlite" ;;
    *)        echo "  Install: gcc/cc, pkg-config, libmpv, vulkan-loader, libxkbcommon-dev, wayland-dev, libxcb-dev, openssl-dev, sqlite3-dev" ;;
  esac
}

install_distro_deps() {
  local sudo_cmd=""
  if [ "$(id -u)" -ne 0 ] && command -v sudo >/dev/null 2>&1; then
    sudo_cmd="sudo"
  fi
  echo "==> Installing dependencies for ${DISTRO_NAME} (${FAMILY})..."
  case "$FAMILY" in
    debian)
      $sudo_cmd apt-get update
      $sudo_cmd apt-get install -y build-essential pkg-config libmpv-dev libmpv2 libvulkan1 libxkbcommon-dev libwayland-dev libxcb1-dev libssl-dev libsqlite3-dev
      ;;
    fedora)
      $sudo_cmd dnf install -y gcc pkgconf-pkg-config mpv-libs mpv-libs-devel vulkan-loader libxkbcommon-devel wayland-devel libxcb-devel openssl-devel sqlite-devel
      ;;
    opensuse)
      $sudo_cmd zypper --non-interactive install gcc pkg-config libmpv2 mpv-devel libvulkan1 libxkbcommon-devel wayland-devel libxcb-devel libopenssl-devel sqlite3-devel
      ;;
    arch)
      $sudo_cmd pacman -S --needed --noconfirm base-devel pkgconf mpv vulkan-icd-loader libxkbcommon wayland libxcb openssl sqlite
      ;;
    alpine)
      $sudo_cmd apk add build-base pkgconf mpv-dev vulkan-loader libxkbcommon-dev wayland-dev libxcb-dev openssl-dev sqlite-dev
      ;;
    void)
      $sudo_cmd xbps-install -Sy base-devel pkg-config mpv-devel vulkan-loader libxkbcommon-devel wayland-devel libxcb-devel openssl-devel sqlite-devel
      ;;
    *)
      echo "ERROR: automatic --install-deps is unsupported on '${DISTRO_ID}'." >&2
      print_dep_hint >&2
      exit 1
      ;;
  esac
}

echo "========================================"
echo " StreamTV Linux Build ($(uname -m))"
echo " Distro: ${DISTRO_NAME} (${FAMILY})"
echo "========================================"

if [ "$INSTALL_DEPS" -eq 1 ]; then
  install_distro_deps
fi

echo ""
echo "[1/2] Checking build dependencies..."
missing_tools=()
for tool in cargo rustc cc pkg-config; do
  command -v "$tool" >/dev/null 2>&1 || missing_tools+=("$tool")
done

if [ "${#missing_tools[@]}" -gt 0 ]; then
  echo "ERROR: missing required tools: ${missing_tools[*]}" >&2
  echo "  Install Rust: https://rustup.rs" >&2
  print_dep_hint >&2
  exit 1
fi

missing_libs=()
for lib in xkbcommon wayland-client xcb openssl sqlite3; do
  pkg-config --exists "$lib" 2>/dev/null || missing_libs+=("$lib")
done

has_mpv=0
if pkg-config --exists mpv 2>/dev/null; then
  has_mpv=1
elif command -v ldconfig >/dev/null 2>&1 && ldconfig -p 2>/dev/null | grep -q 'libmpv\.so'; then
  has_mpv=1
fi
[ "$has_mpv" -eq 1 ] || missing_libs+=("libmpv")

if [ "${#missing_libs[@]}" -gt 0 ]; then
  echo "ERROR: missing required libraries: ${missing_libs[*]}" >&2
  print_dep_hint >&2
  echo "  Or re-run with: ./scripts/build-linux.sh --install-deps" >&2
  exit 1
fi

HOST_TRIPLE="$(rustc -vV | sed -n 's/^host: //p')"
echo "  rustc:  $(rustc --version)"
echo "  cargo:  $(cargo --version)"
echo "  target: ${HOST_TRIPLE}"
echo "  libs:   xkbcommon, wayland-client, xcb, openssl, sqlite3, libmpv OK"

echo ""
if rustc --version | grep -q 'nightly'; then
  echo "[2/2] Building release executable (nightly -Z build-std + panic_immediate_abort)..."
  CARGO_PROFILE_RELEASE_PANIC=immediate-abort cargo build --release --target "$HOST_TRIPLE" -Z panic-immediate-abort -Z build-std=std,panic_abort
  BUILT_BIN="$ROOT/target/${HOST_TRIPLE}/release/streamtv"
  mkdir -p "$ROOT/target/release"
  install -m755 "$BUILT_BIN" "$ROOT/target/release/streamtv"
else
  echo "[2/2] Building release executable (cargo build --release)..."
  cargo build --release
fi

BIN="$ROOT/target/release/streamtv"
if [ ! -f "$BIN" ]; then
  echo "ERROR: build finished but $BIN was not found." >&2
  exit 1
fi

BIN_BYTES="$(stat -c%s "$BIN")"
BIN_MIB="$(awk -v b="$BIN_BYTES" 'BEGIN { printf "%.2f", b / 1048576 }')"
BIN_MB="$(awk -v b="$BIN_BYTES" 'BEGIN { printf "%.2f", b / 1000000 }')"
echo ""
echo "=== Linux Build Complete ==="
echo "  Executable: ${BIN} (${BIN_BYTES} B / ${BIN_MIB} MiB / ${BIN_MB} MB)"
