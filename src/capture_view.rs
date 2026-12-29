//! Drawing of the capture overlay.

use gpui_kit::component::ActiveTheme;
use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::Input;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use super::{Finish, Mode, Overlay, render_image};
use crate::annotate::{self, Tool};
use crate::colortools;
use crate::screen::Area;

const ACCENT: u32 = 0x1e90ff;
const RATIOS: [&str; 6] = ["", "1:1", "4:3", "3:2", "16:9", "9:16"];
const TOOLS: [(Tool, &str, &str); 11] = [
    (Tool::Select, "↖", "选择、移动标注（Delete 删除）"),
    (Tool::Rectangle, "▭", "矩形（Shift 正方形）"),
    (Tool::Ellipse, "◯", "椭圆（Shift 正圆）"),
    (Tool::Line, "╱", "直线（Shift 45° 对齐）"),
    (Tool::Arrow, "↗", "箭头（Shift 45° 对齐）"),
    (Tool::Pen, "✎", "画笔"),
    (Tool::Highlighter, "▰", "荧光笔"),
    (Tool::Text, "T", "文字"),
    (Tool::Step, "①", "序号"),
    (Tool::Mosaic, "▦", "马赛克"),
    (Tool::Blur, "≈", "模糊"),
];
/// Cells across the magnifier (odd, so there is a centre pixel) and the size of one.
const CELLS: u32 = 17;
const CELL: u32 = 8;

fn place(x: f32, y: f32, w: f32, h: f32) -> Div {
    div().absolute().left(px(x)).top(px(y)).w(px(w)).h(px(h))
}

/// A dark box with one line of text.
fn tag(x: f32, y: f32, text: String) -> Div {
    div()
        .absolute()
        .left(px(x))
        .top(px(y))
        .px_2()
        .py_1()
        .bg(rgba(0x202020e6))
        .text_color(rgb(0xffffff))
        .text_sm()
        .whitespace_nowrap()
        .child(text)
}

