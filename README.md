<p align="center">
  <img src="assets/logo.svg" alt="StreamTV Logo" width="96" height="96" />
</p>

<h1 align="center">StreamTV</h1>

<p align="center">
  <strong>Ứng dụng xem IPTV độc lập, siêu nhẹ (~6.2 MiB), tăng tốc GPU cho Windows &amp; Linux</strong><br/>
  Viết bằng <b>Rust 2024</b> · <b>GPUI</b> · <b>libmpv</b> · <b>SQLite</b> — lấy cảm hứng từ trải nghiệm chuyển kênh tức thì của <i>Viet-SimpleTV</i>.
</p>

<p align="center">
  <img alt="Platform" src="https://img.shields.io/badge/Nền_tảng-Windows_%7C_Linux_(Wayland_%2F_X11)-2563EB?style=flat-square" />
  <img alt="Rust" src="https://img.shields.io/badge/Rust-2024_(nightly--2026--12--29)-F97316?style=flat-square" />
  <img alt="Binary Size" src="https://img.shields.io/badge/streamtv.exe-6.20_MiB_(không_UPX)-0EA5E9?style=flat-square" />
  <img alt="Language" src="https://img.shields.io/badge/Ngôn_ngữ-Tiếng_Việt_%7C_English-10B981?style=flat-square" />
  <img alt="License" src="https://img.shields.io/badge/Giấy_phép-GPL--3.0-6366F1?style=flat-square" />
</p>

---

## Mục lục

