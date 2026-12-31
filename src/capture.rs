//! The full-screen overlay: screenshot selection and annotation, colour picker and ruler.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;

use crate::annotate::{self, Shape, Tool};
use crate::colortools;
use crate::screen::{self, Area, Shot, Windows};

#[path = "capture_view.rs"]
mod view;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    Screenshot,
    /// A screenshot overlay that reads the codes as soon as a region is chosen.
    Qr,
    Ocr,
    Table,
    /// Chooses the region to record.
    Record,
    Color,
    Ruler,
    /// An image in an ordinary window, for annotating.
    Edit,
}

impl Mode {
    /// Whether the overlay selects a region to take.
    fn shooting(self) -> bool {
        matches!(
            self,
            Mode::Screenshot | Mode::Qr | Mode::Ocr | Mode::Table | Mode::Record
        )
    }
}

#[derive(Default)]
struct Active(Option<AnyWindowHandle>);
impl Global for Active {}

/// Freezes the screen and opens the overlay; `preset` (screen pixels) opens it already selected.
pub fn start(mode: Mode, preset: Option<Area>, cx: &mut App) {
    if let Some(open) = cx.default_global::<Active>().0
        && open.update(cx, |_, _, _| ()).is_ok()
    {
        return;
    }
    // Taken before the overlay exists, so it isn't part of either.
    let windows = Windows::snapshot();
    let Some(shot) = screen::capture(screen::virtual_screen()) else {
        crate::toast::show("截图失败：无法读取屏幕", cx);
        return;
    };
    let area = shot.area;
    let options = WindowOptions {
        titlebar: None,
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.), px(0.)),
            size(px(800.), px(600.)),
        ))),
        kind: WindowKind::PopUp,
        focus: true,
        is_resizable: false,
        is_minimizable: false,
        ..Default::default()
    };
    let opened = gpui_kit::open_window(options, cx, move |window, cx| {
        crate::win::make_tool_window(window);
        crate::win::cover(window, area);
        let view = cx.new(|cx| Overlay::new(mode, shot, windows, preset, window, cx));
        view.read(cx).focus.clone().focus(window, cx);
        view
    });
    cx.spawn(async move |cx| {
        if let Ok(window) = opened.await {
            cx.update(|cx| cx.default_global::<Active>().0 = Some(window.0));
        }
    })
    .detach();
}

/// The screenshot hotkeys and commands: `id` as in the launcher and tray.
pub fn run(id: &str, cx: &mut App) {
    let settings = screen::settings();
    match id {
        "screenshot" => start(Mode::Screenshot, None, cx),
        "color-picker" => start(Mode::Color, None, cx),
        "ruler" => start(Mode::Ruler, None, cx),
        "qr" => start(Mode::Qr, None, cx),
        "ocr" => start(Mode::Ocr, None, cx),
        "table" => start(Mode::Table, None, cx),
        // The same hotkey ends a recording.
        "record" if crate::record::session::active(cx) => crate::record::session::stop(cx),
        "record" => start(Mode::Record, None, cx),
        "qrscreen" => crate::qrview::scan_screen(cx),
        "qrgen" => crate::qrview::generate(cx),
        "full-screen" => start(Mode::Screenshot, Some(screen::monitor().0), cx),
        "active-window" => start(Mode::Screenshot, screen::foreground(), cx),
        "last-region" => {
            let last = settings.last_region.filter(|r| r[2] > 1 && r[3] > 1);
            let area = last.map(|[x, y, w, h]| Area { x, y, w, h });
            start(Mode::Screenshot, area, cx);
        }
        _ => {
            let seconds = match id {
                "delay-3" => 3,
                "delay-5" => 5,
                "delay-10" => 10,
                _ => settings.capture_delay.clamp(1, 60),
            };
            delayed(seconds, cx);
        }
    }
}

/// Counts down in toasts, so menus and hover states can be opened first.
fn delayed(seconds: u32, cx: &mut App) {
    cx.spawn(async move |cx| {
        for left in (1..=seconds).rev() {
            cx.update(|cx| crate::toast::show(format!("{left} 秒后截图"), cx));
            cx.background_executor()
                .timer(std::time::Duration::from_secs(1))
                .await;
        }
        cx.update(crate::toast::close);
        cx.background_executor()
            .timer(std::time::Duration::from_millis(200))
            .await;
        cx.update(|cx| start(Mode::Screenshot, None, cx));
    })
    .detach();
}

