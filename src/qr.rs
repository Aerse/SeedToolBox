//! Reading QR codes and barcodes, and drawing QR codes.

use std::collections::HashSet;

use image::{Rgba, RgbaImage};
use rxing::{BarcodeFormat, DecodeHints, EncodeHints, MultiFormatWriter, Writer};

/// Blank modules around a generated code.
const MARGIN: u32 = 2;

/// Every code found in the image, in reading order. Slow on a whole screen: run off the UI thread.
pub fn decode(image: &RgbaImage) -> Vec<String> {
    let luma: Vec<u8> = image
        .pixels()
        .map(|p| ((p[0] as u32 * 306 + p[1] as u32 * 601 + p[2] as u32 * 117 + 512) >> 10) as u8)
        .collect();
    let mut found = read(&luma, image.width(), image.height());
    if found.is_empty() {
        // Light codes on a dark background.
        let inverted: Vec<u8> = luma.iter().map(|v| 255 - v).collect();
        found = read(&inverted, image.width(), image.height());
    }
    found.sort_by(|a, b| {
        (a.0, a.1)
            .partial_cmp(&(b.0, b.1))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut seen = HashSet::new();
    found
        .into_iter()
        .filter_map(|(_, _, text)| seen.insert(text.clone()).then_some(text))
        .collect()
}

/// (top, left, text) of each code.
fn read(luma: &[u8], width: u32, height: u32) -> Vec<(f32, f32, String)> {
    let mut hints = DecodeHints {
        TryHarder: Some(true),
        ..Default::default()
    };
    let Ok(results) = rxing::helpers::detect_multiple_in_luma_with_hints(
        luma.to_vec(),
        width,
        height,
        &mut hints,
    ) else {
        return Vec::new();
    };
    results
        .iter()
        .map(|r| {
            let points = r.getPoints();
            let top = points.iter().map(|p| p.y).fold(f32::MAX, f32::min);
            let left = points.iter().map(|p| p.x).fold(f32::MAX, f32::min);
            (top, left, r.getText().to_string())
        })
        .collect()
}

/// A QR code with `module` pixels per module, or `None` if the text is too long.
pub fn encode(text: &str, module: u32) -> Option<RgbaImage> {
    let hints = EncodeHints {
        Margin: Some(MARGIN.to_string()),
        CharacterSet: Some("UTF-8".into()),
        ErrorCorrection: Some("M".into()),
        ..Default::default()
    };
    // Size 1 gives one pixel per module; scaled up here so edges stay sharp.
    let matrix = MultiFormatWriter
        .encode_with_hints(text, &BarcodeFormat::QR_CODE, 1, 1, &hints)
        .ok()?;
    let size = matrix.width() * module;
    Some(RgbaImage::from_fn(size, size, |x, y| {
        let v = if matrix.get(x / module, y / module) {
            0
        } else {
            255
        };
        Rgba([v, v, v, 255])
    }))
}

/// Whether the whole text is one web address.
pub fn is_link(text: &str) -> bool {
    let text = text.trim();
    let lower = text.to_ascii_lowercase();
    (lower.starts_with("http://") || lower.starts_with("https://"))
        && !text.contains(char::is_whitespace)
        && text
            .split_once("://")
            .is_some_and(|(_, rest)| !rest.is_empty())
}

#[cfg(test)]
mod tests {
    #[test]
    fn round_trip() {
        let text = "https://example.com/中文?a=1";
        let image = super::encode(text, 4).unwrap();
        assert_eq!(super::decode(&image), vec![text.to_string()]);
    }

    #[test]
    fn inverted_and_two_codes() {
        let mut image = super::encode("abc", 4).unwrap();
        image::imageops::invert(&mut image);
        assert_eq!(super::decode(&image), vec!["abc".to_string()]);

        let (a, b) = (
            super::encode("first", 4).unwrap(),
            super::encode("second", 4).unwrap(),
        );
        let white = image::Rgba([255; 4]);
        let mut both = image::RgbaImage::from_pixel(a.width() + b.width() + 40, 200, white);
        image::imageops::replace(&mut both, &a, 0, 0);
        image::imageops::replace(&mut both, &b, a.width() as i64 + 40, 0);
        assert_eq!(super::decode(&both), vec!["first", "second"]);
    }

    #[test]
    fn too_long_and_links() {
        assert!(super::encode(&"a".repeat(5000), 4).is_none());
        assert!(super::is_link(" https://a.cn/x "));
        assert!(!super::is_link("https://a.cn x"));
        assert!(!super::is_link("ftp://a"));
    }
}
