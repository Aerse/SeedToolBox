//! Screenshots pinned on top of everything: drag to move, wheel to zoom, Ctrl+wheel for opacity.

use std::sync::Arc;

use gpui_kit::*;
use image::RgbaImage;

use crate::screen::{self, Area};
use crate::win::MenuEntry;

#[derive(Default)]
struct Pins(Vec<WindowHandle<Pin>>);
impl Global for Pins {}

struct Pin {
    image: Arc<RgbaImage>,
    view: Arc<RenderImage>,
    /// Where the window is, in physical screen pixels, border included.
    area: Area,
    zoom: f32,
    opacity: f32,
    through: bool,
    /// Mouse and window position at the start of a drag.
    drag: Option<((i32, i32), (i32, i32))>,
    focus: FocusHandle,
    editor: Option<AnyWindowHandle>,
}

fn texture(image: &RgbaImage) -> Arc<RenderImage> {
    // GPUI takes BGRA.
    let mut bgra = image.clone();
    for pixel in bgra.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Arc::new(RenderImage::new(vec![image::Frame::new(bgra)]))
}

/// Pins `image` where it was taken, or in the middle of the screen.
pub fn open(image: RgbaImage, region: Option<Area>, cx: &mut App) {
    let (w, h) = (image.width() as i32 + 2, image.height() as i32 + 2);
    let area = match region {
        Some(r) => Area {
            x: r.x - 1,
            y: r.y - 1,
            w,
            h,
        },
        None => {
            let work = screen::monitor().1;
            Area {
                x: work.x + (work.w - w) / 2,
                y: work.y + (work.h - h) / 2,
                w,
                h,
            }
        }
    };
    let options = WindowOptions {
        titlebar: None,
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.), px(0.)),
            size(px(200.), px(200.)),
        ))),
        kind: WindowKind::PopUp,
        focus: true,
        is_resizable: false,
        is_minimizable: false,
        ..Default::default()
    };
    let view = texture(&image);
    let opened = gpui_kit::open_window(options, cx, move |window, cx| {
        crate::win::make_tool_window(window);
        crate::win::cover(window, area);
        let pin = cx.new(|cx| Pin {
            image: Arc::new(image),
            view,
            area,
            zoom: 1.0,
            opacity: 1.0,
            through: false,
            drag: None,
            focus: cx.focus_handle(),
            editor: None,
        });
        pin.read(cx).focus.clone().focus(window, cx);
        pin
    });
    cx.spawn(async move |cx| {
        if let Ok((window, _)) = opened.await
            && let Some(window) = window.downcast::<Pin>()
        {
            cx.update(|cx| cx.default_global::<Pins>().0.push(window));
        }
    })
    .detach();
}

pub fn any(cx: &mut App) -> bool {
    !all(cx).is_empty()
}

/// The open pins; closed ones are forgotten.
fn all(cx: &mut App) -> Vec<WindowHandle<Pin>> {
    let mut pins = std::mem::take(&mut cx.default_global::<Pins>().0);
    pins.retain(|pin| pin.update(cx, |_, _, _| ()).is_ok());
    cx.default_global::<Pins>().0 = pins.clone();
    pins
}

pub fn close_all(cx: &mut App) {
    for pin in all(cx) {
        let _ = pin.update(cx, |_, window, _| window.remove_window());
    }
}

/// Makes every pin click-through, or all clickable again if any already is.
pub fn toggle_click_through(cx: &mut App) {
    let pins = all(cx);
    let enable = !pins.iter().any(|p| p.read(cx).is_ok_and(|pin| pin.through));
    for handle in &pins {
        let _ = handle.update(cx, |pin, window, cx| pin.set_through(enable, window, cx));
    }
    if enable && !pins.is_empty() {
        hint(cx);
    }
}

fn hint(cx: &mut App) {
    crate::toast::show(
        "贴图已开启鼠标穿透。用托盘菜单「恢复贴图点击」或贴图穿透快捷键恢复",
        cx,
    );
}

impl Pin {
    fn set_through(&mut self, through: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.through = through;
        crate::win::set_click_through(window, through);
        self.apply_opacity(window);
        cx.notify();
    }

    fn apply_opacity(&self, window: &Window) {
        crate::win::set_alpha(window, (self.opacity * 255.0).round() as u8);
    }

    fn set_zoom(&mut self, zoom: f32, window: &Window, cx: &mut Context<Self>) {
        self.zoom = zoom.clamp(0.1, 8.0);
        let w = (self.image.width() as f32 * self.zoom).round() as i32 + 2;
        let h = (self.image.height() as f32 * self.zoom).round() as i32 + 2;
        let a = self.area;
        // Around the centre.
        self.area = Area {
            x: a.x - (w - a.w) / 2,
            y: a.y - (h - a.h) / 2,
            w,
            h,
        };
        crate::win::cover(window, self.area);
        cx.notify();
    }

    fn png(&self) -> Option<Vec<u8>> {
        screen::png(&self.image)
    }

