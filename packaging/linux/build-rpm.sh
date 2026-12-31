#!/usr/bin/env bash
# Builds a Fedora/RHEL/openSUSE .rpm package for StreamTV (x86_64 or aarch64).
# Requires: cargo (unless SKIP_BUILD=1), rpmbuild (on PATH)
set -euo pipefail

VERSION="${1:-0.1.1}"
RELEASE="${2:-1}"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$ROOT"

if [ "${SKIP_BUILD:-0}" != "1" ]; then
  cargo build --release
fi

BIN="$ROOT/target/release/streamtv"
BIN_BYTES=$(stat -c%s "$BIN")
MAX_BYTES=$((10 * 1024 * 1024))
echo "streamtv binary size: ${BIN_BYTES} B"
if [ "$BIN_BYTES" -ge "$MAX_BYTES" ]; then
  echo "ERROR: streamtv binary (${BIN_BYTES} B) exceeds 10 MiB budget" >&2
  exit 1
fi

RPM_ARCH="$(rpm --eval '%{_target_cpu}' 2>/dev/null || uname -m)"
RPM_TOP="$ROOT/dist/rpmbuild"
rm -rf "$RPM_TOP"
mkdir -p "$RPM_TOP"/{BUILD,RPMS,SOURCES,SPECS,SRPMS}

cat > "$RPM_TOP/SPECS/streamtv.spec" <<EOF
%global debug_package %{nil}
%define _binary_payload w9.xzdio

Name:           streamtv
Version:        ${VERSION}
Release:        ${RELEASE}
Summary:        Standalone GPU-accelerated IPTV desktop player
License:        GPL-3.0-or-later
URL:            https://github.com/HuynhBio/StreamTV
Requires:       (mpv-libs or libmpv2 or libmpv1)
Requires:       (vulkan-loader or libvulkan1)
Requires:       (libxkbcommon or libxkbcommon0)
Recommends:     ffmpeg

%description
Fast native IPTV player built with Rust, GPUI, and libmpv supporting
M3U/M3U8/TXT playlists, failover mirrors, XMLTV EPG, Catch-up, Xtream Codes,
and stream recording on Wayland and X11.

%install
install -Dm755 "${BIN}" %{buildroot}%{_bindir}/streamtv
install -Dm644 "${ROOT}/packaging/linux/streamtv.desktop" %{buildroot}%{_datadir}/applications/streamtv.desktop
install -Dm644 "${ROOT}/assets/logo.svg" %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/streamtv.svg
install -Dm644 "${ROOT}/LICENSE" %{buildroot}%{_datadir}/licenses/streamtv/LICENSE
install -Dm644 "${ROOT}/THIRD_PARTY_NOTICES.md" %{buildroot}%{_datadir}/licenses/streamtv/THIRD_PARTY_NOTICES.md

%files
%{_bindir}/streamtv
%{_datadir}/applications/streamtv.desktop
%{_datadir}/icons/hicolor/scalable/apps/streamtv.svg
%license %{_datadir}/licenses/streamtv/LICENSE
%license %{_datadir}/licenses/streamtv/THIRD_PARTY_NOTICES.md
EOF

rpmbuild --define "_topdir $RPM_TOP" -bb "$RPM_TOP/SPECS/streamtv.spec"

BUILT_RPM="$(find "$RPM_TOP/RPMS" -name "streamtv-${VERSION}-${RELEASE}.*.rpm" | head -n1)"
if [ -z "$BUILT_RPM" ] || [ ! -f "$BUILT_RPM" ]; then
  echo "ERROR: rpmbuild did not produce expected .rpm under $RPM_TOP/RPMS" >&2
  exit 1
fi

OUT="$ROOT/dist/streamtv-${VERSION}-${RELEASE}.${RPM_ARCH}.rpm"
cp -f "$BUILT_RPM" "$OUT"
RPM_BYTES=$(stat -c%s "$OUT")
echo "RPM package ready: $OUT (${RPM_BYTES} B)"
if [ "$RPM_BYTES" -ge "$MAX_BYTES" ]; then
  echo "ERROR: .rpm package (${RPM_BYTES} B) exceeds 10 MiB budget" >&2
  exit 1
fi
