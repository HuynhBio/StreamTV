# Lộ trình phát triển ứng dụng IPTV độc lập (Windows & Linux)

> Dự án **ứng dụng phát IPTV độc lập** mang trải nghiệm gọn nhẹ, chuyển kênh nhanh kiểu **Viet-SimpleTV**, hỗ trợ gốc **Windows** và **Linux (Wayland & X11)**, được xây dựng dựa trên lõi mã nguồn đã hoàn thiện của **Stream Tube Desktop** (`Rust` + `GPUI` + `libmpv` + `SQLite` + `ureq`).
>
> Bạn có thể đánh dấu `[x]` sau mỗi hạng mục hoàn thành hoặc yêu cầu thực hiện từng giai đoạn (ví dụ: *"bắt đầu Giai đoạn 0 trong IPTV_ROADMAP.md"*).

---

## 1. Mục tiêu & Định hướng sản phẩm

- **Ứng dụng độc lập, nhẹ và khởi động tức thì**:
  - Loại bỏ toàn bộ mã nguồn & phụ thuộc của YouTube (`rquickjs`, Innertube, yt-dlp, SponsorBlock, DeArrow, bình luận, Shorts…) → giảm mạnh dung lượng file thực thi, thời gian biên dịch và RAM tiêu thụ.
  - Không lệ thuộc trình duyệt hay Electron; dựng giao diện GPU thuần bằng **GPUI** và giải mã video phần cứng qua **libmpv**.
- **Đa nền tảng chuẩn gốc (Windows + Linux)**:
  - **Windows**: Tự đóng gói `libmpv-2.dll`, SMTC (điều khiển media hệ thống), khay hệ thống (tray), chống tắt màn hình, hỗ trợ cả bản cài đặt lẫn chế độ **Portable** (giống Viet-SimpleTV).
  - **Linux**: Hỗ trợ cả **Wayland** lẫn **X11**, dùng `libmpv` hệ thống, MPRIS media controls, kéo cửa sổ custom titlebar và các bản vá GPUI sẵn có (`vendor/`).
- **Trải nghiệm IPTV chuyên dụng kiểu Viet-SimpleTV**:
  - Chuyển kênh nhanh (zapping), gom nhiều nguồn dự phòng (mirror) cho cùng một kênh + nhớ nguồn hoạt động gần nhất (`LastPlay`), lịch phát sóng EPG (XMLTV), bấm số chọn kênh, ghi hình / hẹn giờ ghi, PiP đa màn hình và chế độ cửa sổ không viền.
- **Nguyên tắc & Giới hạn**:
  - **Không hardcode** URL máy chủ IPTV bên thứ ba vào mã nguồn; người dùng hoàn toàn chủ động thêm link `.m3u` / `.m3u8` / `.txt` hoặc tệp cục bộ của riêng mình.
  - Tập trung tối đa cho các nguồn **không DRM / FTA / M3U cộng đồng / nguồn nội bộ** (HLS, MPEG-TS, DASH không DRM, HTTP, RTMP, RTSP). Các kênh có DRM (Widevine / PlayReady) sẽ được parser nhận diện và gắn nhãn cảnh báo rõ.

---

## 2. Bản đồ tái sử dụng & Tinh giản từ mã nguồn Stream Tube Desktop

### A. Giữ nguyên & Tái sử dụng trực tiếp (~70% hạ tầng desktop)
| Module từ Stream Tube | Vai trò trong ứng dụng IPTV mới |
|---|---|
| `vendor/` | Các bản vá GPUI (Wayland touch, XIM input method Linux, RTL text) |
| `build.rs` | Tự tải/liên kết `libmpv-2.dll` (Windows) & cấu hình tài nguyên ứng dụng |
| `src/player/mpv.rs` | Cầu nối FFI `libmpv` + render khung hình trực tiếp lên GPUI (không cần HWND/XID) |
| `src/player/aspect.rs` | Chuyển đổi tỷ lệ khung hình (Gốc, 16:9, 21:9, 4:3, Zoom, Auto-crop) |
| `src/player/captions.rs` | Định dạng & hiển thị phụ đề |
| `src/display.rs` | Quản lý Wayland/X11 & nhận diện đa màn hình |
| `src/idle_inhibit.rs` | Chống ngủ màn hình khi đang phát TV (Windows + Linux) |
| `src/media_controls.rs`, `src/mpris.rs`, `src/media_session.rs` | Điều khiển media hệ thống (Windows SMTC & Linux MPRIS) |
| `src/tray.rs` | Biểu tượng khay hệ thống (thu nhỏ xuống tray) |
| `src/ui/motion.rs` | Hệ thống 4 chế độ hiệu ứng chuyển động (`Standard`, `Fluid`, `Minimal`, `Off`) |
| `src/ui/pip.rs`, `src/ui/slot.rs` | Cửa sổ Picture-in-Picture (PiP) đúng màn hình & quản lý vùng vẽ video |
| `src/ui/topbar_drag.rs`, `src/ui/widgets.rs`, `src/ui/app_icon.rs` | Thanh tiêu đề tùy biến, widget UI, icon |
| `src/ui/image_cache.rs` | Tải & cache logo kênh (`tvg-logo`) mượt không giật |
| `src/i18n.rs`, `src/assets.rs` | Hệ thống song ngữ (Tiếng Anh / Tiếng Việt) & nhúng tài nguyên tĩnh (icon SVG) |

