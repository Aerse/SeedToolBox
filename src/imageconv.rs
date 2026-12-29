//! Image loading, converting and encoding shared by the two image tools.

use std::fs::OpenOptions;
use std::io::{Cursor, ErrorKind, Write};
use std::path::{Path, PathBuf};

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{
    DynamicImage, ImageDecoder, ImageEncoder, ImageFormat, ImageReader, RgbImage, RgbaImage,
};

use crate::hashview::size_text;

pub const INPUTS: [&str; 11] = [
    "png", "jpg", "jpeg", "bmp", "gif", "tif", "tiff", "ico", "webp", "jfif", "heic",
];
pub const FORMATS: [&str; 6] = ["PNG", "JPG", "BMP", "GIF", "TIFF", "ICO"];
const ICON_SIZES: [u32; 7] = [16, 24, 32, 48, 64, 128, 256];

#[derive(Clone, Copy, PartialEq)]
pub enum Resize {
    None,
    LongestSide(u32),
    Percent(f64),
    /// Zero means "not given", which is only allowed when keeping the ratio.
    Box {
        width: u32,
        height: u32,
        keep_ratio: bool,
    },
}

#[derive(Clone)]
pub struct Options {
    pub format: &'static str,
    pub quality: u8,
    pub resize: Resize,
    pub rotate: u16,
    pub flip_h: bool,
    pub flip_v: bool,
    pub auto_orient: bool,
    pub strip: bool,
    pub folder: Option<PathBuf>,
}

pub struct Loaded {
    pub image: DynamicImage,
    pub orientation: Orientation,
    /// EXIF of a JPEG source, for keeping it in a JPEG result.
    pub exif: Option<Vec<u8>>,
}

pub fn accepts(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| INPUTS.contains(&e.to_string_lossy().to_lowercase().as_str()))
}

/// Decodes with the built-in codecs, then with Windows' own (HEIC and the like).
pub fn load(bytes: &[u8]) -> Result<Loaded, String> {
    decode(bytes).or_else(|error| {
        let image = crate::wic::decode(bytes).ok_or(error)?;
        Ok(Loaded {
            image: image.into(),
            orientation: Orientation::NoTransforms,
            exif: None,
        })
    })
}

fn decode(bytes: &[u8]) -> Result<Loaded, String> {
    let fail = |e: image::ImageError| e.to_string();
    let reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let jpeg = reader.format() == Some(ImageFormat::Jpeg);
    let mut decoder = reader.into_decoder().map_err(fail)?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let exif = jpeg
        .then(|| decoder.exif_metadata().ok().flatten())
        .flatten();
    let image = DynamicImage::from_decoder(decoder).map_err(fail)?;
    Ok(Loaded {
        image: image.into_rgba8().into(),
        orientation,
        exif,
    })
}

fn scaled(image: &DynamicImage, sx: f64, sy: f64) -> DynamicImage {
    let size = |length: u32, factor: f64| (f64::from(length) * factor).round().max(1.) as u32;
    image.resize_exact(
        size(image.width(), sx),
        size(image.height(), sy),
        FilterType::CatmullRom,
    )
}

pub fn resize(image: DynamicImage, mode: Resize) -> Result<DynamicImage, String> {
    let (w, h) = (f64::from(image.width()), f64::from(image.height()));
    let (sx, sy) = match mode {
        Resize::None => (1., 1.),
        Resize::LongestSide(side) if w.max(h) > f64::from(side) => {
            let factor = f64::from(side) / w.max(h);
            (factor, factor)
        }
        Resize::LongestSide(_) => (1., 1.),
        Resize::Percent(percent) => (percent / 100., percent / 100.),
        Resize::Box {
            width,
            height,
            keep_ratio,
        } => {
            let (sx, sy) = (f64::from(width) / w, f64::from(height) / h);
            if keep_ratio {
                let factor = if width > 0 && height > 0 {
                    sx.min(sy)
                } else {
                    sx.max(sy)
                };
                (factor, factor)
            } else {
                (sx, sy)
            }
        }
    };
    if (sx - 1.).abs() < 1e-6 && (sy - 1.).abs() < 1e-6 {
        return Ok(image);
    }
    // Refuse sizes that would exhaust memory rather than abort.
    if w * sx * h * sy > 100e6 {
        return Err("缩放后的图片太大".into());
    }
    Ok(scaled(&image, sx, sy))
}

fn on_white(image: &DynamicImage) -> RgbImage {
    let rgba = image.to_rgba8();
    RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0;
        let blend =
            |c: u8| ((u32::from(c) * u32::from(a) + 255 * u32::from(255 - a) + 127) / 255) as u8;
        image::Rgb([blend(r), blend(g), blend(b)])
    })
}

pub fn jpeg(image: &DynamicImage, quality: u8, exif: Option<Vec<u8>>) -> Result<Vec<u8>, String> {
    let rgb = on_white(image);
    let mut out = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut out, quality);
    if let Some(exif) = exif {
        // Oversized EXIF cannot be written back; the picture still converts.
        _ = encoder.set_exif_metadata(exif);
    }
    encoder
        .write_image(
            &rgb,
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| e.to_string())?;
    Ok(out)
}

pub fn png(image: &DynamicImage) -> Result<Vec<u8>, String> {
    write(image, ImageFormat::Png)
}

