//! Minifying text files, recompressing images and ZIP packing for the 文件压缩 tool.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Cursor;
use std::path::{Path, PathBuf};

use image::ImageDecoder;

/// How a text file was stored, so rewriting it does not change that.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Charset {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Gbk,
}

fn decode_text(bytes: &[u8]) -> (String, Charset) {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return (String::from_utf8_lossy(rest).into_owned(), Charset::Utf8Bom);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return (String::from_utf16_lossy(&units), Charset::Utf16Le);
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => (text.to_string(), Charset::Utf8),
        Err(_) => (encoding_rs::GBK.decode(bytes).0.into_owned(), Charset::Gbk),
    }
}

fn encode_text(text: &str, charset: Charset) -> Vec<u8> {
    match charset {
        Charset::Utf8 => text.as_bytes().to_vec(),
        Charset::Utf8Bom => [&[0xEF, 0xBB, 0xBF], text.as_bytes()].concat(),
        Charset::Utf16Le => [0xFF, 0xFE]
            .into_iter()
            .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
            .collect(),
        Charset::Gbk => encoding_rs::GBK.encode(text).0.into_owned(),
    }
}

fn line_of(text: &str, offset: usize) -> usize {
    let end = offset.min(text.len());
    text.as_bytes()[..end]
        .iter()
        .filter(|b| **b == b'\n')
        .count()
        + 1
}

pub(crate) fn minify_js(text: &str, keep_comments: bool) -> Result<String, String> {
    use oxc_codegen::{Codegen, CodegenOptions, CommentOptions, LegalComment};

    let allocator = oxc_allocator::Allocator::default();
    let parsed =
        oxc_parser::Parser::new(&allocator, text, oxc_span::SourceType::unambiguous()).parse();
    if let Some(error) = parsed.diagnostics.iter().next() {
        let offset = error.labels.first().map_or(0, |l| l.offset() as usize);
        return Err(format!(
            "第 {} 行：{}",
            line_of(text, offset),
            error.message
        ));
    }
    let mut program = parsed.program;
    // Unused declarations stay: other scripts on the page may call them
    let mut compress = oxc_minifier::CompressOptions::safest();
    compress.unused = oxc_minifier::CompressOptionsUnused::Keep;
    let options = oxc_minifier::MinifierOptions {
        mangle: Some(Default::default()),
        mangle_properties: None,
        compress: Some(compress),
    };
    let result = oxc_minifier::Minifier::new(options).minify(&allocator, &mut program);
    let mut comments = CommentOptions::disabled();
    if keep_comments {
        comments.legal = LegalComment::Inline;
    }
    let options = CodegenOptions {
        minify: true,
        comments,
        ..Default::default()
    };
    Ok(Codegen::new()
        .with_options(options)
        .with_scoping(result.scoping)
        .build(&program)
        .code)
}

pub(crate) fn minify_css(text: &str, keep_comments: bool) -> Result<String, String> {
    use lightningcss::stylesheet::{MinifyOptions, ParserOptions, PrinterOptions, StyleSheet};

    let fail = |line: u32, message: String| format!("第 {} 行：{message}", line + 1);
    let mut sheet = StyleSheet::parse(text, ParserOptions::default())
        .map_err(|e| fail(e.loc.as_ref().map_or(0, |l| l.line), e.kind.to_string()))?;
    sheet
        .minify(MinifyOptions::default())
        .map_err(|e| fail(e.loc.as_ref().map_or(0, |l| l.line), e.kind.to_string()))?;
    let options = PrinterOptions {
        minify: true,
        ..Default::default()
    };
    let code = sheet.to_css(options).map_err(|e| e.to_string())?.code;
    // The printer keeps /*! */ comments at the top by itself
    if keep_comments {
        return Ok(code);
    }
    let mut rest = code.as_str();
    while rest.starts_with("/*") {
        match rest.find("*/") {
            Some(end) => rest = rest[end + 2..].trim_start(),
            None => break,
        }
    }
    Ok(rest.to_string())
}