### B. Giữ lõi & Tinh giản mạnh cho phù hợp IPTV
| Module | Hướng tinh giản |
|---|---|
| `src/player/controller.rs` | Bỏ toàn bộ Innertube/yt-dlp/SponsorBlock/Storyboard/Heatmap/Shorts; thay bằng nhân phát luồng IPTV trực tiếp (`play_channel`, custom headers, reconnect, auto-failover, `track-list`) |
| `src/player/view.rs` | Bỏ nút thích/không thích/SponsorBlock/Jump-ahead; thêm OSD thông tin kênh (số kênh, logo, tên kênh, nguồn đang phát, chương trình EPG Now/Next) |
| `src/player/proxy.rs` | Giữ phần HTTP proxy cục bộ nhẹ (hỗ trợ proxy SOCKS5/HTTP hoặc chèn header nâng cao khi `libmpv` cần) |
| `src/store.rs` | Giữ cơ chế `settings.json` + SQLite tự sửa lỗi + chế độ Portable; bỏ toàn bộ cài đặt/bảng của YouTube, thay bằng bảng IPTV & EPG |
| `src/shortcuts.rs` | Giữ engine gán/đổi phím tắt; thay tập hành động sang bộ phím IPTV (Kênh lên/xuống, Số kênh 0–9, Kênh trước đó, Đổi nguồn dự phòng, Ẩn/hiện danh sách, EPG, Ghi hình…) |
| `src/ui/app.rs`, `src/ui/pages/settings.rs` | Xây lại khung ứng dụng IPTV đơn giản, tập trung; giữ hệ thống theme sáng/tối, cỡ giao diện, dropdown overlay và cài đặt phím tắt |
| `src/downloads.rs` | Chỉ giữ phần phát ra trình phát ngoài (`detect_players`, `launch_external` cho VLC/mpv/PotPlayer/MPC-HC/Celluloid…) & dò `ffmpeg` để ghi hình |

### C. Loại bỏ hoàn toàn (chỉ thuộc YouTube)
- **Dependency xóa khỏi `Cargo.toml`**: `rquickjs` (bỏ QuickJS giúp build nhanh hơn rất nhiều), `sha1` (nếu không còn dùng).
- **Các file xóa hoàn toàn**:
  - `src/api/innertube.rs`, `auth.rs`, `history.rs`, `jsc.rs`, `music_id.rs`, `services.rs`, `streams.rs`, `annotations.rs`, `web.rs`, `web/reporting.rs`, `translate.rs`, `types.rs`, `json.rs`
  - `src/ai_detect.rs`, `feed.rs`, `import.rs`, `incognito.rs`, `lan_cast.rs`, `links.rs`, `offline.rs`, `recommend.rs`, `downloads/transcript.rs`
  - `src/player/preview.rs`, `src/player/shorts_preload.rs`
  - `src/ui/cards.rs`, `music.rs`, `history.rs`, `transcript_menu.rs`
  - Toàn bộ trang YouTube trong `src/ui/pages/`: `home.rs`, `watch.rs`, `shorts.rs`, `subscriptions.rs`, `channel.rs`, `playlist.rs`, `search.rs`, `library.rs`, `downloads.rs`, `offline.rs`

---

## 3. Lộ trình phát triển theo giai đoạn

### Giai đoạn 0 — Khởi tạo dự án độc lập & Tách lõi từ Stream Tube
> **Mục tiêu**: Tạo khung ứng dụng IPTV độc lập sạch sẽ, biên dịch gọn không lỗi/cảnh báo trên cả Windows và Linux.

