//! Screenshot annotations and their rasterizer. Coordinates are screenshot image pixels.

use image::RgbaImage;
use tiny_skia::*;

use crate::colortools::Rgb;

pub const PALETTE: [Rgb; 6] = [
    [255, 59, 48],
    [255, 204, 0],
    [52, 199, 89],
    [0, 122, 255],
    [0, 0, 0],
    [255, 255, 255],
];
pub const STROKES: [f32; 3] = [2.0, 4.0, 7.0];
pub const MOSAIC: [f32; 3] = [14.0, 24.0, 40.0];
pub const FONTS: [f32; 3] = [16.0, 22.0, 30.0];
pub const STEPS: [f32; 3] = [22.0, 28.0, 36.0];

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tool {
    Select,
    Rectangle,
    Ellipse,
    Line,
    Arrow,
    Pen,
    Highlighter,
    Text,
    Step,
    Mosaic,
    Blur,
}

#[derive(Clone, PartialEq)]
pub struct Shape {
    pub tool: Tool,
    /// Two corners for figures, the whole path for pens, one point for text and steps.
    pub points: Vec<(f32, f32)>,
    pub color: Rgb,
    /// 0, 1 or 2: thin, medium, thick.
    pub size: usize,
    pub filled: bool,
    /// The text, or the step number.
    pub text: String,
    /// Screen scale, so line widths look the same on every monitor.
    pub scale: f32,
}

impl Shape {
    fn size_of(&self, table: [f32; 3]) -> f32 {
        table[self.size.min(2)] * self.scale
    }

    /// (left, top, right, bottom)
    pub fn bounds(&self) -> (f32, f32, f32, f32) {
        let mut b = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for &(x, y) in &self.points {
            b = (b.0.min(x), b.1.min(y), b.2.max(x), b.3.max(y));
        }
        let Some(&(x, y)) = self.points.first() else {
            return (0.0, 0.0, 0.0, 0.0);
        };
        match self.tool {
            Tool::Text => {
                let font = self.size_of(FONTS);
                let widest = self.text.lines().map(width_in_ems).fold(0.0, f32::max);
                let lines = self.text.lines().count().max(1) as f32;
                (x, y, x + widest * font, y + lines * font * 1.35)
            }
            Tool::Step => {
                let r = self.size_of(STEPS) / 2.0;
                (x - r, y - r, x + r, y + r)
            }
            _ => b,
        }
    }

    pub fn hit(&self, x: f32, y: f32) -> bool {
        let (left, top, right, bottom) = self.bounds();
        let slack = 6.0 * self.scale;
        x >= left - slack && x <= right + slack && y >= top - slack && y <= bottom + slack
    }

    pub fn translate(&mut self, dx: f32, dy: f32) {
        for p in &mut self.points {
            *p = (p.0 + dx, p.1 + dy);
        }
    }
}

fn width_in_ems(line: &str) -> f32 {
    line.chars()
        .map(|c| if c.is_ascii() { 0.55 } else { 1.0 })
        .sum()
}

fn paint(color: Rgb, alpha: u8) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(color[0], color[1], color[2], alpha);
    paint.anti_alias = true;
    paint
}

fn round_stroke(width: f32) -> Stroke {
    Stroke {
        width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    }
}

fn polyline(points: &[(f32, f32)]) -> Option<Path> {
    let mut path = PathBuilder::new();
    let &(x, y) = points.first()?;
    path.move_to(x, y);
    for &(x, y) in &points[1..] {
        path.line_to(x, y);
    }
    // A single click still leaves a dot.
    if points.len() == 1 {
        path.line_to(x + 0.01, y);
    }
    path.finish()
}

/// Draws `shapes` over `base`, whose top-left corner is at `origin` in screenshot pixels.
pub fn render(base: &RgbaImage, origin: (f32, f32), shapes: &[Shape]) -> RgbaImage {
    let mut image = base.clone();
    let (width, height) = image.dimensions();
    for shape in shapes {
        match shape.tool {
            Tool::Mosaic | Tool::Blur => obscure(&mut image, origin, shape),
            _ => {
                // The screenshot is opaque, so premultiplied and plain RGBA are the same bytes.
                let Some(mut pixmap) = PixmapMut::from_bytes(&mut image, width, height) else {
                    continue;
                };
                draw(
                    &mut pixmap,
                    shape,
                    Transform::from_translate(-origin.0, -origin.1),
                );
                if matches!(shape.tool, Tool::Text | Tool::Step) {
                    draw_text(&mut image, origin, shape);
                }
            }
        }
    }
    image
}

