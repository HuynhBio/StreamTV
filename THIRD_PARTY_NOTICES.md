# Third-Party Notices & Attributions

## StreamTV
Copyright (c) 2026 Nguyễn Nhật Huỳnh

StreamTV is licensed under the **GNU General Public License v3.0 or later (`GPL-3.0-or-later`)**.
See the [`LICENSE`](LICENSE) file in the root of this repository for the complete license text.

---

## Upstream Foundation (MIT License)
Portions of the initial desktop window shell, media playback integration, and UI scaffold were derived from an MIT-licensed upstream codebase:

- Copyright (c) 2026 Avaneesh Inamdar
- License: **MIT License** (permissive; compatible with `GPL-3.0-or-later`).

Permission is hereby granted, free of charge, to any person obtaining a copy of that software and associated documentation files, to deal in the software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the software, subject to retaining the above copyright and permission notice.

---

## GPUI (`gpui-pre`, `gpui-pre-windows`, `gpui-pre-linux`, `gpui-pre-wgpu`)
- Author: Zed Industries, Inc. (`https://github.com/zed-industries/zed`)
- License: **Apache License 2.0** (`Apache-2.0`)
- Local modifications are documented in `vendor/gpui-pre/PATCHES.md`, `vendor/gpui-pre-windows/PATCHES.md`, `vendor/gpui-pre-linux/PATCHES.md`, and `vendor/gpui-pre-wgpu/PATCHES.md`.

---

## Lucide Icons
50 inline vector icons in `src/assets.rs` are derived from the **Lucide** icon set:

- Project: `https://lucide.dev/` (`https://github.com/lucide-icons/lucide`)
- Copyright (c) for portions of Lucide are held by Cole Bemis 2013–2022 as part of Feather (MIT). All other copyright (c) for Lucide are held by Lucide Contributors 2022.
- License: **ISC License**

Permission to use, copy, modify, and/or distribute this software for any purpose with or without fee is hereby granted, provided that the above copyright notice and this permission notice appear in all copies.

---

## libmpv, FFmpeg, libplacebo & libass
StreamTV dynamically loads `libmpv` at runtime:

- **mpv / libmpv**: `https://mpv.io/` (`https://github.com/mpv-player/mpv`) — **GPL-2.0-or-later** / **LGPL-2.1-or-later**
- **FFmpeg**: `https://ffmpeg.org/` (`https://github.com/FFmpeg/FFmpeg`) — **LGPL-2.1-or-later** / **GPL-2.0-or-later**
- **libplacebo**: `https://code.videolan.org/videolan/libplacebo` — **LGPL-2.1-or-later**
- **libass**: `https://github.com/libass/libass` — **ISC License**

On Windows, releases bundle a minimal IPTV-focused `libmpv-2.dll` built from upstream sources using [`packaging/windows/build-minimal-mpv.sh`](packaging/windows/build-minimal-mpv.sh) (or alternatively prebuilt binaries from `https://github.com/shinchiro/mpv-winbuild-cmake`), subject to the GNU GPL/LGPL terms. See [`assets/licenses/libmpv-LICENSE.txt`](assets/licenses/libmpv-LICENSE.txt) for full details.

---

## SQLite
- Project: `https://www.sqlite.org/`
- License: **Public Domain** (bundled statically via `rusqlite` on Windows; linked against system `libsqlite3` on Linux).

---

## mimalloc
- Author: Microsoft Corporation (`https://github.com/microsoft/mimalloc`)
- License: **MIT License**

---

## Rust Crates & Vendored Dependencies
StreamTV uses open-source Rust crates listed in [`Cargo.toml`](Cargo.toml) and [`Cargo.lock`](Cargo.lock) (including `rusqlite`, `ureq`, `native-tls`, `quick-xml`, `serde`, `serde_json`, `chrono`, `flate2`, `parking_lot`, `image`, `resvg`, `usvg`, `sha2`, `base64`, `libloading`, `mimalloc`, `windows`, `zbus`, `wayland-client`, `x11rb`, `xim-ctext`, etc.), licensed under GPL-3.0-compatible permissive licenses (`MIT`, `Apache-2.0`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `MPL-2.0`, `Zlib`, `Unicode-3.0`).
