//! Grabs one video frame of a screen region and draws the click ripples, the key
//! overlay and the mouse pointer on it.

use windows::Win32::Foundation::{COLORREF, RECT, SIZE};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Result, w};

use crate::screen::Area;

pub const RIPPLE_SECONDS: f64 = 0.5;

/// A 32-bit top-down bitmap selected into its own device context.
struct Surface {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    width: i32,
    height: i32,
}

impl Surface {
    fn new(width: i32, height: i32) -> Result<Self> {
        unsafe {
            let dc = CreateCompatibleDC(None);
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
            let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0)
                .inspect_err(|_| {
                    let _ = DeleteDC(dc);
                })?;
            let old = SelectObject(dc, bitmap.into());
            Ok(Self {
                dc,
                bitmap,
                old,
                bits: bits.cast(),
                width,
                height,
            })
        }
    }

    fn pixels(&mut self) -> &mut [u8] {
        unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts_mut(self.bits, (self.width * self.height * 4) as usize)
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// A click still being animated: position in the frame and its start time.
pub struct Ripple {
    pub x: i32,
    pub y: i32,
    pub start: f64,
    pub right: bool,
}

pub struct Grabber {
    area: Area,
    scale: f32,
    frame: Surface,
}

/// Blends `rgb` over the BGRA pixel at (x, y) with `alpha` in 0..=255.
fn blend(pixels: &mut [u8], width: i32, x: i32, y: i32, rgb: (u8, u8, u8), alpha: f32) {
    let i = ((y * width + x) * 4) as usize;
    let a = (alpha / 255.0).clamp(0.0, 1.0);
    for (k, c) in [rgb.2, rgb.1, rgb.0].into_iter().enumerate() {
        pixels[i + k] = (pixels[i + k] as f32 * (1.0 - a) + c as f32 * a).round() as u8;
    }
}

/// A translucent disc with an outline, growing and fading over `t` in 0..1.
pub fn ripple(pixels: &mut [u8], (width, height): (i32, i32), r: &Ripple, t: f32, scale: f32) {
    let radius = (6.0 + 22.0 * t) * scale;
    let alpha = 220.0 * (1.0 - t);
    let line = 2.5 * scale;
    let color = if r.right {
        (0, 150, 255)
    } else {
        (255, 190, 0)
    };
    let reach = (radius + line).ceil() as i32;
    for y in (r.y - reach).max(0)..(r.y + reach + 1).min(height) {
        for x in (r.x - reach).max(0)..(r.x + reach + 1).min(width) {
            let d = (((x - r.x).pow(2) + (y - r.y).pow(2)) as f32).sqrt();
            // Coverage of the outline band and of the disc, one pixel soft.
            let ring = (line / 2.0 + 0.5 - (d - radius).abs()).clamp(0.0, 1.0);
            let disc = (radius + 0.5 - d).clamp(0.0, 1.0);
            let a = (alpha * ring).max(alpha / 3.0 * disc);
            if a > 0.0 {
                blend(pixels, width, x, y, color, a);
            }
        }
    }
}

/// Coverage of a rounded rectangle at (x, y), 0..1.
fn rounded(x: f32, y: f32, w: f32, h: f32, radius: f32) -> f32 {
    let dx = (radius - x).max(x - (w - radius)).max(0.0);
    let dy = (radius - y).max(y - (h - radius)).max(0.0);
    (radius + 0.5 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0)
}

impl Grabber {
    pub fn new(area: Area, scale: f32) -> Result<Self> {
        Ok(Self {
            area,
            scale,
            frame: Surface::new(area.w, area.h)?,
        })
    }

    /// The finished frame as top-down BGRA.
    pub fn grab(
        &mut self,
        ripples: &[Ripple],
        now: f64,
        keys: Option<&str>,
        cursor: bool,
    ) -> Result<&[u8]> {
        let Area { x, y, w, h } = self.area;
        unsafe {
            let screen = GetDC(None);
            let copied = BitBlt(self.frame.dc, 0, 0, w, h, Some(screen), x, y, SRCCOPY);
            ReleaseDC(None, screen);
            copied?;
        }
        let pixels = self.frame.pixels();
        for r in ripples {
            let t = ((now - r.start) / RIPPLE_SECONDS) as f32;
            if (0.0..1.0).contains(&t) {
                ripple(pixels, (w, h), r, t, self.scale);
            }
        }
        if let Some(text) = keys {
            self.key_box(text)?;
        }
        if cursor {
            self.pointer();
        }
        Ok(self.frame.pixels())
    }

    fn pointer(&mut self) {
        unsafe {
            let mut info = CURSORINFO {
                cbSize: size_of::<CURSORINFO>() as u32,
                ..Default::default()
            };
            if GetCursorInfo(&mut info).is_err() || info.flags.0 & CURSOR_SHOWING.0 == 0 {
                return;
            }
            let mut icon = ICONINFO::default();
            let (mut hx, mut hy) = (0, 0);
            if GetIconInfo(info.hCursor.into(), &mut icon).is_ok() {
                (hx, hy) = (icon.xHotspot as i32, icon.yHotspot as i32);
                let _ = DeleteObject(icon.hbmMask.into());
                if !icon.hbmColor.is_invalid() {
                    let _ = DeleteObject(icon.hbmColor.into());
                }
            }
            let _ = DrawIconEx(
                self.frame.dc,
                info.ptScreenPos.x - self.area.x - hx,
                info.ptScreenPos.y - self.area.y - hy,
                info.hCursor.into(),
                0,
                0,
                0,
                None,
                DI_NORMAL,
            );
        }
    }

    /// White bold text on a dark rounded box, centred near the bottom.
    fn key_box(&mut self, text: &str) -> Result<()> {
        let size = 18.0 * self.scale;
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            let font = CreateFontW(
                -(size.round() as i32),
                0,
                0,
                0,
                FW_BOLD.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                ANTIALIASED_QUALITY,
                0,
                w!("Segoe UI"),
            );
            let old = SelectObject(self.frame.dc, font.into());
            let mut extent = SIZE::default();
            let _ = GetTextExtentPoint32W(self.frame.dc, &wide, &mut extent);
            SelectObject(self.frame.dc, old);

            let bw = extent.cx + (1.4 * size) as i32;
            let bh = extent.cy + (0.7 * size) as i32;
            // The text drawn white on black is its own coverage mask.
            let mut mask = Surface::new(bw.max(1), bh.max(1))?;
            let old = SelectObject(mask.dc, font.into());
            SetBkMode(mask.dc, TRANSPARENT);
            SetTextColor(mask.dc, COLORREF(0x00FF_FFFF));
            let mut rect = RECT {
                left: 0,
                top: 0,
                right: bw,
                bottom: bh,
            };
            DrawTextW(
                mask.dc,
                &mut wide,
                &mut rect,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
            SelectObject(mask.dc, old);
            let _ = DeleteObject(font.into());

            let (w, h) = (self.frame.width, self.frame.height);
            let left = (w - bw) / 2;
            let top = h - bh - (1.5 * size) as i32;
            let cover = mask.pixels();
            let pixels = self.frame.pixels();
            for y in 0..bh {
                for x in 0..bw {
                    let (px, py) = (left + x, top + y);
                    if px < 0 || py < 0 || px >= w || py >= h {
                        continue;
                    }
                    let shape = rounded(
                        x as f32 + 0.5,
                        y as f32 + 0.5,
                        bw as f32,
                        bh as f32,
                        0.4 * size,
                    );
                    blend(pixels, w, px, py, (30, 30, 30), 200.0 * shape);
                    let ink = cover[((y * bw + x) * 4) as usize];
                    blend(pixels, w, px, py, (255, 255, 255), ink as f32);
                }
            }
        }
        Ok(())
    }
}