- [x] **Chốt tên dự án & thư mục repo mới** (`StreamTV` / gói `streamtv`, App ID `streamtv`, thư mục dữ liệu `StreamTV`, tệp cờ portable `streamtv.portable`).
- [x] **Sao chép bộ khung nền từ `Stream-Tube-Desktop`**:
  - Giữ `vendor/`, `build.rs`, `assets/`, các module lõi ở mục **2A** và cấu hình workspace Rust 2024.
  - Gỡ bỏ `rquickjs` và toàn bộ module YouTube ở mục **2C**.
- [x] **Dựng bộ khung `AppView` tối giản**:
  - Khởi chạy cửa sổ GPUI với custom titlebar, dark/light theme, khay hệ thống, `Player` + `PlayerView` rỗng sẵn sàng nhận luồng IPTV.
  - Trang Cài đặt tối giản (Giao diện, Trình phát, Phím tắt, Mạng/Proxy, Dữ liệu/Portable).
- [x] **Kiểm tra biên dịch nền tảng**:
  - `cargo check` sạch (0 lỗi, 0 cảnh báo) trên Windows và đảm bảo mọi nhánh `#[cfg(target_os = "linux")]` (Wayland/X11/MPRIS) đồng bộ, không gãy build.

**Tiêu chí hoàn thành Giai đoạn 0**: Ứng dụng mới mở lên nhanh, gọn, có cửa sổ + theme + `libmpv` sẵn sàng, không còn bất kỳ mã nguồn YouTube nào.

---

### Giai đoạn 1 — Nền tảng dữ liệu, Parser M3U/M3U8/TXT & Gom đa nguồn (`TVSources`)
> **Mục tiêu**: Đọc chuẩn mọi định dạng danh sách IPTV phổ biến (bao gồm định dạng của Viet-SimpleTV) và lưu trữ tối ưu trong SQLite.

- [x] **Xây dựng module `src/iptv/m3u.rs` — Parser M3U/M3U8/TXT toàn diện**:
  - [x] Parse header `#EXTM3U` kèm `url-tvg` / `x-tvg-url` (tự nhận link EPG đi kèm playlist) và bỏ qua an toàn các cờ mở rộng kiểu SimpleTV (`$BorpasFileFormat`, `$NestedGroupsSeparator`, dòng phân cách `#---...---#`).
  - [x] Parse `#EXTINF`: tên kênh, `tvg-id`, `tvg-name`, `tvg-logo`, `group-title`, `tvg-chno` (số kênh), `catchup` / `catchup-days` / `catchup-source`, và thuộc tính VOD (`video-title`, `video-desc`).
  - [x] Xử lý an toàn `tvg-logo` dạng đường dẫn tương đối (`../Channel/Logo/...`): không báo lỗi, fallback icon mặc định và ưu tiên lấy logo HTTP hợp lệ từ nguồn khác cùng kênh khi gộp `TVSources`.
  - [x] Hỗ trợ đầy đủ 3 chuẩn truyền HTTP header & tùy chọn theo từng kênh:
    - Chuẩn VLC: `#EXTVLCOPT:http-user-agent=...`, `#EXTVLCOPT:http-referrer=...`, `#EXTVLCOPT:http-origin=...`
    - Chuẩn Kodi / URL pipe: `http://...m3u8|User-Agent=...&Referer=...&Origin=...&Cookie=...`
    - Chuẩn SimpleTV / Viet-SimpleTV: `$OPT:http-referrer=...`, `$OPT:http-user-agent=...`, `$OPT:http-origin=...`, `$OPT:network-caching=...`, `$OPT:adaptive-use-avdemux` và `$OPT:avdemux-options={decryption_key=<hex>}` (DASH ClearKey/CENC).
  - [x] Nhận diện `#KODIPROP:...` để gắn cờ **DRM** (Widevine / PlayReady / ClearKey) và nhận diện **AceStream ID** (chuỗi 40 ký tự hex) để gắn nhãn `AceStream` rõ ràng trên giao diện.
  - [x] Hỗ trợ nạp cả tệp/URL có đuôi `.m3u`, `.m3u8` và `.txt`.
- [x] **Cơ chế gom đa nguồn dự phòng (`Mirror Aggregation` kiểu `TVSources`)**:
  - [x] Cho phép tùy chọn chế độ nguồn: **Gộp vào danh sách chung (tạo nguồn dự phòng cho kênh trùng tên/ID)** hoặc **Giữ thành nhóm riêng theo từng playlist** (tương tự `TVS` vs `STV` trong Viet-SimpleTV).
  - [x] Chuẩn hóa tên kênh (bỏ khoảng trắng thừa, hậu tố HD/FHD/SD tùy chọn) để gom chính xác nhiều link dự phòng cho cùng 1 kênh.