#[derive(Clone, Copy)]
enum Drag {
    None,
    /// Waiting to see whether this is a click on a window or a dragged rectangle.
    Select((f32, f32)),
    Move((f32, f32), Area),
    /// Which edges follow the mouse: left, top, right, bottom.
    Resize([bool; 4], Area),
    Draw,
    MoveShape((f32, f32)),
}

/// Receives the annotated image when the editor's 完成 is chosen.
pub type Done = Box<dyn FnOnce(image::RgbaImage, &mut App)>;

struct Overlay {
    mode: Mode,
    done: Option<Done>,
    /// Where the image starts in the window, in logical pixels.
    origin: Rc<Cell<(f32, f32)>>,
    /// The editor records its image in the history only once.
    kept: bool,
    shot: Arc<Shot>,
    windows: Windows,
    backdrop: Arc<RenderImage>,
    focus: FocusHandle,
    scale: f32,
    /// Mouse position in image pixels.
    mouse: (f32, f32),
    selection: Option<Area>,
    hover: Option<Area>,
    drag: Drag,
    tool: Option<Tool>,
    shapes: Vec<Shape>,
    undone: Vec<Vec<Shape>>,
    history: Vec<Vec<Shape>>,
    picked: Option<usize>,
    preview: Option<(Area, Arc<RenderImage>)>,
    stale: bool,
    color: usize,
    size: usize,
    filled: bool,
    format: u8,
    ratio: String,
    size_panel: bool,
    record_panel: bool,
    color_panel: bool,
    color_input: Option<(Entity<InputState>, Subscription)>,
    size_input: Entity<InputState>,
    loupe: Option<Arc<RenderImage>>,
    text: Option<((f32, f32), Entity<InputState>, Subscription)>,
}

fn render_image(mut image: image::RgbaImage) -> Arc<RenderImage> {
    // GPUI takes BGRA.
    for pixel in image.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Arc::new(RenderImage::new(vec![image::Frame::new(image)]))
}

