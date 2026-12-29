//! Writes the trimmed (and, for GIF, edited) recording to MP4 or GIF.

use std::io::BufWriter;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};

use image::RgbaImage;
use image::imageops::FilterType;

use super::gifout::{Gif, Histogram};
use super::mp4::{CHANNELS, SAMPLE_RATE, SECOND, Writer};
use super::reader::Reader;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Action {
    Delete,
    /// Milliseconds each frame is shown.
    Delay(u32),
}

/// A change to the frames in `[start, end)`; later edits win.
#[derive(Clone, Copy)]
pub struct Edit {
    pub start: i64,
    pub end: i64,
    pub action: Action,
}

pub fn edit_at(edits: &[Edit], time: i64) -> Option<Action> {
    edits
        .iter()
        .rev()
        .find(|e| time >= e.start && time < e.end)
        .map(|e| e.action)
}

/// What is being exported.
#[derive(Clone, Copy)]
pub struct Source<'a> {
    pub path: &'a Path,
    pub width: u32,
    pub height: u32,
    pub duration: i64,
    pub audio: bool,
    pub fps: u32,
    pub quality: u8,
    /// Kept range.
    pub start: i64,
    pub end: i64,
}

#[derive(Default)]
pub struct Progress {
    pub percent: AtomicU32,
    pub cancel: AtomicBool,
}

pub const CANCELLED: &str = "cancelled";

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

impl Progress {
    fn set(&self, done: i64, total: i64, from: u32, to: u32) -> Result<(), String> {
        let part = (done.max(0) as f64 / total.max(1) as f64).min(1.0);
        self.percent
            .store(from + (part * (to - from) as f64) as u32, SeqCst);
        if self.cancel.load(SeqCst) {
            Err(CANCELLED.into())
        } else {
            Ok(())
        }
    }
}

pub fn mp4(source: Source, out: &Path, progress: &Progress) -> Result<(), String> {
    if source.start <= 0 && source.end >= source.duration {
        std::fs::copy(source.path, out).map_err(text)?;
        return Ok(());
    }
    let open = || Reader::open(source.path, source.width, source.height, source.audio);
    let mut reader = open().map_err(text)?;
    let writer = Writer::new(
        out,
        source.width,
        source.height,
        source.fps,
        source.quality,
        reader.has_audio,
    )
    .map_err(text)?;
    let (start, end) = (source.start, source.end);
    reader.seek(start).map_err(text)?;

    // Each frame is shown until the next one, clipped to the kept range.
    let mut held: Option<(i64, Vec<u8>)> = None;
    loop {
        let next = reader.video().map_err(text)?;
        let until = next.as_ref().map_or(end, |n| n.0.min(end));
        if let Some((time, frame)) = &held {
            let from = (*time).max(start);
            if until > from {
                writer
                    .frame(frame, from - start, until - from)
                    .map_err(text)?;
                progress.set(until - start, end - start, 0, 90)?;
            }
        }
        match next {
            Some(next) if next.0 < end => held = Some(next),
            _ => break,
        }
    }

    if reader.has_audio {
        let mut reader = open().map_err(text)?;
        reader.seek(start).map_err(text)?;
        let at = |frames: i64| frames * SECOND / SAMPLE_RATE as i64;
        let channels = CHANNELS as usize;
        while let Some((time, pcm)) = reader.audio().map_err(text)? {
            if time >= end {
                break;
            }
            let frames = (pcm.len() / channels) as i64;
            let in_frames = |t: i64| t * SAMPLE_RATE as i64 / SECOND;
            let skip = in_frames(start - time).clamp(0, frames);
            let take = in_frames(end - time).clamp(0, frames);
            if take > skip {
                let cut = &pcm[skip as usize * channels..take as usize * channels];
                writer
                    .audio(cut, (time + at(skip) - start).max(0))
                    .map_err(text)?;
            }
            progress.set(time - start, end - start, 90, 100)?;
        }
    }
    writer.finish().map_err(text)
}

/// Top-down BGRA scaled to `size`; the channel order is kept.
fn scaled(frame: Vec<u8>, from: (u32, u32), size: (u32, u32)) -> Vec<u8> {
    if from == size {
        return frame;
    }
    match RgbaImage::from_raw(from.0, from.1, frame) {
        Some(image) => {
            image::imageops::resize(&image, size.0, size.1, FilterType::Triangle).into_raw()
        }
        None => vec![0; (size.0 * size.1 * 4) as usize],
    }
}