/// A panel that keeps the mouse to itself.
fn panel() -> Div {
    div()
        .absolute()
        .flex()
        .items_center()
        .gap_1()
        .p_1()
        .rounded_md()
        .bg(rgb(0x2b2b2b))
        .text_color(rgb(0xffffff))
        .occlude()
        .cursor_default()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

fn button(id: impl Into<ElementId>, label: &str, tip: &str, selected: bool) -> Button {
    let button = Button::new(id)
        .label(label.to_string())
        .tooltip(tip.to_string())
        .small();
    if selected {
        button.primary()
    } else {
        button.ghost().text_color(rgb(0xffffff))
    }
}

impl Overlay {
    /// The annotated selection, redrawn only after a change.
    fn refresh_preview(&mut self, window: &mut Window) {
        if !std::mem::take(&mut self.stale) {
            return;
        }
        let next = self
            .selection
            .filter(|_| !self.shapes.is_empty())
            .and_then(|area| {
                let crop = self.shot.crop(area)?;
                let origin = (area.x as f32, area.y as f32);
                let image = annotate::render(&crop, origin, &self.shapes);
                Some((area, render_image(image)))
            });
        if let Some((_, old)) = std::mem::replace(&mut self.preview, next) {
            let _ = window.drop_image(old);
        }
    }

    /// Zoomed pixels beside the mouse, with its position and colour.
    fn magnifier(&mut self, window: &mut Window, width: f32, height: f32) -> Div {
        let (mx, my) = (self.mouse.0 as i32, self.mouse.1 as i32);
        let half = (CELLS / 2) as i32;
        // Sized for the monitor under the mouse, and built at that size to stay sharp.
        let monitor = crate::screen::scale_at(mx + self.shot.area.x, my + self.shot.area.y);
        let cell = (CELL as f32 * monitor).round().max(1.) as u32;
        let side = CELLS * cell;
        let zoom_by = monitor / self.scale;
        let zoomed = image::RgbaImage::from_fn(side, side, |x, y| {
            let (cx, cy) = ((x / cell) as i32 - half, (y / cell) as i32 - half);
            let [r, g, b] = self.shot.color(mx + cx, my + cy).unwrap_or([0; 3]);
            let edge = |v: u32| v.is_multiple_of(cell) || v % cell == cell - 1;
            if cx == 0 && cy == 0 && (edge(x) || edge(y)) {
                image::Rgba([0, 0, 0, 255])
            } else if cx == 0 || cy == 0 {
                // Tint the cross lines.
                let mix = |c: u8, t: u8| ((u16::from(c) * 4 + u16::from(t)) / 5) as u8;
                image::Rgba([mix(r, 30), mix(g, 144), mix(b, 255), 255])
            } else {
                image::Rgba([r, g, b, 255])
            }
        });
        let next = render_image(zoomed);
        if let Some(old) = self.loupe.replace(next.clone()) {
            let _ = window.drop_image(old);
        }
        let color = self.shot.color(mx, my).unwrap_or([0; 3]);
        let size = side as f32 / self.scale;
        let (x, y) = (self.mouse.0 / self.scale, self.mouse.1 / self.scale);
        let (near, far) = (20. * zoom_by, 70. * zoom_by);
        let left = if x + near + size > width {
            x - near - size
        } else {
            x + near
        };
        let top = if y + far + size > height {
            y - far - size
        } else {
            y + near
        };
        div()
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(size + 2.))
            .border_1()
            .border_color(rgb(0xffffff))
            .bg(rgba(0x202020e6))
            .text_color(rgb(0xffffff))
            .text_size(px(12. * zoom_by))
            .line_height(px(16. * zoom_by))
            .child(img(ImageSource::Render(next)).w(px(size)).h(px(size)))
            .child(div().px_1().child(format!("{mx}, {my}")))
            .child(div().px_1().child(colortools::format(color, self.format)))
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> Div {
        let editing = self.mode == Mode::Edit;
        let mut tools = panel().relative();
        for (i, (tool, label, tip)) in TOOLS.into_iter().enumerate() {
            let selected = self.tool == Some(tool);
            tools = tools.child(
                button(("tool", i), label, tip, selected).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.commit_text(cx);
                        this.tool = (this.tool != Some(tool)).then_some(tool);
                        this.picked = None;
                        cx.notify();
                    },
                )),
            );
        }
        let divider = || div().w_px().h_5().mx_1().bg(rgb(0x666666));
        if self.mode == Mode::Record {
            return self.record_bar(cx);
        }
        tools = tools
            .child(divider())
            .child(
                button("undo", "↶", "撤销 (Ctrl+Z)", false).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.commit_text(cx);
                        this.step_back(false);
                        cx.notify();
                    },
                )),
            )
            .child(
                button("redo", "↷", "重做 (Ctrl+Y)", false).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.step_back(true);
                        cx.notify();
                    },
                )),
            );
        if editing && self.done.is_some() {
            return tools
                .child(divider())
                .child(
                    button("close", "✕", "放弃 (Esc)", false)
                        .on_click(|_, window, _| window.remove_window()),
                )
                .child(button("done", "✓", "完成", true).on_click(
                    cx.listener(|this, _, window, cx| this.finish(Finish::Done, window, cx)),
                ));
        }
        tools
            .child(divider())
            .when(!editing, |tools| {
                tools.child(button("size", "⬚", "尺寸与比例", self.size_panel).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.size_panel = !this.size_panel;
                        cx.notify();
                    }),
                ))
            })
            .child(
                button("ocr", "文", "识别文字 (O)", false).on_click(
                    cx.listener(|this, _, window, cx| this.finish(Finish::Ocr, window, cx)),
                ),
            )
            .child(
                button("qr", "码", "识别二维码 (Q)", false).on_click(
                    cx.listener(|this, _, window, cx| this.finish(Finish::Qr, window, cx)),
                ),
            )
            .when(!editing, |tools| {
                tools.child(button("scroll", "⇕", "长截图", false).on_click(
                    cx.listener(|this, _, window, cx| this.finish(Finish::Scroll, window, cx)),
                ))
            })
            .child(
                button("pin", "📌", "贴到屏幕", false).on_click(
                    cx.listener(|this, _, window, cx| this.finish(Finish::Pin, window, cx)),
                ),
            )
            .child(
                button("save", "💾", "保存 (Ctrl+S)", false).on_click(
                    cx.listener(|this, _, window, cx| this.finish(Finish::Save, window, cx)),
                ),
            )
            .when(editing, |tools| {
                tools.child(button("copy", "复制", "复制 (Ctrl+C)", true).on_click(
                    cx.listener(|this, _, window, cx| this.finish(Finish::Copy, window, cx)),
                ))
            })
            .when(!editing, |tools| {
                tools
                    .child(
                        button("close", "✕", "退出 (Esc)", false)
                            .on_click(|_, window, _| window.remove_window()),
                    )
                    .child(button("copy", "✓", "复制 (Enter/双击)", true).on_click(
                        cx.listener(|this, _, window, cx| this.finish(Finish::Copy, window, cx)),
                    ))
            })
    }

    /// Line width, colour and fill for the drawing tool in use.
    fn options(&self, cx: &mut Context<Self>) -> Div {
        let mut row = panel().relative();
        for (i, label) in ["细", "中", "粗"].into_iter().enumerate() {
            row = row.child(
                button(("width", i), label, "粗细", self.size == i).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.size = i;
                        this.save_pen();
                        cx.notify();
                    },
                )),
            );
        }
        let custom = colortools::parse(&crate::screen::settings().custom_color);
        let custom = custom.unwrap_or([255, 105, 180]);
        for (i, [r, g, b]) in annotate::PALETTE.into_iter().chain([custom]).enumerate() {
            let value = u32::from_be_bytes([0, r, g, b]);
            row = row.child(
                div()
                    .id(("color", i))
                    .size_5()
                    .rounded_sm()
                    .bg(rgb(value))
                    .border_2()
                    .border_color(rgb(if self.color == i { ACCENT } else { 0x555555 }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.color = i;
                        this.save_pen();
                        cx.notify();
                    })),
            );
        }
        row = row.child(
            button("custom", "…", "自定义颜色", self.color_panel)
                .on_click(cx.listener(|this, _, window, cx| this.open_colors(window, cx))),
        );
        row.child(
            button("fill", "填充", "矩形、椭圆实心填充", self.filled).on_click(cx.listener(
                |this, _, _, cx| {
                    this.filled = !this.filled;
                    this.save_pen();
                    cx.notify();
                },
            )),
        )
    }

    fn color_box(&self, cx: &mut Context<Self>) -> Div {
        let mut row = panel().relative();
        let mut grid = div().w(px(192.)).flex().flex_wrap().gap_1();
        for (i, value) in CUSTOM_COLORS.into_iter().enumerate() {
            let [_, r, g, b] = value.to_be_bytes();
            grid = grid.child(
                div()
                    .id(("swatch", i))
                    .size_5()
                    .bg(rgb(value))
                    .border_1()
                    .border_color(rgb(0x555555))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_custom([r, g, b], cx))),
            );
        }
        row = row.child(grid);
        if let Some((input, _)) = &self.color_input {
            row = row.child("回车应用").child(
                div()
                    .w(px(100.))
                    .text_color(rgb(0x000000))
                    .child(Input::new(input).small()),
            );
        }
        row
    }

    /// The bar under a region about to be recorded.
    fn record_bar(&self, cx: &mut Context<Self>) -> Div {
        let record = crate::screen::settings().record;
        panel()
            .relative()
            .child(switch(
                cx,
                "audio",
                "🔊",
                "录制系统声音",
                record.system_audio,
                |r| r.system_audio = !r.system_audio,
            ))
            .child(switch(
                cx,
                "mic",
                "🎤",
                "录制麦克风",
                record.microphone,
                |r| r.microphone = !r.microphone,
            ))
            .child(
                button("options", "⚙", "录屏设置", self.record_panel).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.record_panel = !this.record_panel;
                        cx.notify();
                    },
                )),
            )
            .child(
                button(
                    "size",
                    "⬚",
                    "尺寸与比例（直接输入数字也可）",
                    self.size_panel,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.size_panel = !this.size_panel;
                    cx.notify();
                })),
            )
            .child(
                button("close", "✕", "退出 (Esc)", false)
                    .on_click(|_, window, _| window.remove_window()),
            )
            .child(
                button("start", "● 开始录制", "开始录制 (Enter / 双击)", true).on_click(
                    cx.listener(|this, _, window, cx| this.finish(Finish::Record, window, cx)),
                ),
            )
    }

    fn record_box(&self, cx: &mut Context<Self>) -> Div {
        let record = crate::screen::settings().record;
        let mut row = panel().relative().child("帧率");
        for (i, fps) in [15, 30, 60].into_iter().enumerate() {
            row = row.child(
                button(("fps", i), &fps.to_string(), "帧率", record.fps == fps).on_click(
                    cx.listener(move |_, _, _, cx| {
                        let _ = crate::screen::update(|s| s.record.fps = fps);
                        cx.notify();
                    }),
                ),
            );
        }
        row = row.child("画质");
        for (i, label) in ["低", "中", "高"].into_iter().enumerate() {
            row = row.child(
                button(("quality", i), label, "画质", record.quality as usize == i).on_click(
                    cx.listener(move |_, _, _, cx| {
                        let _ = crate::screen::update(|s| s.record.quality = i as u8);
                        cx.notify();
                    }),
                ),
            );
        }
        row.child(switch(
            cx,
            "cursor",
            "光标",
            "录制鼠标指针",
            record.show_cursor,
            |r| r.show_cursor = !r.show_cursor,
        ))
        .child(switch(
            cx,
            "clicks",
            "点击",
            "显示点击效果",
            record.click_effect,
            |r| r.click_effect = !r.click_effect,
        ))
        .child(switch(
            cx,
            "keys",
            "按键",
            "显示按键",
            record.show_keys,
            |r| r.show_keys = !r.show_keys,
        ))
        .child(switch(
            cx,
            "countdown",
            "倒计时",
            "开始前倒计时",
            record.countdown,
            |r| r.countdown = !r.countdown,
        ))
    }

    fn size_box(&self, cx: &mut Context<Self>) -> Div {
        let mut row = panel()
            .relative()
            .child("宽×高")
            .child(
                div()
                    .w(px(150.))
                    .text_color(rgb(0x000000))
                    .child(Input::new(&self.size_input).small()),
            )
            .child(
                button("apply", "应用", "应用尺寸", false)
                    .on_click(cx.listener(|this, _, window, cx| this.apply_size(window, cx))),
            );
        for (i, ratio) in RATIOS.into_iter().enumerate() {
            let label = if ratio.is_empty() { "自由" } else { ratio };
            row = row.child(
                button(("ratio", i), label, "锁定宽高比", self.ratio == ratio).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.ratio = ratio.to_string();
                        let value = this.ratio.clone();
                        let _ = crate::screen::update(|s| s.selection_ratio = value);
                        if let (Some(a), Some(aspect)) = (this.selection, this.aspect()) {
                            let h = ((a.w as f32 / aspect) as i32).clamp(1, this.whole().h - a.y);
                            let w = (h as f32 * aspect) as i32;
                            this.selection = Some(Area { w, h, ..a });
                            this.stale = true;
                        }
                        cx.notify();
                    }),
                ),
            );
        }
        row
    }
}

