//! Text recognition: PaddleOCR (PP-OCRv4) through ONNX Runtime when the files in `Ocr` load,
//! otherwise the OCR engine built into Windows. Only horizontal text is handled.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use image::RgbaImage;
use ort::environment::Environment;
use ort::session::Session;
use ort::value::Tensor;

use crate::ocrlayout::{Piece, layout};

const LINE_HEIGHT: usize = 48;

struct Paddle {
    detector: Session,
    recognizer: Session,
    keys: Vec<String>,
    /// Declared last so it outlives the sessions.
    _environment: Environment,
}

/// The models, or why they could not be loaded.
fn paddle() -> &'static Result<Mutex<Paddle>, String> {
    static PADDLE: OnceLock<Result<Mutex<Paddle>, String>> = OnceLock::new();
    PADDLE.get_or_init(|| load(&folder()).map(Mutex::new))
}

fn folder() -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_default();
    exe.parent().unwrap_or(Path::new(".")).join("Ocr")
}

fn load(folder: &Path) -> Result<Paddle, String> {
    let runtime = folder.join("onnxruntime.dll");
    if !runtime.is_file() {
        return Err("缺少 Ocr\\onnxruntime.dll".into());
    }
    let environment = ort::init_from(&runtime)
        .map_err(text)?
        .build()
        .map_err(text)?;
    let session = |name: &str| -> Result<Session, String> {
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
        Session::builder(&environment)
            .map_err(text)?
            .with_intra_threads(threads)
            .map_err(text)?
            .commit_from_file(folder.join(name))
            .map_err(text)
    };
    let dictionary = std::fs::read_to_string(folder.join("keys.txt")).map_err(text)?;
    // Index 0 is the CTC blank, then the dictionary, then a space.
    let mut keys = vec![String::new()];
    keys.extend(dictionary.lines().map(str::to_string));
    keys.push(" ".into());
    Ok(Paddle {
        detector: session("det.onnx")?,
        recognizer: session("rec.onnx")?,
        keys,
        _environment: environment,
    })
}

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// Recognized text of `image`, empty if there is none. `language` is a Windows OCR tag, which
/// selects Windows OCR; empty uses PaddleOCR. Takes a while: call off the UI thread.
pub fn recognize(image: &RgbaImage, language: &str) -> Result<String, String> {
    Ok(layout(pieces(image, language)?))
}

/// The recognized pieces with their boxes in image pixels.
pub fn pieces(image: &RgbaImage, language: &str) -> Result<Vec<Piece>, String> {
    if language.is_empty()
        && let Ok(models) = paddle()
    {
        let mut models = models.lock().unwrap_or_else(|e| e.into_inner());
        return models.read_all(image);
    }
    crate::ocrwin::recognize(image, language)
}

/// Bilinear sample at (x, y), clamped to the image; the result is in BGR order.
fn sample(image: &RgbaImage, x: f32, y: f32) -> [f32; 3] {
    let (width, height) = (image.width() as usize, image.height() as usize);
    let x = x.clamp(0., (width - 1) as f32);
    let y = y.clamp(0., (height - 1) as f32);
    let (x0, y0) = (x as usize, y as usize);
    let (x1, y1) = ((x0 + 1).min(width - 1), (y0 + 1).min(height - 1));
    let (fx, fy) = (x - x0 as f32, y - y0 as f32);
    let data = image.as_raw();
    std::array::from_fn(|i| {
        let at = |x: usize, y: usize| data[(y * width + x) * 4 + 2 - i] as f32;
        let top = at(x0, y0) + (at(x1, y0) - at(x0, y0)) * fx;
        let bottom = at(x0, y1) + (at(x1, y1) - at(x0, y1)) * fx;
        top + (bottom - top) * fy
    })
}

impl Paddle {
    fn read_all(&mut self, image: &RgbaImage) -> Result<Vec<Piece>, String> {
        let mut pieces = Vec::new();
        for [x, y, w, h] in self.detect(image)? {
            let text = self.read(image, [x, y, w, h])?;
            if !text.trim().is_empty() {
                pieces.push(Piece { x, y, w, h, text });
            }
        }
        Ok(pieces)
    }

    /// Text lines as [x, y, width, height].
    fn detect(&mut self, image: &RgbaImage) -> Result<Vec<[f32; 4]>, String> {
        let (width, height) = (image.width() as f32, image.height() as f32);
        // Small text is found far more reliably enlarged; sides must be multiples of 32.
        let ratio = (1920. / width.max(height)).min(2.);
        let side = |v: f32| (((v * ratio / 32.).round() as usize) * 32).max(32);
        let (w, h) = (side(width), side(height));
        let (rx, ry) = (w as f32 / width, h as f32 / height);
        let mean = [0.485, 0.456, 0.406];
        let std = [0.229, 0.224, 0.225];
        let mut input = vec![0f32; 3 * w * h];
        for y in 0..h {
            for x in 0..w {
                let color = sample(
                    image,
                    (x as f32 + 0.5) / rx - 0.5,
                    (y as f32 + 0.5) / ry - 0.5,
                );
                for c in 0..3 {
                    input[(c * h + y) * w + x] = (color[c] / 255. - mean[c]) / std[c];
                }
            }
        }
        let tensor = Tensor::from_array(([1, 3, h, w], input)).map_err(text)?;
        let outputs = self.detector.run(ort::inputs![tensor]).map_err(text)?;
        let (_, map) = outputs[0].try_extract_tensor::<f32>().map_err(text)?;
        if map.len() < w * h {
            return Err("检测模型输出异常".into());
        }
        Ok(boxes(map, w, h)
            .into_iter()
            .filter_map(|[left, top, right, bottom]| {
                // The model marks a shrunken core of each line; grow it back (DB "unclip", 1.5).
                let (bw, bh) = (right - left + 1., bottom - top + 1.);
                let d = bw * bh * 1.5 / (2. * (bw + bh));
                let x0 = ((left - d) / rx).max(0.);
                let y0 = ((top - d) / ry).max(0.);
                let x1 = ((right + 1. + d) / rx).min(width);
                let y1 = ((bottom + 1. + d) / ry).min(height);
                (x1 - x0 >= 3. && y1 - y0 >= 3.).then_some([x0, y0, x1 - x0, y1 - y0])
            })
            .collect())
    }

