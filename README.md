<p align="center">
  <img src="assets/logo.svg" alt="StreamTV Logo" width="96" height="96" />
</p>

<h1 align="center">StreamTV</h1>

<p align="center">
  <strong>Ứng dụng xem IPTV độc lập, nhẹ, tăng tốc GPU cho Windows &amp; Linux</strong><br/>
  Viết bằng <b>Rust 2024</b> · <b>GPUI</b> · <b>libmpv</b> · <b>SQLite</b> — lấy cảm hứng từ trải nghiệm chuyển kênh nhanh của <i>Viet-SimpleTV</i>.
</p>

<p align="center">
  <img alt="Platform" src="https://img.shields.io/badge/Nền_tảng-Windows_%7C_Linux_(Wayland_%2F_X11)-2563EB?style=flat-square" />
  <img alt="Rust" src="https://img.shields.io/badge/Rust-2024-F97316?style=flat-square" />
  <img alt="Language" src="https://img.shields.io/badge/Ngôn_ngữ-Tiếng_Việt_%7C_English-10B981?style=flat-square" />
  <img alt="License" src="https://img.shields.io/badge/Giấy_phép-MIT-6366F1?style=flat-square" />
</p>

---

## Giới thiệu

**StreamTV** là trình phát truyền hình trực tuyến (IPTV) độc lập chạy gốc trên desktop, không dùng Electron hay trình duyệt nhúng. Giao diện được vẽ trực tiếp trên GPU bằng **GPUI** và giải mã video phần cứng qua **libmpv**, giúp khởi động tức thì, tốn ít RAM và chuyển kênh cực nhanh.

> **Lưu ý**: StreamTV chỉ là trình phát phương tiện (player). Ứng dụng **không tích hợp sẵn** URL kênh truyền hình hay nội dung bản quyền — người dùng tự nhập danh sách phát (`.m3u`, `.m3u8`, `.txt`) hoặc tài khoản Xtream Codes hợp pháp của mình.

---

## Tính năng nổi bật

### 1. Quản lý nguồn, Lọc chất lượng & Khám phá IPTV-Org (`TVSources`)
- Hỗ trợ nạp danh sách phát từ **URL** hoặc **tệp cục bộ** (`.m3u`, `.m3u8`, `.txt`), đăng nhập **Xtream Codes API** (`Server URL + Username + Password`, tùy chọn Live TV + VOD + EPG).
- Hai chế độ nhập linh hoạt:
  - **Gộp nguồn dự phòng (Merge mirrors)**: tự chuẩn hóa tên kênh và gộp nhiều link dự phòng cho cùng một kênh.
  - **Giữ nhóm riêng (Separate group)**: tách thành nhóm độc lập theo từng danh sách phát.
