//! Animated GIF with one global palette: median cut over 15-bit colors, and only
//! the changed rectangle stored for each frame.

use std::io::Write;

use gif::{DisposalMethod, Encoder, EncodingError, Frame, Repeat};

const TRANSPARENT: u8 = 255;

fn bin(p: &[u8]) -> usize {
    ((p[2] as usize >> 3) << 10) | ((p[1] as usize >> 3) << 5) | (p[0] as usize >> 3)
}

/// Color statistics of the frames the palette is built from.
pub struct Histogram {
    count: Vec<u64>,
    sum: Vec<[u64; 3]>,
}

impl Default for Histogram {
    fn default() -> Self {
        Self {
            count: vec![0; 1 << 15],
            sum: vec![[0; 3]; 1 << 15],
        }
    }
}

struct Color {
    bin: usize,
    rgb: [u8; 3],
    count: u64,
}

impl Histogram {
    pub fn add(&mut self, bgra: &[u8]) {
        for p in bgra.as_chunks::<4>().0 {
            let i = bin(p);
            self.count[i] += 1;
            for (k, sum) in self.sum[i].iter_mut().enumerate() {
                *sum += p[2 - k] as u64;
            }
        }
    }

    fn colors(&self) -> Vec<Color> {
        (0..self.count.len())
            .filter(|&i| self.count[i] > 0)
            .map(|i| Color {
                bin: i,
                rgb: std::array::from_fn(|k| (self.sum[i][k] / self.count[i]) as u8),
                count: self.count[i],
            })
            .collect()
    }

    pub fn palette(&self) -> Palette {
        let mut boxes = vec![self.colors()];
        // Widest channel of a box and its span.
        let widest = |colors: &[Color]| {
            (0..3)
                .map(|k| {
                    let values = colors.iter().map(|c| c.rgb[k]);
                    let span = values.clone().max().unwrap_or(0) - values.min().unwrap_or(0);
                    (span, k)
                })
                .max()
                .unwrap_or_default()
        };
        while boxes.len() < 255 {
            let best = boxes
                .iter()
                .enumerate()
                .filter(|(_, b)| b.len() > 1)
                .max_by_key(|(_, b)| {
                    b.iter().map(|c| c.count).sum::<u64>() * (widest(b).0 as u64 + 1)
                });
            let Some((index, _)) = best else { break };
            let mut colors = boxes.swap_remove(index);
            let channel = widest(&colors).1;
            colors.sort_by_key(|c| c.rgb[channel]);
            let half = colors.iter().map(|c| c.count).sum::<u64>() / 2;
            let mut seen = 0;
            let cut = colors
                .iter()
                .position(|c| {
                    seen += c.count;
                    seen >= half
                })
                .unwrap_or(0);
            let rest = colors.split_off((cut + 1).clamp(1, colors.len() - 1));
            boxes.push(colors);
            boxes.push(rest);
        }
        let mut rgb = [0u8; 768];
        let mut used = 0;
        for (i, colors) in boxes.iter().filter(|b| !b.is_empty()).enumerate() {
            let total: u64 = colors.iter().map(|c| c.count).sum();
            for k in 0..3 {
                let sum: u64 = colors.iter().map(|c| c.rgb[k] as u64 * c.count).sum();
                rgb[i * 3 + k] = (sum / total) as u8;
            }
            used = i + 1;
        }
        let mut palette = Palette {
            rgb,
            used: used.max(1),
            map: vec![None; 1 << 15],
        };
        for color in self.colors() {
            palette.map[color.bin] = Some(palette.nearest(color.rgb));
        }
        palette
    }
}

pub struct Palette {
    rgb: [u8; 768],
    used: usize,
    map: Vec<Option<u8>>,
}

impl Palette {
    fn nearest(&self, color: [u8; 3]) -> u8 {
        (0..self.used)
            .min_by_key(|&i| {
                (0..3)
                    .map(|k| {
                        let d = color[k] as i32 - self.rgb[i * 3 + k] as i32;
                        [3, 4, 2][k] * d * d
                    })
                    .sum::<i32>()
            })
            .unwrap_or(0) as u8
    }

