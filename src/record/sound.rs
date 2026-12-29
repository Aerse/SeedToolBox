//! WASAPI capture of the speakers (loopback) and the microphone, converted to
//! 48 kHz stereo, and mixed onto the recording's timeline.

use std::collections::VecDeque;

use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::core::{GUID, Result};

use super::mp4::{SAMPLE_RATE, SECOND};

const LOOPBACK: u32 = 0x20000;
const SILENT: u32 = 0x2;
const TIMESTAMP_ERROR: u32 = 0x4;
const PCM_SUBTYPE: GUID = GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);
const FLOAT_SUBTYPE: GUID = GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

/// Now on the clock WASAPI stamps packets with, in 100 ns units.
pub fn now() -> i64 {
    let (mut count, mut freq) = (0i64, 0i64);
    unsafe {
        let _ = QueryPerformanceCounter(&mut count);
        let _ = QueryPerformanceFrequency(&mut freq);
    }
    (count as i128 * SECOND as i128 / freq.max(1) as i128) as i64
}

#[derive(Clone, Copy)]
enum Sample {
    Float,
    I16,
    I24,
    I32,
}

impl Sample {
    fn size(self) -> usize {
        match self {
            Sample::I16 => 2,
            Sample::I24 => 3,
            _ => 4,
        }
    }

    fn read(self, b: &[u8]) -> f32 {
        match self {
            Sample::Float => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            Sample::I16 => i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0,
            Sample::I24 => (i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32 / 8_388_608.0,
            Sample::I32 => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0,
        }
    }
}

/// (left, right) gain of each channel, in the order of the speaker mask bits.
pub fn gains(channels: usize, mask: u32) -> Vec<(f32, f32)> {
    match channels {
        1 => return vec![(1.0, 1.0)],
        2 => return vec![(1.0, 0.0), (0.0, 1.0)],
        _ => {}
    }
    let mask = if mask != 0 {
        mask
    } else {
        match channels {
            6 => 0x3F,
            8 => 0x63F,
            _ => 0x3,
        }
    };
    const C: f32 = std::f32::consts::FRAC_1_SQRT_2;
    let mut out: Vec<(f32, f32)> = (0..32)
        .filter(|bit| mask & (1 << bit) != 0)
        .map(|bit| match bit {
            0 | 6 => (1.0, 0.0),
            1 | 7 => (0.0, 1.0),
            2 => (C, C),
            4 | 9 => (C, 0.0),
            5 | 10 => (0.0, C),
            8 => (0.5, 0.5),
            _ => (0.0, 0.0),
        })
        .collect();
    out.resize(channels, (0.0, 0.0));
    out
}

/// Linear resampling of stereo frames, keeping the position across packets.
pub struct Resampler {
    step: f64,
    position: f64,
    last: [f32; 2],
}

impl Resampler {
    pub fn new(rate: u32) -> Self {
        Self {
            step: rate as f64 / SAMPLE_RATE as f64,
            position: 0.0,
            last: [0.0; 2],
        }
    }

    pub fn push(&mut self, input: &[[f32; 2]], out: &mut Vec<[f32; 2]>) {
        if input.is_empty() {
            return;
        }
        // Index 0 is the last frame of the previous packet.
        let at = |i: usize| if i == 0 { self.last } else { input[i - 1] };
        while self.position < input.len() as f64 {
            let i = self.position as usize;
            let t = (self.position - i as f64) as f32;
            let (a, b) = (at(i), at(i + 1));
            out.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
            self.position += self.step;
        }
        self.position -= input.len() as f64;
        self.last = input[input.len() - 1];
    }
}

pub struct Capture {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    sample: Sample,
    channels: usize,
    block: usize,
    gains: Vec<(f32, f32)>,
    resampler: Resampler,
}

impl Capture {
    /// The default speakers (loopback) or the default microphone. COM must be initialised.
    pub fn open(microphone: bool) -> Result<Self> {
        unsafe {
            let devices: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let flow = if microphone { eCapture } else { eRender };
            let device = devices.GetDefaultAudioEndpoint(flow, eConsole)?;
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            let format = client.GetMixFormat()?;
            let result = Self::setup(client, format, microphone);
            CoTaskMemFree(Some(format as *const _));
            result
        }
    }

    unsafe fn setup(
        client: IAudioClient,
        format: *mut WAVEFORMATEX,
        microphone: bool,
    ) -> Result<Self> {
        unsafe {
            let base = std::ptr::read_unaligned(format);
            let (mut tag, mut mask) = (base.wFormatTag, 0);
            let bits = base.wBitsPerSample;
            if tag == 0xFFFE {
                let ext = std::ptr::read_unaligned(format as *const WAVEFORMATEXTENSIBLE);
                mask = ext.dwChannelMask;
                let subtype = ext.SubFormat;
                tag = if subtype == FLOAT_SUBTYPE {
                    3
                } else if subtype == PCM_SUBTYPE {
                    1
                } else {
                    0
                };
            }
            let sample = match (tag, bits) {
                (3, 32) => Sample::Float,
                (1, 16) => Sample::I16,
                (1, 24) => Sample::I24,
                (1, 32) => Sample::I32,
                _ => {
                    return Err(windows::core::Error::new(
                        windows::Win32::Foundation::E_FAIL,
                        "不支持的音频格式",
                    ));
                }
            };
            let channels = base.nChannels as usize;
            let flags = if microphone { 0 } else { LOOPBACK };
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, SECOND / 5, 0, format, None)?;
            let capture: IAudioCaptureClient = client.GetService()?;
            client.Start()?;
            let rate = base.nSamplesPerSec;
            Ok(Self {
                client,
                capture,
                sample,
                channels,
                block: base.nBlockAlign as usize,
                gains: gains(channels, mask),
                resampler: Resampler::new(rate),
            })
        }
    }