- [x] **Lưu trữ SQLite (`src/iptv/store.rs` / `src/store.rs`)**:
  - [x] Bảng `sources`: danh sách nguồn (URL hoặc tệp cục bộ, tên hiển thị, chế độ gộp/riêng, bật/tắt, chu kỳ tự làm mới, thời điểm cập nhật cuối, số kênh).
  - [x] Bảng `channels` & `channel_streams`: kênh, nhóm, số kênh, logo, danh sách link dự phòng theo thứ tự ưu tiên.
  - [x] Bảng `channel_state`: kênh yêu thích (có thứ tự ghim), nhóm ẩn, lịch sử kênh vừa xem, kênh mở gần nhất, và **nguồn phát thành công gần nhất (`LastPlay`)** của từng kênh (được bảo toàn sau mỗi lần làm mới playlist).
- [x] **Bảo mật & an toàn dữ liệu**:
  - [x] Chỉ cho phép giao thức luồng hợp lệ (`http://`, `https://`, `rtmp://`, `rtsp://`, và `udp://` / `rtp://` cho IPTV multicast nội mạng ISP/LAN, kèm chuẩn hóa cú pháp `udp://@ip:port` và `rtp://@ip:port`); chặn `file://` từ playlist tải trên mạng.
  - [x] Giới hạn dung lượng tối đa khi tải playlist từ URL, chạy hoàn toàn trên background thread.
- [x] **Unit tests**: Kiểm thử parser M3U (tiếng Việt UTF-8, `#EXTVLCOPT`, `|Referer=...`, `$OPT:...` gồm `decryption_key`, `#KODIPROP` DRM, `udp://@` / `rtp://@`, VOD `video-title`/`video-desc`, logo tương đối `../`, AceStream 40-hex, gộp mirror, bảo toàn `LastPlay` & yêu thích trong SQLite).

**Tiêu chí hoàn thành Giai đoạn 1**: Nạp được cả URL và tệp `.m3u`/`.m3u8`/`.txt`, parse chuẩn mọi header, gom được nhiều nguồn dự phòng và lưu ổn định trong SQLite.

---

### Giai đoạn 2 — Nhân phát IPTV chuyên dụng trên `libmpv`
> **Mục tiêu**: Phát luồng truyền hình mượt, chuyển kênh cực nhanh (zapping), tự khôi phục khi mạng chập chờn và tự nhảy nguồn dự phòng khi link chết.

- [x] **Tối ưu `Player` (`src/player/controller.rs`) cho IPTV**:
  - [x] Hàm `play_channel(channel_id, stream_idx, cx)` nạp trực tiếp URL vào `libmpv`, hỗ trợ tăng tốc phần cứng (`hwdec`), bộ lọc khử răng cưa (`deinterlace` cho luồng truyền hình 1080i/576i!).
  - [x] Truyền `user-agent`, `referrer`, `http-header-fields` (Origin, Cookie, custom headers), `demuxer-lavf-o` (cho `decryption_key` của luồng DASH `.mpd`) và `demuxer-readahead-secs` / cache riêng cho từng kênh, đồng thời **reset sạch** trước mỗi lần chuyển kênh.
  - [x] Hỗ trợ chuẩn hóa phát multicast `udp://@` / `rtp://@` (kèm tùy chọn `udpxy` nếu dùng qua router) và tự chuyển tiếp kênh `AceStream` sang **AceStream Engine cục bộ** (`http://127.0.0.1:6878/ace/getstream?id=<hash>`, tự dò & tự khởi chạy cục bộ, dọn phiên `pid` sạch khi chuyển kênh/thoát app).
  - [x] Tôn trọng cài đặt `proxy` (HTTP trực tiếp + local HTTP-to-SOCKS5 proxy bridge trong `src/player/proxy.rs`) và `ipv4_only` của ứng dụng.
  - [x] Cấu hình tự kết nối lại (`reconnect=1`, `reconnect_streamed=1`, `reconnect_delay_max=5`, `network-timeout`) để luồng không tự tắt khi mạng chập chờn ngắn.
- [x] **Cơ chế `LastPlay` + Tự chuyển nguồn dự phòng (Auto-failover)**:
  - [x] Khi mở kênh nhiều nguồn: ưu tiên phát ngay nguồn `LastPlay` trước.
  - [x] Khi luồng lỗi / hết thời gian chờ (timeout cấu hình được, ví dụ 6–10 giây; 25 giây cho AceStream): hiện thông báo OSD ngắn, tự thử nguồn dự phòng kế tiếp; khi phát thành công thì lưu làm `LastPlay` mới.
  - [x] Cho phép bấm đổi nhanh giữa `Nguồn 1 / Nguồn 2 / Nguồn 3…` ngay khi đang xem.