/// Offered for the custom colour; any other can be typed.
const CUSTOM_COLORS: [u32; 24] = [
    0xff69b4, 0xe91e63, 0x9c27b0, 0x673ab7, 0x3f51b5, 0x2196f3, 0x03a9f4, 0x00bcd4, 0x009688,
    0x4caf50, 0x8bc34a, 0xcddc39, 0xffeb3b, 0xffc107, 0xff9800, 0xff5722, 0x795548, 0x9e9e9e,
    0x607d8b, 0x800000, 0x000080, 0x006400, 0xc0c0c0, 0x444444,
];

/// A button for one of the recording switches.
fn switch(
    cx: &mut Context<Overlay>,
    id: &'static str,
    label: &str,
    tip: &str,
    on: bool,
    flip: fn(&mut crate::screen::RecordSettings),
) -> Button {
    button(id, label, tip, on).on_click(cx.listener(move |_, _, _, cx| {
        let _ = crate::screen::update(|s| flip(&mut s.record));
        cx.notify();
    }))
}

impl Overlay {
    /// The annotation window: toolbars above the image at one image pixel per screen pixel.
    fn editor(&mut self, cx: &mut Context<Self>) -> Div {
        let scale = self.scale;
        let whole = self.whole();
        let (width, height) = (whole.w as f32 / scale, whole.h as f32 / scale);
        let origin = self.origin.clone();
        let mut image = div()
            .relative()
            .flex_none()
            .w(px(width))
            .h(px(height))
            .cursor_crosshair()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::down))
            .child(
                canvas(
                    move |bounds, _, _| {
                        origin.set((bounds.origin.x.into(), bounds.origin.y.into()))
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(
                img(ImageSource::Render(self.backdrop.clone()))
                    .absolute()
                    .size_full(),
            );
        if let Some((_, preview)) = &self.preview {
            image = image.child(
                img(ImageSource::Render(preview.clone()))
                    .absolute()
                    .size_full(),
            );
        }
        if let Some(shape) = self.picked.and_then(|i| self.shapes.get(i)) {
            let (l, t, r, b) = shape.bounds();
            let frame = place(
                l / scale - 3.,
                t / scale - 3.,
                (r - l) / scale + 6.,
                (b - t) / scale + 6.,
            );
            image = image.child(frame.border_1().border_color(rgb(ACCENT)));
        }
        if let Some((at, input, _)) = &self.text {
            let field = panel()
                .left(px(at.0 / scale))
                .top(px(at.1 / scale))
                .w(px(220.))
                .text_color(rgb(0x000000))
                .child(Input::new(input).small());
            image = image.child(field);
        }
        let drawing = self.tool.is_some_and(|t| t != Tool::Select);
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x1e1e1e))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_mouse_move(cx.listener(|this, event, _, cx| this.moved(event, cx)))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.up(window, cx)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1p5()
                    .p_2()
                    .child(self.toolbar(cx))
                    .when(drawing, |bar| bar.child(self.options(cx))),
            )
            .child(
                div()
                    .id("canvas")
                    .flex_1()
                    .min_h_0()
                    .overflow_scroll()
                    .px_2()
                    .pb_2()
                    .child(image),
            )
    }
}

