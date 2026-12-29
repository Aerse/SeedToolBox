//! Joins repeated captures of a region while it is scrolled by hand: each frame is matched
//! against the previous one to find how far the content moved. Rows are hashed in pieces and
//! the offset with the largest share of matching pieces wins, so a hovered row, a scroll bar
//! or changing figures, as web pages have, do not stop the joining.

use std::collections::HashMap;

/// Pieces each row is hashed in.
const PIECES: usize = 16;
/// Lowest bit of a piece hash: the piece is a single colour.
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
    previous: Vec<u8>,
    /// The image row at the top of the previous frame; negative above where it started.
    position: isize,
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
            position: 0,
        }
    }

    pub fn height(&self) -> usize {
        self.rows.len() / (self.width * 4).max(1)
    }

    /// The columns that differ between the two frames. A sidebar or margin that stays put
    /// while the rest scrolls would otherwise keep every row from matching.
    fn moving_columns(&self, frame: &[u8]) -> Vec<usize> {
        let mut moving = vec![false; self.hash_width];
        for (a, b) in self
            .previous
            .chunks_exact(self.width * 4)
            .zip(frame.chunks_exact(self.width * 4))
        {
            for (x, moved) in moving.iter_mut().enumerate() {
                *moved |= a[x * 4..x * 4 + 3] != b[x * 4..x * 4 + 3];
            }
        }
        (0..self.hash_width).filter(|&x| moving[x]).collect()
    }

    /// FNV-1a over the given columns of a row.
    fn hash(&self, frame: &[u8], y: usize, columns: &[usize]) -> u64 {
        let row = &frame[y * self.width * 4..(y + 1) * self.width * 4];
        let (mut hash, mut uniform) = (14_695_981_039_346_656_037_u64, true);
        let first = &row[columns[0] * 4..columns[0] * 4 + 3];
        for p in columns.iter().map(|&x| &row[x * 4..x * 4 + 3]) {
            uniform &= p == first;
            let pixel = u64::from(u32::from_le_bytes([p[0], p[1], p[2], 0]));
            hash = (hash ^ pixel).wrapping_mul(1_099_511_628_211);
        }
        if uniform {
            hash | UNIFORM
        } else {
            hash & !UNIFORM
        }
    }

    fn hashes(&self, frame: &[u8], columns: &[usize]) -> Vec<[u64; PIECES]> {
        let size = columns.len().div_ceil(PIECES);
        (0..self.height)
            .map(|y| {
                // Unused pieces stay blank.
                let mut row = [UNIFORM; PIECES];
                for (piece, columns) in row.iter_mut().zip(columns.chunks(size)) {
                    *piece = self.hash(frame, y, columns);
                }
                row
            })
            .collect()
    }

    fn append(&mut self, frame: &[u8], from: usize) {
        let stride = self.width * 4;
        let room = self.max_rows.saturating_sub(self.height());
        let end = self.height.min(from + room);
        self.rows
            .extend_from_slice(&frame[from * stride..end * stride]);
    }

    /// Scrolled above where the image starts: the new rows go in under the fixed header,
    /// and the image now starts at this frame.
    fn prepend(&mut self, frame: &[u8], header: usize) -> Added {
        let stride = self.width * 4;
        let above = self.position.unsigned_abs();
        let count = above.min(self.max_rows.saturating_sub(self.height()));
        // When out of room, keep the rows next to what is already there.
        let rows = frame[(header + above - count) * stride..(header + above) * stride].to_vec();
        self.rows.splice(header * stride..header * stride, rows);
        self.position = 0;
        if self.height() >= self.max_rows {
            Added::Full
        } else {
            Added::More
        }
    }

    pub fn add(&mut self, frame: &[u8]) -> Added {
        if self.height() >= self.max_rows {
            return Added::Full;
        }
        if frame.len() < self.width * self.height * 4 {
            return Added::NoMatch;
        }
        let h = self.height;
        let frame = &frame[..self.width * h * 4];
        if self.previous.is_empty() {
            self.append(frame, 0);
            self.previous = frame.to_vec();
            return Added::First;
        }
        let columns = self.moving_columns(frame);
        if columns.is_empty() {
            return Added::Same;
        }
        let (prev, hashes) = (
            self.hashes(&self.previous, &columns),
            self.hashes(frame, &columns),
        );
        let same = prev.iter().zip(&hashes).take_while(|(a, b)| a == b).count();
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
        // How often each piece occurs: what repeats down the page (the same name in every
        // row of a table) says little about how far it moved, what occurs once says a lot.
        let mut counts = HashMap::new();
        for piece in prev[top..top + content].iter().flatten() {
            *counts.entry(*piece).or_insert(0_u32) += 1;
        }
        let weights: Vec<[f32; PIECES]> = prev
            .iter()
            .map(|row| row.map(|p| 1. / counts.get(&p).map_or(1., |&n| n as f32)))
            .collect();
        // The weighted share of pieces agreeing when `after` is `before` moved up `d` rows,
        // or None unless at least half of all pieces with content agree.
        let share = |before: &[[u64; PIECES]], after: &[[u64; PIECES]], d: usize, down: bool| {
            let (mut matched, mut total) = (0_usize, 0_usize);
            let (mut weighted, mut weight) = (0_f32, 0_f32);
            for y in top..top + content - d {
                // The weights belong to the previous frame's rows.
                let row = &weights[if down { y + d } else { y }];
                for ((a, b), w) in after[y].iter().zip(&before[y + d]).zip(row) {
                    // Blank pieces match anything, so only pieces with content count.
                    if a & UNIFORM == 0 {
                        total += 1;
                        weight += w;
                        if a == b {
                            matched += 1;
                            weighted += w;
                        }
                    }
                }
            }
            (matched >= 16 && matched * 2 >= total).then_some(weighted / weight)
        };
        // Standing still and scrolling either way compete; the smallest move wins a tie.
        let (mut best, mut best_share) = (None, 0.);
        for d in 0..content - 4 {
            let down = share(&prev, &hashes, d, true);
            let up = (d > 0).then(|| share(&hashes, &prev, d, false)).flatten();
            for (moved, found) in [(d as isize, down), (-(d as isize), up)] {
                if let Some(found) = found
                    && found > best_share
                {
                    (best, best_share) = (Some(moved), found);
                }
            }
        }
        match best {
            None => return Added::NoMatch,
            Some(0) => return Added::Same,
            Some(moved) => self.position += moved,
        }
        self.previous = frame.to_vec();
        if self.position < 0 {
            return self.prepend(frame, top);
        }
        // Only what reaches past the end of the image is new. The joined footer is
        // replaced by the new rows and this frame's footer.
        if self.position + h as isize <= self.height() as isize {
            return Added::Same;
        }
        let start = self.height() - bottom;
        self.rows.truncate(start * self.width * 4);
        self.append(frame, (start as isize - self.position) as usize);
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
    fn a_fixed_sidebar_does_not_stop_the_joining() {
        let with_sidebar = |from| {
            let mut data = frame(from, 0);
            for (i, p) in data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let (x, y) = (i % 50, i / 50);
                if x < 15 {
                    *p = [(y * 7) as u8, x as u8, 9, 0];
                }
            }
            data
        };
        let mut s = Stitcher::new(50, 60, 1.0);
        s.add(&with_sidebar(0));
        assert_eq!(s.add(&with_sidebar(20)), Added::More);
        assert_eq!(s.height(), 80);
    }

    /// A 320x400 frame of a table scrolled by `from`: 40-row records whose text differs in
    /// several places, then `paint` draws what a real page adds on top.
    fn table(from: usize, paint: impl Fn(usize, usize) -> Option<u8>) -> Vec<u8> {
        let mut data = Vec::new();
        for y in 0..400 {
            let line = from + y;
            for x in 0..320 {
                let text = line % 40 > 10 && line % 40 < 30;
                let v = match paint(x, y) {
                    Some(v) => v,
                    None if text => ((line * 31 + x / 3 * 7 + line / 40 * x) % 200) as u8,
                    None => 255,
                };
                data.extend([v, v, v, 0]);
            }
        }
        data
    }

    fn joins(paint: impl Fn(usize, usize, usize) -> Option<u8>) {
        let mut s = Stitcher::new(320, 400, 1.0);
        for (i, from) in [0, 60, 120, 180].into_iter().enumerate() {
            let added = s.add(&table(from, |x, y| paint(i, x, y)));
            assert!(added != Added::NoMatch, "frame {i}");
        }
        assert_eq!(s.height(), 580);
    }

    #[test]
    fn a_hovered_row_does_not_stop_the_joining() {
        // The row under the pointer is shaded, so it differs from where it was before.
        joins(|i, _, y| {
            let line = i * 60 + y;
            (line / 40 == (i * 60 + 200) / 40 && !(10..30).contains(&(line % 40))).then_some(240)
        });
    }

    #[test]
    fn an_inner_scroll_bar_does_not_stop_the_joining() {
        // A thumb well left of the right edge, moving slower than the content.
        joins(|i, x, y| {
            (260..266).contains(&x).then(|| {
                if (i * 12..i * 12 + 150).contains(&y) {
                    90
                } else {
                    220
                }
            })
        });
    }

    #[test]
    fn changing_figures_above_the_table_do_not_stop_the_joining() {
        joins(|i, x, y| {
            (y < 60).then(|| ((x * 3 + y * 5 + usize::from(x < 40) * i * 50) % 250) as u8)
        });
    }

    #[test]
    fn a_repaint_without_scrolling_adds_nothing() {
        let mut s = Stitcher::new(320, 400, 1.0);
        s.add(&table(0, |_, _| None));
        let hovered = table(0, |_, y| (200..210).contains(&y).then_some(240));
        assert_eq!(s.add(&hovered), Added::Same);
        assert_eq!(s.height(), 400);
    }

    /// A log table: every 40-row record is the same except for its first column.
    fn log(from: usize) -> Vec<u8> {
        let mut data = Vec::new();
        for y in 0..400 {
            let line = from + y;
            let (record, row) = (line / 40, line % 40);
            for x in 0..320 {
                let v = match (10..30).contains(&row) {
                    true if x < 60 => ((record * 53 + row * 7 + x * (record % 7 + 1)) % 200) as u8,
                    true => ((row * 31 + x / 3 * 7) % 200) as u8,
                    false => 255,
                };
                data.extend([v, v, v, 0]);
            }
        }
        data
    }

    #[test]
    fn scrolling_back_up_adds_only_what_is_above_the_start() {
        let mut s = Stitcher::new(320, 400, 1.0);
        s.add(&log(2000));
        assert_eq!(s.add(&log(2090)), Added::More);
        for from in [2050, 2000] {
            assert_eq!(s.add(&log(from)), Added::Same, "at {from}");
        }
        assert_eq!(s.add(&log(1900)), Added::More);
        assert_eq!(s.height(), 590);
        // Too far to tell, then back over rows already there.
        assert_eq!(s.add(&log(1500)), Added::NoMatch);
        for from in [2000, 2090] {
            assert_eq!(s.add(&log(from)), Added::Same, "at {from}");
        }
        assert_eq!(s.add(&log(2150)), Added::More);
        assert_eq!(s.height(), 650);
        let mut page = Stitcher::new(320, 400, 1.0);
        page.add(&log(1900));
        for from in [2000, 2150] {
            page.add(&log(from));
        }
        assert!(s.finish() == page.finish(), "joined in order");
    }

    #[test]
    fn rows_above_the_start_go_under_the_fixed_header() {
        let mut s = Stitcher::new(50, 60, 1.0);
        s.add(&frame(30, 10));
        assert_eq!(s.add(&frame(18, 10)), Added::More);
        let image = s.finish().unwrap();
        assert_eq!(image.height(), 72);
        for (y, line) in [(0, 1000), (9, 1009), (10, 28), (22, 40), (71, 89)] {
            assert_eq!(
                image.get_pixel(3, y).0[1..3],
                [(line / 251) as u8, (line % 251) as u8][..],
                "row {y}"
            );
        }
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