- [x] **Điều khiển luồng truyền hình nâng cao**:
  - [x] Đọc trực tiếp `track-list` từ `libmpv` để đổi **Chất lượng HLS** (`vid`), **Kênh âm thanh / thuyết minh** (`aid`), **Phụ đề DVB / WebVTT** (`sid`).
  - [x] Nút **Tải lại luồng (Reload stream)**, **Tỷ lệ khung hình** (`aspect_mode`), **Xoay hình**, **Cân bằng âm lượng / Equalizer**, **Chụp màn hình**.
  - [x] Tích hợp nút **Mở bằng trình phát ngoài** (tái sử dụng `detect_players` + `launch_external` hỗ trợ VLC, mpv, mpv.net, PotPlayer, MPC-HC/BE, Celluloid, SMPlayer).

**Tiêu chí hoàn thành Giai đoạn 2**: Chuyển liên tục hàng chục kênh HLS/MPEG-TS (kể cả kênh có `Referer`/`User-Agent` và luồng 1080i) lên hình nhanh, tự đổi nguồn khi link hỏng, không rò RAM hay treo ứng dụng.

---

### Giai đoạn 3 — Giao diện Desktop kiểu Viet-SimpleTV & Phím tắt
> **Mục tiêu**: Giao diện chuyên biệt cho xem TV trên máy tính, thao tác 1 chạm mượt mà, đầy đủ tính năng tiện dụng của Viet-SimpleTV nhưng hiện đại và đẹp hơn.

- [x] **Bố cục cửa sổ chính chuyên dụng (`src/ui/app.rs` & `src/ui/pages/tv.rs`)**:
  - [x] **Khung phát video chính**: chiếm phần lớn màn hình, hỗ trợ **Toàn màn hình**, **Chế độ cửa sổ gọn / không viền (Compact/Frameless)**, **Luôn hiển thị trên cùng (Always on top)** và **Picture-in-Picture (PiP)** đa màn hình.
  - [x] **Bảng danh sách kênh (Sidebar trái hoặc phải — tùy chọn trong Cài đặt, có nút ẩn/hiện nhanh & tự ẩn khi toàn màn hình)**:
    - Ô tìm kiếm nhanh theo tên kênh hoặc số kênh (hỗ trợ tìm **không dấu tiếng Việt**, ví dụ gõ `vtv3`, `the thao`).
    - Bộ lọc nhanh: **Tất cả**, **Yêu thích**, **Gần đây**, và danh sách **Nhóm kênh** (`group-title`).
    - Danh sách kênh cuộn mượt / ảo hóa (`uniform_list`) cho hàng nghìn kênh, hiện: số kênh, logo (`image_cache` + icon mặc định), tên kênh, nút sao yêu thích, badge số nguồn dự phòng (`3 nguồn`), badge cảnh báo `DRM` / `ACE` nếu có.
  - [x] **Thanh OSD thông tin kênh trên video** (hiện vài giây khi chuyển kênh hoặc di chuột):
    - Logo + Số kênh + Tên kênh + Tên nhóm + Bộ chọn nhanh `Nguồn 1 / 2 / 3` + Độ phân giải / FPS / Codec đang phát + Nút Yêu thích + Nút Ghi hình + Nút EPG + Chế độ gọn.
- [x] **Trình quản lý nguồn Playlist (M3U Manager — `src/ui/pages/sources.rs`)**:
  - [x] Thêm nguồn từ **URL** hoặc **chọn tệp từ máy** (`.m3u`, `.m3u8`, `.txt`), chọn chế độ **Gộp nguồn dự phòng** hoặc **Giữ nhóm riêng**.
  - [x] Bật/tắt, sửa tên/URL, làm mới từng nguồn hoặc làm mới tất cả, xóa nguồn; hiển thị tiến độ tải & số kênh tìm thấy.
- [x] **Hệ thống Phím tắt TV chuyên dụng (`src/shortcuts.rs`)**:
  - [x] Kênh tiếp theo / Kênh trước đó (`PageDown`/`PageUp`), **Quay lại kênh vừa xem** (`Backspace` — tính năng cực tiện của TV/SimpleTV!).
  - [x] Bấm **dãy phím số `0–9`** để nhảy thẳng tới số kênh (có OSD hiện số đang gõ kèm tên kênh khớp, tự chuyển sau ~1.2 giây hoặc khi bấm `Enter`, hủy bằng `Esc`).
  - [x] Đổi nguồn dự phòng kế tiếp (`N`), Ẩn/hiện danh sách kênh (`Tab` / `Ctrl+B`), Toàn màn hình (`F` / double-click), Chế độ gọn (`T`), Luôn trên cùng (`P`), PiP (`I`), Tỷ lệ khung hình (`Z`), Xoay hình (`Shift+V`), Chụp màn hình (`Shift+S`), Tải lại luồng (`R`), Mở Cài đặt (`Ctrl+,`).
  - [x] Toàn bộ phím tắt tùy chỉnh được ngay trong **Cài đặt → Phím tắt**.