pub(crate) fn minify_html(text: &str, keep_comments: bool) -> String {
    let mut config = minify_html::Cfg::new();
    config.keep_comments = keep_comments;
    config.keep_closing_tags = true;
    config.keep_html_and_head_opening_tags = true;
    config.minify_css = true;
    config.minify_js = true;
    String::from_utf8_lossy(&minify_html::minify(text.as_bytes(), &config)).into_owned()
}

/// Drops comments and whitespace-only text between elements.
pub(crate) fn minify_svg(text: &str, keep_comments: bool) -> Result<String, String> {
    use quick_xml::events::Event;

    let mut reader = quick_xml::Reader::from_str(text);
    let mut writer = quick_xml::Writer::new(Vec::new());
    let mut open: Vec<bool> = Vec::new();
    let mut elements = 0usize;
    // Whitespace is only dropped if nothing but markup surrounds it
    let mut space: Option<String> = None;
    let mut after_text = false;
    loop {
        let event = reader.read_event().map_err(|e| {
            let line = line_of(text, reader.error_position() as usize);
            format!("第 {line} 行：{e}")
        })?;
        match &event {
            Event::Eof => break,
            Event::Text(t) if t.bytes().all(|b| b.is_ascii_whitespace()) => {
                // Kept under xml:space="preserve"
                if open.last() == Some(&true) || after_text {
                    write(&mut writer, event.borrow())?;
                } else {
                    space = Some(t.to_string());
                }
                continue;
            }
            Event::Comment(_) if !keep_comments => continue,
            _ => {}
        }
        let is_text = matches!(
            event,
            Event::Text(_) | Event::CData(_) | Event::GeneralRef(_)
        );
        if let Some(space) = space.take()
            && is_text
        {
            write(
                &mut writer,
                Event::Text(quick_xml::events::BytesText::from_escaped(space)),
            )?;
        }
        after_text = is_text;
        match &event {
            Event::Start(start) => {
                elements += 1;
                let inherited = open.last().copied().unwrap_or(false);
                let preserve = start
                    .try_get_attribute("xml:space")
                    .ok()
                    .flatten()
                    .map_or(inherited, |a| &*a.value == "preserve");
                open.push(preserve);
            }
            Event::Empty(_) => elements += 1,
            Event::End(_) => {
                open.pop();
            }
            _ => {}
        }
        write(&mut writer, event)?;
    }
    if elements == 0 || !open.is_empty() {
        return Err("不是完整的 XML 文档".to_string());
    }
    String::from_utf8(writer.into_inner()).map_err(|e| e.to_string())
}

fn write(
    writer: &mut quick_xml::Writer<Vec<u8>>,
    event: quick_xml::events::Event,
) -> Result<(), String> {
    writer.write_event(event).map_err(|e| e.to_string())
}

fn minify_text(bytes: &[u8], extension: &str, keep_comments: bool) -> Result<Vec<u8>, String> {
    let (text, charset) = decode_text(bytes);
    let result = match extension {
        "json" => {
            let value: serde_json::Value =
                serde_json::from_str(&text).map_err(|e| format!("第 {} 行：{e}", e.line()))?;
            value.to_string()
        }
        "svg" => minify_svg(&text, keep_comments)?,
        "html" | "htm" => minify_html(&text, keep_comments),
        "css" => minify_css(&text, keep_comments)?,
        "js" => minify_js(&text, keep_comments)?,
        _ => return Err("不支持的文件类型".to_string()),
    };
    Ok(encode_text(&result, charset))
}

