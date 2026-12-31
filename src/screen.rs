//! Screen tools core: settings (screentools.json, as the old app), screen capture,
//! window rectangles, capture history and colour history.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::BOOL;

use crate::colortools::{self, Rgb};

const FILE: &str = "screentools";
const COLOR_HISTORY: usize = 30;

#[derive(Serialize, Deserialize, Clone)]
#[serde(default, rename_all = "PascalCase")]
pub struct Settings {
    pub hide_windows_on_capture: bool,
    pub screenshot_hotkey: String,
    pub color_picker_hotkey: String,
    pub ruler_hotkey: String,
    pub color_format: u8,
    pub save_folder: String,
    pub pen_color: u32,
    pub pen_size: u32,
    pub custom_color: String,
    pub fill_shapes: bool,
    pub last_region: Option<[i32; 4]>,
    pub selection_ratio: String,
    pub capture_delay: u32,
    pub delayed_screenshot_hotkey: String,
    pub full_screen_hotkey: String,
    pub active_window_hotkey: String,
    pub last_region_hotkey: String,
    pub pin_click_through_hotkey: String,
    pub qr_hotkey: String,
    pub ocr_hotkey: String,
    pub table_hotkey: String,
    /// A Windows OCR language tag; empty uses PaddleOCR.
    pub ocr_language: String,
    pub ocr_copy_directly: bool,
    /// Opened by 翻译 with {text} replaced; empty hides the button.
    pub translate_url: String,
    pub file_name_template: String,
    pub auto_save: bool,
    pub auto_save_folder: String,
    pub history_count: usize,
    pub color_history: Vec<String>,
    pub favorite_colors: Vec<String>,
    pub record_hotkey: String,
    pub record: RecordSettings,
    /// Settings not used here are written back untouched.
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(default, rename_all = "PascalCase")]
pub struct RecordSettings {
    pub fps: u32,
    /// 0 = low, 1 = medium, 2 = high.
    pub quality: u8,
    pub system_audio: bool,
    pub microphone: bool,
    pub show_cursor: bool,
    pub click_effect: bool,
    pub show_keys: bool,
    pub countdown: bool,
    /// Put the finished MP4 on the clipboard instead of opening the editor.
    pub copy_when_done: bool,
    pub gif_fps: u32,
    /// GIF size in percent of the recording.
    pub gif_scale: u32,
    /// Last folder recordings were saved to.
    pub save_folder: String,
}

impl Default for RecordSettings {
    fn default() -> Self {
        Self {
            fps: 30,
            quality: 1,
            system_audio: true,
            microphone: false,
            show_cursor: true,
            click_effect: true,
            show_keys: false,
            countdown: true,
            copy_when_done: true,
            gif_fps: 15,
            gif_scale: 100,
            save_folder: String::new(),
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            hide_windows_on_capture: false,
            screenshot_hotkey: "Alt+Shift+A".into(),
            color_picker_hotkey: String::new(),
            ruler_hotkey: String::new(),
            color_format: 0,
            save_folder: String::new(),
            pen_color: 0,
            pen_size: 1,
            custom_color: "#FF69B4".into(),
            fill_shapes: false,
            last_region: None,
            selection_ratio: String::new(),
            capture_delay: 3,
            delayed_screenshot_hotkey: String::new(),
            full_screen_hotkey: String::new(),
            active_window_hotkey: String::new(),
            last_region_hotkey: String::new(),
            pin_click_through_hotkey: String::new(),
            qr_hotkey: String::new(),
            ocr_hotkey: String::new(),
            table_hotkey: String::new(),
            ocr_language: String::new(),
            ocr_copy_directly: false,
            translate_url: String::new(),
            file_name_template: "截图_{yyyyMMdd_HHmmss}".into(),
            auto_save: false,
            auto_save_folder: String::new(),
            history_count: 50,
            color_history: Vec::new(),
            favorite_colors: Vec::new(),
            record_hotkey: "Alt+Shift+E".into(),
            record: RecordSettings::default(),
            rest: Default::default(),
        }
    }
}

fn migrate(settings: &mut Settings) {
    // The recording hotkey's former default.
    if settings.record_hotkey == "Ctrl+Alt+V" {
        settings.record_hotkey = "Alt+Shift+E".into();
    }
}

pub fn settings() -> Settings {
    let mut settings: Settings = crate::store::load_json(FILE);
    migrate(&mut settings);
    settings
}