impl Overlay {
    fn new(
        mode: Mode,
        shot: Shot,
        windows: Windows,
        preset: Option<Area>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let settings = screen::settings();
        let whole = Area {
            x: 0,
            y: 0,
            ..shot.area
        };
        let selection = preset.and_then(|a| {
            Area {
                x: a.x - shot.area.x,
                y: a.y - shot.area.y,
                ..a
            }
            .intersect(whole)
        });
        let size_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("如 800x600，回车应用"));
        cx.subscribe_in(&size_input, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.apply_size(window, cx);
            }
        })
        .detach();
        let full = shot.crop(whole).unwrap_or_default();
        let (x, y) = screen::cursor();
        Self {
            mode,
            done: None,
            origin: Rc::default(),
            kept: false,
            backdrop: render_image(full),
            mouse: ((x - shot.area.x) as f32, (y - shot.area.y) as f32),
            shot: Arc::new(shot),
            windows,
            focus: cx.focus_handle(),
            scale: window.scale_factor(),
            selection,
            hover: None,
            drag: Drag::None,
            tool: None,
            shapes: Vec::new(),
            undone: Vec::new(),
            history: Vec::new(),
            picked: None,
            preview: None,
            stale: false,
            color: (settings.pen_color as usize).min(annotate::PALETTE.len()),
            size: (settings.pen_size as usize).min(2),
            filled: settings.fill_shapes,
            format: settings.color_format.min(2),
            ratio: settings.selection_ratio,
            size_panel: false,
            record_panel: false,
            color_panel: false,
            color_input: None,
            size_input,
            loupe: None,
            text: None,
        }
    }

    fn whole(&self) -> Area {
        Area {
            x: 0,
            y: 0,
            ..self.shot.area
        }
    }

    fn pen(&self) -> colortools::Rgb {
        annotate::PALETTE
            .get(self.color)
            .copied()
            .unwrap_or_else(|| {
                colortools::parse(&screen::settings().custom_color).unwrap_or([255, 105, 180])
            })
    }

    fn save_pen(&self) {
        let (color, size, filled) = (self.color as u32, self.size as u32, self.filled);
        let _ = screen::update(|s| {
            s.pen_color = color;
            s.pen_size = size;
            s.fill_shapes = filled;
        });
    }

    /// What Enter and a double click do.
    fn confirm(&self) -> Finish {
        if self.mode == Mode::Record {
            Finish::Record
        } else {
            Finish::Copy
        }
    }

    fn cycle_format(&mut self) {
        self.format = (self.format + 1) % 3;
        let format = self.format;
        let _ = screen::update(|s| s.color_format = format);
    }

    /// Takes a new custom colour and draws with it.
    fn set_custom(&mut self, color: colortools::Rgb, cx: &mut Context<Self>) {
        let [r, g, b] = color;
        let text = format!("#{r:02X}{g:02X}{b:02X}");
        let _ = screen::update(|s| s.custom_color = text);
        self.color = annotate::PALETTE.len();
        self.color_panel = false;
        self.save_pen();
        cx.notify();
    }

    fn open_colors(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.color_panel = !self.color_panel;
        if self.color_panel && self.color_input.is_none() {
            let current = screen::settings().custom_color;
            let input = cx.new(|cx| InputState::new(window, cx).default_value(current));
            let entered = cx.subscribe_in(&input, window, |this, input, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. })
                    && let Some(color) = colortools::parse(input.read(cx).value().as_ref())
                {
                    this.set_custom(color, cx);
                    this.focus.clone().focus(window, cx);
                }
            });
            self.color_input = Some((input, entered));
        }
        cx.notify();
    }

    /// Call before changing the shapes.
    fn remember(&mut self) {
        self.history.push(self.shapes.clone());
        self.undone.clear();
        self.stale = true;
    }

    fn step_back(&mut self, redo: bool) {
        let (from, to) = if redo {
            (&mut self.undone, &mut self.history)
        } else {
            (&mut self.history, &mut self.undone)
        };
        if let Some(shapes) = from.pop() {
            to.push(std::mem::replace(&mut self.shapes, shapes));
            self.picked = None;
            self.stale = true;
        }
    }

    /// The hovered window or control, in image pixels.
    fn window_under(&self, (x, y): (f32, f32)) -> Area {
        let origin = self.shot.area;
        self.windows
            .hit(x as i32 + origin.x, y as i32 + origin.y)
            .and_then(|a| {
                Area {
                    x: a.x - origin.x,
                    y: a.y - origin.y,
                    ..a
                }
                .intersect(self.whole())
            })
            .unwrap_or_else(|| self.whole())
    }

    /// width / height, when a ratio is locked.
    fn aspect(&self) -> Option<f32> {
        let (w, h) = self.ratio.split_once(':')?;
        let ratio = w.parse::<f32>().ok()? / h.parse::<f32>().ok()?;
        (ratio.is_finite() && ratio > 0.0).then_some(ratio)
    }

    fn drawn(&self, start: (f32, f32), end: (f32, f32)) -> Area {
        let (mut x, mut y) = end;
        if let Some(ratio) = self.aspect() {
            let (dx, dy) = (x - start.0, y - start.1);
            let width = dx.abs().max(dy.abs() * ratio);
            x = start.0 + width.copysign(dx);
            y = start.1 + (width / ratio).copysign(dy);
        }
        Area::from_corners(
            (start.0 as i32, start.1 as i32),
            (x.round() as i32, y.round() as i32),
        )
    }

    fn apply_size(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.size_input.read(cx).value().to_string();
        let mut numbers = text
            .split(|c: char| !c.is_ascii_digit())
            .filter_map(|n| n.parse::<i32>().ok());
        let (Some(w), Some(h)) = (numbers.next(), numbers.next()) else {
            return;
        };
        let whole = self.whole();
        let (w, h) = (w.clamp(1, whole.w), h.clamp(1, whole.h));
        let at = self
            .selection
            .map_or((self.mouse.0 as i32, self.mouse.1 as i32), |s| (s.x, s.y));
        self.selection = Some(Area {
            x: at.0.clamp(0, whole.w - w),
            y: at.1.clamp(0, whole.h - h),
            w,
            h,
        });
        self.size_panel = false;
        self.stale = true;
        self.focus.clone().focus(window, cx);
        cx.notify();
    }
}

fn nudge_cursor(dx: i32, dy: i32) {
    use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, SetCursorPos};
    let mut at = Default::default();
    // SAFETY: `at` is a valid POINT for the call to fill.
    unsafe {
        if GetCursorPos(&mut at).is_ok() {
            let _ = SetCursorPos(at.x + dx, at.y + dy);
        }
    }
}