/// Quantizes to an 8-bit palette with alpha.
fn compress_png(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let fail = |e: png::EncodingError| e.to_string();
    let image = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?
        .into_rgba8();
    let (width, height) = image.dimensions();
    let mut pixels = image.into_raw();
    // Nearly invisible pixels all become one fully transparent colour
    for pixel in pixels.as_chunks_mut::<4>().0 {
        if pixel[3] <= 10 {
            *pixel = [0; 4];
        }
    }
    let mut colours: HashSet<[u8; 4]> = HashSet::new();
    for pixel in pixels.as_chunks::<4>().0 {
        colours.insert(*pixel);
        if colours.len() > 256 {
            break;
        }
    }
    // Up to 256 colours fit the palette as they are
    let (palette, indices): (Vec<[u8; 4]>, Vec<u8>) = if colours.len() <= 256 {
        let mut palette: Vec<[u8; 4]> = colours.into_iter().collect();
        palette.sort_by_key(|c| (c[3], *c));
        let index: std::collections::HashMap<[u8; 4], u8> = palette
            .iter()
            .enumerate()
            .map(|(i, c)| (*c, i as u8))
            .collect();
        let indices = pixels.as_chunks::<4>().0.iter().map(|p| index[p]).collect();
        (palette, indices)
    } else {
        let quant = color_quant::NeuQuant::new(3, 256, &pixels);
        let palette = quant.color_map_rgba().as_chunks::<4>().0.to_vec();
        let indices = pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| quant.index_of(p) as u8)
            .collect();
        (palette, indices)
    };
    let mut output = Vec::new();
    let mut encoder = png::Encoder::new(&mut output, width, height);
    encoder.set_color(png::ColorType::Indexed);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::High);
    encoder.set_palette(
        palette
            .iter()
            .flat_map(|c| [c[0], c[1], c[2]])
            .collect::<Vec<_>>(),
    );
    encoder.set_trns(palette.iter().map(|c| c[3]).collect::<Vec<_>>());
    let mut writer = encoder.write_header().map_err(fail)?;
    writer.write_image_data(&indices).map_err(fail)?;
    writer.finish().map_err(fail)?;
    Ok(output)
}

/// Re-encodes at `quality`, carrying the EXIF and colour profile over.
fn compress_jpeg(bytes: &[u8], quality: u8) -> Result<Vec<u8>, String> {
    use image::ImageEncoder;
    use image::codecs::jpeg::{JpegDecoder, JpegEncoder};

    let fail = |e: image::ImageError| e.to_string();
    let mut decoder = JpegDecoder::new(Cursor::new(bytes)).map_err(fail)?;
    let exif = decoder.exif_metadata().ok().flatten();
    let profile = decoder.icc_profile().ok().flatten();
    let image = image::DynamicImage::from_decoder(decoder).map_err(fail)?;
    let mut output = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut output, quality);
    // Metadata the encoder cannot write is dropped; the pixels still count
    if let Some(exif) = exif {
        _ = encoder.set_exif_metadata(exif);
    }
    // A CMYK profile would not match the RGB pixels written here
    if let Some(profile) = profile
        && profile.get(16..20) != Some(&b"CMYK"[..])
    {
        _ = encoder.set_icc_profile(profile);
    }
    image.write_with_encoder(encoder).map_err(fail)?;
    Ok(output)
}

pub const EXTENSIONS: [&str; 9] = [
    "js", "css", "html", "htm", "svg", "json", "png", "jpg", "jpeg",
];

pub fn extension(path: &Path) -> String {
    path.extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase()
}

/// Supported, and not already a minified copy.
pub fn wanted(path: &Path) -> bool {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    EXTENSIONS.contains(&extension(path).as_str()) && !stem.to_ascii_lowercase().ends_with(".min")
}

/// `stem.ext`, then `stem (1).ext` and so on until `taken` says no.
fn numbered(dir: &Path, stem: &str, extension: &str, taken: impl Fn(&Path) -> bool) -> PathBuf {
    let dot = if extension.is_empty() { "" } else { "." };
    let mut path = dir.join(format!("{stem}{dot}{extension}"));
    let mut i = 1;
    while taken(&path) {
        path = dir.join(format!("{stem} ({i}){dot}{extension}"));
        i += 1;
    }
    path
}

fn parts(path: &Path) -> (&Path, String, String) {
    let text = |s: Option<&std::ffi::OsStr>| s.unwrap_or_default().to_string_lossy().into_owned();
    (
        path.parent().unwrap_or(Path::new("")),
        text(path.file_stem()),
        text(path.extension()),
    )
}

pub struct Outcome {
    pub before: u64,
    pub after: u64,
    pub output: PathBuf,
    /// Whether the smaller result was written
    pub kept: bool,
    /// The plain `.min` name was taken
    pub renamed: bool,
}