/// Calls `frame` with every sampled frame of the kept range and its delay.
fn sample(
    source: Source,
    fps: u32,
    edits: &[Edit],
    mut frame: impl FnMut(i64, i64, &[u8]) -> Result<(), String>,
) -> Result<(), String> {
    let mut reader = Reader::open(source.path, source.width, source.height, false).map_err(text)?;
    reader.seek(source.start).map_err(text)?;
    let period = SECOND / fps.max(1) as i64;
    let mut held: Option<Vec<u8>> = None;
    let mut next = reader.video().map_err(text)?;
    let mut time = source.start;
    while time < source.end {
        while let Some((at, _)) = &next {
            // Half a recorded frame of slack for rounded timestamps.
            if *at > time + SECOND / (2 * source.fps.max(1) as i64) && held.is_some() {
                break;
            }
            held = next.take().map(|n| n.1);
            next = reader.video().map_err(text)?;
        }
        let Some(current) = &held else { break };
        let delay = match edit_at(edits, time) {
            Some(Action::Delete) => None,
            Some(Action::Delay(ms)) => Some(ms as i64 * 10_000),
            None => Some(period.min(source.end - time)),
        };
        if let Some(delay) = delay {
            frame(time, delay, current)?;
        }
        time += period;
    }
    Ok(())
}

pub fn gif(
    source: Source,
    out: &Path,
    fps: u32,
    percent: u32,
    edits: &[Edit],
    progress: &Progress,
) -> Result<(), String> {
    let size = |v: u32| ((v * percent + 50) / 100).clamp(1, u16::MAX as u32);
    let size = (size(source.width), size(source.height));
    let from = (source.width, source.height);
    let total = source.end - source.start;

    let mut histogram = Histogram::default();
    let every = (fps / 2).max(1);
    let mut kept = 0u32;
    sample(source, fps, edits, |time, _, frame| {
        if kept.is_multiple_of(every) {
            histogram.add(&scaled(frame.to_vec(), from, size));
        }
        kept += 1;
        progress.set(time - source.start, total, 0, 40)
    })?;
    if kept == 0 {
        return Err("所有帧都已被删除".into());
    }
    let mut palette = histogram.palette();
    let file = BufWriter::new(std::fs::File::create(out).map_err(text)?);
    let mut gif = Gif::new(file, size.0 as u16, size.1 as u16, &palette).map_err(text)?;
    sample(source, fps, edits, |time, delay, frame| {
        let small = scaled(frame.to_vec(), from, size);
        gif.add(palette.index(&small), delay).map_err(text)?;
        progress.set(time - source.start, total, 40, 100)
    })?;
    gif.finish().map_err(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering::SeqCst;

    /// Records nothing from the screen: synthetic frames and a tone.
    #[test]
    fn write_read_and_export() {
        let dir = std::env::temp_dir().join(format!("seedtoolbox-rec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("in.mp4");
        let (w, h, fps) = (128u32, 96u32, 10u32);
        let writer = Writer::new(&path, w, h, fps, 2, true).unwrap();
        for i in 0..20i64 {
            // Red in the first second, blue in the second.
            let pixel: [u8; 4] = if i < 10 {
                [0, 0, 220, 255]
            } else {
                [220, 0, 0, 255]
            };
            let mut frame = pixel.repeat((w * h) as usize);
            frame[..(w * 4 * 8) as usize].fill(255);
            writer.frame(&frame, i * SECOND / 10, SECOND / 10).unwrap();
        }
        let pcm: Vec<i16> = (0..96_000 * 2)
            .map(|i| ((i / 100) % 2 * 4000) as i16)
            .collect();
        writer.audio(&pcm, 0).unwrap();
        writer.finish().unwrap();

        let mut reader = Reader::open(&path, w, h, true).unwrap();
        let (_, first) = reader.video().unwrap().unwrap();
        let low = &first[((h - 10) * w * 4) as usize..][..4];
        assert!(low[2] > 180 && low[0] < 60, "expected red, got {low:?}");
        assert!(first[..4].iter().all(|&c| c > 200), "white band is on top");
        assert!(reader.audio().unwrap().is_some());
        drop(reader);

        let source = Source {
            path: &path,
            width: w,
            height: h,
            duration: 2 * SECOND,
            audio: true,
            fps,
            quality: 2,
            start: SECOND / 2,
            end: 3 * SECOND / 2,
        };
        let progress = Progress::default();
        let cut = dir.join("cut.mp4");
        mp4(source, &cut, &progress).unwrap();
        let mut reader = Reader::open(&cut, w, h, true).unwrap();
        let mut frames = 0;
        while reader.video().unwrap().is_some() {
            frames += 1;
        }
        assert!((9..=11).contains(&frames), "{frames} frames");
        drop(reader);

        let out = dir.join("out.gif");
        let delete = [Edit {
            start: SECOND,
            end: 3 * SECOND / 2,
            action: Action::Delete,
        }];
        gif(source, &out, fps, 50, &delete, &progress).unwrap();
        let file = std::io::BufReader::new(std::fs::File::open(&out).unwrap());
        let decoder = image::codecs::gif::GifDecoder::new(file).unwrap();
        let frames: Vec<_> = image::AnimationDecoder::into_frames(decoder)
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(frames[0].buffer().dimensions(), (64, 48));
        let delay: u32 = frames
            .iter()
            .map(|f| f.delay().numer_denom_ms().0 / f.delay().numer_denom_ms().1)
            .sum();
        assert_eq!(delay, 500);

        progress.cancel.store(true, SeqCst);
        assert_eq!(
            gif(source, &out, fps, 50, &[], &progress),
            Err(CANCELLED.into())
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