/// Which edges of `area` the point is on.
fn edges(area: Area, (x, y): (f32, f32), reach: f32) -> [bool; 4] {
    let (l, t) = (area.x as f32, area.y as f32);
    let (r, b) = (l + area.w as f32, t + area.h as f32);
    let within = x >= l - reach && x <= r + reach && y >= t - reach && y <= b + reach;
    let near = |a: f32, b: f32| within && (a - b).abs() <= reach;
    [near(x, l), near(y, t), near(x, r), near(y, b)]
}

impl Overlay {
    fn pixel(&self, position: Point<Pixels>) -> (f32, f32) {
        let whole = self.whole();
        let (x, y) = self.origin.get();
        (
            ((f32::from(position.x) - x) * self.scale).clamp(0.0, whole.w as f32),
            ((f32::from(position.y) - y) * self.scale).clamp(0.0, whole.h as f32),
        )
    }

    /// A right click steps back once: text and panels, then the selection, then the overlay.
    pub(crate) fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        if self.text.take().is_some() || self.size_panel || self.color_panel || self.record_panel {
            self.size_panel = false;
            self.color_panel = false;
            self.record_panel = false;
            self.focus.clone().focus(window, cx);
        } else if self.mode == Mode::Edit {
            // The editor keeps its work; Esc closes it.
            self.tool = None;
        } else if self.selection.is_some() && !matches!(self.mode, Mode::Color | Mode::Ruler) {
            self.selection = None;
            self.drag = Drag::None;
            self.tool = None;
            self.picked = None;
            self.shapes.clear();
            self.history.clear();
            self.undone.clear();
            self.preview = None;
            self.stale = true;
        } else {
            window.remove_window();
        }
    }

    fn down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.pixel(event.position);
        self.mouse = at;
        self.commit_text(cx);
        self.focus.clone().focus(window, cx);
        match self.mode {
            Mode::Color => return self.pick_color(window, cx),
            Mode::Ruler => self.selection = None,
            Mode::Screenshot | Mode::Qr | Mode::Ocr | Mode::Table | Mode::Record => {}
            Mode::Edit => {
                cx.notify();
                match self.tool {
                    Some(Tool::Select) => self.pick_shape(at),
                    Some(tool) => self.begin(tool, at, window, cx),
                    None => {}
                }
                return;
            }
        }
        cx.notify();
        let Some(selection) = self.selection else {
            self.drag = Drag::Select(at);
            return;
        };
        if event.click_count >= 2 && self.tool.is_none() {
            let how = self.confirm();
            return self.finish(how, window, cx);
        }
        let handles = edges(selection, at, 6.0 * self.scale);
        let inside = selection.contains(at.0 as i32, at.1 as i32);
        match self.tool {
            _ if handles.contains(&true) => self.drag = Drag::Resize(handles, selection),
            Some(Tool::Select) => self.pick_shape(at),
            Some(tool) if inside => self.begin(tool, at, window, cx),
            None if inside => self.drag = Drag::Move(at, selection),
            _ => {
                self.selection = None;
                self.drag = Drag::Select(at);
            }
        }
    }

    fn pick_shape(&mut self, at: (f32, f32)) {
        self.picked = self.shapes.iter().rposition(|s| s.hit(at.0, at.1));
        if self.picked.is_some() {
            self.remember();
            self.drag = Drag::MoveShape(at);
        }
    }

    fn begin(&mut self, tool: Tool, at: (f32, f32), window: &mut Window, cx: &mut Context<Self>) {
        if tool == Tool::Text {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("输入文字，回车确定"));
            let enter = cx.subscribe_in(&input, window, |this, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.commit_text(cx);
                    this.focus.clone().focus(window, cx);
                }
            });
            // The mouse press that got here would otherwise take the focus back.
            let field = input.clone();
            window.defer(cx, move |window, cx| {
                field.update(cx, |field, cx| field.focus(window, cx));
            });
            self.text = Some((at, input, enter));
            return;
        }
        let number = self.shapes.iter().filter(|s| s.tool == Tool::Step).count() + 1;
        self.remember();
        self.shapes.push(Shape {
            tool,
            points: vec![at],
            color: self.pen(),
            size: self.size,
            filled: self.filled,
            text: number.to_string(),
            scale: self.scale,
        });
        if tool != Tool::Step {
            self.drag = Drag::Draw;
        }
    }

    fn commit_text(&mut self, cx: &mut Context<Self>) {
        let Some((at, input, _)) = self.text.take() else {
            return;
        };
        let text = input.read(cx).value().to_string();
        if !text.trim().is_empty() {
            self.remember();
            self.shapes.push(Shape {
                tool: Tool::Text,
                points: vec![at],
                color: self.pen(),
                size: self.size,
                filled: false,
                text,
                scale: self.scale,
            });
        }
        cx.notify();
    }

    fn moved(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let at = self.pixel(event.position);
        self.mouse = at;
        cx.notify();
        if event.pressed_button.is_none() {
            self.hover =
                (self.selection.is_none() && self.mode.shooting()).then(|| self.window_under(at));
            return;
        }
        let whole = self.whole();
        match self.drag {
            Drag::None => {}
            Drag::Select(start) => {
                if (at.0 - start.0).abs() + (at.1 - start.1).abs() > 4.0 {
                    self.selection = Some(self.drawn(start, at));
                    self.stale = true;
                }
            }
            Drag::Move(start, from) => {
                let x = from.x + (at.0 - start.0) as i32;
                let y = from.y + (at.1 - start.1) as i32;
                self.selection = Some(Area {
                    x: x.clamp(0, whole.w - from.w),
                    y: y.clamp(0, whole.h - from.h),
                    ..from
                });
                self.stale = true;
            }
            Drag::Resize([left, top, right, bottom], from) => {
                let (x, y) = (at.0 as i32, at.1 as i32);
                let a = (if left { x } else { from.x }, if top { y } else { from.y });
                let b = (
                    if right { x } else { from.x + from.w },
                    if bottom { y } else { from.y + from.h },
                );
                self.selection = Some(Area::from_corners(a, b));
                self.stale = true;
            }
            Drag::Draw => {
                let shift = event.modifiers.shift;
                if let Some(shape) = self.shapes.last_mut() {
                    drag_shape(shape, at, shift);
                    self.stale = true;
                }
            }
            Drag::MoveShape(last) => {
                if let Some(shape) = self.picked.and_then(|i| self.shapes.get_mut(i)) {
                    shape.translate(at.0 - last.0, at.1 - last.1);
                    self.drag = Drag::MoveShape(at);
                    self.stale = true;
                }
            }
        }
    }

    fn up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Drag::Select(start) = self.drag {
            // A click without a drag takes the window under the cursor.
            if self.selection.is_none() && self.mode.shooting() {
                self.selection = Some(self.window_under(start));
                self.stale = true;
            }
            self.hover = None;
        }
        if self.selection.is_some_and(|s| s.w < 2 || s.h < 2) {
            self.selection = None;
        }
        self.drag = Drag::None;
        let at_once = match self.mode {
            Mode::Qr => Some(Finish::Qr),
            Mode::Ocr => Some(Finish::Ocr),
            Mode::Table => Some(Finish::Table),
            _ => None,
        };
        if let Some(how) = at_once
            && self.selection.is_some()
        {
            self.finish(how, window, cx);
        }
        cx.notify();
    }

    fn pick_color(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(color) = self.shot.color(self.mouse.0 as i32, self.mouse.1 as i32) else {
            return;
        };
        let text = colortools::format(color, self.format);
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        if screen::add_color(color).is_err() {
            crate::diag::error("capture", "color-history", crate::diag::Cause::OTHER);
        }
        window.remove_window();
        crate::toast::show(format!("已复制 {text}"), cx);
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let control = event.keystroke.modifiers.control;
        // Typing goes to the text or size box.
        if !self.focus.is_focused(window) {
            if key == "escape" {
                self.text = None;
                self.size_panel = false;
                self.color_panel = false;
                self.focus.clone().focus(window, cx);
                cx.notify();
            }
            return;
        }
        let shooting = self.mode.shooting();
        if self.mode == Mode::Edit {
            let handled = match key {
                "escape" if self.tool.is_some() => {
                    self.tool = None;
                    true
                }
                "escape" => {
                    if self.done.is_some() {
                        window.remove_window();
                    }
                    true
                }
                "enter" if self.done.is_some() => {
                    self.finish(Finish::Done, window, cx);
                    true
                }
                "c" if control && self.done.is_none() => {
                    self.finish(Finish::Copy, window, cx);
                    true
                }
                "s" if control => {
                    if self.done.is_none() {
                        self.finish(Finish::Save, window, cx);
                    }
                    true
                }
                _ => false,
            };
            if handled {
                cx.notify();
                return;
            }
        }
        let record = self.mode == Mode::Record;
        let dragging = !matches!(self.drag, Drag::None);
        match key {
            "o" if shooting && !record && self.selection.is_some() => {
                self.finish(Finish::Ocr, window, cx)
            }
            "q" if shooting && !record && self.selection.is_some() => {
                self.finish(Finish::Qr, window, cx)
            }
            "left" | "right" | "up" | "down" if !dragging => {
                let (dx, dy) = match key {
                    "left" => (-1, 0),
                    "right" => (1, 0),
                    "up" => (0, -1),
                    _ => (0, 1),
                };
                match self.selection {
                    Some(a) if shooting => {
                        let whole = self.whole();
                        self.selection = Some(Area {
                            x: (a.x + dx).clamp(0, (whole.w - a.w).max(0)),
                            y: (a.y + dy).clamp(0, (whole.h - a.h).max(0)),
                            ..a
                        });
                        self.stale = true;
                    }
                    _ => nudge_cursor(dx, dy),
                }
            }
            "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9"
                if !control
                    && shooting
                    && !dragging
                    && self.selection.is_some()
                    && self.tool.is_none() =>
            {
                self.size_panel = true;
                let digit = key.to_string();
                self.size_input.update(cx, |input, cx| {
                    input.set_value(digit, window, cx);
                    input.focus(window, cx);
                });
                // The key itself must not be typed a second time.
                window.prevent_default();
            }
            "space" if self.mode == Mode::Color => self.cycle_format(),
            "enter" if self.mode == Mode::Color => self.pick_color(window, cx),
            "escape" => window.remove_window(),
            "tab" if self.mode != Mode::Ruler => self.cycle_format(),
            "c" if self.mode == Mode::Ruler => {
                if let Some(s) = self.selection {
                    let text = format!("{} × {}", s.w, s.h);
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                    window.remove_window();
                    crate::toast::show(format!("已复制 {text}"), cx);
                }
            }
            "c" if self.selection.is_none() => self.pick_color(window, cx),
            "f" if shooting && self.selection.is_none() => {
                self.selection = Some(self.whole());
                self.stale = true;
            }
            "w" if shooting && self.selection.is_none() => {
                self.selection = Some(self.window_under(self.mouse));
                self.stale = true;
            }
            "r" if shooting && self.selection.is_none() => {
                let origin = self.shot.area;
                self.selection = screen::settings().last_region.and_then(|[x, y, w, h]| {
                    Area {
                        x: x - origin.x,
                        y: y - origin.y,
                        w,
                        h,
                    }
                    .intersect(self.whole())
                });
                self.stale = true;
            }
            "enter" if self.selection.is_some() && shooting => {
                let how = self.confirm();
                self.finish(how, window, cx)
            }
            "s" if control && !record => self.finish(Finish::Save, window, cx),
            "z" if control => self.step_back(event.keystroke.modifiers.shift),
            "y" if control => self.step_back(true),
            "delete" | "backspace" => {
                if let Some(i) = self.picked.take().filter(|i| *i < self.shapes.len()) {
                    self.remember();
                    self.shapes.remove(i);
                }
            }
            _ => {}
        }
        cx.notify();
    }
}

