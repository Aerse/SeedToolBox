//! Joins repeated captures of a region while it is scrolled by hand: each frame is matched
//! against the previous one by row hashes to find how far the content moved.

/// Lowest bit of a row hash: the row is a single colour.
const UNIFORM: u64 = 1;

#[derive(Debug, PartialEq)]
pub enum Added {
    First,
    Same,
    More,
    NoMatch,
    Full,
}

/// Frames are top-down BGRA.
pub struct Stitcher {
    width: usize,
    height: usize,
    hash_width: usize,
    max_rows: usize,
    rows: Vec<u8>,
    previous: Vec<u64>,
}

impl Stitcher {
    pub fn new(width: usize, height: usize, scale: f32) -> Self {
        // A moving scroll bar thumb on the right would break every match.
        let hash_width = if width > 100 {
            width - (width / 4).min((24. * scale) as usize)
        } else {
            width
        };
        Self {
            width,
            height,
            hash_width,
            // Bounded both in height and in memory (about 250 MB).
            max_rows: 20000.min(250 * 1024 * 1024 / (width * 4).max(1)),
            rows: Vec::new(),
            previous: Vec::new(),
        }
    }

    pub fn height(&self) -> usize {
        self.rows.len() / (self.width * 4).max(1)
    }

    /// FNV-1a over the row.
    fn hash(&self, frame: &[u8], y: usize) -> u64 {
        let start = y * self.width * 4;
        let row = &frame[start..start + self.hash_width * 4];
        let (mut hash, mut uniform) = (14_695_981_039_346_656_037_u64, true);
        for p in row.as_chunks::<4>().0 {
            uniform &= p[..3] == row[..3];
            let pixel = u64::from(u32::from_le_bytes([p[0], p[1], p[2], 0]));
            hash = (hash ^ pixel).wrapping_mul(1_099_511_628_211);
        }
        if uniform {
            hash | UNIFORM
        } else {
            hash & !UNIFORM
        }
    }

    fn append(&mut self, frame: &[u8], from: usize) {
        let stride = self.width * 4;
        let room = self.max_rows.saturating_sub(self.height());
        let end = self.height.min(from + room);
        self.rows
            .extend_from_slice(&frame[from * stride..end * stride]);
    }

    pub fn add(&mut self, frame: &[u8]) -> Added {
        if self.height() >= self.max_rows {
            return Added::Full;
        }
        if frame.len() < self.width * self.height * 4 {
            return Added::NoMatch;
        }
        let h = self.height;
        let hashes: Vec<u64> = (0..h).map(|y| self.hash(frame, y)).collect();
        if self.previous.is_empty() {
            self.append(frame, 0);
            self.previous = hashes;
            return Added::First;
        }
        let prev = &self.previous;
        let same = prev.iter().zip(&hashes).take_while(|(a, b)| a == b).count();
        if same == h {
            return Added::Same;
        }
        // Fixed headers and footers stay in place while the content moves.
        let limit = h / 3;
        let top = same.min(limit);
        let bottom = prev
            .iter()
            .rev()
            .zip(hashes.iter().rev())
            .take(limit)
            .take_while(|(a, b)| a == b)
            .count();
        let content = h - top - bottom;
        if content < 8 {
            return Added::NoMatch;
        }
        let (mut best, mut best_score) = (0, 0);
        for d in 1..content - 4 {
            let n = content - d;
            let (allowed, mut misses, mut score) = (n / 10, 0, 0);
            for y in top..top + n {
                if hashes[y] != prev[y + d] {
                    misses += 1;
                    if misses > allowed {
                        break;
                    }
                } else if hashes[y] & UNIFORM == 0 {
                    score += 1;
                }
            }
            // Blank rows match anything, so only rows with content count.
            if misses <= allowed && score >= 4.max(n / 8) && score > best_score {
                (best, best_score) = (d, score);
            }
        }
        if best == 0 {
            return Added::NoMatch;
        }
        // The joined footer is replaced by the new rows and this frame's footer.
        let keep = self.rows.len().saturating_sub(bottom * self.width * 4);
        self.rows.truncate(keep);
        self.append(frame, h - bottom - best);
        self.previous = hashes;
        if self.height() >= self.max_rows {
            Added::Full
        } else {
            Added::More
        }
    }

