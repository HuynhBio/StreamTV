#!/usr/bin/env bash
# Builds a minimal IPTV-focused libmpv-2.dll for Windows x86_64 (~12-14 MiB unpacked,
# ~4.5-5.5 MiB compressed with LZMA2) using D3D11/DXVA2 hardware decoding and Windows SChannel TLS.
#
# Supported host environments:
#   1. Native Windows MSYS2 MINGW64 (pacman -S mingw-w64-x86_64-{toolchain,meson,ninja,nasm,pkgconf,cmake,zlib,libass,python-jinja} git make diffutils)
#   2. Linux / WSL / Docker cross-compile (apt install mingw-w64 meson ninja-build nasm yasm pkg-config git cmake python3)
#
# Usage: ./packaging/windows/build-minimal-mpv.sh [output_dir]
set -euo pipefail

OUT_DIR="${1:-$(pwd)/dist/minimal-mpv}"
WORK_DIR="${WORK_DIR:-/tmp/streamtv-minimal-mpv}"
PREFIX="$WORK_DIR/prefix"
JOBS="$(nproc 2>/dev/null || echo 4)"

FFMPEG_TAG="${FFMPEG_TAG:-n7.1.1}"
MPV_TAG="${MPV_TAG:-v0.40.0}"
LIBPLACEBO_TAG="${LIBPLACEBO_TAG:-v7.349.0}"

HOST_OS="$(uname -s)"
IS_MSYS=0
case "$HOST_OS" in
  MINGW*|MSYS*|CYGWIN*) IS_MSYS=1 ;;
esac

mkdir -p "$WORK_DIR" "$PREFIX" "$OUT_DIR"
export PKG_CONFIG_LIBDIR="$PREFIX/lib/pkgconfig"
export PKG_CONFIG_PATH="$PREFIX/lib/pkgconfig"
if [ "$IS_MSYS" -eq 1 ]; then
  export PKG_CONFIG_LIBDIR="$PREFIX/lib/pkgconfig:/mingw64/lib/pkgconfig"
  export PKG_CONFIG_PATH="$PREFIX/lib/pkgconfig:/mingw64/lib/pkgconfig"
  STRIP_BIN="strip"
  FFMPEG_CROSS_ARGS=()
  MESON_CROSS_ARGS=()
else
  STRIP_BIN="x86_64-w64-mingw32-strip"
  FFMPEG_CROSS_ARGS=(--cross-prefix=x86_64-w64-mingw32-)
  MESON_CROSS_ARGS=(--cross-file "$WORK_DIR/mingw64-cross.txt")
fi

echo "==> Host: ${HOST_OS} (MSYS2 native=${IS_MSYS}) | Jobs: ${JOBS}"
echo "==> [1/4] Fetching FFmpeg ($FFMPEG_TAG), libplacebo ($LIBPLACEBO_TAG), mpv ($MPV_TAG)..."
cd "$WORK_DIR"
[ -d ffmpeg ] || git clone --depth 1 --branch "$FFMPEG_TAG" https://github.com/FFmpeg/FFmpeg.git ffmpeg
[ -d libplacebo ] || git clone --depth 1 --branch "$LIBPLACEBO_TAG" --recursive https://code.videolan.org/videolan/libplacebo.git libplacebo
[ -d mpv ] || git clone --depth 1 --branch "$MPV_TAG" https://github.com/mpv-player/mpv.git mpv

if [ "$IS_MSYS" -eq 0 ]; then
cat > "$WORK_DIR/mingw64-cross.txt" <<EOF
[binaries]
c = 'x86_64-w64-mingw32-gcc'
cpp = 'x86_64-w64-mingw32-g++'
ar = 'x86_64-w64-mingw32-ar'
strip = 'x86_64-w64-mingw32-strip'
windres = 'x86_64-w64-mingw32-windres'
pkg-config = 'pkg-config'

[host_machine]
system = 'windows'
cpu_family = 'x86_64'
cpu = 'x86_64'
endian = 'little'

[built-in options]
c_args = ['-Os', '-ffunction-sections', '-fdata-sections']
cpp_args = ['-Os', '-ffunction-sections', '-fdata-sections']
c_link_args = ['-Wl,--gc-sections', '-static-libgcc', '-static-libstdc++', '-Wl,-Bstatic', '-lstdc++', '-lwinpthread', '-Wl,-Bdynamic']
cpp_link_args = ['-Wl,--gc-sections', '-static-libgcc', '-static-libstdc++', '-Wl,-Bstatic', '-lwinpthread', '-Wl,-Bdynamic']
EOF
fi

