//! Accent-tinted app icon for the in-app logo, Windows window/taskbar icon, and Linux desktop icon.
use gpui::*;

/// Accent colours with a ready-made icon, in resource order (101, 102, ...).
pub const ACCENTS: [u32; 7] = [
    0xFF0033, 0xF0307E, 0xAB47BC, 0x3EA6FF, 0x00BFA5, 0x2BA640, 0xFFA000,
];
pub const BRAND: u32 = 0x3EA6FF;

pub fn icon_accent(accent: u32) -> u32 {
    if ACCENTS.contains(&accent) {
        return accent;
    }
    let d = |a: u32, b: u32| {
        let c = |s: u32| ((a >> s) & 255) as i32 - ((b >> s) & 255) as i32;
        c(16).pow(2) + c(8).pow(2) + c(0).pow(2)
    };
    *ACCENTS
        .iter()
        .min_by_key(|a| d(**a, accent))
        .unwrap_or(&BRAND)
}

fn hls(c: u32) -> (f64, f64, f64) {
    let (r, g, b) = (
        ((c >> 16) & 255) as f64 / 255.,
        ((c >> 8) & 255) as f64 / 255.,
        (c & 255) as f64 / 255.,
    );
    let (mx, mn) = (r.max(g).max(b), r.min(g).min(b));
    let l = (mx + mn) / 2.;
    if mx == mn {
        return (0., l, 0.);
    }
    let d = mx - mn;
    let s = if l <= 0.5 {
        d / (mx + mn)
    } else {
        d / (2. - mx - mn)
    };
    let h = if mx == r {
        (g - b) / d + if g < b { 6. } else { 0. }
    } else if mx == g {
        (b - r) / d + 2.
    } else {
        (r - g) / d + 4.
    } / 6.;
    (h, l, s)
}

fn from_hls(h: f64, l: f64, s: f64) -> u32 {
    let f = |p: f64, q: f64, mut t: f64| {
        t = t.rem_euclid(1.0);
        if t < 1. / 6. {
            p + (q - p) * 6. * t
        } else if t < 0.5 {
            q
        } else if t < 2. / 3. {
            p + (q - p) * (2. / 3. - t) * 6.
        } else {
            p
        }
    };
    let (r, g, b) = if s == 0. {
        (l, l, l)
    } else {
        let q = if l < 0.5 { l * (1. + s) } else { l + s - l * s };
        let p = 2. * l - q;
        (f(p, q, h + 1. / 3.), f(p, q, h), f(p, q, h - 1. / 3.))
    };
    let c = |x: f64| (x.clamp(0., 1.) * 255.).round() as u32;
    (c(r) << 16) | (c(g) << 8) | c(b)
}

fn shift(c: u32, dh: f64, sk: f64, lk: f64) -> u32 {
    let (h, l, s) = hls(c);
    from_hls(
        (h + dh / 360.).rem_euclid(1.),
        (l * lk).clamp(0., 1.),
        (s * sk).clamp(0., 1.),
    )
}

pub fn accent_stops(accent: u32) -> [u32; 3] {
    if accent == BRAND {
        return [0x38BDF8, 0x2563EB, 0x4F46E5];
    }
    [
        shift(accent, -12., 1.0, 1.18),
        accent,
        shift(accent, 32., 0.95, 0.72),
    ]
}

pub fn logo_svg(accent: u32) -> String {
    let base = include_str!("../../assets/logo.svg");
    let [a, b, c] = accent_stops(accent);
    base.replace("#38BDF8", &format!("#{a:06X}"))
        .replace("#2563EB", &format!("#{b:06X}"))
        .replace("#4F46E5", &format!("#{c:06X}"))
}

pub fn apply(cx: &mut App) {
    apply_with_window(None, cx);
}