    /// One line, read with greedy CTC decoding. Empty if the model isn't confident.
    fn read(&mut self, image: &RgbaImage, [bx, by, bw, bh]: [f32; 4]) -> Result<String, String> {
        let scale = LINE_HEIGHT as f32 / bh;
        let w = ((bw * scale).ceil() as usize).clamp(LINE_HEIGHT / 4, 4000);
        // A very long line is squeezed horizontally rather than cut off.
        let scale_x = scale.min(w as f32 / bw);
        let mut input = vec![0f32; 3 * LINE_HEIGHT * w];
        for y in 0..LINE_HEIGHT {
            for x in 0..w {
                let color = sample(
                    image,
                    bx + (x as f32 + 0.5) / scale_x - 0.5,
                    by + (y as f32 + 0.5) / scale - 0.5,
                );
                for c in 0..3 {
                    input[(c * LINE_HEIGHT + y) * w + x] = color[c] / 127.5 - 1.;
                }
            }
        }
        let tensor = Tensor::from_array(([1, 3, LINE_HEIGHT, w], input)).map_err(text)?;
        let outputs = self.recognizer.run(ort::inputs![tensor]).map_err(text)?;
        let (shape, probabilities) = outputs[0].try_extract_tensor::<f32>().map_err(text)?;
        let classes = shape.last().map_or(0, |&n| n as usize);
        if classes == 0 {
            return Err("识别模型输出异常".into());
        }
        Ok(decode(probabilities, classes, &self.keys))
    }
}

/// Connected regions of pixels above the threshold, as [left, top, right, bottom].
fn boxes(map: &[f32], w: usize, h: usize) -> Vec<[f32; 4]> {
    let mut found = Vec::new();
    let mut seen = vec![false; w * h];
    let mut stack = Vec::new();
    for start in 0..w * h {
        if seen[start] || map[start] < 0.3 {
            continue;
        }
        let (mut left, mut top, mut right, mut bottom) = (w, h, 0, 0);
        let (mut score, mut count) = (0f32, 0u32);
        seen[start] = true;
        stack.push(start);
        while let Some(i) = stack.pop() {
            let (x, y) = (i % w, i / w);
            (left, right) = (left.min(x), right.max(x));
            (top, bottom) = (top.min(y), bottom.max(y));
            score += map[i];
            count += 1;
            let neighbours = [
                (x > 0).then(|| i - 1),
                (x + 1 < w).then(|| i + 1),
                (y > 0).then(|| i - w),
                (y + 1 < h).then(|| i + w),
            ];
            for n in neighbours.into_iter().flatten() {
                if !seen[n] && map[n] >= 0.3 {
                    seen[n] = true;
                    stack.push(n);
                }
            }
        }
        if score / count as f32 >= 0.5 && (right - left).min(bottom - top) >= 2 {
            found.push([left as f32, top as f32, right as f32, bottom as f32]);
        }
    }
    found
}

fn decode(probabilities: &[f32], classes: usize, keys: &[String]) -> String {
    let mut text = String::new();
    let (mut last, mut found, mut confidence) = (0, 0u32, 0f32);
    for step in probabilities.chunks_exact(classes) {
        let (best, max) = step
            .iter()
            .enumerate()
            .fold((0, f32::MIN), |a, (k, &p)| if p > a.1 { (k, p) } else { a });
        if best != 0 && best != last && best < keys.len() {
            text.push_str(&keys[best]);
            confidence += max;
            found += 1;
        }
        last = best;
    }
    if found > 0 && confidence / found as f32 >= 0.5 {
        text
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use image::RgbaImage;

    #[test]
    fn regions_and_ctc() {
        let mut map = vec![0.; 10 * 6];
        for y in 1..5 {
            for x in 2..8 {
                map[y * 10 + x] = 0.9;
            }
        }
        assert_eq!(super::boxes(&map, 10, 6), vec![[2., 1., 7., 4.]]);
        let keys: Vec<String> = ["", "a", "b"].map(String::from).to_vec();
        // a a blank a b
        let steps = [1, 1, 0, 1, 2];
        let mut p = vec![0.; 15];
        for (t, k) in steps.into_iter().enumerate() {
            p[t * 3 + k] = 0.9;
        }
        assert_eq!(super::decode(&p, 3, &keys), "aab");
    }

    /// Reads a sample with the real models: `cargo test ocr_models -- --ignored`
    /// with `SEEDTOOLBOX_OCR_SAMPLE` set to a PNG of some text.
    #[test]
    #[ignore]
    fn ocr_models() {
        let path = std::env::var("SEEDTOOLBOX_OCR_SAMPLE").expect("sample path");
        let image: RgbaImage = image::open(path).expect("sample").to_rgba8();
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/ocr");
        let mut models = super::load(&folder).expect("models");
        let paddle = crate::ocrlayout::layout(models.read_all(&image).expect("paddle"));
        println!("PADDLE:\n{paddle}");
        let windows = crate::ocrwin::recognize(&image, "").expect("windows");
        println!("WINDOWS:\n{}", crate::ocrlayout::layout(windows));
    }
}