if [ "${FORCE_REBUILD:-0}" -eq 1 ] || [ ! -f "$PREFIX/lib/pkgconfig/libavcodec.pc" ]; then
echo "==> [2/4] Building minimal IPTV FFmpeg (D3D11VA/DXVA2 + SChannel TLS)..."
cd "$WORK_DIR/ffmpeg"
./configure \
  --arch=x86_64 \
  --target-os=mingw32 \
  "${FFMPEG_CROSS_ARGS[@]}" \
  --prefix="$PREFIX" \
  --pkg-config=pkg-config \
  --enable-static \
  --disable-shared \
  --enable-small \
  --disable-debug \
  --disable-doc \
  --disable-programs \
  --disable-everything \
  --enable-network \
  --enable-schannel \
  --enable-d3d11va \
  --enable-dxva2 \
  --enable-protocol=http,https,httpproxy,tcp,udp,udplite,rtp,file,crypto,tls,concat,data,pipe \
  --enable-demuxer=hls,mpegts,mpegtsraw,mp4,mov,flv,matroska,webm,dash,rtsp,rtp,sdp,aac,mp3,ogg,srt,webvtt,ass \
  --enable-muxer=mpegts,mp4,matroska \
  --enable-decoder=h264,hevc,vp8,vp9,av1,mpeg2video,mpeg4,aac,aac_latm,mp3,mp2,ac3,eac3,opus,flac,vorbis,pcm_s16le,dvbsub,pgssub,srt,subrip,ass,webvtt \
  --enable-parser=h264,hevc,vp8,vp9,av1,mpegvideo,mpeg4video,aac,aac_latm,mpegaudio,ac3,opus \
  --enable-bsf=h264_mp4toannexb,hevc_mp4toannexb,aac_adtstoasc,extract_extradata \
  --enable-hwaccel=h264_d3d11va,h264_d3d11va2,h264_dxva2,hevc_d3d11va,hevc_d3d11va2,hevc_dxva2,vp9_d3d11va,vp9_d3d11va2,av1_d3d11va,av1_d3d11va2,mpeg2_d3d11va,mpeg2_d3d11va2 \
  --enable-filter=cropdetect,equalizer,yadif,scale,format,aformat,aresample,anull,null \
  --extra-cflags="-Os -ffunction-sections -fdata-sections" \
  --extra-ldflags="-Wl,--gc-sections"
make -j"$JOBS"
make install
else
echo "==> [2/4] Reusing already-built FFmpeg in $PREFIX (set FORCE_REBUILD=1 to rebuild)."
fi

if [ "${FORCE_REBUILD:-0}" -eq 1 ] || [ ! -f "$PREFIX/lib/pkgconfig/libplacebo.pc" ]; then
echo "==> [3/4] Building minimal libplacebo (core only — no Vulkan/shaderc/spirv-cross)..."
cd "$WORK_DIR/libplacebo"
rm -rf build
meson setup build \
  "${MESON_CROSS_ARGS[@]}" \
  --prefix="$PREFIX" \
  --default-library=static \
  --buildtype=minsize \
  -Dvulkan=disabled \
  -Dopengl=disabled \
  -Dd3d11=disabled \
  -Dshaderc=disabled \
  -Dglslang=disabled \
  -Dlcms=disabled \
  -Ddovi=disabled \
  -Dlibdovi=disabled \
  -Ddemos=false \
  -Dtests=false
ninja -C build -j"$JOBS" install
else
echo "==> [3/4] Reusing already-built libplacebo in $PREFIX (set FORCE_REBUILD=1 to rebuild)."
fi

echo "==> [4/4] Building minimal IPTV libmpv-2.dll..."
cd "$WORK_DIR/mpv"
rm -rf build
EXTRA_MPV_ARGS=()
if [ "$IS_MSYS" -eq 1 ]; then
  EXTRA_MPV_ARGS=(
    -Dprefer_static=true
    -Dc_args="-Os -ffunction-sections -fdata-sections"
    -Dc_link_args="-Wl,--gc-sections -static-libgcc -static-libstdc++ -Wl,-Bstatic -lstdc++ -lwinpthread -Wl,-Bdynamic"
  )
fi
meson setup build \
  "${MESON_CROSS_ARGS[@]}" \
  "${EXTRA_MPV_ARGS[@]}" \
  --prefix="$PREFIX" \
  --buildtype=minsize \
  -Dlibmpv=true \
  -Dcplayer=false \
  -Dlua=disabled \
  -Djavascript=disabled \
  -Dvapoursynth=disabled \
  -Ddvdnav=disabled \
  -Dcdda=disabled \
  -Dlibbluray=disabled \
  -Dlibarchive=disabled \
  -Duchardet=disabled \
  -Drubberband=disabled \
  -Dlcms2=disabled \
  -Dvulkan=disabled \
  -Dshaderc=disabled \
  -Dspirv-cross=disabled \
  -Dgl=enabled \
  -Dgl-win32=enabled \
  -Ddirect3d=disabled \
  -Dd3d11=disabled \
  -Dd3d-hwaccel=enabled \
  -Dd3d9-hwaccel=enabled \
  -Dwasapi=enabled \
  -Dwin32-threads=enabled
ninja -C build -j"$JOBS"
"$STRIP_BIN" --strip-unneeded build/libmpv-2.dll

cp build/libmpv-2.dll "$OUT_DIR/libmpv-2.dll"
sha256sum "$OUT_DIR/libmpv-2.dll" | tee "$OUT_DIR/libmpv-2.dll.sha256"
ls -lh "$OUT_DIR/libmpv-2.dll"