    fn copy(&self, window: &Window, cx: &mut Context<Self>) {
        let put = crate::clipwin::Put {
            image: self.png(),
            ..Default::default()
        };
        let copied = crate::win::handle(window).is_some_and(|w| crate::clipwin::write(w, put));
        let message = if copied {
            "截图已复制"
        } else {
            "复制失败：剪贴板被占用"
        };
        crate::toast::show(message, cx);
    }

    fn save(&self, cx: &mut Context<Self>) {
        if let Some(png) = self.png() {
            crate::capture::save(png, cx);
        }
    }

    /// One editor per pin: a second would overwrite the first one's work.
    fn annotate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pin) = window.window_handle().downcast::<Pin>() else {
            return;
        };
        let open = self.editor.take();
        let image = (*self.image).clone();
        cx.defer(move |cx| {
            if let Some(open) = open
                && open
                    .update(cx, |_, window, _| window.activate_window())
                    .is_ok()
            {
                let _ = pin.update(cx, |this, _, _| this.editor = Some(open));
                return;
            }
            let done: crate::capture::Done = Box::new(move |image, cx| {
                let _ = pin.update(cx, |this, window, cx| this.replace(image, window, cx));
            });
            let editor = crate::capture::edit(image, Some(done), cx);
            cx.spawn(async move |cx| {
                if let Some(editor) = editor.await {
                    cx.update(|cx| {
                        let _ = pin.update(cx, |this, _, _| this.editor = Some(editor));
                    });
                }
            })
            .detach();
        });
    }

    fn replace(&mut self, image: RgbaImage, window: &mut Window, cx: &mut Context<Self>) {
        let old = std::mem::replace(&mut self.view, texture(&image));
        let _ = window.drop_image(old);
        self.image = Arc::new(image);
        self.set_zoom(self.zoom, window, cx);
    }

    fn command(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        match id {
            1 => self.copy(window, cx),
            2 => self.save(cx),
            3 => self.set_zoom(1.0, window, cx),
            4 => {
                self.set_through(true, window, cx);
                hint(cx);
            }
            5 => window.remove_window(),
            6 => cx.defer(close_all),
            9 => self.annotate(window, cx),
            8 => {
                let image = (*self.image).clone();
                cx.defer(move |cx| crate::ocrview::recognize(image, cx));
            }
            7 => {
                let image = (*self.image).clone();
                cx.defer(move |cx| crate::qrview::recognize(image, true, cx));
            }
            40..=100 => {
                self.opacity = id as f32 / 100.0;
                self.apply_opacity(window);
            }
            _ => {}
        }
    }

    fn menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let item = |id, label: &str| MenuEntry {
            label: label.into(),
            id,
            children: Vec::new(),
        };
        let mut opacity = item(0, "透明度");
        opacity.children = [100, 80, 60, 40].map(|p| item(p, &format!("{p}%"))).into();
        let chosen = crate::win::popup_menu(vec![
            item(1, "复制\tCtrl+C"),
            item(2, "保存...\tCtrl+S"),
            item(3, "原始大小\t1"),
            item(4, "鼠标穿透\tT"),
            item(9, "标注...\tE"),
            item(8, "识别文字"),
            item(7, "识别二维码"),
            opacity,
            item(5, "关闭\tEsc"),
            item(6, "关闭全部贴图"),
        ]);
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(id) = chosen.await {
                let _ = this.update_in(cx, |this, window, cx| this.command(id, window, cx));
            }
        })
        .detach();
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let control = event.keystroke.modifiers.control;
        let id = match event.keystroke.key.as_str() {
            "escape" => 5,
            "c" if control => 1,
            "s" if control => 2,
            "1" => 3,
            "t" => 4,
            "e" => 9,
            _ => return,
        };
        self.command(id, window, cx);
    }
}

impl Render for Pin {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scale = window.scale_factor();
        let border = if window.is_window_active() && !self.through {
            0x1e90ff
        } else {
            0x808080
        };
        div()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, _| {
                    if event.click_count >= 2 {
                        window.remove_window();
                    } else {
                        this.drag = Some((screen::cursor(), (this.area.x, this.area.y)));
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, _| {
                if event.pressed_button != Some(MouseButton::Left) {
                    this.drag = None;
                }
                if let Some((from, origin)) = this.drag {
                    let now = screen::cursor();
                    this.area.x = origin.0 + now.0 - from.0;
                    this.area.y = origin.1 + now.1 - from.1;
                    crate::win::cover(window, this.area);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.drag = None),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, window, cx| this.menu(window, cx)),
            )
            .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                let up = event.delta.pixel_delta(px(16.)).y > px(0.);
                if event.modifiers.control {
                    let step = if up { 0.1 } else { -0.1 };
                    this.opacity = (this.opacity + step).clamp(0.2, 1.0);
                    this.apply_opacity(window);
                } else {
                    let factor = if up { 1.1 } else { 1.0 / 1.1 };
                    this.set_zoom(this.zoom * factor, window, cx);
                }
            }))
            .border(px(1.0 / scale))
            .border_color(rgb(border))
            .child(img(ImageSource::Render(self.view.clone())).size_full())
    }
}