fn draw(pixmap: &mut PixmapMut, shape: &Shape, at: Transform) {
    let (Some(&a), Some(&b)) = (shape.points.first(), shape.points.last()) else {
        return;
    };
    let width = shape.size_of(STROKES);
    let color = paint(shape.color, 255);
    let line = round_stroke(width);
    let figure = |path: Path, pixmap: &mut PixmapMut| {
        if shape.filled {
            pixmap.fill_path(&path, &color, FillRule::Winding, at, None);
        }
        pixmap.stroke_path(&path, &color, &line, at, None);
    };
    match shape.tool {
        Tool::Rectangle | Tool::Ellipse => {
            let (left, top, right, bottom) = shape.bounds();
            let Some(rect) = Rect::from_ltrb(left, top, right, bottom) else {
                return;
            };
            let path = if shape.tool == Tool::Rectangle {
                Some(PathBuilder::from_rect(rect))
            } else {
                PathBuilder::from_oval(rect)
            };
            if let Some(path) = path {
                figure(path, pixmap);
            }
        }
        Tool::Line | Tool::Pen => {
            if let Some(path) = polyline(&shape.points) {
                pixmap.stroke_path(&path, &color, &line, at, None);
            }
        }
        Tool::Highlighter => {
            if let Some(path) = polyline(&shape.points) {
                let wide = round_stroke(width * 4.0);
                pixmap.stroke_path(&path, &paint(shape.color, 100), &wide, at, None);
            }
        }
        Tool::Arrow => {
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let length = dx.hypot(dy);
            if length < 1.0 {
                return;
            }
            let (ux, uy) = (dx / length, dy / length);
            let head = (width * 4.0 + 6.0 * shape.scale).min(length);
            let base = (b.0 - ux * head, b.1 - uy * head);
            if let Some(path) = polyline(&[a, base]) {
                pixmap.stroke_path(&path, &color, &line, at, None);
            }
            let half = head * 0.5;
            let mut path = PathBuilder::new();
            path.move_to(b.0, b.1);
            path.line_to(base.0 - uy * half, base.1 + ux * half);
            path.line_to(base.0 + uy * half, base.1 - ux * half);
            path.close();
            if let Some(path) = path.finish() {
                pixmap.fill_path(&path, &color, FillRule::Winding, at, None);
            }
        }
        Tool::Step => {
            let r = shape.size_of(STEPS) / 2.0;
            if let Some(path) = PathBuilder::from_circle(a.0, a.1, r) {
                pixmap.fill_path(&path, &color, FillRule::Winding, at, None);
                let rim = if light(shape.color) {
                    [128; 3]
                } else {
                    [255; 3]
                };
                let thin = round_stroke(shape.scale.max(1.0));
                pixmap.stroke_path(&path, &paint(rim, 255), &thin, at, None);
            }
        }
        Tool::Select | Tool::Text | Tool::Mosaic | Tool::Blur => {}
    }
}

fn light([r, g, b]: Rgb) -> bool {
    u32::from(r) * 299 + u32::from(g) * 587 + u32::from(b) * 114 > 160_000
}

/// Mosaic or blur under a thick brush path.
fn obscure(image: &mut RgbaImage, origin: (f32, f32), shape: &Shape) {
    let (width, height) = image.dimensions();
    let Some(mut mask) = Mask::new(width, height) else {
        return;
    };
    let brush = shape.size_of(MOSAIC);
    let at = Transform::from_translate(-origin.0, -origin.1);
    let Some(path) = polyline(&shape.points).and_then(|p| p.stroke(&round_stroke(brush), 1.0))
    else {
        return;
    };
    mask.fill_path(&path, FillRule::Winding, true, at);
    let cell = (10.0 * shape.scale).max(6.0) as u32;
    let bounds = shape.bounds();
    let clamp = |v: f32, max: u32| (v.max(0.0) as u32).min(max);
    // Cells are anchored to the screenshot, so they don't shift when the crop moves.
    let snap = |v: u32, o: f32| v.saturating_sub((v + o as u32) % cell);
    let left = snap(clamp(bounds.0 - brush - origin.0, width), origin.0);
    let top = snap(clamp(bounds.1 - brush - origin.1, height), origin.1);
    let right = clamp(bounds.2 + brush - origin.0 + cell as f32, width);
    let bottom = clamp(bounds.3 + brush - origin.1 + cell as f32, height);
    if left >= right || top >= bottom {
        return;
    }
    let part = image::imageops::crop_imm(image, left, top, right - left, bottom - top).to_image();
    let changed = match shape.tool {
        Tool::Mosaic => mosaic(&part, cell),
        _ => image::imageops::fast_blur(&part, cell as f32 * 0.6),
    };
    for (x, y, pixel) in changed.enumerate_pixels() {
        let alpha = u32::from(mask.data()[((y + top) * width + x + left) as usize]);
        if alpha == 0 {
            continue;
        }
        let under = image.get_pixel_mut(x + left, y + top);
        for i in 0..3 {
            let mixed = u32::from(pixel[i]) * alpha + u32::from(under[i]) * (255 - alpha);
            under[i] = (mixed / 255) as u8;
        }
    }
}

