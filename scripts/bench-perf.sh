#!/usr/bin/env bash
# Automated performance and binary-size measurement harness for StreamTV (Linux).
# Usage: ./scripts/bench-perf.sh [--skip-build] [test-filter]
set -euo pipefail

SKIP_BUILD=0
TEST_FILTER="${BENCH_TEST_FILTER:-}"

while [[ $# -gt 0 ]]; do
    case "$1" in
        --skip-build)
            SKIP_BUILD=1
            shift
            ;;
        *)
            TEST_FILTER="$1"
            shift
            ;;
    esac
done

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

if [[ "$SKIP_BUILD" -eq 0 ]]; then
    echo "== Building StreamTV (release) =="
    cargo build --release
fi

file_bytes() {
    local path="$1"
    if [[ -f "$path" ]]; then
        stat -c%s "$path" 2>/dev/null || wc -c < "$path"
    fi
}

format_bytes() {
    local bytes="$1"
    awk -v b="$bytes" 'BEGIN { printf "%'\''d B (%.2f MiB)", b, b / (1024 * 1024) }' 2>/dev/null \
        || awk -v b="$bytes" 'BEGIN { printf "%d B (%.2f MiB)", b, b / (1024 * 1024) }'
}

print_artifact() {
    local label="$1"
    local path="$2"
    if [[ -f "$path" ]]; then
        local bytes
        bytes="$(file_bytes "$path")"
        printf "%-34s %s\n" "$label" "$(format_bytes "$bytes")"
    else
        printf "%-34s missing (%s)\n" "$label" "$path"
    fi
}

echo ""
echo "== Artifact Sizes =="
print_artifact "streamtv" "$ROOT/target/release/streamtv"

LIBMPV_PATH=""
if command -v ldconfig >/dev/null 2>&1; then
    LIBMPV_PATH="$(ldconfig -p 2>/dev/null | awk '/libmpv\.so(\.|$)/ { print $NF; exit }' || true)"
fi
if [[ -z "$LIBMPV_PATH" ]]; then
    for candidate in /usr/lib/x86_64-linux-gnu/libmpv.so* /usr/lib64/libmpv.so* /usr/lib/libmpv.so*; do
        if [[ -e "$candidate" ]]; then
            LIBMPV_PATH="$candidate"
            break
        fi
    done
fi

if [[ -n "$LIBMPV_PATH" && -e "$LIBMPV_PATH" ]]; then
    RESOLVED_MPV="$(readlink -f "$LIBMPV_PATH" 2>/dev/null || echo "$LIBMPV_PATH")"
    print_artifact "libmpv ($(basename "$RESOLVED_MPV"))" "$RESOLVED_MPV"
else
    printf "%-34s not found on system\n" "libmpv"
fi

if [[ -d "$ROOT/dist" ]]; then
    shopt -s nullglob
    PKGS=("$ROOT/dist/"*.deb "$ROOT/dist/"*.AppImage "$ROOT/dist/"*.tar.zst "$ROOT/dist/"*.7z)
    shopt -u nullglob
    if [[ "${#PKGS[@]}" -eq 0 ]]; then
        printf "%-34s none in dist/\n" "Installer / packages"
    else
        for pkg in "${PKGS[@]}"; do
            print_artifact "$(basename "$pkg")" "$pkg"
        done
    fi
else
    printf "%-34s dist/ not present\n" "Installer / packages"
fi

echo ""
echo "== Cargo Test Benchmarks =="
if [[ -n "$TEST_FILTER" ]]; then
    cargo test "$TEST_FILTER" -- --nocapture
else
    cargo test -- --nocapture
fi

echo ""
echo "Tip: run STREAMTV_PERF=1 ./target/release/streamtv to capture startup marks, FPS, and RSS MiB."

