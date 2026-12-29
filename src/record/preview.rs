//! Decodes the frame the editor asks for on its own thread, and plays the sound.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
use windows::core::PCWSTR;

use super::mp4::{CHANNELS, SAMPLE_RATE, SECOND};
use super::reader::Reader;

#[derive(Default)]
struct Shared {
    /// The time to show, in 100 ns units.
    want: AtomicI64,
    quit: AtomicBool,
    failed: AtomicBool,
    frame: Mutex<Option<Vec<u8>>>,
    /// The whole sound track, interleaved.
    pcm: Mutex<Option<Arc<Vec<i16>>>>,
}

pub struct Preview {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    /// The WAV being played; it has to outlive the playback.
    playing: Vec<u8>,
}

fn run(shared: &Shared, path: &Path, width: u32, height: u32) -> windows::core::Result<()> {
    let mut reader = Reader::open(path, width, height, false)?;
    let mut shown: Option<i64> = None;
    let mut next: Option<(i64, Vec<u8>)> = None;
    while !shared.quit.load(SeqCst) {
        let want = shared.want.load(SeqCst);
        // Backwards or far ahead: seeking beats decoding everything between.
        if shown.is_none_or(|at| want < at || want > at + 2 * SECOND) {
            reader.seek(want)?;
            next = reader.video()?;
            if let Some((at, frame)) = next.take() {
                shown = Some(at.min(want));
                *shared.frame.lock().unwrap() = Some(frame);
                next = reader.video()?;
            }
        }
        let mut latest = None;
        while next.as_ref().is_some_and(|n| n.0 <= want) && !shared.quit.load(SeqCst) {
            latest = next.take();
            next = reader.video()?;
        }
        if let Some((at, frame)) = latest {
            shown = Some(at);
            *shared.frame.lock().unwrap() = Some(frame);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

fn sound(path: &Path, width: u32, height: u32) -> Option<Vec<i16>> {
    let mut reader = Reader::open(path, width, height, true).ok()?;
    if !reader.has_audio {
        return None;
    }
    let mut pcm = Vec::new();
    while let Ok(Some((_, samples))) = reader.audio() {
        pcm.extend(samples);
    }
    Some(pcm)
}

fn wav(pcm: &[i16]) -> Vec<u8> {
    let bytes = pcm.len() as u32 * 2;
    let block = CHANNELS * 2;
    let mut out = Vec::with_capacity(44 + bytes as usize);
    out.extend(b"RIFF");
    out.extend((36 + bytes).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend((CHANNELS as u16).to_le_bytes());
    out.extend(SAMPLE_RATE.to_le_bytes());
    out.extend((SAMPLE_RATE * block).to_le_bytes());
    out.extend((block as u16).to_le_bytes());
    out.extend(16u16.to_le_bytes());
    out.extend(b"data");
    out.extend(bytes.to_le_bytes());
    out.extend(pcm.iter().flat_map(|s| s.to_le_bytes()));
    out
}

impl Preview {
    pub fn new(path: PathBuf, width: u32, height: u32) -> Self {
        let shared = Arc::new(Shared::default());
        let audio = shared.clone();
        let file = path.clone();
        let loader = std::thread::spawn(move || {
            if let Some(pcm) = sound(&file, width, height) {
                *audio.pcm.lock().unwrap() = Some(Arc::new(pcm));
            }
        });
        let worker = shared.clone();
        let thread = std::thread::spawn(move || {
            if run(&worker, &path, width, height).is_err() {
                worker.failed.store(true, SeqCst);
            }
            let _ = loader.join();
        });
        Self {
            shared,
            thread: Some(thread),
            playing: Vec::new(),
        }
    }

    pub fn show(&self, time: i64) {
        self.shared.want.store(time, SeqCst);
    }

    /// A newly decoded top-down BGRA frame, if there is one.
    pub fn frame(&self) -> Option<Vec<u8>> {
        self.shared.frame.lock().unwrap().take()
    }

    pub fn failed(&self) -> bool {
        self.shared.failed.load(SeqCst)
    }

    pub fn play(&mut self, from: i64, to: i64) {
        self.stop();
        let Some(pcm) = self.shared.pcm.lock().unwrap().clone() else {
            return;
        };
        let at = |t: i64| {
            let frames = t.max(0) * SAMPLE_RATE as i64 / SECOND;
            (frames as usize * CHANNELS as usize).min(pcm.len())
        };
        let (from, to) = (at(from), at(to));
        if to <= from {
            return;
        }
        self.playing = wav(&pcm[from..to]);
        // SAFETY: `playing` is only replaced after playback has been stopped.
        unsafe {
            let data = PCWSTR(self.playing.as_ptr().cast());
            let _ = PlaySoundW(data, None, SND_MEMORY | SND_ASYNC | SND_NODEFAULT);
        }
    }

    pub fn stop(&mut self) {
        if !self.playing.is_empty() {
            // SAFETY: a null sound only stops the current one.
            unsafe {
                let _ = PlaySoundW(PCWSTR::null(), None, SND_ASYNC);
            }
        }
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.stop();
        self.shared.quit.store(true, SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