fn mosaic(part: &RgbaImage, cell: u32) -> RgbaImage {
    let mut out = part.clone();
    let (width, height) = part.dimensions();
    for y in (0..height).step_by(cell as usize) {
        for x in (0..width).step_by(cell as usize) {
            let (w, h) = (cell.min(width - x), cell.min(height - y));
            let mut sum = [0u32; 3];
            for (dx, dy) in (0..h).flat_map(|dy| (0..w).map(move |dx| (dx, dy))) {
                let p = part.get_pixel(x + dx, y + dy);
                for i in 0..3 {
                    sum[i] += u32::from(p[i]);
                }
            }
            let [r, g, b] = sum.map(|s| (s / (w * h)) as u8);
            for (dx, dy) in (0..h).flat_map(|dy| (0..w).map(move |dx| (dx, dy))) {
                out.put_pixel(x + dx, y + dy, image::Rgba([r, g, b, 255]));
            }
        }
    }
    out
}

/// Text annotations and step numbers, drawn by GDI so every installed font and script works.
fn draw_text(image: &mut RgbaImage, origin: (f32, f32), shape: &Shape) {
    let Some(&(x, y)) = shape.points.first() else {
        return;
    };
    let step = shape.tool == Tool::Step;
    let font = if step {
        let ratio = if shape.text.len() < 2 { 0.62 } else { 0.5 };
        shape.size_of(STEPS) * ratio
    } else {
        shape.size_of(FONTS)
    };
    let Some(mask) = crate::textmask::render(&shape.text, font.round() as i32, step) else {
        return;
    };
    let color = match step {
        true if light(shape.color) => [0; 3],
        true => [255; 3],
        false => shape.color,
    };
    let (mut left, mut top) = ((x - origin.0) as i64, (y - origin.1) as i64);
    if step {
        left -= i64::from(mask.width) / 2;
        top -= i64::from(mask.height) / 2;
    }
    for row in 0..mask.height {
        for column in 0..mask.width {
            let alpha = u32::from(mask.alpha[(row * mask.width + column) as usize]);
            let (tx, ty) = (left + i64::from(column), top + i64::from(row));
            if alpha == 0 || tx < 0 || ty < 0 {
                continue;
            }
            if let Some(under) = image.get_pixel_mut_checked(tx as u32, ty as u32) {
                for i in 0..3 {
                    let mixed = u32::from(color[i]) * alpha + u32::from(under[i]) * (255 - alpha);
                    under[i] = (mixed / 255) as u8;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn draws_shapes_text_and_mosaic() {
        use super::{Shape, Tool, render};
        let base = image::RgbaImage::from_fn(80, 80, |x, _| {
            let v = if x % 2 == 0 { 0 } else { 200 };
            image::Rgba([v, v, v, 255])
        });
        let shape = |tool, points: &[(f32, f32)]| Shape {
            tool,
            points: points.to_vec(),
            color: [255, 0, 0],
            size: 1,
            filled: true,
            text: "A".into(),
            scale: 1.0,
        };
        let filled = render(
            &base,
            (100.0, 100.0),
            &[shape(Tool::Rectangle, &[(110.0, 110.0), (130.0, 130.0)])],
        );
        assert_eq!(filled.get_pixel(20, 20).0, [255, 0, 0, 255]);
        assert_eq!(filled.get_pixel(60, 60), base.get_pixel(60, 60));
        let hidden = render(
            &base,
            (0.0, 0.0),
            &[shape(Tool::Mosaic, &[(20.0, 40.0), (60.0, 40.0)])],
        );
        assert_eq!(hidden.get_pixel(40, 40), hidden.get_pixel(41, 40));
        let written = render(&base, (0.0, 0.0), &[shape(Tool::Text, &[(5.0, 5.0)])]);
        assert!(written.pixels().any(|p| p[0] > 150 && p[1] < 60));
    }
}