    pub fn index(&mut self, bgra: &[u8]) -> Vec<u8> {
        bgra.as_chunks::<4>()
            .0
            .iter()
            .map(|p| {
                let i = bin(p);
                match self.map[i] {
                    Some(index) => index,
                    None => {
                        let index = self.nearest([p[2] | 4, p[1] | 4, p[0] | 4]);
                        self.map[i] = Some(index);
                        index
                    }
                }
            })
            .collect()
    }
}

/// A frame waiting for its final duration.
struct Pending {
    left: usize,
    top: usize,
    width: usize,
    height: usize,
    pixels: Vec<u8>,
    start: i64,
    duration: i64,
}

pub struct Gif<W: Write> {
    encoder: Encoder<W>,
    width: usize,
    height: usize,
    shown: Option<Vec<u8>>,
    pending: Option<Pending>,
    /// Total time so far, in 100 ns units.
    time: i64,
}

/// Centiseconds between two times, rounded on the total so it never drifts.
fn centiseconds(start: i64, duration: i64) -> u64 {
    let at = |t: i64| (t + 50_000) / 100_000;
    (at(start + duration) - at(start)).max(2) as u64
}

impl<W: Write> Gif<W> {
    pub fn new(out: W, width: u16, height: u16, palette: &Palette) -> Result<Self, EncodingError> {
        let mut encoder = Encoder::new(out, width, height, &palette.rgb)?;
        encoder.set_repeat(Repeat::Infinite)?;
        Ok(Self {
            encoder,
            width: width as usize,
            height: height as usize,
            shown: None,
            pending: None,
            time: 0,
        })
    }

    /// `indices` is a whole frame; `duration` is in 100 ns units.
    pub fn add(&mut self, indices: Vec<u8>, duration: i64) -> Result<(), EncodingError> {
        let start = self.time;
        self.time += duration;
        let (w, h) = (self.width, self.height);
        let (mut left, mut top, mut right, mut bottom) = (w, h, 0, 0);
        match &self.shown {
            Some(shown) => {
                for (y, (a, b)) in shown
                    .chunks_exact(w)
                    .zip(indices.chunks_exact(w))
                    .enumerate()
                {
                    let Some(first) = a.iter().zip(b).position(|(a, b)| a != b) else {
                        continue;
                    };
                    let last = a.iter().zip(b).rposition(|(a, b)| a != b).unwrap_or(first);
                    left = left.min(first);
                    right = right.max(last + 1);
                    top = top.min(y);
                    bottom = y + 1;
                }
                if bottom == 0 {
                    // Nothing changed: the previous frame just stays longer.
                    if let Some(p) = &mut self.pending {
                        p.duration += duration;
                    }
                    return Ok(());
                }
            }
            None => (left, top, right, bottom) = (0, 0, w, h),
        }
        self.flush()?;
        let mut pixels = Vec::with_capacity((right - left) * (bottom - top));
        for y in top..bottom {
            for x in left..right {
                let i = y * w + x;
                let same = self.shown.as_ref().is_some_and(|s| s[i] == indices[i]);
                pixels.push(if same { TRANSPARENT } else { indices[i] });
            }
        }
        self.pending = Some(Pending {
            left,
            top,
            width: right - left,
            height: bottom - top,
            pixels,
            start,
            duration,
        });
        self.shown = Some(indices);
        Ok(())
    }

    fn flush(&mut self) -> Result<(), EncodingError> {
        let Some(p) = self.pending.take() else {
            return Ok(());
        };
        let mut delay = centiseconds(p.start, p.duration);
        let mut frame = Frame {
            left: p.left as u16,
            top: p.top as u16,
            width: p.width as u16,
            height: p.height as u16,
            buffer: p.pixels.into(),
            transparent: Some(TRANSPARENT),
            dispose: DisposalMethod::Keep,
            delay: delay.min(65_535) as u16,
            ..Default::default()
        };
        self.encoder.write_frame(&frame)?;
        // Longer delays continue on invisible frames.
        while delay > 65_535 {
            delay -= 65_535;
            frame = Frame {
                width: 1,
                height: 1,
                buffer: vec![TRANSPARENT].into(),
                transparent: Some(TRANSPARENT),
                dispose: DisposalMethod::Keep,
                delay: delay.min(65_535) as u16,
                ..Default::default()
            };
            self.encoder.write_frame(&frame)?;
        }
        Ok(())
    }

    pub fn finish(mut self) -> Result<(), EncodingError> {
        self.flush()
    }
}
