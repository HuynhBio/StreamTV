# Changelog

Mọi thay đổi đáng chú ý của **StreamTV** đều được ghi nhận trong tệp này theo chuẩn [Keep a Changelog](https://keepachangelog.com/vi/1.1.0/) và [Semantic Versioning](https://semver.org/).

## [0.1.1] - 2026-12-31

### Tối ưu hiệu năng & Dung lượng nhị phân
- **Giảm `-75.0%` dung lượng tệp thực thi (không dùng UPX)**: `streamtv.exe` giảm từ `24.82 MiB` (`26,022,912 B`) xuống còn **`6.20 MiB`** (`6,504,960 B`) với liên kết tĩnh CRT (`+crt-static`, không cần `VCRUNTIME140.dll`).
- **Khóa phiên bản Rust Nightly ổn định**: thêm [`rust-toolchain.toml`](rust-toolchain.toml) (`nightly-2026-12-29` + `rust-src`) và cấu hình `-Z panic-immediate-abort -Z build-std=std,panic_abort`, Fat LTO, `opt-level = "z"`, `strip = true`, `/OPT:REF /OPT:ICF` (MSVC) và `--gc-sections` (GNU/Linux).
- **Cắt sạch các thư viện nặng không cần thiết**:
  - Gỡ hoàn toàn `gpui-kit`, `gpui-kit-assets`, `reqwest`, `tokio`, `h2`, `html5ever`, `markdown`, `lsp-types`, `ropey` và 10 bộ giải mã `image` dư thừa.
  - Chuyển `ureq` sang TLS gốc của hệ điều hành (`native-tls-no-default` + `RootCerts::PlatformVerifier`: **Windows SChannel** / **Linux OpenSSL**), loại bỏ `rustls`, `ring` và `webpki-roots`.
  - Cắt các tính năng không dùng của `resvg`/`usvg` (`text`, `system-fonts`, `memmap-fonts`, `raster-images`), gỡ `regex`, `ttf-parser`, `fontdb`, `rustybuzz`, `backtrace` mặc định và bản `png 0.17` trùng lặp trong `vendor/gpui-pre`.
  - Liên kết `libsqlite3` hệ thống trên Linux (giữ `bundled` trên Windows).
  - Khử trùng lặp `accent/3ea6ff.ico` với `streamtv.ico` và cắt khung 256px thừa khỏi 6 icon accent phụ (`-297 KB` trong `.rsrc`, giữ nguyên 256×256 cho `streamtv.ico`).
- **Tối ưu RAM, CPU & tốc độ phát**:
  - **Adaptive `libmpv` cache**: giảm demuxer RAM khi xem Live từ `192 MiB → 16 MiB` (`-91.7%`), tự tràn ra đĩa (`cache-on-disk=yes`) khi tạm dừng/Timeshift; tinh chỉnh `probesize=524288` & `analyzeduration=0.8` giúp chuyển kênh nhanh hơn; nạp `libmpv` bất đồng bộ (`prewarm_library_async`).
  - **Pipeline khung hình tối ưu**: loại bỏ bản sao khung hình 1080p thừa và giới hạn `old_frame` tối đa 1; xử lý mặt nạ alpha 64-bit tại chỗ; bỏ qua khung hình lặp không đổi (`RP_SKIP_RENDERING`); bổ sung chế độ bề mặt GPU gốc `--wid` (opt-in qua `STREAMTV_NATIVE_GPU=1`).
  - **Giảm tải khi chạy nền & tương tác**: tiết lưu sự kiện chuột OSD ở `150 ms`; hỗ trợ `lavfi=[cropdetect]` ở 1 Hz cho `NativeGpu`; tự tạm dừng giải mã video (`vid=no`) khi cửa sổ bị thu nhỏ/ẩn mà không ngắt ghi hình hay PiP.
  - **Bộ nhớ ảnh & SQLite**: thu gọn cache logo xuống `96×96` / `4 MiB` LRU (`-87.5%`), đặt `PRAGMA cache_size=-2000`, `temp_store=FILE` và gọi `store::reclaim_memory()` (`PRAGMA shrink_memory` + `mimalloc` `mi_collect(true)`) sau khi nhập danh sách/EPG lớn.
  - **Streaming XMLTV EPG**: giải nén và nạp trực tiếp `.xml.gz` theo luồng (`BoundedReader` giới hạn 128 MiB + rollback transaction) thay vì nạp toàn tệp vào RAM.
  - **Chỉ mục kênh `CatalogIndex` trong RAM**: phi chuẩn hóa `stream_count`/`eff_search_name` trong SQLite và tra cứu tiếng Việt không dấu `< 1 ms` trên 10,000 kênh.

### Thêm mới
- **Thành phần UI viết gốc bằng GPUI**:
  - `src/ui/scrollbar.rs`: thanh cuộn nhẹ hỗ trợ kéo thumb và nhấp nhảy vị trí trên track chuột.
  - `src/ui/text_input.rs`: ô nhập liệu nhẹ triển khai đầy đủ `gpui::EntityInputHandler` (tương thích bộ gõ tiếng Việt Windows MS-IME & Linux IBus-Bamboo / Fcitx5-Unikey).
  - `src/assets.rs`: 50 icon Lucide SVG nội tuyến không cần crate tài nguyên ngoài.
- **Hệ thống đo hiệu năng & script build đa nền tảng**:
  - `src/perf.rs`, `scripts/bench-perf.{ps1,sh}`, [`PERF.md`](PERF.md): đo RSS tiến trình, thời gian khởi động và độ trễ chuyển kênh (`STREAMTV_PERF=1`).
  - `scripts/build-windows.ps1` & `scripts/build-minimal-mpv.ps1` & `packaging/windows/build-minimal-mpv.sh`: tự kiểm tra phụ thuộc, tự phát hiện MSYS2/WSL/Docker và build `libmpv-2.dll` tối giản cho IPTV (D3D11VA/DXVA2 + SChannel, loại bỏ Vulkan/shaderc/Lua/encoder dư thừa).
  - `scripts/build-linux.sh`: tự kiểm tra/cài phụ thuộc cho 7 họ distro Linux phổ biến (Debian/Ubuntu, Fedora/RHEL, openSUSE, Arch, Alpine, Void, NixOS) và build tệp thực thi.
  - `packaging/linux/build-rpm.sh`, `.github/workflows/release.yml`, `.github/workflows/build-minimal-mpv.yml`.

### Sửa lỗi
- **Khắc phục lỗi crash khi khởi động trên Windows với database v0.1.0 cũ (`0xc0000409`)**: dời `CREATE INDEX idx_channels_eff_search` sang hoàn toàn sau `ALTER TABLE` trong `migrate_schema()` và bổ sung regression test cho quá trình nâng cấp DB cũ.
- **Đồng bộ 100% cache `CatalogIndex`**: vô hiệu hóa cache trên mọi thao tác ghi SQLite (yêu thích, lịch sử xem gần đây, CRUD nhóm, sức khỏe luồng, khôi phục JSON backup).
- **Sửa lỗi đường dẫn copy `libmpv-2.dll` trong `build.rs` trên Cargo 1.101+**: tự dò thư mục cha của `build` thay vì cố định `ancestors().nth(3)`.
- **Loại bỏ 17 MiB byte `0` rác trong `.data` của `libmpv-2.dll` khi build bằng MinGW**: gỡ `-fdata-sections` trên PE/COFF để bảng FFT nằm đúng trong `.bss`.
- **Sửa cảnh báo biên dịch**: loại bỏ hàm test-only dư thừa trong `src/iptv/epg.rs`, đạt 0 warning và **105/105 test đạt**.

---

## [0.1.0] - 2026-12-30

### Phát hành đầu tiên
- Ứng dụng xem IPTV desktop viết bằng Rust 2024 + GPUI + `libmpv` + SQLite cho Windows & Linux (Wayland / X11).
- 4 UI Presets (`Obsidian Native`, `Flat Glass`, `Soft Matte`, `Tiling Minimal`), Studio Độ trong suốt 4 lớp & Màu sắc RGBA/HSLA, Command Palette (`Ctrl+K`) và Floating HUD.
- Quản lý nguồn phát M3U/M3U8/TXT, Xtream Codes API, khám phá IPTV-Org, xem thử độc lập (Preview), lọc chất lượng luồng song song, Auto-failover & `LastPlay`.
- EPG XMLTV (`.xml`/`.xml.gz`), quét 7 kho EPG công khai, hẹn giờ ghi hình (FFmpeg), ghi hình tức thì (`stream-record`), Timeshift & Catch-up TV.
- Picture-in-Picture (PiP), Miniplayer đổi cỡ tự do, Windows SMTC, Linux MPRIS, sao lưu/khôi phục JSON, xuất M3U8, chế độ Portable và giao diện song ngữ Tiếng Việt / English.

[0.1.1]: https://github.com/HuynhBio/StreamTV/compare/c1d4ab4...v0.1.1
[0.1.0]: https://github.com/HuynhBio/StreamTV/commits/c1d4ab4