- [x] **Cài đặt & Ngôn ngữ (EN / VI)**:
  - [x] Bộ Cài đặt gọn nhẹ (Giao diện & Hiệu ứng + vị trí Sidebar trái/phải, Trình phát & Giải mã, Phím tắt, Mạng/Proxy/UDPxy/AceStream & Dữ liệu Portable).
  - [x] Chỉ hỗ trợ 2 ngôn ngữ giao diện là **Tiếng Anh** và **Tiếng Việt** (không duy trì thêm bản dịch ngôn ngữ khác).

**Tiêu chí hoàn thành Giai đoạn 3**: Trở thành ứng dụng xem IPTV độc lập hoàn chỉnh, dùng hằng ngày thay thế được Viet-SimpleTV trên cả Windows và Linux.

---

### Giai đoạn 4 — Lịch phát sóng EPG (XMLTV) & Quản lý kênh chuyên sâu
> **Mục tiêu**: Nâng tầm trải nghiệm truyền hình đầy đủ lịch phát sóng và quản lý danh sách kênh lớn dễ dàng.

- [x] **Hệ thống EPG chuẩn XMLTV (`.xml` và `.xml.gz`)**:
  - [x] Tự nhận URL EPG từ thuộc tính `url-tvg` / `x-tvg-url` trong playlist M3U và cho phép thêm/quản lý nhiều nguồn EPG thủ công.
  - [x] Giải nén gzip + parse XML ở background thread (thêm crate nhẹ `flate2` + `quick-xml`), lưu chỉ mục chương trình vào SQLite theo `tvg-id` và chuẩn hóa tên kênh (`tvg-name`).
  - [x] Tự động dọn lịch cũ quá hạn (24 giờ), hỗ trợ chỉnh lệch múi giờ toàn cục hoặc theo từng nguồn EPG (±12 giờ).
  - [x] Giao diện EPG:
    - Hiển thị tên chương trình **Đang phát (Now)** + thanh tiến độ ngay trên danh sách kênh (`TvSidebar`) và OSD (`PlayerView` kèm **Now / Next**).
    - Bảng **Lịch phát sóng (EPG Guide)** (`src/ui/pages/epg.rs`, phím tắt `E`) xem đầy đủ các khung giờ trong ngày + mô tả chương trình + tìm kiếm chương trình không dấu toàn bộ nguồn.
- [x] **Kiểm tra kênh sống/chết (Stream Health Check)**:
  - [x] Công cụ quét nhanh theo nhóm hoặc toàn bộ nguồn (`src/iptv/health.rs`: HTTP HEAD + fallback GET Range 0-0 timeout 3.5 giây chạy song song giới hạn 8 luồng, có thể hủy giữa chừng), hiển thị chấm trạng thái xanh/vàng/đỏ và tùy chọn **Ẩn kênh lỗi**.
- [x] **Cá nhân hóa danh sách kênh**:
  - [x] Ẩn/hiện nhóm kênh không quan tâm (`hidden_groups`), đổi tên kênh/số kênh cục bộ (bảo toàn qua các lần làm mới playlist), tạo nhiều danh sách Yêu thích (ví dụ: *Thời sự*, *Thể thao*, *Phim*) và sắp xếp thứ tự thủ công (`↑` / `↓`).

---

### Giai đoạn 5 — Tính năng nâng cao & Đóng gói phát hành (Windows + Linux)
> **Mục tiêu**: Bổ sung các tính năng mạnh nhất của Viet-SimpleTV (Ghi hình, Hẹn giờ, Catch-up, Xtream) và đóng gói phát hành hoàn chỉnh.

- [x] **Ghi hình luồng IPTV & Hẹn giờ ghi (Record & Scheduler)**:
  - [x] Ghi tức thì luồng đang xem ra tệp `.ts` / `.mp4` / `.mkv` qua `stream-record` của `libmpv` (không cần mã hóa lại, nhẹ CPU) kèm huy hiệu `REC MM:SS` trực tiếp trên video và remux nền bằng `ffmpeg -c copy` cho lịch hẹn giờ.
  - [x] Chọn thư mục lưu bản ghi (có hộp thoại chọn thư mục trong Cài đặt → Trình phát) và mẫu đặt tên tệp (`{channel}_{date}_{time}`).
  - [x] **Lịch hẹn giờ ghi (Scheduler)** (`src/iptv/record.rs` + tab *Hẹn giờ ghi* trong trang EPG) cho phép bấm **Hẹn ghi** trực tiếp từ chương trình trong bảng EPG, tự động kích hoạt/kết thúc theo khung giờ và dọn tiến trình sạch khi thoát ứng dụng.