pub fn update(change: impl FnOnce(&mut Settings)) -> std::io::Result<()> {
    crate::store::update_json(FILE, |settings| {
        migrate(settings);
        change(settings);
    })
    .map(|_| ())
}

pub fn add_color(color: Rgb) -> std::io::Result<()> {
    let hex = colortools::hex(color);
    update(|s| {
        s.color_history.retain(|c| !c.eq_ignore_ascii_case(&hex));
        s.color_history.insert(0, hex);
        s.color_history.truncate(COLOR_HISTORY);
    })
}

/// Physical screen pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Area {
    pub fn from_corners(a: (i32, i32), b: (i32, i32)) -> Self {
        Self {
            x: a.0.min(b.0),
            y: a.1.min(b.1),
            w: (a.0 - b.0).abs(),
            h: (a.1 - b.1).abs(),
        }
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }

    pub fn intersect(&self, other: Self) -> Option<Self> {
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        let right = (self.x + self.w).min(other.x + other.w);
        let bottom = (self.y + self.h).min(other.y + other.h);
        (right - x >= 1 && bottom - y >= 1).then_some(Self {
            x,
            y,
            w: right - x,
            h: bottom - y,
        })
    }
}

/// A frozen picture of part of the screen, top-down BGRA.
pub struct Shot {
    pub area: Area,
    pub pixels: Vec<u8>,
}

impl Shot {
    /// Image coordinates.
    pub fn color(&self, x: i32, y: i32) -> Option<Rgb> {
        if x < 0 || y < 0 || x >= self.area.w || y >= self.area.h {
            return None;
        }
        let at = (y as usize * self.area.w as usize + x as usize) * 4;
        let p = self.pixels.get(at..at + 3)?;
        Some([p[2], p[1], p[0]])
    }

    /// A rectangle in image coordinates as an RGBA image.
    pub fn crop(&self, part: Area) -> Option<image::RgbaImage> {
        let whole = Area {
            x: 0,
            y: 0,
            ..self.area
        };
        let part = part.intersect(whole)?;
        let stride = self.area.w as usize * 4;
        let mut data = Vec::with_capacity(part.w as usize * part.h as usize * 4);
        for y in part.y..part.y + part.h {
            let start = y as usize * stride + part.x as usize * 4;
            for p in self.pixels[start..start + part.w as usize * 4]
                .as_chunks::<4>()
                .0
                .iter()
            {
                data.extend([p[2], p[1], p[0], 255]);
            }
        }
        image::RgbaImage::from_raw(part.w as u32, part.h as u32, data)
    }
}

pub fn virtual_screen() -> Area {
    // SAFETY: plain system metric queries.
    unsafe {
        Area {
            x: GetSystemMetrics(SM_XVIRTUALSCREEN),
            y: GetSystemMetrics(SM_YVIRTUALSCREEN),
            w: GetSystemMetrics(SM_CXVIRTUALSCREEN),
            h: GetSystemMetrics(SM_CYVIRTUALSCREEN),
        }
    }
}

pub fn cursor() -> (i32, i32) {
    let mut point = POINT::default();
    // SAFETY: the point is a local.
    let _ = unsafe { GetCursorPos(&mut point) };
    (point.x, point.y)
}

/// The monitor under the cursor: (bounds, work area).
pub fn monitor() -> (Area, Area) {
    let (x, y) = cursor();
    monitor_at(x, y)
}

/// The display scaling of the monitor at (or nearest to) a screen point: 1.5 for 150%.
pub fn scale_at(x: i32, y: i32) -> f32 {
    let (mut dpi, mut unused) = (96, 96);
    // SAFETY: out parameters are live locals.
    unsafe {
        let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut unused);
    }
    dpi as f32 / 96.
}

/// The monitor at (or nearest to) a screen point: (bounds, work area).
pub fn monitor_at(x: i32, y: i32) -> (Area, Area) {
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: the structure carries its size.
    let ok = unsafe {
        let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        GetMonitorInfoW(monitor, &mut info).as_bool()
    };
    if !ok {
        return (virtual_screen(), virtual_screen());
    }
    (area(info.rcMonitor), area(info.rcWork))
}

fn area(r: RECT) -> Area {
    Area {
        x: r.left,
        y: r.top,
        w: r.right - r.left,
        h: r.bottom - r.top,
    }
}