- **Tùy chọn lọc chất lượng luồng ngay khi nhập**: chọn **Tất cả kênh**, **Chỉ kênh tốt** (kiểm tra song song 12 luồng, chỉ giữ luồng Xanh) hoặc **Bỏ kênh lỗi (+ chậm)** (cho phép thêm kênh Vàng, chỉ bỏ luồng Đỏ) áp dụng cho URL, tệp cục bộ, Xtream Codes và gói IPTV-Org.
- **Khám phá & thêm kênh từ [IPTV-Org](https://iptv-org.github.io/)**: tra cứu hàng nghìn kênh công khai theo tên không dấu, quốc gia và thể loại; nhập từng kênh hoặc cả gói `.m3u` theo quốc gia/thể loại.
- **Cửa sổ Xem thử (Preview) độc lập**: bấm **Xem thử** trong mục Khám phá để mở cửa sổ phát riêng với nhân `libmpv` tách biệt hoàn toàn khỏi trình phát chính, hiển thị độ phân giải & FPS thực tế, chuyển nguồn dự phòng (`Nguồn 1/N`), thêm nhanh vào danh sách hoặc chuyển sang trình phát chính.
- **Lưu trữ nguồn độc lập**: mọi tệp danh sách kênh & EPG khi nạp đều được sao chép/lưu chụp vào thư mục riêng của ứng dụng (`sources/playlists/` và `sources/epg/`), không lệ thuộc vào tệp gốc ngoài máy và tự fallback khi mất mạng.
- **Tự động phát khi khởi động**, **Tự chuyển nguồn dự phòng (Auto-failover)** & **`LastPlay`**: luôn tự mở lại kênh xem gần nhất (hoặc kênh số 1 nếu chưa có lịch sử); nhớ nguồn hoạt động tốt gần nhất cho từng kênh và tự nhảy sang nguồn dự phòng kế tiếp khi luồng lỗi hoặc hết thời gian chờ.

### 2. Nhân phát `libmpv` chuyên dụng cho IPTV
- Giải mã phần cứng (`hwdec`), khử răng cưa (`deinterlace` cho kênh 1080i/576i), tự kết nối lại (`auto-reconnect`) khi mạng chập chờn.
- Hỗ trợ đầy đủ HTTP headers theo từng kênh theo cả 3 chuẩn: **VLC** (`#EXTVLCOPT`), **Kodi** (`|User-Agent=...&Referer=...&Origin=...&Cookie=...`), và **SimpleTV** (`$OPT:...`, bao gồm `$OPT:avdemux-options={decryption_key=<hex>}` cho DASH ClearKey).
- Hỗ trợ multicast nội mạng **`udp://@`** / **`rtp://@`** (kèm chuyển tiếp qua máy chủ **UDPxy**), proxy **HTTP & SOCKS5** (tích hợp cầu nối HTTP-to-SOCKS5 cục bộ), ưu tiên **IPv4**, và cầu nối **AceStream Engine** cục bộ (tự phát hiện & tự khởi chạy).
- Đổi nhanh **Chất lượng HLS** (`vid`), **Kênh âm thanh / thuyết minh** (`aid`), **Phụ đề** (`sid`), **Tỷ lệ khung hình** (Gốc, Tự cắt viền đen, Phóng, Kéo giãn), **Xoay hình**, **Equalizer**, **Chụp màn hình** và **Mở bằng trình phát ngoài** (VLC, mpv, PotPlayer, MPC-HC/BE, Celluloid…).

### 3. Lịch phát sóng EPG (XMLTV) & Khám phá kho EPG
- Hỗ trợ chuẩn **XMLTV** (`.xml` và `.xml.gz`), nhập từ URL / tệp cục bộ và tự nhận liên kết `url-tvg` / `x-tvg-url` từ playlist M3U hoặc tài khoản Xtream Codes.
- **Kiểm tra dữ liệu trước khi nhập**: chỉ nhập và lưu nguồn EPG khi tải thành công và thực sự có dữ liệu chương trình hợp lệ; tự động bỏ qua trang lỗi/rỗng và bảo vệ lịch cũ khi làm mới thất bại.
- **Quét trực tiếp kho danh sách EPG**: tích hợp sẵn 7 trang danh mục để tìm, lọc và nạp nhanh tệp `.xml` / `.xml.gz` từ [Lịch Phát Sóng VN](https://lichphatsong.io.vn), [Open-EPG](https://www.open-epg.com/app/guides.php), [IPTV-EPG.org](https://iptv-epg.org/guides), [Free-EPG.de](https://free-epg.de/), [EPG.pw](https://epg.pw/xmltv.html?lang=en), [EPG.lat](https://epg.lat/), [EPGShare01](https://epgshare01.online/epgshare01/) hoặc bất kỳ trang danh sách EPG nào khác.
- **Khung lịch phát sóng bên phải màn hình TV** (bật/tắt nhanh bằng phím `E` hoặc nút góc trên phải), tự động theo dõi kênh đang xem; đồng thời hiển thị **Đang phát (Now) + thanh tiến độ** trên danh sách kênh và **Now / Next** trên thanh OSD video.
- Chỉnh bù múi giờ EPG toàn cục hoặc theo từng nguồn (`±12h`), tìm kiếm chương trình không dấu trên toàn bộ nguồn và tự dọn lịch cũ sau 24 giờ.

### 4. Ghi hình, Hẹn giờ ghi, Timeshift & Xem lại (Catch-up)
- **Ghi hình tức thì** (`Shift+R` hoặc nút ghi trên OSD): ghi trực tiếp không mã hóa lại qua `stream-record` của `libmpv` ra `.ts` / `.mp4` / `.mkv`, kèm huy hiệu `REC MM:SS` trực quan.
- **Lịch hẹn giờ ghi (Scheduler)**: bấm **Hẹn ghi** ngay trên các chương trình sắp phát trong EPG, chạy nền bằng `ffmpeg -c copy` với mẫu đặt tên tùy chỉnh (`{channel}_{date}_{time}`).
- **Timeshift**: tạm dừng, tua lùi/tới (`-30s` / `+30s`) và nhảy về trực tiếp trong bộ đệm RAM cấu hình được (`64–512 MB`).
- **Catch-up TV**: hỗ trợ các chuẩn `default`, `append`, `shift`, `flussonic` cho phép bấm **Xem lại** trực tiếp chương trình đã phát trong EPG.

### 5. Trải nghiệm Desktop mượt mà (Windows & Linux)
- **Picture-in-Picture (PiP) & Miniplayer đổi cỡ tự do** (kiểu *Stream Tube Desktop*):
  - Tự động mở PiP ở góc dưới bên phải khi thu nhỏ cửa sổ chính và tự đóng khi mở lại (*Automatic PiP*).
  - Tự thu gọn thành **Miniplayer** ở góc dưới bên phải ứng dụng khi chuyển sang *Quản lý kênh*, *Nguồn phát* hay *Cài đặt*; hỗ trợ kéo cạnh trái / cạnh trên / góc trên-trái để đổi kích thước chuẩn `16:9` và tự ghi nhớ.
  - Cửa sổ PiP hỗ trợ Always-on-top (`HWND_TOPMOST` trên Windows), kéo di chuyển và đổi cỡ mượt trên cả 8 cạnh-góc (Windows & Linux), đổi nhanh 3 cỡ chuẩn 16:9 và đầy đủ nút điều khiển khi di chuột.
- **Quản lý kênh & nhóm kênh chuyên sâu**:
  - Danh sách kênh ảo hóa (`uniform_list`) cuộn mượt hàng nghìn kênh, thanh chọn nhóm đóng/mở gọn gàng, đặt được bên trái hoặc phải, tìm kiếm **tiếng Việt không dấu** hoặc bấm thẳng **số kênh `0–9`**.
  - **Kiểm tra tình trạng luồng (Stream Health Check)** song song 8 luồng (Xanh / Vàng / Đỏ) cho từng kênh lẫn từng nguồn dự phòng, kèm các nút **Ẩn nguồn lỗi**, **Ẩn nguồn chậm**, **Xóa kênh lỗi**, **Xóa kênh chậm** và **Khôi phục đã xóa**.
  - **Quản lý nhóm kênh đầy đủ (2 cột)**: tạo nhóm mới, đổi tên nhóm, ẩn/hiện, xóa nhóm, xem toàn bộ kênh trong từng nhóm, và thêm/xóa/chuyển kênh giữa các nhóm (tự bảo toàn qua các lần làm mới playlist).
  - Đổi tên/số kênh cục bộ, tạo nhiều **Danh sách Yêu thích** (*Thời sự*, *Thể thao*, *Phim*…) và sắp xếp thứ tự thủ công (`↑` / `↓`).
- **Tiện ích hệ thống**: chống tắt màn hình khi đang phát, điều khiển media hệ thống (**Windows SMTC** & **Linux MPRIS**), thu nhỏ xuống khay hệ thống (Windows), **Sao lưu & Khôi phục JSON / xuất M3U8**, chế độ **Portable**, giao diện Sáng/Tối căn giữa cân đối + 7 màu nhấn + song ngữ **Tiếng Việt / English**.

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
| **Điều hướng** | `Ctrl+B` | Ẩn / Hiện danh sách kênh |
| | `E` | Bật / Tắt khung lịch phát sóng EPG bên phải |
| | `/` | Tập trung ô tìm kiếm kênh |
| | `Ctrl+R` | Làm mới toàn bộ danh sách phát |
| | `Ctrl+,` | Mở Cài đặt |
| | `Ctrl+=` / `Ctrl+-` / `Ctrl+0` | Phóng to / Thu nhỏ / Đặt lại tỷ lệ giao diện |

---

## Yêu cầu & Biên dịch từ mã nguồn

Yêu cầu **Rust toolchain (edition 2024, khuyến nghị bản stable mới nhất)** và thư viện **`libmpv`**.

### Windows
1. Cài [Rust (rustup)](https://rustup.rs/) với MSVC Build Tools.
2. Biên dịch và chạy:
   ```powershell
   cargo run --release
   ```
   *(Script `build.rs` tự động tải/sao chép `libmpv-2.dll` vào thư mục build. Nếu muốn chạy offline, đặt sẵn `libmpv-2.dll` vào `third_party/mpv/`.)*
3. *(Tùy chọn)* Cài thêm `ffmpeg` trong `PATH` (hoặc cấu hình đường dẫn trong **Cài đặt → Trình phát**) để sử dụng **Lịch hẹn giờ ghi nền**.

### Linux (Wayland & X11)

Cài các thư viện hệ thống cần thiết:

- **Arch Linux / Manjaro**:
  ```bash
  sudo pacman -S mpv vulkan-icd-loader libxkbcommon wayland libxcb ffmpeg
  ```
- **Ubuntu / Debian**:
  ```bash
  sudo apt install libmpv-dev libmpv2 libvulkan1 libxkbcommon-dev libwayland-dev libxcb1-dev ffmpeg
  ```
- **Fedora**:
  ```bash
  sudo dnf install mpv-libs vulkan-loader libxkbcommon-devel wayland-devel libxcb-devel ffmpeg
  ```

Sau đó biên dịch và chạy:
```bash
cargo build --release
./target/release/streamtv
```

### Chạy bộ kiểm thử
```bash
cargo test
```

---

## Chế độ Portable & Thư mục dữ liệu

- **Chế độ chuẩn**: dữ liệu được lưu tại `%APPDATA%\StreamTV` (Windows) hoặc `~/.local/share/StreamTV` (Linux).
- **Chế độ Portable**: tạo một tệp trống tên **`streamtv.portable`** nằm cùng thư mục với tệp chạy `streamtv.exe` / `streamtv`. Toàn bộ cấu hình, cơ sở dữ liệu, nguồn đã nạp và bản ghi sẽ nằm gọn trong thư mục ứng dụng:
  ```text
  StreamTV/
  ├── streamtv.exe (hoặc streamtv)
  ├── streamtv.portable
  ├── config/
  │   ├── settings.json
  │   ├── streamtv.db
  │   └── sources/
  │       ├── playlists/    # Bản sao quản lý riêng các danh sách kênh
  │       └── epg/          # Bản sao quản lý riêng các tệp EPG XMLTV
  └── recordings/           # Thư mục lưu bản ghi hình mặc định
  ```

---

## Đóng gói phát hành

Các script đóng gói có sẵn trong thư mục [`packaging/`](packaging/):

| Nền tảng | Định dạng | Lệnh thực hiện |
|---|---|---|
| **Windows** | Portable `.zip` | `.\packaging\windows\build-portable.ps1` |
| **Windows** | Bộ cài Inno Setup (`.exe`) | `cargo build --release` rồi biên dịch `packaging\windows\streamtv.iss` bằng Inno Setup |
| **Linux** | AppImage | `./packaging/linux/build-appimage.sh` |
| **Linux** | Debian / Ubuntu (`.deb`) | `./packaging/linux/build-deb.sh` |
| **Linux** | Arch Linux (`PKGBUILD`) | `cd packaging/linux && makepkg -si` |

---

## Cấu trúc dự án

```text
src/
├── main.rs                 # Khởi tạo ứng dụng GPUI, cửa sổ & vòng đời thoát sạch
├── store.rs                # Cài đặt (settings.json), SQLite tự sửa lỗi, chế độ Portable & lưu trữ nguồn
├── shortcuts.rs            # Bộ gán/tùy chỉnh phím tắt IPTV
├── i18n.rs & i18n/         # Song ngữ Tiếng Việt / Tiếng Anh
├── external.rs             # Dò trình phát ngoài (VLC/mpv/PotPlayer...) & FFmpeg
├── iptv/
│   ├── m3u.rs              # Parser M3U/M3U8/TXT (#EXTVLCOPT, Kodi |, SimpleTV $OPT:, DRM, multicast)
│   ├── merge.rs            # Gom nguồn dự phòng (TVSources) & chuẩn hóa tiếng Việt không dấu
│   ├── store.rs            # Lưu trữ SQLite (kênh, mirror, nhóm tùy chỉnh, LastPlay, yêu thích, sức khỏe)
│   ├── loader.rs           # Nạp, lọc chất lượng luồng & lưu bản sao cục bộ danh sách phát
│   ├── iptvorg.rs          # Tải, cache, lọc & nhập kênh từ danh mục công khai iptv-org.github.io
│   ├── epg.rs              # Parser XMLTV (.xml/.xml.gz), xác thực nguồn, tra cứu Now/Next & quét kho EPG
│   ├── health.rs           # Kiểm tra sức khỏe luồng song song & bộ lọc chất lượng khi nhập
│   ├── record.rs           # Lập lịch ghi hình nền (FFmpeg) & định dạng tên tệp
│   ├── catchup.rs          # Tạo URL xem lại (default / append / shift / flussonic)
│   ├── xtream.rs           # Đăng nhập & nhập nguồn Xtream Codes API
│   ├── acestream.rs        # Cầu nối AceStream Engine cục bộ
│   └── backup.rs           # Sao lưu / khôi phục JSON & xuất M3U8
├── player/
│   ├── mpv.rs              # FFI động libmpv + render trực tiếp lên GPUI
│   ├── controller.rs       # Điều khiển phát (trình chính & trình xem thử độc lập), Auto-failover, track-list, Timeshift, stream-record
│   ├── view.rs             # Bề mặt video, OSD kênh, EPG Now/Next & chỉ báo REC
│   ├── proxy.rs            # Cầu nối HTTP-to-SOCKS5 nội bộ cho libmpv
│   └── aspect.rs           # Tỷ lệ khung hình & tự động cắt viền đen
└── ui/
    ├── app.rs              # Khung ứng dụng chính, thanh menu, Miniplayer đổi cỡ & Auto-PiP
    ├── pip.rs              # Cửa sổ Picture-in-Picture đa màn hình đổi cỡ 8 cạnh-góc
    ├── preview.rs          # Cửa sổ Xem thử kênh độc lập tách biệt với trình phát chính
    └── pages/              # TvSidebar, TvEpgPanel, EpgPage (Quản lý kênh), SourcesPage, SettingsPage
```

---

## Giấy phép

Phát hành theo giấy phép **MIT**. Xem thêm chi tiết lộ trình phát triển tại [IPTV_ROADMAP.md](IPTV_ROADMAP.md).

