//! The OCR engine built into Windows.

use image::RgbaImage;
use image::imageops::{self, FilterType};
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Security::Cryptography::CryptographicBuffer;
use windows::core::HSTRING;

use crate::ocrlayout::Piece;

/// Installed OCR languages as (tag, display name).
pub fn languages() -> Vec<(String, String)> {
    let list = || -> windows::core::Result<Vec<(String, String)>> {
        OcrEngine::AvailableRecognizerLanguages()?
            .into_iter()
            .map(|l| Ok((l.LanguageTag()?.to_string(), l.DisplayName()?.to_string())))
            .collect()
    };
    list().unwrap_or_default()
}

fn engine(language: &str) -> Option<OcrEngine> {
    let of = |tag: &str| {
        OcrEngine::TryCreateFromLanguage(&Language::CreateLanguage(&HSTRING::from(tag)).ok()?).ok()
    };
    (!language.is_empty())
        .then(|| of(language))
        .flatten()
        .or_else(|| OcrEngine::TryCreateFromUserProfileLanguages().ok())
        .or_else(|| of(&languages().first()?.0))
}

pub fn recognize(image: &RgbaImage, language: &str) -> Result<Vec<Piece>, String> {
    let engine = engine(language).ok_or("没有可用的识别语言")?;
    // Small text recognizes much better enlarged; the engine rejects images over its limit.
    let max = OcrEngine::MaxImageDimension().map_err(|e| e.message())? as f32;
    let longest = image.width().max(image.height()) as f32;
    let scale = if longest * 2. <= max.min(1600.) {
        2.
    } else {
        (max / longest).min(1.)
    };
    let width = ((image.width() as f32 * scale) as u32).max(1);
    let height = ((image.height() as f32 * scale) as u32).max(1);
    let mut scaled = imageops::resize(image, width, height, FilterType::Triangle);
    for pixel in scaled.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    let run = || -> windows::core::Result<Vec<Piece>> {
        let buffer = CryptographicBuffer::CreateFromByteArray(scaled.as_raw())?;
        let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
            &buffer,
            BitmapPixelFormat::Bgra8,
            width as i32,
            height as i32,
        )?;
        let result = engine.RecognizeAsync(&bitmap)?.join()?;
        let mut pieces = Vec::new();
        for line in result.Lines()? {
            for word in line.Words()? {
                let r = word.BoundingRect()?;
                pieces.push(Piece {
                    x: r.X / scale,
                    y: r.Y / scale,
                    w: r.Width / scale,
                    h: r.Height / scale,
                    text: word.Text()?.to_string(),
                });
            }
        }
        Ok(pieces)
    };
    run().map_err(|e| e.message())
}