fn drag_shape(shape: &mut Shape, at: (f32, f32), shift: bool) {
    let Some(&start) = shape.points.first() else {
        return;
    };
    let (dx, dy) = (at.0 - start.0, at.1 - start.1);
    let end = match shape.tool {
        Tool::Rectangle | Tool::Ellipse if shift => {
            let side = dx.abs().max(dy.abs());
            (start.0 + side.copysign(dx), start.1 + side.copysign(dy))
        }
        Tool::Line | Tool::Arrow if shift => {
            // Snap to 45°.
            let step = std::f32::consts::FRAC_PI_4;
            let angle = (dy.atan2(dx) / step).round() * step;
            let length = dx.hypot(dy);
            (
                start.0 + angle.cos() * length,
                start.1 + angle.sin() * length,
            )
        }
        Tool::Pen | Tool::Highlighter | Tool::Mosaic | Tool::Blur => {
            shape.points.push(at);
            return;
        }
        _ => at,
    };
    shape.points.truncate(1);
    shape.points.push(end);
}

#[derive(Clone, Copy, PartialEq)]
pub enum Finish {
    Copy,
    Save,
    Pin,
    Scroll,
    Record,
    Table,
    Ocr,
    Qr,
    Done,
}

impl Overlay {
    fn finish(&mut self, how: Finish, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_text(cx);
        let Some(selection) = self.selection else {
            return;
        };
        let Some(crop) = self.shot.crop(selection) else {
            return;
        };
        if how == Finish::Scroll {
            if selection.w < 16 || selection.h < 16 {
                crate::toast::show("选区太小，长截图需要至少 16×16 像素", cx);
                return;
            }
            let region = Area {
                x: selection.x + self.shot.area.x,
                y: selection.y + self.shot.area.y,
                ..selection
            };
            let scale = window.scale_factor();
            window.remove_window();
            cx.defer(move |cx| crate::scroll::start(region, scale, cx));
            return;
        }
        if how == Finish::Record {
            let region = Area {
                x: selection.x + self.shot.area.x,
                y: selection.y + self.shot.area.y,
                ..selection
            };
            let scale = window.scale_factor();
            window.remove_window();
            let _ =
                screen::update(|s| s.last_region = Some([region.x, region.y, region.w, region.h]));
            cx.defer(move |cx| crate::record::session::start(region, scale, cx));
            return;
        }
        let origin = (selection.x as f32, selection.y as f32);
        let image = annotate::render(&crop, origin, &self.shapes);
        let Some(png) = screen::png(&image) else {
            return;
        };
        // Screen pixels, remembered for 上次区域.
        let region = Area {
            x: selection.x + self.shot.area.x,
            y: selection.y + self.shot.area.y,
            ..selection
        };
        let editing = self.mode == Mode::Edit;
        if !editing {
            let _ =
                screen::update(|s| s.last_region = Some([region.x, region.y, region.w, region.h]));
        }
        if how == Finish::Done {
            if let Some(done) = self.done.take() {
                window.remove_window();
                cx.defer(move |cx| done(image, cx));
            }
            return;
        }
        match how {
            Finish::Table => {
                cx.defer(move |cx| crate::ocrview::recognize_table(image, cx));
            }
            Finish::Ocr => {
                cx.defer(move |cx| crate::ocrview::recognize(image, cx));
            }
            Finish::Qr => {
                cx.defer(move |cx| crate::qrview::recognize(image, true, cx));
            }
            Finish::Copy => {
                copy(png.clone(), window, cx);
            }
            Finish::Save => save(png.clone(), cx),
            Finish::Pin => crate::pin::open(image, (!editing).then_some(region), cx),
            Finish::Scroll | Finish::Record | Finish::Done => {}
        }
        if !editing {
            window.remove_window();
        } else if !matches!(how, Finish::Copy | Finish::Save)
            || std::mem::replace(&mut self.kept, true)
        {
            return;
        }
        keep(png, cx);
    }
}

