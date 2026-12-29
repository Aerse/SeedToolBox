//! Decodes a recording back into BGRA frames and 48 kHz stereo PCM.

use std::path::Path;

use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::core::{GUID, HSTRING, Result};

use super::mp4::{self, CHANNELS, SAMPLE_RATE};

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
const AUDIO: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
const ALL: u32 = MF_SOURCE_READER_ALL_STREAMS.0 as u32;
const END: u32 = MF_SOURCE_READERF_ENDOFSTREAM.0 as u32;
const CHANGED: u32 = MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32;

pub struct Reader {
    reader: IMFSourceReader,
    width: usize,
    height: usize,
    stride: i32,
    pub has_audio: bool,
}

impl Reader {
    /// `width` and `height` are the recorded size; decoder padding is cut off.
    pub fn open(path: &Path, width: u32, height: u32, audio: bool) -> Result<Self> {
        mp4::startup()?;
        unsafe {
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 1)?;
            let attrs = attrs.unwrap();
            attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path), &attrs)?;
            reader.SetStreamSelection(ALL, false)?;
            reader.SetStreamSelection(VIDEO, true)?;
            let wanted = MFCreateMediaType()?;
            wanted.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            wanted.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            reader.SetCurrentMediaType(VIDEO, None, &wanted)?;

            let has_audio = audio && reader.SetStreamSelection(AUDIO, true).is_ok() && {
                let wanted = MFCreateMediaType()?;
                wanted.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                wanted.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
                wanted.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                wanted.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SAMPLE_RATE)?;
                wanted.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS)?;
                reader.SetCurrentMediaType(AUDIO, None, &wanted).is_ok()
            };
            let mut this = Self {
                reader,
                width: width as usize,
                height: height as usize,
                stride: 0,
                has_audio,
            };
            this.read_stride()?;
            Ok(this)
        }
    }

    fn read_stride(&mut self) -> Result<()> {
        unsafe {
            let current = self.reader.GetCurrentMediaType(VIDEO)?;
            self.stride = match current.GetUINT32(&MF_MT_DEFAULT_STRIDE) {
                Ok(stride) => stride as i32,
                Err(_) => (current.GetUINT64(&MF_MT_FRAME_SIZE)? >> 32) as i32 * 4,
            };
        }
        Ok(())
    }

    /// Moves both streams to the key frame at or before `time`.
    pub fn seek(&mut self, time: i64) -> Result<()> {
        let position = PROPVARIANT::from(time);
        unsafe { self.reader.SetCurrentPosition(&GUID::zeroed(), &position) }
    }

    fn next(&mut self, stream: u32) -> Result<Option<(i64, IMFSample)>> {
        loop {
            let (mut flags, mut time, mut sample) = (0u32, 0i64, None);
            unsafe {
                self.reader.ReadSample(
                    stream,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut time),
                    Some(&mut sample),
                )?;
            }
            if flags & CHANGED != 0 && stream == VIDEO {
                self.read_stride()?;
            }
            if let Some(sample) = sample {
                return Ok(Some((time, sample)));
            }
            if flags & END != 0 {
                return Ok(None);
            }
        }
    }

    /// The next frame as (time, top-down BGRA).
    pub fn video(&mut self) -> Result<Option<(i64, Vec<u8>)>> {
        let Some((time, sample)) = self.next(VIDEO)? else {
            return Ok(None);
        };
        let row = self.width * 4;
        let mut frame = vec![0u8; row * self.height];
        unsafe {
            let buffer = sample.ConvertToContiguousBuffer()?;
            let (mut data, mut length) = (std::ptr::null_mut(), 0u32);
            buffer.Lock(&mut data, None, Some(&mut length))?;
            let bytes = std::slice::from_raw_parts(data, length as usize);
            let pitch = self.stride.unsigned_abs() as usize;
            let rows = (length as usize).checked_div(pitch).unwrap_or(0);
            if pitch >= row {
                for (y, out) in frame.chunks_exact_mut(row).enumerate().take(rows) {
                    // A negative stride means the bottom row comes first.
                    let source = if self.stride < 0 { rows - 1 - y } else { y };
                    out.copy_from_slice(&bytes[source * pitch..source * pitch + row]);
                }
            }
            buffer.Unlock()?;
        }
        for pixel in frame.as_chunks_mut::<4>().0 {
            pixel[3] = 255;
        }
        Ok(Some((time, frame)))
    }

    /// The next audio packet as (time, interleaved stereo).
    pub fn audio(&mut self) -> Result<Option<(i64, Vec<i16>)>> {
        if !self.has_audio {
            return Ok(None);
        }
        let Some((time, sample)) = self.next(AUDIO)? else {
            return Ok(None);
        };
        unsafe {
            let buffer = sample.ConvertToContiguousBuffer()?;
            let (mut data, mut length) = (std::ptr::null_mut(), 0u32);
            buffer.Lock(&mut data, None, Some(&mut length))?;
            let pcm = std::slice::from_raw_parts(data, length as usize)
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| i16::from_le_bytes([b[0], b[1]]))
                .collect();
            buffer.Unlock()?;
            Ok(Some((time, pcm)))
        }
    }
}