- [x] **Timeshift & Xem lại (Catch-up TV)**:
  - [x] Tạm dừng / tua lùi luồng trực tiếp (`-30s` / `+30s` / bấm `TRỰC TIẾP` để nhảy về thời điểm hiện tại) trong bộ đệm RAM Timeshift cấu hình được (`64 / 128 / 256 / 512 MB`) của `libmpv`.
  - [x] Hỗ trợ cú pháp Catch-up chuẩn (`default`, `append`, `shift`, `flussonic`) trong `src/iptv/catchup.rs` cho phép bấm **Xem lại** trực tiếp trên chương trình đã phát trong EPG.
- [x] **Hỗ trợ nguồn nâng cao & Tiện ích**:
  - [x] **Xtream Codes API** (`src/iptv/xtream.rs` + khung đăng nhập ngay trong trang *Nguồn phát*): Đăng nhập bằng `Server URL + Username + Password` để nạp trực tiếp Live TV, tùy chọn VOD và tự đăng ký EPG XMLTV.
  - [x] **Sao lưu & Khôi phục** (`src/iptv/backup.rs` + Cài đặt → *Dữ liệu & Portable*): Xuất/nhập toàn bộ nguồn playlist, EPG, kênh yêu thích, danh sách tùy chỉnh, tên/số kênh cục bộ, nhóm ẩn, lịch hẹn ghi và cài đặt ra tệp JSON, đồng thời xuất danh sách kênh / yêu thích ra tệp `.m3u8`.
  - [x] **Chế độ Portable** hoàn chỉnh (đặt tệp cờ `streamtv.portable` cạnh file chạy để lưu toàn bộ `settings.json`, `streamtv.db` và thư mục `recordings` ngay trong thư mục ứng dụng).
- [x] **Đóng gói & Phát hành đa nền tảng** (`packaging/`):
  - [x] **Windows**: Bộ cài Inno Setup ([streamtv.iss](packaging/windows/streamtv.iss)) + script đóng gói **Portable `.zip`** ([build-portable.ps1](packaging/windows/build-portable.ps1)) kèm sẵn `libmpv-2.dll` và cờ `streamtv.portable`.
  - [x] **Linux**: Script đóng gói **AppImage** ([build-appimage.sh](packaging/linux/build-appimage.sh)), **`.deb`** ([build-deb.sh](packaging/linux/build-deb.sh)) và **`PKGBUILD`** ([PKGBUILD](packaging/linux/PKGBUILD)) kèm tệp [streamtv.desktop](packaging/linux/streamtv.desktop) và icon SVG.

---

## 4. Kế hoạch kiểm thử (Test Plan)

- [x] **Unit tests (`cargo test`)**:
  - Parser M3U: `#EXTINF`, thuộc tính chứa dấu ngoặc kép/ký tự đặc biệt, tiếng Việt UTF-8, `#EXTVLCOPT`, `|User-Agent=...&Referer=...`, cú pháp SimpleTV `$OPT:...` (gồm `avdemux-options={decryption_key=...}`), `udp://@` / `rtp://@`, VOD `video-title`/`video-desc`, logo tương đối `../`, nhận diện `#KODIPROP` DRM & AceStream 40-hex, gộp mirror, chặn URL `file://`.
  - Lưu trữ SQLite: thêm/sửa/xóa nguồn, bảo toàn kênh yêu thích, tên/số kênh tùy chỉnh và nguồn `LastPlay` sau khi làm mới playlist, nhóm ẩn, danh sách yêu thích tùy chỉnh + sắp xếp thủ công, lọc kênh chết, khôi phục khi DB hỏng.
  - EPG XMLTV: giải nén `.xml.gz`, parse mốc thời gian kèm múi giờ (`YYYYMMDDHHMMSS +0700`), tra cứu đúng chương trình Now/Next (cả theo `tvg-id` lẫn tên kênh & lệch múi giờ) và tự dọn dữ liệu cũ.
  - Phím tắt & ngôn ngữ (EN/VI): kiểm tra không xung đột phím mặc định và khớp 100% khóa dịch giữa Tiếng Anh và Tiếng Việt.