pub fn capture(area: Area) -> Option<Shot> {
    if area.w <= 0 || area.h <= 0 {
        return None;
    }
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: area.w,
            biHeight: -area.h,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: every GDI object made here is released before returning, and `bits` is only
    // read while its bitmap is alive, with the size the header asked for.
    unsafe {
        let screen = GetDC(None);
        let memory = CreateCompatibleDC(Some(screen));
        let mut bits = std::ptr::null_mut();
        let mut pixels = None;
        if let Ok(bitmap) =
            CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0)
        {
            let old = SelectObject(memory, bitmap.into());
            // CAPTUREBLT includes layered (translucent) windows.
            if BitBlt(
                memory,
                0,
                0,
                area.w,
                area.h,
                Some(screen),
                area.x,
                area.y,
                SRCCOPY | CAPTUREBLT,
            )
            .is_ok()
            {
                let _ = GdiFlush();
                let len = area.w as usize * area.h as usize * 4;
                pixels = Some(std::slice::from_raw_parts(bits.cast::<u8>(), len).to_vec());
            }
            SelectObject(memory, old);
            let _ = DeleteObject(bitmap.into());
        }
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
        pixels.map(|pixels| Shot { area, pixels })
    }
}

fn frame(window: HWND) -> Option<Area> {
    let mut rect = RECT::default();
    // SAFETY: the rectangle is a local of the size passed.
    unsafe {
        // The extended frame excludes the invisible resize borders of Win10/11 windows.
        if DwmGetWindowAttribute(
            window,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut rect).cast(),
            std::mem::size_of::<RECT>() as u32,
        )
        .is_err()
        {
            GetWindowRect(window, &mut rect).ok()?;
        }
    }
    let r = area(rect);
    (r.w >= 4 && r.h >= 4).then_some(r)
}

fn candidate(window: HWND) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: queries on a handle that may be stale only fail.
    unsafe {
        if !IsWindowVisible(window).as_bool() || IsIconic(window).as_bool() {
            return false;
        }
        // UWP apps keep invisible "cloaked" windows around.
        let ok = DwmGetWindowAttribute(window, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4);
        if ok.is_ok() && cloaked != 0 {
            return false;
        }
        GetWindowLongPtrW(window, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT.0 == 0
    }
}

unsafe extern "system" fn collect(window: HWND, list: LPARAM) -> BOOL {
    // SAFETY: `list` is the vector passed to the enumeration below, alive for its duration.
    unsafe { (*(list.0 as *mut Vec<HWND>)).push(window) };
    true.into()
}

fn enumerate(parent: Option<HWND>) -> Vec<HWND> {
    let mut list: Vec<HWND> = Vec::new();
    let pointer = LPARAM(&raw mut list as isize);
    // SAFETY: the callback only pushes into `list`, which outlives the call.
    unsafe {
        match parent {
            Some(parent) => {
                let _ = EnumChildWindows(Some(parent), Some(collect), pointer);
            }
            None => {
                let _ = EnumWindows(Some(collect), pointer);
            }
        }
    }
    list
}

/// Top-level windows (topmost first) and their controls, for hover-to-select.
/// Take it before the overlay is shown so the overlay isn't part of it.
pub struct Windows {
    list: Vec<(Area, Vec<Area>)>,
}

impl Windows {
    pub fn snapshot() -> Self {
        let list = enumerate(None)
            .into_iter()
            .filter(|w| candidate(*w))
            .filter_map(|w| {
                let bounds = frame(w)?;
                let children = enumerate(Some(w))
                    .into_iter()
                    .filter_map(|c| {
                        let mut r = RECT::default();
                        // SAFETY: a stale handle only makes these fail.
                        let visible = unsafe {
                            IsWindowVisible(c).as_bool() && GetWindowRect(c, &mut r).is_ok()
                        };
                        // Children may extend past their scrolled or clipped parent.
                        let part = area(r).intersect(bounds)?;
                        (visible && part.w >= 4 && part.h >= 4).then_some(part)
                    })
                    .collect();
                Some((bounds, children))
            })
            .collect();
        Self { list }
    }

    /// The smallest known control or window under the screen point.
    pub fn hit(&self, x: i32, y: i32) -> Option<Area> {
        let (bounds, children) = self.list.iter().find(|(b, _)| b.contains(x, y))?;
        let size = |a: &Area| i64::from(a.w) * i64::from(a.h);
        children
            .iter()
            .filter(|c| c.contains(x, y))
            .chain([bounds])
            .min_by_key(|a| size(a))
            .copied()
    }
}

