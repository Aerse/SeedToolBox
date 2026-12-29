//! Text rendered by GDI as a coverage mask, for drawing onto screenshots.

use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::*;
use windows::core::w;

pub struct Mask {
    pub width: u32,
    pub height: u32,
    pub alpha: Vec<u8>,
}

pub fn render(text: &str, size: i32, bold: bool) -> Option<Mask> {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    if wide.is_empty() || size < 1 {
        return None;
    }
    // SAFETY: every GDI object made here is released before returning, and `bits` is only
    // read while its bitmap is alive, with the size the header asked for.
    unsafe {
        let memory = CreateCompatibleDC(None);
        let font = CreateFontW(
            -size,
            0,
            0,
            0,
            if bold { 700 } else { 400 },
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            0,
            w!("Microsoft YaHei UI"),
        );
        let old_font = SelectObject(memory, font.into());
        let mut rect = RECT::default();
        DrawTextW(memory, &mut wide, &mut rect, DT_CALCRECT | DT_NOPREFIX);
        let (width, height) = (rect.right.clamp(1, 8192), rect.bottom.clamp(1, 8192));
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let mut mask = None;
        if let Ok(bitmap) = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            let old = SelectObject(memory, bitmap.into());
            SetTextColor(memory, COLORREF(0x00FF_FFFF));
            SetBkMode(memory, TRANSPARENT);
            DrawTextW(memory, &mut wide, &mut rect, DT_NOPREFIX);
            let _ = GdiFlush();
            let len = width as usize * height as usize * 4;
            let pixels = std::slice::from_raw_parts(bits.cast::<u8>(), len);
            mask = Some(Mask {
                width: width as u32,
                height: height as u32,
                alpha: pixels.as_chunks::<4>().0.iter().map(|p| p[1]).collect(),
            });
            SelectObject(memory, old);
            let _ = DeleteObject(bitmap.into());
        }
        SelectObject(memory, old_font);
        let _ = DeleteObject(font.into());
        let _ = DeleteDC(memory);
        mask
    }
}