pub fn compress(
    path: &Path,
    overwrite: bool,
    keep_comments: bool,
    quality: u8,
) -> Result<Outcome, String> {
    let original = fs::read(path).map_err(|e| e.to_string())?;
    let (dir, stem, ext) = parts(path);
    let (output, renamed) = if overwrite {
        (path.to_path_buf(), false)
    } else {
        // An existing .min file may be hand-maintained, so it is never replaced
        let stem = format!("{stem}.min");
        let output = numbered(dir, &stem, &ext, |p| p.exists());
        let renamed = output
            .file_stem()
            .is_some_and(|s| s.to_string_lossy() != stem);
        (output, renamed)
    };
    let result = match extension(path).as_str() {
        "png" => compress_png(&original)?,
        "jpg" | "jpeg" => compress_jpeg(&original, quality)?,
        other => minify_text(&original, other, keep_comments)?,
    };
    let kept = result.len() < original.len();
    // A .min copy is written even when nothing was gained, so references resolve
    if kept {
        fs::write(&output, &result).map_err(|e| e.to_string())?;
    } else if !overwrite {
        fs::write(&output, &original).map_err(|e| e.to_string())?;
    }
    Ok(Outcome {
        before: original.len() as u64,
        after: if kept { result.len() } else { original.len() } as u64,
        output,
        kept,
        renamed,
    })
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Level {
    Normal,
    Fastest,
    Store,
}

/// An archive name not used yet, numbering duplicates.
fn unique(used: &mut HashSet<String>, name: &str) -> String {
    let (folder, file) = name.rsplit_once('/').map_or(("", name), |(a, b)| (a, b));
    let (stem, ext) = file.rsplit_once('.').unwrap_or((file, ""));
    let mut candidate = name.to_string();
    let mut i = 1;
    while !used.insert(candidate.to_lowercase()) {
        let slash = if folder.is_empty() { "" } else { "/" };
        let dot = if ext.is_empty() { "" } else { "." };
        candidate = format!("{folder}{slash}{stem} ({i}){dot}{ext}");
        i += 1;
    }
    candidate
}

/// Writes `sources` to `target`, returning the file count and archive size.
pub fn pack(sources: &[PathBuf], target: &Path, level: Level) -> Result<(usize, u64), String> {
    let temp = std::env::temp_dir().join(format!(
        "stb{}-{}.zip",
        std::process::id(),
        chrono::Utc::now().timestamp_micros()
    ));
    let result = pack_into(sources, target, &temp, level).and_then(|count| {
        // rename does not cross drives
        if fs::rename(&temp, target).is_err() {
            fs::copy(&temp, target).map_err(|e| e.to_string())?;
        }
        let size = fs::metadata(target).map_err(|e| e.to_string())?.len();
        Ok((count, size))
    });
    _ = fs::remove_file(&temp);
    result
}

fn pack_into(
    sources: &[PathBuf],
    target: &Path,
    temp: &Path,
    level: Level,
) -> Result<usize, String> {
    use zip::write::SimpleFileOptions;

    let fail = |e: zip::result::ZipError| e.to_string();
    let io = |e: std::io::Error| e.to_string();
    let same = |a: &Path| a.as_os_str().eq_ignore_ascii_case(target.as_os_str());
    let mut zip = zip::ZipWriter::new(File::create(temp).map_err(io)?);
    let options = match level {
        Level::Store => {
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored)
        }
        _ => SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .compression_level((level == Level::Fastest).then_some(1)),
    };
    let mut used = HashSet::new();
    let mut count = 0;
    let mut add = |zip: &mut zip::ZipWriter<File>, file: &Path, name: String| {
        let mut input = File::open(file).map_err(|e| format!("{}：{e}", file.display()))?;
        let meta = input.metadata().map_err(io)?;
        let mut options = options.large_file(meta.len() >= u32::MAX as u64);
        if let Ok(time) = meta.modified() {
            use chrono::{Datelike, Timelike};
            let time = chrono::DateTime::<chrono::Local>::from(time);
            if let Ok(time) = zip::DateTime::from_date_and_time(
                time.year() as u16,
                time.month() as u8,
                time.day() as u8,
                time.hour() as u8,
                time.minute() as u8,
                time.second() as u8,
            ) {
                options = options.last_modified_time(time);
            }
        }
        zip.start_file(unique(&mut used, &name), options)
            .map_err(fail)?;
        std::io::copy(&mut input, zip).map_err(io)?;
        count += 1;
        Ok::<(), String>(())
    };
    for source in sources {
        let name = |path: &Path| {
            let base = source.parent().unwrap_or(source);
            path.strip_prefix(base)
                .unwrap_or(path)
                .to_string_lossy()
                .replace('\\', "/")
        };
        if source.is_file() {
            add(&mut zip, source, crate::rename::file_name(source))?;
            continue;
        }
        let mut folders = vec![source.clone()];
        while let Some(folder) = folders.pop() {
            let mut entries: Vec<fs::DirEntry> = fs::read_dir(&folder)
                .map_err(|e| format!("{}：{e}", folder.display()))?
                .collect::<Result<_, _>>()
                .map_err(io)?;
            entries.sort_by_key(|e| e.file_name());
            // Keep empty folders
            if entries.is_empty() {
                let mut name = name(&folder);
                if name.is_empty() || folder.parent().is_none() {
                    name = "root".to_string();
                }
                zip.add_directory(name, options).map_err(fail)?;
            }
            for entry in entries {
                let path = entry.path();
                let kind = entry.file_type().map_err(io)?;
                if kind.is_dir() {
                    folders.push(path);
                } else if !same(&path) && path.is_file() {
                    add(&mut zip, &path, name(&path))?;
                }
            }
        }
    }
    zip.finish().map_err(fail)?;
    Ok(count)
}