/// The foreground window, unless it is the desktop, the taskbar or one of ours.
pub fn foreground() -> Option<Area> {
    let mut pid = 0;
    let mut class = [0u16; 64];
    // SAFETY: the buffers are locals.
    let (window, len) = unsafe {
        let window = GetForegroundWindow();
        GetWindowThreadProcessId(window, Some(&mut pid));
        (window, GetClassNameW(window, &mut class))
    };
    if window.is_invalid() || !candidate(window) || pid == std::process::id() {
        return None;
    }
    let class = String::from_utf16_lossy(&class[..len.max(0) as usize]);
    let shell = [
        "Progman",
        "WorkerW",
        "Shell_TrayWnd",
        "Shell_SecondaryTrayWnd",
    ];
    if shell.contains(&class.as_str()) {
        return None;
    }
    frame(window)
}

/// The file name template with each {format} replaced by the time, e.g. 截图_{yyyyMMdd_HHmmss}.
pub fn file_name(template: &str, now: chrono::NaiveDateTime) -> String {
    // .NET date tokens to strftime, longest first.
    const TOKENS: [(&str, &str); 14] = [
        ("yyyy", "%Y"),
        ("yy", "%y"),
        ("MM", "%m"),
        ("M", "%-m"),
        ("dd", "%d"),
        ("d", "%-d"),
        ("HH", "%H"),
        ("H", "%-H"),
        ("mm", "%M"),
        ("m", "%-M"),
        ("ss", "%S"),
        ("s", "%-S"),
        ("fff", "%3f"),
        ("hh", "%I"),
    ];
    let template = if template.trim().is_empty() {
        "截图_{yyyyMMdd_HHmmss}"
    } else {
        template
    };
    let mut name = String::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let Some(length) = rest[open + 1..].find('}') else {
            break;
        };
        name.push_str(&rest[..open]);
        let mut inner = &rest[open + 1..open + 1 + length];
        while let Some(c) = inner.chars().next() {
            match TOKENS.iter().find(|(t, _)| inner.starts_with(t)) {
                Some((token, format)) => {
                    name.push_str(&now.format(format).to_string());
                    inner = &inner[token.len()..];
                }
                None => {
                    name.push(c);
                    inner = &inner[c.len_utf8()..];
                }
            }
        }
        rest = &rest[open + length + 2..];
    }
    name.push_str(rest);
    let name: String = name
        .chars()
        .map(|c| {
            if c.is_control() || r#"<>:"/\|?*"#.contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    match name.trim() {
        "" => now.format("截图_%Y%m%d_%H%M%S").to_string(),
        name => name.into(),
    }
}

/// `folder/name.png`, numbered when taken.
pub fn free_path(folder: &std::path::Path, name: &str) -> PathBuf {
    let mut path = folder.join(format!("{name}.png"));
    let mut i = 2;
    while path.exists() {
        path = folder.join(format!("{name} ({i}).png"));
        i += 1;
    }
    path
}

pub fn pictures_folder() -> PathBuf {
    let pictures = crate::win::pictures_dir().unwrap_or_else(|| {
        PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join("Pictures")
    });
    pictures.join("SeedToolBox")
}

pub fn history_folder() -> PathBuf {
    crate::store::data_dir().join("captures")
}

/// Newest first.
pub fn history() -> Vec<PathBuf> {
    history_in(&history_folder())
}

fn history_in(folder: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")))
        .collect();
    files.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    files
}

/// The settings, and whether they are what the user chose rather than a stand-in.
fn settings_at(path: PathBuf) -> (Settings, bool) {
    let (file, mut settings) = crate::store::open_at::<Settings>(path);
    migrate(&mut settings);
    (settings, file.trouble().is_none())
}

/// Saves a screenshot and, when `trim`, deletes all but the newest `count`.
fn add_to_history(
    folder: &Path,
    name: &str,
    png: &[u8],
    count: usize,
    trim: bool,
) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    std::fs::write(free_path(folder, name), png)?;
    if trim {
        for old in history_in(folder).into_iter().skip(count) {
            std::fs::remove_file(old)?;
        }
    }
    Ok(())
}

/// History and auto-save, once per screenshot that leaves the overlay. Run off the UI thread.
pub fn keep(png: &[u8]) -> std::io::Result<()> {
    let (settings, read) = settings_at(crate::store::data_dir().join(format!("{FILE}.json")));
    let now = chrono::Local::now().naive_local();
    if settings.history_count > 0 {
        let name = now.format("%Y%m%d_%H%M%S_%3f").to_string();
        add_to_history(&history_folder(), &name, png, settings.history_count, read)?;
    }
    if settings.auto_save {
        let folder = match settings.auto_save_folder.as_str() {
            "" => pictures_folder(),
            folder => folder.into(),
        };
        std::fs::create_dir_all(&folder)?;
        let name = file_name(&settings.file_name_template, now);
        std::fs::write(free_path(&folder, &name), png)?;
    }
    Ok(())
}