/// Puts a screenshot on the clipboard and says whether that worked.
fn copy(png: Vec<u8>, window: &Window, cx: &mut App) {
    let put = crate::clipwin::Put {
        image: Some(png),
        ..Default::default()
    };
    let copied = crate::win::handle(window).is_some_and(|owner| crate::clipwin::write(owner, put));
    let message = if copied {
        "截图已复制"
    } else {
        "复制失败：剪贴板被占用"
    };
    crate::toast::show(message, cx);
}

/// Adds a screenshot to the history.
fn keep(png: Vec<u8>, cx: &App) {
    cx.background_executor()
        .spawn(async move {
            match screen::keep(&png) {
                Ok(_) => crate::diag::ok("capture", "history"),
                Err(_) => crate::diag::error("capture", "history", crate::diag::Cause::OTHER),
            }
        })
        .detach();
}

/// A finished long screenshot: copied and recorded like any other, then opened for annotating.
pub fn copy_and_edit(image: image::RgbaImage, window: &Window, cx: &mut App) {
    let png = screen::png(&image);
    let recorded = png.is_some();
    if let Some(png) = png {
        copy(png.clone(), window, cx);
        keep(png, cx);
    }
    cx.defer(move |cx| open_editor(image, None, recorded, cx).detach());
}

/// Opens `image` for annotating; with `done` the result is handed back instead of saved or copied.
pub fn edit(
    image: image::RgbaImage,
    done: Option<Done>,
    cx: &mut App,
) -> Task<Option<AnyWindowHandle>> {
    open_editor(image, done, false, cx)
}