pub const EXTRACT_LIMIT: u64 = 16 << 30;

pub struct Extracted {
    pub folder: PathBuf,
    pub files: usize,
    /// Entries that would leave the folder or could not be read
    pub skipped: usize,
}

/// Total uncompressed size the archive declares.
pub fn declared_size(path: &Path) -> Result<u64, String> {
    let mut zip = open_zip(path)?;
    let mut total = 0u64;
    for i in 0..zip.len() {
        let entry = zip.by_index_raw(i).map_err(|e| e.to_string())?;
        total = total.saturating_add(entry.size());
    }
    Ok(total)
}

fn open_zip(path: &Path) -> Result<zip::ZipArchive<File>, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    zip::ZipArchive::new(file).map_err(|e| e.to_string())
}

/// Extracts into a new folder named after the archive inside `into`.
pub fn extract(path: &Path, into: &Path) -> Result<Extracted, String> {
    let mut zip = open_zip(path)?;
    let (_, stem, _) = parts(path);
    let folder = numbered(into, &stem, "", |p| p.exists());
    fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    let (mut files, mut skipped) = (0, 0);
    for i in 0..zip.len() {
        let done = (|| {
            let mut entry = zip.by_index(i).ok()?;
            // None for names that would escape the folder
            let target = folder.join(entry.enclosed_name()?);
            if entry.is_dir() {
                fs::create_dir_all(&target).ok()?;
                return Some(false);
            }
            let (dir, stem, ext) = parts(&target);
            fs::create_dir_all(dir).ok()?;
            let target = numbered(dir, &stem, &ext, |p| p.exists());
            let mut output = File::create_new(&target).ok()?;
            // Never more than declared, so the size check above holds
            let size = entry.size();
            let mut limited = std::io::Read::take(&mut entry, size + 1);
            match std::io::copy(&mut limited, &mut output) {
                Ok(n) if n <= size => Some(true),
                _ => {
                    drop(output);
                    _ = fs::remove_file(&target);
                    None
                }
            }
        })();
        match done {
            Some(true) => files += 1,
            Some(false) => {}
            None => skipped += 1,
        }
    }
    Ok(Extracted {
        folder,
        files,
        skipped,
    })
}

#[cfg(test)]
#[path = "compress_test.rs"]
mod tests;