impl Render for Overlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.scale = window.scale_factor();
        self.refresh_preview(window);
        if self.mode == Mode::Edit {
            return self.editor(cx).into_any_element();
        }
        let scale = self.scale;
        let whole = self.whole();
        let (width, height) = (whole.w as f32 / scale, whole.h as f32 / scale);
        let logical = |a: Area| {
            let f = |v: i32| v as f32 / scale;
            (f(a.x), f(a.y), f(a.w), f(a.h))
        };

        // The monitor holding an image point, in this window's logical pixels.
        let origin = self.shot.area;
        let screen_at = |x: i32, y: i32| {
            let m = crate::screen::monitor_at(x + origin.x, y + origin.y).0;
            logical(Area {
                x: m.x - origin.x,
                y: m.y - origin.y,
                ..m
            })
        };

        let mut root = div()
            .size_full()
            .relative()
            .overflow_hidden()
            .cursor_crosshair()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::down))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, window, cx| this.back(window, cx)),
            )
            .on_mouse_move(cx.listener(|this, event, _, cx| this.moved(event, cx)))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.up(window, cx)),
            )
            .child(
                img(ImageSource::Render(self.backdrop.clone()))
                    .absolute()
                    .w(px(width))
                    .h(px(height)),
            );

        // This one window spans every monitor but is drawn at a single scaling, so the
        // controls are sized for the monitor they appear on.
        let at = self
            .selection
            .map_or((self.mouse.0 as i32, self.mouse.1 as i32), |area| {
                (area.x + area.w - 1, area.y + area.h - 1)
            });
        let zoom_by = crate::screen::scale_at(at.0 + origin.x, at.1 + origin.y) / scale;
        window.set_rem_size(cx.theme().font_size * zoom_by);

        let selection = self.selection;
        if self.mode != Mode::Color {
            let dim = rgba(0x00000070);
            match selection.map(logical) {
                None => root = root.child(place(0., 0., width, height).bg(dim)),
                Some((x, y, w, h)) => {
                    root = root
                        .child(place(0., 0., width, y).bg(dim))
                        .child(place(0., y + h, width, height - y - h).bg(dim))
                        .child(place(0., y, x, h).bg(dim))
                        .child(place(x + w, y, width - x - w, h).bg(dim));
                }
            }
        }
        if let Some((area, image)) = &self.preview {
            let (x, y, w, h) = logical(*area);
            root = root.child(
                img(ImageSource::Render(image.clone()))
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(w))
                    .h(px(h)),
            );
        }
        if let (None, Some(hover)) = (selection, self.hover) {
            let (x, y, w, h) = logical(hover);
            root = root.child(place(x, y, w, h).border_2().border_color(rgb(ACCENT)));
        }
        if let Some(area) = selection {
            let (x, y, w, h) = logical(area);
            let label = match self.ratio.as_str() {
                "" => format!("{} × {}", area.w, area.h),
                ratio => format!("{} × {}  · {ratio}", area.w, area.h),
            };
            root = root
                .child(
                    place(x - 1., y - 1., w + 2., h + 2.)
                        .border_1()
                        .border_color(rgb(ACCENT)),
                )
                .child(tag(
                    x,
                    if y >= 30. * zoom_by {
                        y - 28. * zoom_by
                    } else {
                        y + 4.
                    },
                    label,
                ));
            for (hx, hy) in [0., 0.5, 1.]
                .into_iter()
                .flat_map(|a| [0., 0.5, 1.].map(|b| (a, b)))
                .filter(|p| *p != (0.5, 0.5) && self.mode.shooting())
            {
                let handle = place(x + w * hx - 3.5, y + h * hy - 3.5, 7., 7.)
                    .bg(rgb(0xffffff))
                    .border_1()
                    .border_color(rgb(ACCENT));
                root = root.child(handle);
            }
        }
        if let Some(shape) = self.picked.and_then(|i| self.shapes.get(i)) {
            let (l, t, r, b) = shape.bounds();
            let frame = place(
                l / scale - 3.,
                t / scale - 3.,
                (r - l) / scale + 6.,
                (b - t) / scale + 6.,
            );
            root = root.child(frame.border_1().border_color(rgb(0xffffff)));
        }
        if let Some((at, input, _)) = &self.text {
            let field = panel()
                .left(px(at.0 / scale))
                .top(px(at.1 / scale))
                .w(px(220.))
                .text_color(rgb(0x000000))
                .child(Input::new(input).small());
            root = root.child(field);
        }

        let dragging = !matches!(self.drag, super::Drag::None | super::Drag::MoveShape(_));
        let zoom = !self.mode.shooting() || selection.is_none() || dragging;
        if zoom && !matches!(self.drag, super::Drag::Draw) {
            root = root.child(self.magnifier(window, width, height));
        }

        let hint = match (self.mode, selection) {
            (Mode::Color, _) => Some("单击复制颜色 · Tab 切换格式 · Esc 退出"),
            (Mode::Ruler, _) => Some("拖动测量 · C 复制尺寸 · Esc 退出"),
            (mode, None) if mode.shooting() => {
                Some("拖动选区或单击窗口 · F 全屏 · R 上次区域 · C 取色 · Esc 退出")
            }
            _ => None,
        };
        if let Some(hint) = hint {
            // On the screen the mouse is on, near its top.
            let (mx, my) = (self.mouse.0 / scale, self.mouse.1 / scale);
            let (sx, sy, sw, _) = screen_at(self.mouse.0 as i32, self.mouse.1 as i32);
            let top = sy + zoom_by * if my - sy < 80. * zoom_by { 80. } else { 12. };
            root = root.child(tag(
                (mx - 180. * zoom_by).clamp(sx, sx + (sw - 360. * zoom_by).max(0.)),
                top,
                hint.into(),
            ));
        }

        if let Some(area) = selection
            && self.mode.shooting()
            && !matches!(self.drag, super::Drag::Select(_))
        {
            let (x, y, w, h) = logical(area);
            // Right-aligned under the selection, else above it, else inside; always on
            // the monitor holding the selection's bottom-right corner.
            let (sx, sy, _, sh) = screen_at(area.x + area.w - 1, area.y + area.h - 1);
            let room = 90. * zoom_by;
            let top = if y + h + room <= sy + sh {
                y + h + 6.
            } else if y - room >= sy {
                y - room
            } else {
                (y + h - room).max(sy)
            };
            let right = (width - (x + w).max(sx + 560. * zoom_by)).max(0.);
            let drawing = self.tool.is_some_and(|t| t != Tool::Select);
            let bars = div()
                .absolute()
                .top(px(top))
                .right(px(right))
                .flex()
                .flex_col()
                .items_end()
                .gap_1()
                .child(self.toolbar(cx))
                .when(drawing, |bars| bars.child(self.options(cx)))
                .when(drawing && self.color_panel, |bars| {
                    bars.child(self.color_box(cx))
                })
                .when(self.mode == Mode::Record && self.record_panel, |bars| {
                    bars.child(self.record_box(cx))
                })
                .when(self.size_panel, |bars| bars.child(self.size_box(cx)));
            root = root.child(bars);
        }
        root.into_any_element()
    }
}