/// `kept` says the image is already in the history.
fn open_editor(
    image: image::RgbaImage,
    done: Option<Done>,
    kept: bool,
    cx: &mut App,
) -> Task<Option<AnyWindowHandle>> {
    let (w, h) = (image.width() as i32, image.height() as i32);
    let title = match done {
        Some(_) => "标注贴图".to_string(),
        None => format!("编辑图片 - {w} × {h}"),
    };
    let mut pixels = image.into_raw();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let area = Area { x: 0, y: 0, w, h };
    let shot = Shot { area, pixels };
    let limit = cx.primary_display().map(|d| d.bounds().size);
    let fit = |wanted: f32, most: Option<Pixels>, least: f32| {
        wanted
            .min(most.map_or(wanted, |m| f32::from(m) * 0.9))
            .max(least)
    };
    let width = fit(w as f32 + 60., limit.map(|s| s.width), 640.);
    let height = fit(h as f32 + 160., limit.map(|s| s.height), 420.);
    let options = WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            ..Default::default()
        }),
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(width), px(height)),
            cx,
        ))),
        ..Default::default()
    };
    let windows = Windows::snapshot();
    let opened = gpui_kit::open_window(options, cx, move |window, cx| {
        let view = cx.new(|cx| {
            let mut editor = Overlay::new(Mode::Edit, shot, windows, Some(area), window, cx);
            editor.kept = kept;
            editor.done = done;
            editor
        });
        view.read(cx).focus.clone().focus(window, cx);
        view
    });
    cx.spawn(async move |_| match opened.await {
        Ok(window) => Some(window.0),
        Err(_) => {
            crate::diag::error("capture", "open-editor", crate::diag::Cause::OTHER);
            None
        }
    })
}