    /// Reads every waiting packet: (frames at 48 kHz, capture time of the first).
    pub fn read(&mut self, mut packet: impl FnMut(&[[f32; 2]], i64)) -> Result<()> {
        loop {
            unsafe {
                if self.capture.GetNextPacketSize()? == 0 {
                    return Ok(());
                }
                let mut data = std::ptr::null_mut();
                let (mut frames, mut flags, mut qpc) = (0u32, 0u32, 0u64);
                self.capture
                    .GetBuffer(&mut data, &mut frames, &mut flags, None, Some(&mut qpc))?;
                let mut input = vec![[0.0f32; 2]; frames as usize];
                if flags & SILENT == 0 && !data.is_null() {
                    let bytes = std::slice::from_raw_parts(data, frames as usize * self.block);
                    for (frame, raw) in input.iter_mut().zip(bytes.chunks_exact(self.block)) {
                        for (c, (l, r)) in self.gains.iter().enumerate().take(self.channels) {
                            let v = self.sample.read(&raw[c * self.sample.size()..]);
                            frame[0] += v * l;
                            frame[1] += v * r;
                        }
                    }
                }
                self.capture.ReleaseBuffer(frames)?;
                let time = if flags & TIMESTAMP_ERROR != 0 {
                    now()
                } else {
                    qpc as i64
                };
                let mut out = Vec::new();
                self.resampler.push(&input, &mut out);
                packet(&out, time);
            }
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

/// Queued audio of one source, starting at `start` frames on the recording.
#[derive(Default)]
pub struct Track {
    queue: VecDeque<[f32; 2]>,
    start: i64,
}

const SLACK: i64 = SAMPLE_RATE as i64 / 50;

impl Track {
    /// `position` is where the packet belongs on the recording, in frames.
    pub fn push(&mut self, frames: &[[f32; 2]], position: i64) {
        if self.queue.is_empty() {
            self.start = position;
        } else {
            let gap = position - (self.start + self.queue.len() as i64);
            if gap > SLACK {
                let gap = gap.min(SAMPLE_RATE as i64);
                self.queue
                    .extend(std::iter::repeat_n([0.0; 2], gap as usize));
            } else if gap < -SLACK {
                self.start += gap;
            }
        }
        self.queue.extend(frames.iter().copied());
        let excess = self.queue.len().saturating_sub(SAMPLE_RATE as usize * 2);
        self.queue.drain(..excess);
        self.start += excess as i64;
    }

    /// Adds the part falling in `[from, from + out.len())`, dropping late data.
    pub fn mix(&mut self, from: i64, out: &mut [[f32; 2]]) {
        let late = (from - self.start).clamp(0, self.queue.len() as i64);
        self.queue.drain(..late as usize);
        self.start += late;
        let offset = (self.start - from).max(0) as usize;
        let count = self.queue.len().min(out.len().saturating_sub(offset));
        for (i, s) in self.queue.drain(..count).enumerate() {
            out[offset + i][0] += s[0];
            out[offset + i][1] += s[1];
        }
        self.start += count as i64;
    }
}

#[cfg(test)]
mod tests {
    use super::{Resampler, Track, gains};

    #[test]
    fn downmix_resample_and_mix() {
        assert_eq!(
            gains(6, 0)[2],
            (
                std::f32::consts::FRAC_1_SQRT_2,
                std::f32::consts::FRAC_1_SQRT_2
            )
        );
        assert_eq!(gains(6, 0)[3], (0.0, 0.0));

        let mut out = Vec::new();
        let mut r = Resampler::new(24_000);
        r.push(&[[1.0, 1.0]; 100], &mut out);
        r.push(&[[1.0, 1.0]; 100], &mut out);
        assert_eq!(out.len(), 400);

        let mut track = Track::default();
        track.push(&[[0.5, 0.5]; 10], 5);
        let mut chunk = [[0.0f32; 2]; 10];
        track.mix(0, &mut chunk);
        assert_eq!((chunk[4][0], chunk[5][0]), (0.0, 0.5));
        chunk = [[0.0; 2]; 10];
        track.mix(10, &mut chunk);
        assert_eq!((chunk[4][0], chunk[5][0]), (0.5, 0.0));
    }
}

#[cfg(test)]
mod device_tests {
    /// Needs a real microphone. Only counts frames; the audio is dropped.
    #[test]
    #[ignore]
    fn microphone_delivers_frames() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_MULTITHREADED,
            );
        }
        let mut capture = super::Capture::open(true).expect("open microphone");
        let mut frames = 0;
        for _ in 0..10 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            capture.read(|out, _| frames += out.len()).expect("read");
        }
        println!("frames in 1 s: {frames}");
        assert!(frames > 24_000);
    }
}