pub fn png(image: &image::RgbaImage) -> Option<Vec<u8>> {
    let mut data = std::io::Cursor::new(Vec::new());
    image.write_to(&mut data, image::ImageFormat::Png).ok()?;
    Some(data.into_inner())
}

/// (id, label) of the screen commands, as in the launcher, tray and hotkey settings.
pub const COMMANDS: [(&str, &str); 17] = [
    ("screenshot", "截图"),
    ("color-picker", "取色"),
    ("ruler", "屏幕标尺"),
    ("delayed", "延时截图"),
    ("full-screen", "全屏截图"),
    ("active-window", "当前窗口截图"),
    ("last-region", "上次区域截图"),
    ("pin-through", "贴图鼠标穿透（开/关）"),
    ("qr", "识别二维码"),
    ("ocr", "识别文字"),
    ("table", "识别表格"),
    ("record", "录屏"),
    ("delay-3", "3 秒后截图"),
    ("delay-5", "5 秒后截图"),
    ("delay-10", "10 秒后截图"),
    ("qrscreen", "全屏扫码"),
    ("qrgen", "生成二维码"),
];
/// The first of `COMMANDS` that can have a hotkey.
pub const HOTKEYS: usize = 12;

impl Settings {
    /// The hotkey text of one of the first `HOTKEYS` commands.
    pub fn hotkey_mut(&mut self, id: &str) -> Option<&mut String> {
        Some(match id {
            "screenshot" => &mut self.screenshot_hotkey,
            "color-picker" => &mut self.color_picker_hotkey,
            "ruler" => &mut self.ruler_hotkey,
            "delayed" => &mut self.delayed_screenshot_hotkey,
            "full-screen" => &mut self.full_screen_hotkey,
            "active-window" => &mut self.active_window_hotkey,
            "last-region" => &mut self.last_region_hotkey,
            "pin-through" => &mut self.pin_click_through_hotkey,
            "qr" => &mut self.qr_hotkey,
            "ocr" => &mut self.ocr_hotkey,
            "table" => &mut self.table_hotkey,
            "record" => &mut self.record_hotkey,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn names_and_crops() {
        use super::{Area, Shot, file_name};
        let now = chrono::NaiveDate::from_ymd_opt(2026, 3, 5)
            .unwrap()
            .and_hms_opt(7, 8, 9)
            .unwrap();
        assert_eq!(
            file_name("截图_{yyyyMMdd_HHmmss}", now),
            "截图_20260305_070809"
        );
        assert_eq!(file_name("a:{M-d}", now), "a_3-5");
        let shot = Shot {
            area: Area {
                x: -5,
                y: 0,
                w: 2,
                h: 2,
            },
            pixels: (0..16).collect(),
        };
        assert_eq!(shot.color(1, 1), Some([14, 13, 12]));
        assert_eq!(shot.color(2, 0), None);
        let part = Area {
            x: 1,
            y: 0,
            w: 5,
            h: 5,
        };
        let image = shot.crop(part).unwrap();
        assert_eq!(image.dimensions(), (1, 2));
        assert_eq!(image.get_pixel(0, 0).0, [6, 5, 4, 255]);
        assert_eq!(
            Area::from_corners((5, 1), (2, 3)),
            Area {
                x: 2,
                y: 1,
                w: 3,
                h: 2
            }
        );
    }
}

#[cfg(test)]
mod history_tests {
    use super::*;
    use crate::safefile::testing;

    #[test]
    fn unread_settings_delete_no_screenshot() {
        let dir = testing::folder("shots");
        let path = dir.join("screentools.json");
        std::fs::write(&path, r#"{"HistoryCount":500}"#).unwrap();
        assert!(settings_at(path.clone()).1);
        let held = testing::lock(&path);
        let (_, read) = settings_at(path);
        drop(held);
        assert!(!read);

        let shots = dir.join("captures");
        for name in ["1", "2", "3"] {
            add_to_history(&shots, name, b"png", 1, read).unwrap();
        }
        assert_eq!(history_in(&shots).len(), 3);
        add_to_history(&shots, "4", b"png", 2, true).unwrap();
        assert_eq!(history_in(&shots).len(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