/// The image in the format the file name asks for: JPEG, BMP, otherwise PNG.
fn encode_as(path: &std::path::Path, png: &[u8]) -> Result<Vec<u8>, String> {
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let format = match extension.as_str() {
        "jpg" | "jpeg" => image::ImageFormat::Jpeg,
        "bmp" => image::ImageFormat::Bmp,
        _ => return Ok(png.to_vec()),
    };
    let pixels = image::load_from_memory(png)
        .map_err(|e| e.to_string())?
        .into_rgb8();
    let mut out = std::io::Cursor::new(Vec::new());
    if format == image::ImageFormat::Jpeg {
        pixels.write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(
            &mut out, 95,
        ))
    } else {
        pixels.write_to(&mut out, format)
    }
    .map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

/// Asks where to save, starting in the folder used last time.
pub fn save(png: Vec<u8>, cx: &mut App) {
    let settings = screen::settings();
    let folder = match settings.save_folder.as_str() {
        folder if std::path::Path::new(folder).is_dir() => folder.into(),
        _ => screen::pictures_folder(),
    };
    let _ = std::fs::create_dir_all(&folder);
    let now = chrono::Local::now().naive_local();
    let name = format!(
        "{}.png",
        screen::file_name(&settings.file_name_template, now)
    );
    let picked = cx.prompt_for_new_path(&folder, Some(&name));
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(path))) = picked.await else {
            return;
        };
        let message = match encode_as(&path, &png)
            .and_then(|bytes| std::fs::write(&path, bytes).map_err(|e| e.to_string()))
        {
            Ok(()) => format!("已保存到 {}", path.display()),
            Err(e) => format!("保存失败：{e}"),
        };
        if let Some(parent) = path.parent() {
            let _ = screen::update(|s| s.save_folder = parent.display().to_string());
        }
        cx.update(|cx| crate::toast::show(&message, cx));
    })
    .detach();
}

#[cfg(test)]
mod save_tests {
    #[test]
    fn the_extension_picks_the_format() {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(2, 2)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let png = png.into_inner();
        let as_ = |name: &str| super::encode_as(name.as_ref(), &png).unwrap();
        assert_eq!(&as_("a.JPG")[..2], &[0xff, 0xd8]);
        assert_eq!(&as_("a.bmp")[..2], b"BM");
        assert_eq!(as_("a.png"), png);
    }
}
