//! MP4 (H.264 + AAC) writing and reading through Media Foundation.
//! Times are in 100 ns units. Video frames are top-down BGRA.

use std::path::Path;

use windows::Win32::Media::MediaFoundation::*;
use windows::core::{GUID, HSTRING, Result};

pub const SECOND: i64 = 10_000_000;
pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: u32 = 2;

/// Starts Media Foundation once; it stays up for the life of the process.
pub fn startup() -> Result<()> {
    static STARTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let ok = *STARTED.get_or_init(|| unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL).is_ok() });
    if ok {
        Ok(())
    } else {
        Err(windows::core::Error::new(
            windows::Win32::Foundation::E_FAIL,
            "Media Foundation 不可用",
        ))
    }
}

pub fn bitrate(width: u32, height: u32, fps: u32, quality: u8) -> u32 {
    let per_pixel = [0.05, 0.1, 0.2][quality.min(2) as usize];
    let rate = width as f64 * height as f64 * fps as f64 * per_pixel;
    rate.clamp(500_000.0, 50_000_000.0) as u32
}

fn pair(high: u32, low: u32) -> u64 {
    ((high as u64) << 32) | low as u64
}

fn video_type(subtype: &GUID, width: u32, height: u32, fps: u32) -> Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, pair(width, height))?;
        t.SetUINT64(&MF_MT_FRAME_RATE, pair(fps, 1))?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        Ok(t)
    }
}

fn audio_type(subtype: &GUID) -> Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SAMPLE_RATE)?;
        t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS)?;
        Ok(t)
    }
}

pub(super) fn sample(data: &[u8], time: i64, duration: i64) -> Result<IMFSample> {
    unsafe {
        let buffer = MFCreateMemoryBuffer(data.len() as u32)?;
        let mut ptr = std::ptr::null_mut();
        buffer.Lock(&mut ptr, None, None)?;
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
        buffer.Unlock()?;
        buffer.SetCurrentLength(data.len() as u32)?;
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        sample.SetSampleTime(time)?;
        sample.SetSampleDuration(duration)?;
        Ok(sample)
    }
}

pub struct Writer {
    writer: IMFSinkWriter,
    video: u32,
    audio: Option<u32>,
}

impl Writer {
    /// Tries hardware encoders first, then software only.
    pub fn new(
        path: &Path,
        width: u32,
        height: u32,
        fps: u32,
        quality: u8,
        audio: bool,
    ) -> Result<Self> {
        startup()?;
        Self::open(path, width, height, fps, quality, audio, true).or_else(|_| {
            let _ = std::fs::remove_file(path);
            Self::open(path, width, height, fps, quality, audio, false)
        })
    }

    fn open(
        path: &Path,
        width: u32,
        height: u32,
        fps: u32,
        quality: u8,
        audio: bool,
        hardware: bool,
    ) -> Result<Self> {
        unsafe {
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 1)?;
            let attrs = attrs.unwrap();
            attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, hardware as u32)?;
            let writer = MFCreateSinkWriterFromURL(&HSTRING::from(path), None, &attrs)?;

            let out = video_type(&MFVideoFormat_H264, width, height, fps)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, bitrate(width, height, fps, quality))?;
            out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Main.0 as u32)?;
            let video = writer.AddStream(&out)?;
            let input = video_type(&MFVideoFormat_RGB32, width, height, fps)?;
            input.SetUINT32(&MF_MT_DEFAULT_STRIDE, width * 4)?;
            writer.SetInputMediaType(video, &input, None)?;

            let mut audio_stream = None;
            if audio {
                let out = audio_type(&MFAudioFormat_AAC)?;
                out.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 16_000)?;
                let index = writer.AddStream(&out)?;
                let input = audio_type(&MFAudioFormat_PCM)?;
                input.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, CHANNELS * 2)?;
                input.SetUINT32(
                    &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
                    SAMPLE_RATE * CHANNELS * 2,
                )?;
                writer.SetInputMediaType(index, &input, None)?;
                audio_stream = Some(index);
            }
            writer.BeginWriting()?;
            Ok(Self {
                writer,
                video,
                audio: audio_stream,
            })
        }
    }

    pub fn frame(&self, bgra: &[u8], time: i64, duration: i64) -> Result<()> {
        unsafe {
            self.writer
                .WriteSample(self.video, &sample(bgra, time, duration)?)
        }
    }

    /// `pcm` is interleaved stereo at 48 kHz.
    pub fn audio(&self, pcm: &[i16], time: i64) -> Result<()> {
        let Some(stream) = self.audio else {
            return Ok(());
        };
        if pcm.is_empty() {
            return Ok(());
        }
        let bytes: Vec<u8> = pcm.iter().flat_map(|s| s.to_le_bytes()).collect();
        let duration = (pcm.len() / 2) as i64 * SECOND / SAMPLE_RATE as i64;
        unsafe {
            self.writer
                .WriteSample(stream, &sample(&bytes, time, duration)?)
        }
    }

    pub fn finish(self) -> Result<()> {
        unsafe { self.writer.Finalize() }
    }
}