fn write(image: &DynamicImage, format: ImageFormat) -> Result<Vec<u8>, String> {
    let mut out = Cursor::new(Vec::new());
    image
        .write_to(&mut out, format)
        .map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

fn tiff_bytes(image: &DynamicImage) -> Result<Vec<u8>, String> {
    use tiff::encoder::{Compression, TiffEncoder, colortype};
    let rgba = image.to_rgba8();
    let mut out = Cursor::new(Vec::new());
    TiffEncoder::new(&mut out)
        .and_then(|encoder| {
            encoder
                .with_compression(Compression::Lzw)
                .write_image::<colortype::RGBA8>(rgba.width(), rgba.height(), &rgba)
        })
        .map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

/// PNG frames from 16 px up to 256 px, the image centred on a square.
fn icon(image: &DynamicImage) -> Result<Vec<u8>, String> {
    let side = image.width().max(image.height());
    let mut frames = Vec::new();
    for size in ICON_SIZES.into_iter().filter(|s| *s <= side.max(16)) {
        let factor = f64::from(size) / f64::from(side);
        let small = scaled(image, factor, factor).to_rgba8();
        let mut square = RgbaImage::new(size, size);
        let left = (size - small.width().min(size)) / 2;
        let top = (size - small.height().min(size)) / 2;
        image::imageops::replace(&mut square, &small, left.into(), top.into());
        frames.push((size, png(&square.into())?));
    }
    let mut out = vec![0, 0, 1, 0];
    out.extend((frames.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * frames.len();
    for (size, frame) in &frames {
        // 256 is stored as 0.
        out.extend([*size as u8, *size as u8, 0, 0, 1, 0, 32, 0]);
        out.extend((frame.len() as u32).to_le_bytes());
        out.extend((offset as u32).to_le_bytes());
        offset += frame.len();
    }
    for (_, frame) in &frames {
        out.extend(frame);
    }
    Ok(out)
}

pub fn extension(format: &str) -> &'static str {
    match format {
        "JPG" => "jpg",
        "BMP" => "bmp",
        "GIF" => "gif",
        "TIFF" => "tif",
        "ICO" => "ico",
        _ => "png",
    }
}

/// Writes under a name that does not exist yet, adding " (n)" as needed.
fn write_new(
    source: &Path,
    extension: &str,
    folder: Option<&Path>,
    data: &[u8],
) -> std::io::Result<PathBuf> {
    let folder = folder.or_else(|| source.parent()).unwrap_or(Path::new("."));
    let stem = source.file_stem().unwrap_or_default().to_string_lossy();
    let mut index = 0;
    loop {
        let name = match index {
            0 => format!("{stem}.{extension}"),
            n => format!("{stem} ({n}).{extension}"),
        };
        let output = folder.join(name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&output)
        {
            Ok(mut file) => {
                return match file.write_all(data) {
                    Ok(()) => Ok(output),
                    Err(error) => {
                        drop(file);
                        _ = std::fs::remove_file(&output);
                        Err(error)
                    }
                };
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => index += 1,
            Err(error) => return Err(error),
        }
    }
}

pub struct Converted {
    pub output: PathBuf,
    /// "dimensions, size" of the source and of the result.
    pub info: String,
    pub result: String,
}

pub fn convert(path: &Path, o: &Options) -> Result<Converted, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let Loaded {
        mut image,
        orientation,
        mut exif,
    } = load(&bytes)?;
    let describe = |image: &DynamicImage, length: usize| {
        format!(
            "{}×{}，{}",
            image.width(),
            image.height(),
            size_text(length as u64)
        )
    };
    let info = describe(&image, bytes.len());
    if o.auto_orient {
        image.apply_orientation(orientation);
    }
    image = match o.rotate {
        90 => image.rotate90(),
        180 => image.rotate180(),
        270 => image.rotate270(),
        _ => image,
    };
    if o.flip_h {
        image = image.fliph();
    }
    if o.flip_v {
        image = image.flipv();
    }
    image = resize(image, o.resize)?;
    if o.strip {
        exif = None;
    } else if (o.auto_orient || o.rotate != 0 || o.flip_h || o.flip_v)
        && let Some(exif) = exif.as_mut()
    {
        // The pixels are already turned, so the tag must not turn them again.
        _ = Orientation::remove_from_exif_chunk(exif);
    }
    let data = match o.format {
        "JPG" => jpeg(&image, o.quality, exif)?,
        "BMP" => write(&on_white(&image).into(), ImageFormat::Bmp)?,
        "GIF" => write(&image, ImageFormat::Gif)?,
        "TIFF" => tiff_bytes(&image)?,
        "ICO" => icon(&image)?,
        _ => png(&image)?,
    };
    let output = write_new(path, extension(o.format), o.folder.as_deref(), &data)
        .map_err(|e| e.to_string())?;
    Ok(Converted {
        output,
        info,
        result: describe(&image, data.len()),
    })
}

/// The MIME type by signature.
pub fn mime(b: &[u8]) -> Option<&'static str> {
    Some(match b {
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [0xFF, 0xD8, 0xFF, ..] => "image/jpeg",
        [b'G', b'I', b'F', b'8', ..] => "image/gif",
        [b'B', b'M', ..] => "image/bmp",
        [0, 0, 1, 0, ..] => "image/x-icon",
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            _,
            ..,
        ] => "image/webp",
        _ => {
            let head = String::from_utf8_lossy(&b[..b.len().min(256)]);
            let head = head.trim_start_matches('\u{feff}').trim_start();
            if head.starts_with("<svg") || (head.starts_with("<?xml") && head.contains("<svg")) {
                "image/svg+xml"
            } else {
                return None;
            }
        }
    })
}

#[cfg(test)]
#[path = "imageconv_test.rs"]
mod tests;