- [ ] **Kiểm thử thực tế trên cả Windows & Linux (Wayland + X11)**:
  - Nạp danh sách lớn (> 2.000 kênh) → kiểm tra tốc độ parse, độ mượt khi cuộn, tìm kiếm không dấu và mức tiêu thụ RAM.
  - Chuyển liên tục 30 kênh HLS / MPEG-TS / luồng có `Referer` & `User-Agent` riêng → kiểm tra tốc độ lên hình, tự failover sang nguồn dự phòng khi link 1 lỗi, nhớ `LastPlay`, và không rò bộ nhớ.
  - Kiểm tra PiP trên hệ thống nhiều màn hình, toàn màn hình, chế độ không viền, luôn trên cùng, chống tắt màn hình, SMTC (Windows) & MPRIS (Linux), và chế độ Portable.

---

## 5. Nhật ký tiến độ

| Ngày | Giai đoạn | Trạng thái | Ghi chú |
|---|---|---|---|
| 2026-12-22 | Khảo sát & Lập kế hoạch | Hoàn thành | Khảo sát kiến trúc và cơ chế lấy nguồn Viet-SimpleTV |
| 2026-12-23 | Chuyển hướng ứng dụng độc lập | Hoàn thành | Cập nhật `IPTV_ROADMAP.md` sang mô hình ứng dụng IPTV riêng cho Windows & Linux dựa trên lõi Stream Tube |
| 2026-12-23 | Giai đoạn 0 | Hoàn thành | Khởi tạo `streamtv` (Rust 2024 + GPUI + `libmpv` + SQLite), gỡ hoàn toàn mã YouTube & `rquickjs`, dựng `AppView` + `SettingsPage` + kiểm thử 29/29 unit tests, 0 lỗi/0 cảnh báo |
| 2026-12-23 | Giai đoạn 1 | Hoàn thành | Xây dựng `src/iptv/` (parser M3U/M3U8/TXT + `$OPT:` + `decryption_key` + `rtp://` + AceStream, gom nguồn `TVSources`, SQLite bảo toàn `LastPlay`/Yêu thích, loader nền + nhập file/URL trên UI); 37/37 unit tests đạt (gồm 8 tệp thật `IPTV_List`) |
| 2026-12-23 | Giai đoạn 2 | Hoàn thành | Nâng cấp nhân phát `libmpv`: Auto-failover + watchdog timeout + lưu `LastPlay` sau khi lên hình, đổi nguồn dự phòng `1/2/3`, đọc `track-list` (`vid`/`aid`/`sid`), cầu nối `SOCKS5` + `UDPxy` + `AceStream Engine` cục bộ; 41/41 unit tests đạt, 0 lỗi/0 cảnh báo |
| 2026-12-23 | Giai đoạn 3 | Hoàn thành | Xây dựng giao diện Desktop kiểu Viet-SimpleTV: sidebar ảo hóa `uniform_list` (trái/phải, logo kênh, lọc Tất cả/Yêu thích/Gần đây/Nhóm), M3U Manager đầy đủ (`sources.rs`), bấm số `0–9` chọn kênh + `Backspace` kênh vừa xem, chế độ gọn (`T`), luôn trên cùng (`P`), OSD kênh & song ngữ EN/VI; 41/41 tests đạt, 0 lỗi/0 cảnh báo |
| 2026-12-23 | Giai đoạn 4 | Hoàn thành | Xây dựng hệ thống EPG XMLTV (`.xml`/`.xml.gz` qua `flate2` + `quick-xml`), tra cứu Now/Next trên OSD & thanh kênh, trang EPG Guide + tìm chương trình, Stream Health Check song song 8 luồng + ẩn kênh lỗi, ẩn/hiện nhóm kênh, đổi tên/số kênh cục bộ & nhiều danh sách Yêu thích có sắp xếp thủ công; 45/45 tests đạt, 0 lỗi/0 cảnh báo |
| 2026-12-23 | Giai đoạn 5 | Hoàn thành | Ghi hình tức thì (`stream-record` + `REC` OSD), lịch hẹn ghi nền bằng `ffmpeg` (`record.rs`), Timeshift RAM buffer (`-30s`/`+30s`/Live), Catch-up TV (`default`/`append`/`shift`/`flussonic`), đăng nhập Xtream Codes API (`xtream.rs`), sao lưu/khôi phục JSON & xuất M3U8 (`backup.rs`), bộ script đóng gói Windows (Inno Setup + Portable ZIP) & Linux (AppImage / `.deb` / `PKGBUILD`); 50/50 tests đạt, 0 lỗi/0 cảnh báo |