- [Giới thiệu](#giới-thiệu)
- [Ảnh chụp màn hình](#ảnh-chụp-màn-hình)
- [Tính năng nổi bật](#tính-năng-nổi-bật)
- [Phím tắt mặc định](#phím-tắt-mặc-định)
- [Yêu cầu & Biên dịch từ mã nguồn](#yêu-cầu--biên-dịch-từ-mã-nguồn)
  - [Windows (tự kiểm tra phụ thuộc & tự build `libmpv` tối giản)](#windows)
  - [Linux (hỗ trợ đa distro: Ubuntu/Debian, Fedora, openSUSE, Arch, Alpine, Void, NixOS)](#linux-wayland--x11)
  - [Chạy bộ kiểm thử & đo hiệu năng](#chạy-bộ-kiểm-thử--đo-hiệu-năng)
- [Biến môi trường & Tùy chọn nâng cao](#biến-môi-trường--tùy-chọn-nâng-cao)
- [Chế độ Portable & Thư mục dữ liệu](#chế-độ-portable--thư-mục-dữ-liệu)
- [Đóng gói phát hành & CI](#đóng-gói-phát-hành--ci)
- [Cấu trúc dự án](#cấu-trúc-dự-án)
- [Giấy phép](#giấy-phép)

---

## Giới thiệu

**StreamTV** là trình phát truyền hình trực tuyến (IPTV) độc lập chạy gốc trên desktop, không dùng Electron hay trình duyệt nhúng. Giao diện vẽ trực tiếp trên GPU bằng **GPUI** hỗ trợ **4 bộ giao diện (UI Presets)** chuyển đổi tức thì (`Obsidian Native`, `Flat Glass`, `Soft Matte`, `Tiling Minimal`) và giải mã video phần cứng qua **libmpv**, giúp tệp thực thi siêu gọn (**`6.20 MiB`** trên Windows, **không dùng UPX**), khởi động nhanh, ăn ít RAM và chuyển kênh cực mượt.

> **Lưu ý**: StreamTV chỉ là trình phát phương tiện (player). Ứng dụng **không tích hợp sẵn** URL kênh truyền hình hay nội dung bản quyền — người dùng tự nhập danh sách phát (`.m3u`, `.m3u8`, `.txt`) hoặc tài khoản Xtream Codes hợp pháp của mình.

---

## Ảnh chụp màn hình

| **Obsidian Native** *(Mặc định)* | **Flat Glassmorphism** *(Adaptive / Obsidian / Midnight)* |
| :---: | :---: |
| ![Obsidian Native](screenshots/1.png) | ![Flat Glassmorphism](screenshots/2.png) |
| **Soft Matte / Linear** *(EPG Timeline ngang dưới video)* | **Tiling Minimal** *(Catppuccin Mocha / Tokyo Night)* |
| ![Soft Matte / Linear](screenshots/3.png) | ![Tiling Minimal](screenshots/4.png) |

---

## Tính năng nổi bật

### 1. Hệ thống 4 UI Presets, Studio Độ trong suốt & Màu sắc, Command Palette & Floating HUD
- **4 bộ giao diện (UI Presets) đổi tức thì** từ nút trên thanh tiêu đề, **Command Palette (`Ctrl+K`)** hoặc **Cài đặt → Giao diện** (tự lưu vào `settings.json`):
  - **Obsidian Native**: giao diện desktop sắc nét kiểu Zed với 4 tầng bề mặt tối (`#090B0E` → `#1F2532`), thanh tiêu đề `40px`, danh sách kênh `290px`, Floating HUD và ngăn EPG bên phải `310px`.
  - **Flat Glassmorphism**: các panel kính nổi bo góc `16px` cách lề `12px` trên nền khoảng hở trong suốt (bỏ viền DWM trên Windows 11, panel đặc 100% không xuyên thấu), thanh nổi `48px` kèm 3 sắc độ **Adaptive / Obsidian / Midnight**, thanh điều khiển căn giữa với nút Play tròn trắng.
  - **Soft Matte / Linear**: nền graphite phẳng tối giản nhấn Indigo, thanh tiêu đề dạng breadcrumb (`StreamTV / Tên kênh [720p25]`), danh sách kênh 1 dòng siêu gọn `250px` và **EPG Timeline ngang `205px`** ngay dưới khung video.
  - **Tiling Minimal**: phong cách Linux Tiling WM với khoảng hở trong suốt `8px`, thanh trạng thái `32px` (`[STREAMTV::WM] ws:1`), lưới `75% / 25%` có viền focus, khung `CHANNELS (j/k)` đánh số monospace, `EPG & KEYBINDS` cùng bảng màu **Catppuccin Mocha / Tokyo Night** và điều hướng phím Vim (`j`/`k`/`Tab`).
- **Studio Độ trong suốt & Màu sắc với Bố cục tùy chỉnh độc lập**:
  - **Độ trong suốt thời gian thực cho cả 4 preset**: thanh trượt độ trong suốt tổng (`0%`–`100%`) kết hợp **4 lớp trong suốt độc lập** (*Nền cửa sổ*, *Thanh bên & Panel*, *Thẻ & Nút*, *Lớp phủ điều khiển*), xem trước mượt ngay khi kéo và tự chuyển đổi khung cửa sổ trong suốt / không viền DWM trên Windows 11.
  - **6 bảng màu cộng đồng 1-click**: `Nord`, `Dracula`, `Gruvbox`, `Rosé Pine`, `One Dark`, `Solarized`.
  - **10 ô màu RGBA chia 4 nhóm** (*Bề mặt*, *Kiểu chữ*, *Khung viền*, *Màu nhấn*) kèm **trình chọn màu trực tiếp 4 thanh trượt H / S / L / Alpha**, ô nhập mã `#RRGGBB(AA)` thủ công và **28 màu gợi ý chọn nhanh**.
  - Khi chỉnh màu/độ trong suốt từ bất kỳ bố cục gốc nào, ứng dụng **tự động tạo bố cục tùy chỉnh mới** (không ghi đè 4 bố cục gốc); hỗ trợ **Xuất / Nhập Theme JSON v2** (tương thích ngược v1).
- **Thanh tiêu đề đáp ứng (Responsive Titlebar) & CSD chuẩn trên Linux**: tự rút gọn thành phần phụ khi thu nhỏ cửa sổ; tắt thanh tiêu đề hệ điều hành trùng lặp trên Linux (`WindowDecorations::Client`).
- **Command Palette (`Ctrl+K` / `Cmd+K`)**: tìm nhanh kênh truyền hình tức thì (`< 1 ms` trên 10,000 kênh, hỗ trợ tiếng Việt không dấu, tên nhóm, số kênh) và thực thi lệnh điều hướng bằng bàn phím (`↑`/`↓`/`Enter`/`Esc`).
- **Ô nhập liệu & Thanh cuộn viết gốc (Native GPUI)**: hỗ trợ đầy đủ bộ gõ tiếng Việt IME (`EntityInputHandler` cho **Windows MS-IME**, **Linux IBus-Bamboo / Fcitx5-Unikey**) và kéo thumb/nhấp track chuột mượt mà.
- **Trình phát nổi (Floating HUD) & Bảng thông số `280px`**:
  - Nền video đen tuyệt đối `#000000` kèm lớp chuyển tối (vignette) khi hiện điều khiển.
  - **Góc trên trái**: thẻ `LIVE` Emerald, tên kênh, huy hiệu chất lượng (`4K`/`FHD`/`DRM`/`ACE`) và nút đổi nhanh nguồn dự phòng (`S1`, `S2`…).
  - **Góc trên phải**: thẻ ghi hình đỏ `REC HH:MM:SS` luôn hiển thị khi đang ghi.
  - **Floating Stats Overlay (`Shift+I`)**: độ phân giải, FPS, codec, nguồn, tỷ lệ, âm lượng, giải mã phần cứng và thanh `Buffer Health`.
  - **Bottom Floating HUD**: tiêu đề chương trình đang phát + tiến độ, nút Phát/Tạm dừng, Chuyển kênh, tua `-30s`/`+30s`, đồng bộ `LIVE`, âm lượng, tỷ lệ khung hình, chất lượng, âm thanh/phụ đề, `REC`, chụp ảnh, xoay hình, trình phát ngoài, PiP và Toàn màn hình.

### 2. Quản lý nguồn, Lọc chất lượng & Khám phá IPTV-Org (`TVSources`)
- Nạp danh sách phát từ **URL** hoặc **tệp cục bộ** (`.m3u`, `.m3u8`, `.txt`), đăng nhập **Xtream Codes API** (`Server URL + Username + Password`, tùy chọn Live TV + VOD + EPG).
- Hai chế độ nhập linh hoạt: **Gộp nguồn dự phòng (Merge mirrors)** hoặc **Giữ nhóm riêng (Separate group)**.
- **Lọc chất lượng luồng ngay khi nhập**: chọn **Tất cả kênh**, **Chỉ kênh tốt** (Xanh) hoặc **Bỏ kênh lỗi (+ chậm)** với thuật toán kiểm tra vòng tròn theo host, ngắt mạch host chết sớm và xác thực thực tế nội dung HLS `#EXTM3U`.
- **Khám phá & thêm/xóa kênh từ [IPTV-Org](https://iptv-org.github.io/)** kèm **Cửa sổ Xem thử (Preview) độc lập** có nhân `libmpv` tách biệt hoàn toàn với trình phát chính.
- **Lưu trữ nguồn độc lập** (`sources/playlists/` và `sources/epg/`), **Tự động phát khi khởi động**, **Tự chuyển nguồn dự phòng (Auto-failover)** & **`LastPlay`**.

### 3. Nhân phát `libmpv` chuyên dụng cho IPTV
- Giải mã phần cứng (`hwdec`: **D3D11VA/DXVA2** trên Windows, **VA-API/VDPAU/NVDEC** trên Linux), khử răng cưa (`deinterlace`), tự kết nối lại (`auto-reconnect`).
- Hỗ trợ đầy đủ HTTP headers theo kênh ở cả 3 chuẩn: **VLC** (`#EXTVLCOPT`), **Kodi** (`|User-Agent=...&Referer=...&Origin=...&Cookie=...`) và **SimpleTV** (`$OPT:...`, gồm cả DASH ClearKey `$OPT:avdemux-options={decryption_key=<hex>}`), kèm lớp lọc chống chèn header CRLF / SSRF.
- Hỗ trợ multicast **`udp://@`** / **`rtp://@`** (kèm **UDPxy**), proxy **HTTP & SOCKS5** (cầu nối HTTP-to-SOCKS5 nội bộ), ưu tiên **IPv4**, và **AceStream Engine** cục bộ.
- Đổi nhanh **Chất lượng HLS** (`vid`), **Kênh âm thanh** (`aid`), **Phụ đề** (`sid`), **Tỷ lệ khung hình** (Gốc, Tự cắt viền đen, Phóng, Kéo giãn, `21:9`, `18:9`, `32:9`), **Xoay hình**, **Equalizer**, **Chụp màn hình** và **Mở bằng trình phát ngoài** (VLC, mpv, PotPlayer, MPC-HC/BE, Celluloid…).

### 4. Lịch phát sóng EPG (XMLTV), Tự động tải EPG & Khám phá kho EPG
- Hỗ trợ **XMLTV** (`.xml`, `.xml.gz` dạng streaming không nạp toàn tệp vào RAM), tự nhận `url-tvg` / `x-tvg-url` từ M3U & Xtream Codes, tự động tải ngầm khi mở kênh chưa có lịch.
- Tích hợp quét nhanh 7 kho EPG công khai (Lịch Phát Sóng VN, Open-EPG, IPTV-EPG.org, Free-EPG.de, EPG.pw, EPG.lat, EPGShare01…).
- Ngăn EPG bên phải `310px` (`E`), bù múi giờ `±12h`, tìm chương trình không dấu và tự dọn lịch cũ sau 24 giờ.

### 5. Ghi hình, Hẹn giờ ghi, Timeshift & Xem lại (Catch-up)
- **Ghi hình tức thì** (`Shift+R` / nút `REC`): ghi trực tiếp không mã hóa lại qua `stream-record` ra `.ts` / `.mp4` / `.mkv`.
- **Lịch hẹn giờ ghi (Scheduler)**: chạy nền bằng `ffmpeg -c copy` với mẫu tên tệp an toàn (`{channel}_{date}_{time}`).
- **Timeshift**: bộ đệm trực tiếp tiết kiệm RAM (`16 MiB` khi xem Live) và tự tràn đĩa (`cache-on-disk=yes`) khi tạm dừng/tua lùi.
- **Catch-up TV**: hỗ trợ các chuẩn `default`, `append`, `shift`, `flussonic`.

### 6. Trải nghiệm Desktop & Kiến trúc Tối ưu (CPU / GPU / RAM / Dung lượng)
- **PiP & Miniplayer**: tự bật PiP khi thu nhỏ cửa sổ (*Auto-PiP*), Always-on-top, kéo di chuyển & đổi cỡ 8 cạnh-góc, thu gọn Miniplayer khi chuyển trang.
- **Quản lý kênh & nhóm nâng cao**: ảo hóa toàn diện (`uniform_list`), tìm kiếm không dấu, kiểm tra sức khỏe song song, CRUD nhóm kênh 2 cột, nhiều Danh sách Yêu thích, chống tắt màn hình, **Windows SMTC** & **Linux MPRIS**, khay hệ thống (Windows), **Sao lưu / Khôi phục JSON & xuất M3U8**, chế độ **Portable**, song ngữ **Tiếng Việt / English**.
- **Tối ưu hiệu năng & dung lượng toàn diện** *(chi tiết bảng đo xem tại [`PERF.md`](PERF.md))*:
  - **Tệp thực thi siêu nhỏ (không dùng UPX)**: `target/release/streamtv.exe` giảm **`-75.0%`** từ `24.82 MiB` xuống **`6.20 MiB` (`6,504,960 B`)**, liên kết tĩnh CRT (`+crt-static`, chạy ngay không cần cài `VCRUNTIME140.dll`).
  - **Cắt sạch bloat phụ thuộc**: gỡ hoàn toàn `gpui-kit`, `gpui-kit-assets`, `reqwest`, `tokio`, `rustls`, `ring`, `webpki-roots`, `regex`, `fontdb`, `rustybuzz`, `ttf-parser`; dùng TLS gốc hệ điều hành (**Windows SChannel** / **Linux OpenSSL**), 50 icon Lucide SVG nội tuyến, và `libsqlite3` hệ thống trên Linux.
  - **Tiết kiệm RAM & CPU**: bộ nhớ đệm live `16 MiB` (`-91.7%` demuxer RAM), bộ nhớ logo `96×96` / `4 MiB` (`-87.5%`), đọc streaming `.xml.gz` vào SQLite, chỉ mục kênh `CatalogIndex` trong RAM (`< 1 ms` / 10,000 kênh), thu hồi bộ nhớ chủ động (`PRAGMA shrink_memory` + `mimalloc` `mi_collect`), tự tạm dừng giải mã video (`vid=no`) khi ẩn cửa sổ (không ngắt ghi hình hay PiP), và tiết lưu sự kiện chuột OSD (`150 ms`).

---

## Phím tắt mặc định

Toàn bộ phím tắt đều có thể tùy chỉnh lại trong **Cài đặt → Phím tắt**:

| Nhóm | Phím mặc định | Chức năng |
|---|---|---|
| **Chuyển kênh** | `0` – `9` (+ `Enter`) | Nhập số kênh để nhảy trực tiếp |
| | `PageDown` / `PageUp` | Kênh tiếp theo / Kênh trước đó |
| | `Backspace` | Quay lại kênh vừa xem |
| | `N` | Đổi nguồn dự phòng kế tiếp |
| **Phát lại** | `Space` hoặc `K` | Phát / Tạm dừng |
| | `↑` / `↓` / Cuộn chuột | Tăng / Giảm âm lượng |
| | `M` | Tắt / Bật tiếng |
| | `R` | Tải lại luồng |
| | `A` / `C` | Đổi kênh âm thanh / Đổi phụ đề |
| | `Shift+R` | Bắt đầu / Dừng ghi hình |
| | `Shift+S` | Chụp màn hình |
| **Khung phát** | `F` / Nhấp đúp | Toàn màn hình |
| | `I` | Bật / Tắt Picture-in-Picture (PiP) |
| | `T` | Chế độ cửa sổ gọn / không viền |
| | `P` | Luôn hiển thị trên cùng |
| | `Z` / `Shift+V` / `Shift+I` | Tỷ lệ khung hình / Xoay hình / Thông số luồng |
| **Điều hướng** | `Ctrl+K` | Mở Command Palette (tìm nhanh kênh & chạy lệnh) |
| | `Ctrl+B` | Ẩn / Hiện danh sách kênh |
| | `E` | Bật / Tắt ngăn lịch phát sóng EPG bên phải |
| | `/` | Tập trung ô tìm kiếm kênh |
| | `Ctrl+R` | Làm mới toàn bộ danh sách phát |
| | `Ctrl+,` | Mở Cài đặt |
| | `Ctrl+=` / `Ctrl+-` / `Ctrl+0` | Phóng to / Thu nhỏ / Đặt lại tỷ lệ giao diện |

---

## Yêu cầu & Biên dịch từ mã nguồn

Dự án khóa sẵn phiên bản Rust tại [`rust-toolchain.toml`](rust-toolchain.toml) (`nightly-2026-12-29` + `rust-src`) để biên dịch ổn định với `-Z panic-immediate-abort -Z build-std=std,panic_abort` giúp giảm tối đa dung lượng nhị phân. Khi bạn cài [`rustup`](https://rustup.rs/) và chạy `cargo` trong thư mục dự án, `rustup` sẽ tự động tải đúng phiên bản toolchain này.

### Windows

#### 1. Cài công cụ cần thiết
- **[Rust (`rustup`)](https://rustup.rs/)** kèm **Visual Studio Build Tools (MSVC C++ Desktop workload)**.
- Để tự build **`libmpv-2.dll` tối giản** (~`13 MiB`, chỉ phụ thuộc DLL hệ thống Windows thay vì bản desktop đầy đủ `116 MiB`), cần **1 trong 3** môi trường sau (script tự phát hiện theo thứ tự ưu tiên):
  1. **MSYS2** *(khuyến nghị — chạy trực tiếp trên Windows, tự dò `C:\msys64`, `D:\msys64`, `E:\msys64` hoặc từ `PATH`)*: `winget install MSYS2.MSYS2`
  2. **WSL** *(Ubuntu / Debian / Fedora / Arch)*: `wsl --install -d Ubuntu`
  3. **Docker Desktop**: `winget install Docker.DockerDesktop`
- *(Tùy chọn)* Cài thêm `ffmpeg` trong `PATH` (hoặc chọn đường dẫn trong **Cài đặt → Trình phát**) để dùng **Lịch hẹn giờ ghi nền**.

#### 2. Biên dịch 1 lệnh (tự kiểm tra phụ thuộc + tự build `libmpv` tối giản + build `streamtv.exe`)
```powershell
.\scripts\build-windows.ps1
```
Script sẽ tự động thực hiện 3 bước:
1. Kiểm tra `rustc` / `cargo` đúng bản nightly đã khóa trong `rust-toolchain.toml`.
2. Kiểm tra `third_party\mpv\libmpv-2.dll`: nếu **chưa có** hoặc đang là bản lớn (`> 20 MiB`), tự động gọi [`scripts/build-minimal-mpv.ps1`](scripts/build-minimal-mpv.ps1) để kiểm tra/cài phụ thuộc và build bản `libmpv-2.dll` tối giản cho IPTV.
3. Build `target\release\streamtv.exe` (`~6.20 MiB`) và đặt kèm `target\release\libmpv-2.dll`.

**Các tùy chọn mở rộng:**
```powershell
# Ép build lại libmpv-2.dll tối giản từ đầu:
.\scripts\build-windows.ps1 -ForceRebuildMpv

# Chỉ định rõ backend & thư mục MSYS2:
.\scripts\build-windows.ps1 -MpvBackend msys2 -Msys2Root D:\msys64

# Hoặc chỉ build riêng libmpv-2.dll tối giản (MSYS2 / WSL / Docker):
.\scripts\build-minimal-mpv.ps1 -InstallDeps
```

Chạy ứng dụng sau khi build:
```powershell
.\target\release\streamtv.exe
```

#### 3. Biên dịch thủ công (không dùng script)

- **Bước A — Chuẩn bị `libmpv-2.dll`** (chọn 1 trong 2 cách):
  - *Cách 1 (khuyến nghị — bản tối giản `~13 MiB`)*: Mở **MSYS2 MINGW64** rồi chạy:
    ```bash
    pacman -S --needed --noconfirm git make diffutils \
      mingw-w64-x86_64-toolchain mingw-w64-x86_64-meson mingw-w64-x86_64-ninja \
      mingw-w64-x86_64-nasm mingw-w64-x86_64-pkgconf mingw-w64-x86_64-cmake \
      mingw-w64-x86_64-zlib mingw-w64-x86_64-libass mingw-w64-x86_64-python-jinja
    bash packaging/windows/build-minimal-mpv.sh dist/minimal-mpv
    cp dist/minimal-mpv/libmpv-2.dll third_party/mpv/libmpv-2.dll
    ```
  - *Cách 2 (dùng sẵn)*: Đặt tệp `libmpv-2.dll` vào `third_party\mpv\libmpv-2.dll` (hoặc để trống, `build.rs` sẽ tự tải bản shinchiro mặc định khi chạy `cargo build`).

- **Bước B — Biên dịch `streamtv.exe`** (trong PowerShell, `rustup` tự dùng bản `nightly-2026-12-29` từ `rust-toolchain.toml`):
  ```powershell
  # 1) Biên dịch tối ưu dung lượng tối đa (~6.20 MiB, dùng build-std + panic=immediate-abort):
  $env:STREAMTV_SKIP_DLL_FETCH = "1"
  $env:CARGO_PROFILE_RELEASE_PANIC = "immediate-abort"
  cargo build --release --target x86_64-pc-windows-msvc -Z panic-immediate-abort -Z build-std=std,panic_abort
  # File thực thi nằm tại: target\x86_64-pc-windows-msvc\release\streamtv.exe

  # 2) Hoặc biên dịch release tiêu chuẩn nhanh hơn (~7.5 MiB, không cần build-std):
  cargo build --release
  # File thực thi nằm tại: target\release\streamtv.exe
  ```

---

### Linux (Wayland & X11)

#### 1. Biên dịch 1 lệnh (tự dò distro, cài phụ thuộc & build `target/release/streamtv`)
Script [`scripts/build-linux.sh`](scripts/build-linux.sh) hỗ trợ đầy đủ **Ubuntu / Debian / Linux Mint / Pop!_OS**, **Fedora / RHEL / Rocky / Alma**, **openSUSE**, **Arch / Manjaro / EndeavourOS / CachyOS**, **Alpine**, **Void** và **NixOS** trên cả `x86_64` và `aarch64`:

```bash
# Tự cài phụ thuộc hệ thống theo đúng distro rồi build file thực thi:
./scripts/build-linux.sh --install-deps

# Hoặc nếu đã cài sẵn phụ thuộc, chỉ kiểm tra và build:
./scripts/build-linux.sh
```

#### 2. Hoặc cài phụ thuộc thủ công theo distro
- **Ubuntu / Debian / Linux Mint / Pop!_OS**:
  ```bash
  sudo apt-get update && sudo apt-get install -y \
    build-essential pkg-config libmpv-dev libmpv2 libvulkan1 \
    libxkbcommon-dev libwayland-dev libxcb1-dev libssl-dev libsqlite3-dev ffmpeg
  ```
- **Fedora / RHEL / Rocky / AlmaLinux**:
  ```bash
  sudo dnf install -y \
    gcc pkgconf-pkg-config mpv-libs mpv-libs-devel vulkan-loader \
    libxkbcommon-devel wayland-devel libxcb-devel openssl-devel sqlite-devel ffmpeg
  ```
- **openSUSE**:
  ```bash
  sudo zypper install -y \
    gcc pkg-config libmpv2 mpv-devel libvulkan1 \
    libxkbcommon-devel wayland-devel libxcb-devel libopenssl-devel sqlite3-devel ffmpeg
  ```
- **Arch Linux / Manjaro / EndeavourOS / CachyOS**:
  ```bash
  sudo pacman -S --needed \
    base-devel pkgconf mpv vulkan-icd-loader libxkbcommon wayland libxcb openssl sqlite ffmpeg
  ```
- **Alpine Linux**:
  ```bash
  sudo apk add \
    build-base pkgconf mpv-dev vulkan-loader libxkbcommon-dev wayland-dev libxcb-dev openssl-dev sqlite-dev ffmpeg
  ```
- **Void Linux**:
  ```bash
  sudo xbps-install -S \
    base-devel pkg-config mpv-devel vulkan-loader libxkbcommon-devel wayland-devel libxcb-devel openssl-dev sqlite-devel ffmpeg
  ```
- **NixOS**:
  ```bash
  nix-shell -p pkg-config mpv vulkan-loader libxkbcommon wayland libxcb openssl sqlite ffmpeg
  ```

#### 3. Biên dịch thủ công (không dùng script)

Sau khi đã cài phụ thuộc theo distro ở mục 2 (`rustup` tự dùng bản `nightly-2026-12-29` + `rust-src` từ `rust-toolchain.toml`):

```bash
# 1) Biên dịch tối ưu dung lượng tối đa (dùng build-std + panic=immediate-abort):
HOST_TRIPLE="$(rustc -vV | sed -n 's/^host: //p')"
CARGO_PROFILE_RELEASE_PANIC=immediate-abort \
  cargo build --release --target "$HOST_TRIPLE" -Z panic-immediate-abort -Z build-std=std,panic_abort
# File thực thi nằm tại: target/${HOST_TRIPLE}/release/streamtv

# 2) Hoặc biên dịch release tiêu chuẩn (không cần build-std):
cargo build --release
# File thực thi nằm tại: target/release/streamtv
```

Chạy ứng dụng sau khi build:
```bash
./target/release/streamtv
# Hoặc nếu build theo Cách 1:
./target/${HOST_TRIPLE}/release/streamtv
```

---

### Chạy bộ kiểm thử & đo hiệu năng

```bash
# Chạy toàn bộ 105 unit & integration tests
cargo test
```

Đo dung lượng, bộ nhớ & kiểm thử hiệu năng tự động:
```powershell
# Windows
.\scripts\bench-perf.ps1 -SkipBuild
```
```bash
# Linux
./scripts/bench-perf.sh --skip-build
```

Xem chi tiết số liệu so sánh trước/sau của từng giai đoạn tối ưu trong [`PERF.md`](PERF.md).

---

## Biến môi trường & Tùy chọn nâng cao

| Biến môi trường | Giá trị | Tác dụng |
|---|---|---|
| `STREAMTV_PERF` | `1` | Ghi log thời gian từng pha khởi động (`[startup]`), thời gian chuyển kênh và nhịp `[perf]` mỗi 2 giây (FPS, thời gian xử lý frame, RSS MiB) ra `stderr`. |
| `STREAMTV_NATIVE_GPU` | `1` | Bật thử nghiệm bề mặt video GPU gốc (`--wid` / `vo=gpu`, opt-in; mặc định dùng pipeline `"sw"` tối ưu để không che phủ Floating HUD & Command Palette). |
| `STREAMTV_SW_RENDER` | `1` | Ép buộc sử dụng pipeline `"sw"` trong GPUI. |
| `STREAMTV_SKIP_DLL_FETCH` | `1` | Ngăn `build.rs` tự tải `libmpv-2.dll` bản đầy đủ từ GitHub khi biên dịch offline hoặc khi đã có bản tối giản. |

---

## Chế độ Portable & Thư mục dữ liệu

- **Chế độ chuẩn**: dữ liệu được lưu tại `%APPDATA%\StreamTV` (Windows) hoặc `~/.local/share/StreamTV` (Linux).
- **Chế độ Portable**: tạo một tệp trống tên **`streamtv.portable`** nằm cùng thư mục với tệp chạy `streamtv.exe` / `streamtv`. Toàn bộ cấu hình, cơ sở dữ liệu, nguồn đã nạp và bản ghi sẽ nằm gọn trong thư mục ứng dụng:
  ```text
  StreamTV/
  ├── streamtv.exe (hoặc streamtv)
  ├── libmpv-2.dll          # Chỉ cần trên Windows
  ├── streamtv.portable
  ├── config/
  │   ├── settings.json
  │   ├── window.json
  │   ├── streamtv.db
  │   └── sources/
  │       ├── playlists/    # Bản sao quản lý riêng các danh sách kênh
  │       └── epg/          # Bản sao quản lý riêng các tệp EPG XMLTV
  └── recordings/           # Thư mục lưu bản ghi hình mặc định
  ```

---

## Đóng gói phát hành & CI

Các script đóng gói có sẵn trong thư mục [`packaging/`](packaging/) (yêu cầu đã build xong tệp thực thi trước đó bằng `scripts/build-windows.ps1` hoặc `scripts/build-linux.sh`):

| Nền tảng | Định dạng | Lệnh thực hiện |
|---|---|---|
| **Windows** | Portable `.7z` (LZMA2) / `.zip` | `.\packaging\windows\build-portable.ps1 -SkipBuild -Format 7z` |
| **Windows** | Bộ cài Inno Setup (`.exe`, LZMA2) | `iscc.exe packaging\windows\streamtv.iss` |
| **Linux** | Debian / Ubuntu (`.deb`) | `SKIP_BUILD=1 ./packaging/linux/build-deb.sh` |
| **Linux** | Fedora / RHEL / openSUSE (`.rpm`) | `SKIP_BUILD=1 ./packaging/linux/build-rpm.sh` |
| **Linux** | Arch Linux (`PKGBUILD`) | `cd packaging/linux && SKIP_BUILD=1 makepkg -si` |
| **Linux** | Cross-distro AppImage | `SKIP_BUILD=1 ./packaging/linux/build-appimage.sh` |

**GitHub Actions CI/CD:**
- [`.github/workflows/release.yml`](.github/workflows/release.yml): tự động build `libmpv-2.dll` tối giản, `streamtv.exe` + Portable `.7z` + `Setup.exe` cho Windows, và `streamtv` + `.deb` + `.rpm` cho Linux khi đẩy tag `v*` hoặc chạy thủ công (`workflow_dispatch`).
- [`.github/workflows/build-minimal-mpv.yml`](.github/workflows/build-minimal-mpv.yml): workflow build riêng `libmpv-2.dll` tối giản cho Windows trên runner Linux bằng MinGW-w64.

---

## Cấu trúc dự án

```text
.
├── rust-toolchain.toml             # Khóa phiên bản Rust nightly-2026-12-29 + rust-src
├── .cargo/config.toml              # +crt-static, /OPT:REF, /OPT:ICF (MSVC), --gc-sections (GNU/Linux)
├── PERF.md                         # Sổ theo dõi dung lượng & hiệu năng trước/sau từng giai đoạn
├── scripts/
│   ├── build-windows.ps1           # Kiểm tra phụ thuộc, tự build libmpv tối giản & build streamtv.exe
│   ├── build-linux.sh              # Kiểm tra/cài phụ thuộc đa distro & build streamtv
│   ├── build-minimal-mpv.ps1       # Bộ gọi build libmpv-2.dll tối giản trên Windows (MSYS2/WSL/Docker)
│   └── bench-perf.{ps1,sh}         # Script đo kích thước & benchmark tự động
├── packaging/
│   ├── windows/                    # build-minimal-mpv.sh, build-portable.ps1, streamtv.iss
│   └── linux/                      # build-deb.sh, build-rpm.sh, build-appimage.sh, PKGBUILD, .desktop
└── src/
    ├── main.rs                     # Khởi tạo ứng dụng GPUI, CSD, mimalloc & vòng đời thoát sạch
    ├── assets.rs                   # 50 icon Lucide SVG nội tuyến & logo thương hiệu
    ├── perf.rs                     # Đo RSS tiến trình, mốc khởi động & thời gian chuyển kênh
    ├── theme.rs                    # Engine độ trong suốt 4 lớp, 10 ô màu RGBA/HSLA & JSON v2
    ├── store.rs                    # settings.json, window.json, SQLite pragmas, reclaim_memory & Portable
    ├── http.rs                     # HTTP client (ureq + native-tls SChannel/OpenSSL), SSRF guard & proxy
    ├── shortcuts.rs                # Bộ gán/tùy chỉnh phím tắt IPTV
    ├── i18n.rs & i18n/             # Song ngữ Tiếng Việt / English
    ├── external.rs                 # Dò trình phát ngoài (VLC/mpv/PotPlayer...) & FFmpeg
    ├── iptv/
    │   ├── m3u.rs                  # Parser M3U/M3U8/TXT (#EXTVLCOPT, Kodi |, SimpleTV $OPT:, DRM, multicast)
    │   ├── merge.rs                # Gom nguồn dự phòng (TVSources) & chuẩn hóa tiếng Việt không dấu
    │   ├── store.rs                # SQLite + chỉ mục CatalogIndex trong RAM (< 1 ms / 10k kênh)
    │   ├── loader.rs               # Nạp, lọc chất lượng luồng & lưu bản sao cục bộ danh sách phát
    │   ├── iptvorg.rs              # Tải, cache, lọc & nhập kênh từ iptv-org.github.io
    │   ├── epg.rs                  # Streaming XMLTV (.xml/.xml.gz), tra cứu Now/Next & quét kho EPG
    │   ├── health.rs               # Kiểm tra sức khỏe luồng song song & bộ lọc chất lượng khi nhập
    │   ├── record.rs               # Lập lịch ghi hình nền (FFmpeg) & định dạng tên tệp
    │   ├── catchup.rs              # Tạo URL xem lại (default / append / shift / flussonic)
    │   ├── xtream.rs               # Đăng nhập & nhập nguồn Xtream Codes API
    │   ├── acestream.rs            # Cầu nối AceStream Engine cục bộ
    │   └── backup.rs               # Sao lưu / khôi phục JSON & xuất M3U8
    ├── player/
    │   ├── mpv.rs                  # FFI động libmpv, prewarm bất đồng bộ & zero-copy sw frame pipeline
    │   ├── surface.rs              # Quản lý bề mặt phát (NativeGpu --wid opt-in / Software)
    │   ├── controller.rs           # Điều khiển phát, adaptive cache (Live/Timeshift), failover, stream-record
    │   ├── view.rs                 # Bề mặt video, Floating HUD, Stats Overlay, EPG Now/Next & thẻ REC
    │   ├── proxy.rs                # Cầu nối HTTP-to-SOCKS5 nội bộ cho libmpv
    │   └── aspect.rs               # Tỷ lệ khung hình & tự động cắt viền đen (cropdetect)
    └── ui/
        ├── mod.rs                  # Design Tokens, live opacity/color preview & Toast
        ├── preset.rs               # 4 UI Presets & 6 bảng màu cộng đồng 1-click
        ├── scrollbar.rs            # Thanh cuộn viết gốc (hỗ trợ kéo thumb & nhấp track chuột)
        ├── text_input.rs           # Ô nhập liệu viết gốc (hỗ trợ IME tiếng Việt EntityInputHandler)
        ├── image_cache.rs          # Cache logo 96×96 / 4 MiB LRU
        ├── app_icon.rs             # Icon ứng dụng theo màu nhấn (Windows/Linux)
        ├── app.rs                  # Responsive Titlebar, Command Palette (Ctrl+K), Miniplayer & Auto-PiP
        ├── pip.rs                  # Cửa sổ Picture-in-Picture đa màn hình đổi cỡ 8 cạnh-góc
        ├── preview.rs              # Cửa sổ Xem thử kênh độc lập
        └── pages/                  # TvSidebar, TvEpgPanel, EpgPage, SourcesPage, SettingsPage
```

---

## Giấy phép

Bản quyền © 2026 **Nguyễn Nhật Huỳnh**.

StreamTV được phát hành theo giấy phép **GNU General Public License v3.0 (GPL-3.0-or-later)** — xem toàn văn tại [`LICENSE`](LICENSE).

Thông tin bản quyền các thành phần mã nguồn mở và thư viện bên thứ ba (`gpui-pre`, `libmpv`, mã nền MIT ban đầu…) được ghi nhận đầy đủ tại [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).