pub fn apply_with_window(current: Option<&Window>, cx: &mut App) {
    #[cfg(not(windows))]
    let _ = (current, cx);
    #[cfg(any(windows, target_os = "linux"))]
    let accent = icon_accent(crate::store::settings_snapshot().accent);
    #[cfg(windows)]
    {
        if let Some(w) = current {
            set_window_icon(w, accent);
        }
        // Defer updating all windows so calling from inside an active window handler
        // never hits a re-entrant window borrow failure.
        cx.defer(move |cx| {
            for w in cx.windows() {
                let _ = w.update(cx, |_, window, _| set_window_icon(window, accent));
            }
        });
    }
    #[cfg(target_os = "linux")]
    std::thread::spawn(move || update_menu_icon(accent));
}

#[cfg(windows)]
fn resource_id(accent: u32) -> u16 {
    if accent == BRAND {
        return 1;
    }
    ACCENTS
        .iter()
        .position(|a| *a == accent)
        .map(|i| 101 + i as u16)
        .unwrap_or(1)
}

#[cfg(windows)]
pub fn set_window_icon(window: &Window, accent: u32) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    #[link(name = "user32")]
    unsafe extern "system" {
        fn LoadImageW(
            hinst: isize,
            name: *const u16,
            kind: u32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> isize;
        fn SendMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize;
        fn GetSystemMetrics(i: i32) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> isize;
    }
    const IMAGE_ICON: u32 = 1;
    const LR_SHARED: u32 = 0x0000_8000;
    const WM_SETICON: u32 = 0x0080;
    const SM_CXICON: i32 = 11;
    const SM_CXSMICON: i32 = 49;
    let Ok(h) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(w) = h.as_raw() else {
        return;
    };
    let id = resource_id(accent) as usize as *const u16;
    // SAFETY: Standard Win32 icon loading for our own HWND and embedded resource IDs.
    // `LR_SHARED` reuses the system-cached resource handle without leaking GDI handles.
    unsafe {
        let inst = GetModuleHandleW(std::ptr::null());
        let big_size = GetSystemMetrics(SM_CXICON).max(32);
        let small_size = GetSystemMetrics(SM_CXSMICON).max(16);
        let big = LoadImageW(inst, id, IMAGE_ICON, big_size, big_size, LR_SHARED);
        let small = LoadImageW(inst, id, IMAGE_ICON, small_size, small_size, LR_SHARED);
        if big != 0 {
            SendMessageW(w.hwnd.get(), WM_SETICON, 1, big);
        }
        if small != 0 {
            SendMessageW(w.hwnd.get(), WM_SETICON, 0, small);
        }
    }
}

#[cfg(target_os = "linux")]
fn update_menu_icon(accent: u32) {
    let png: &[u8] = match accent {
        0xFF0033 => include_bytes!("../../assets/accent/ff0033.png"),
        0xF0307E => include_bytes!("../../assets/accent/f0307e.png"),
        0xAB47BC => include_bytes!("../../assets/accent/ab47bc.png"),
        0x00BFA5 => include_bytes!("../../assets/accent/00bfa5.png"),
        0x2BA640 => include_bytes!("../../assets/accent/2ba640.png"),
        0xFFA000 => include_bytes!("../../assets/accent/ffa000.png"),
        _ => include_bytes!("../../assets/accent/3ea6ff.png"),
    };
    let Some(base) = dirs::data_dir() else { return };
    let dir = base.join("icons/hicolor/256x256/apps");
    let path = dir.join("streamtv.png");
    if std::fs::read(&path).map(|b| b == png).unwrap_or(false) {
        return;
    }
    let _ = std::fs::create_dir_all(&dir);
    if std::fs::write(&path, png).is_ok() {
        let _ = std::process::Command::new("touch")
            .arg(base.join("icons/hicolor"))
            .status();
        let _ = std::process::Command::new("gtk-update-icon-cache")
            .args(["-q", "-t", "-f"])
            .arg(base.join("icons/hicolor"))
            .status();
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn brand_accent_reuses_primary_icon_resource_id() {
        assert_eq!(resource_id(BRAND), 1);
        assert_eq!(resource_id(0xFF0033), 101);
        assert_eq!(resource_id(0xF0307E), 102);
        assert_eq!(resource_id(0xAB47BC), 103);
        assert_eq!(resource_id(0x00BFA5), 105);
        assert_eq!(resource_id(0x2BA640), 106);
        assert_eq!(resource_id(0xFFA000), 107);
    }
}