    pub fn finish(mut self) -> Option<image::RgbaImage> {
        let height = self.height();
        for p in self.rows.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
            p[3] = 255;
        }
        (height > 0)
            .then(|| image::RgbaImage::from_raw(self.width as u32, height as u32, self.rows))
            .flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::{Added, Stitcher};

    /// A frame showing lines `from..from + 60` of a page; `header` rows stay put.
    fn frame(from: usize, header: usize) -> Vec<u8> {
        let mut data = Vec::new();
        for y in 0..60 {
            let line = if y < header { 1000 + y } else { from + y };
            for x in 0..50 {
                data.extend([(line % 251) as u8, (line / 251) as u8, x as u8, 0]);
            }
        }
        data
    }

    #[test]
    fn scrolled_frames_join_into_the_page() {
        let mut s = Stitcher::new(50, 60, 1.0);
        assert_eq!(s.add(&frame(0, 0)), Added::First);
        assert_eq!(s.add(&frame(0, 0)), Added::Same);
        assert_eq!(s.add(&frame(20, 0)), Added::More);
        assert_eq!(s.add(&frame(35, 0)), Added::More);
        let image = s.finish().unwrap();
        assert_eq!(image.height(), 95);
        assert_eq!(image.get_pixel(3, 94).0, [3, 0, 94, 255]);
    }

    #[test]
    fn a_fixed_header_appears_once_and_a_jump_is_refused() {
        let mut s = Stitcher::new(50, 60, 1.0);
        s.add(&frame(0, 10));
        assert_eq!(s.add(&frame(12, 10)), Added::More);
        assert_eq!(s.height(), 72);
        assert_eq!(s.add(&frame(500, 10)), Added::NoMatch);
        assert_eq!(s.height(), 72);
    }
}

#[cfg(test)]
mod device_tests {
    use super::{Added, Stitcher};
    use crate::screen::{self, Area};

    /// Needs bench/lines.ps1 running: scrolls its text box and stitches what is on screen.
    #[test]
    #[ignore]
    fn stitches_a_scrolling_window() {
        use windows::Win32::Foundation::{LPARAM, POINT, RECT, WPARAM};
        use windows::Win32::Graphics::Gdi::ClientToScreen;
        use windows::Win32::UI::WindowsAndMessaging::*;
        let out = std::env::var("STB_SHOT").expect("STB_SHOT");
        unsafe {
            let form = FindWindowW(None, windows::core::w!("stb-scroll-test")).expect("window");
            let text = FindWindowExW(Some(form), None, None, None).expect("text box");
            let mut rect = RECT::default();
            GetClientRect(text, &mut rect).expect("rect");
            let mut origin = POINT::default();
            let _ = ClientToScreen(text, &mut origin);
            // Leave the scroll bar and the border out of the region.
            let area = Area {
                x: origin.x + 2,
                y: origin.y + 2,
                w: rect.right - 24,
                h: rect.bottom - 4,
            };
            let mut stitcher = Stitcher::new(area.w as usize, area.h as usize, 1.0);
            for _ in 0..16 {
                let shot = screen::capture(area).expect("capture");
                let added = stitcher.add(&shot.pixels);
                assert!(added != Added::NoMatch, "lost the overlap");
                // EM_LINESCROLL
                SendMessageW(text, 0xB6, Some(WPARAM(0)), Some(LPARAM(4)));
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
            println!("height {} from frames of {}", stitcher.height(), area.h);
            assert!(stitcher.height() > area.h as usize * 2);
            stitcher.finish().expect("image").save(out).expect("save");
        }
    }
}
