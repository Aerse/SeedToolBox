//! The system monitor's shared state and its always-on-top floating bar.

use crate::store::Kept;
use std::time::{Duration, Instant};

use futures::StreamExt;
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::sysmonitor::{self, Sample};

/// The old version's file.
const FILE: &str = "system-monitor";

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "PascalCase", default)]
pub struct Settings {
    pub enabled: bool,
    pub cpu: bool,
    pub memory: bool,
    pub gpu: bool,
    pub network: bool,
    pub click_through: bool,
    pub opacity: f64,
    pub left: Option<f64>,
    pub top: Option<f64>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: false,
            cpu: true,
            memory: true,
            gpu: true,
            network: true,
            click_through: false,
            opacity: 0.85,
            left: None,
            top: None,
        }
    }
}

/// Asks the main window to open the monitor page.
pub struct OpenSettings;

pub struct Monitor {
    pub settings: Settings,
    kept: Kept,
    pub last: Option<Sample>,
    /// When the page was last drawn; sampling goes on while it or the bar is visible.
    pub watched: Option<Instant>,
    sampling: Option<Task<()>>,
    bar: Option<AnyWindowHandle>,
    opening: bool,
}

impl EventEmitter<OpenSettings> for Monitor {}

struct Shared(Entity<Monitor>);
impl Global for Shared {}

/// The one instance, created on first use; shows the bar if it was left on.
pub fn shared(cx: &mut App) -> Entity<Monitor> {
    if let Some(shared) = cx.try_global::<Shared>() {
        return shared.0.clone();
    }
    let (kept, settings) = Kept::json(FILE);
    let monitor = cx.new(|_| Monitor {
        settings,
        kept,
        last: None,
        watched: None,
        sampling: None,
        bar: None,
        opening: false,
    });
    cx.set_global(Shared(monitor.clone()));
    monitor.update(cx, |monitor, cx| monitor.apply(cx));
    monitor
}

impl Monitor {
    pub fn save(&mut self, cx: &mut Context<Self>) {
        if let Err(e) = self.kept.save_over(&mut self.settings) {
            crate::toast::show(e, cx);
        }
        cx.notify();
    }

    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        self.settings.enabled = !self.settings.enabled;
        self.save(cx);
        self.apply(cx);
    }

    pub fn toggle_click_through(&mut self, cx: &mut Context<Self>) {
        self.settings.click_through = !self.settings.click_through;
        self.save(cx);
        self.apply(cx);
    }

    fn sample(&mut self, cx: &mut Context<Self>) {
        if self.sampling.is_some() {
            return;
        }
        let mut samples = sysmonitor::start();
        self.sampling = Some(cx.spawn(async move |this, cx| {
            while let Some(sample) = samples.next().await {
                let wanted = this.update(cx, |this, cx| {
                    this.last = Some(sample);
                    cx.notify();
                    let page = this
                        .watched
                        .is_some_and(|at| at.elapsed() < Duration::from_secs(3));
                    let wanted = this.settings.enabled || page;
                    if !wanted {
                        this.sampling = None;
                        this.last = None;
                    }
                    wanted
                });
                if !matches!(wanted, Ok(true)) {
                    break;
                }
            }
        }));
    }

    /// Called by the page each time it draws.
    pub fn watch(&mut self, cx: &mut Context<Self>) {
        self.watched = Some(Instant::now());
        self.sample(cx);
    }

    /// Makes the bar match the settings.
    pub fn apply(&mut self, cx: &mut Context<Self>) {
        if self.settings.enabled {
            self.sample(cx);
            if self.bar.is_none() && !self.opening {
                self.opening = true;
                let monitor = cx.entity();
                cx.defer(move |cx| open_bar(monitor, cx));
            }
        } else if let Some(bar) = self.bar.take() {
            cx.defer(move |cx| {
                let _ = bar.update(cx, |_, window, _| window.remove_window());
            });
        }
        cx.notify();
    }
}

/// Width of the bar for what it shows.
fn width(settings: &Settings) -> f32 {
    let mut width = 20.;
    for (shown, item) in [
        (settings.cpu, 76.),
        (settings.memory, 80.),
        (settings.gpu, 80.),
        (settings.network, 190.),
    ] {
        if shown {
            width += item;
        }
    }
    f32::max(width, 150.)
}

const HEIGHT: f32 = 30.;

fn open_bar(monitor: Entity<Monitor>, cx: &mut App) {
    let settings = monitor.read(cx).settings.clone();
    let size = size(px(width(&settings)), px(HEIGHT));
    let displays = cx.displays();
    let saved = settings.left.zip(settings.top).filter(|&(left, top)| {
        let at = point(px(left as f32 + 20.), px(top as f32 + 10.));
        displays.iter().any(|d| d.bounds().contains(&at))
    });
    let origin = match (saved, cx.primary_display()) {
        (Some((left, top)), _) => point(px(left as f32), px(top as f32)),
        (None, Some(display)) => {
            let area = display.visible_bounds();
            point(area.right() - size.width - px(16.), area.top() + px(16.))
        }
        (None, None) => point(px(16.), px(16.)),
    };
    let options = WindowOptions {
        titlebar: None,
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(origin, size))),
        display_id: crate::win::display_of(Bounds::new(origin, size), cx),
        window_background: WindowBackgroundAppearance::Transparent,
        kind: WindowKind::PopUp,
        focus: false,
        is_resizable: false,
        is_minimizable: false,
        ..Default::default()
    };
    let shown = monitor.clone();
    let opened = gpui_kit::open_window(options, cx, move |window, cx| {
        crate::win::make_tool_window(window);
        crate::win::set_topmost(window, true);
        if let Some(at) = saved {
            crate::win::move_to(window, at);
        }
        cx.new(|cx| Bar::new(shown, window, cx))
    });
    cx.spawn(async move |cx| {
        let window = opened.await.ok().map(|(window, _)| window);
        monitor.update(cx, |monitor, cx| {
            monitor.opening = false;
            monitor.bar = window;
            // It may have been turned off while opening.
            if !monitor.settings.enabled {
                monitor.apply(cx);
            }
        });
    })
    .detach();
}

struct Bar {
    monitor: Entity<Monitor>,
    _subscriptions: [Subscription; 2],
}

impl Bar {
    fn new(monitor: Entity<Monitor>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let moved = cx.observe_window_bounds(window, |this: &mut Self, window, cx| {
            let Some((left, top)) = crate::win::position(window) else {
                return;
            };
            this.monitor.update(cx, |monitor, cx| {
                let at = (Some(left), Some(top));
                if (monitor.settings.left, monitor.settings.top) != at {
                    (monitor.settings.left, monitor.settings.top) = at;
                    monitor.save(cx);
                }
            });
        });
        let changed = cx.observe_in(&monitor, window, |_, _, _, cx| cx.notify());
        Self {
            monitor,
            _subscriptions: [moved, changed],
        }
    }
}

fn load(percent: f64) -> Rgba {
    if percent >= 90. {
        rgb(0xff6b6b)
    } else if percent >= 70. {
        rgb(0xfcc83c)
    } else {
        rgb(0x6ccb5f)
    }
}

fn reading(label: &'static str, value: String, color: Rgba) -> Div {
    div()
        .flex()
        .items_center()
        .gap_1()
        .child(div().text_xs().text_color(rgb(0xa0a0a5)).child(label))
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color)
                .child(value),
        )
}

impl Render for Bar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let monitor = self.monitor.read(cx);
        let settings = monitor.settings.clone();
        let sample = monitor.last;
        let wanted = size(px(width(&settings)), px(HEIGHT));
        if window.viewport_size() != wanted {
            window.resize(wanted);
        }
        crate::win::set_click_through(window, settings.click_through);
        let percent = |v: Option<f64>| v.map_or("--".into(), |v| format!("{v:.0}%"));
        let mut items = Vec::new();
        if settings.cpu {
            let v = sample.map(|s| s.cpu);
            items.push(reading("CPU", percent(v), load(v.unwrap_or(0.))));
        }
        if settings.memory {
            let v = sample.map(|s| s.memory);
            items.push(reading("内存", percent(v), load(v.unwrap_or(0.))));
        }
        if settings.gpu && sample.is_none_or(|s| s.gpu >= 0.) {
            let v = sample.map(|s| s.gpu);
            items.push(reading("GPU", percent(v), load(v.unwrap_or(0.))));
        }
        if settings.network {
            let white = rgb(0xffffff);
            let text = |v: Option<f64>| v.map_or("--".into(), sysmonitor::rate);
            items.push(reading("↓", text(sample.map(|s| s.down)), white));
            items.push(reading("↑", text(sample.map(|s| s.up)), white));
        }
        if items.is_empty() {
            items.push(reading("系统监控", "未选择项目".into(), rgb(0xffffff)));
        }
        let entity = self.monitor.clone();
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .gap_3()
            .rounded(px(8.))
            .bg(rgb(0x1c1c1e))
            .opacity(settings.opacity.clamp(0.3, 1.) as f32)
            .window_control_area(WindowControlArea::Drag)
            // The system menu: a window of our own loses the focus back to the bar.
            // Stopping the event keeps a right click on the drag area from activating it.
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Right, move |_, window, cx| {
                cx.stop_propagation();
                open_menu(entity.clone(), window, cx)
            })
            .children(items)
    }
}

/// The bar's right-click menu.
fn open_menu(monitor: Entity<Monitor>, window: &mut Window, cx: &mut App) {
    let entry = |id, label: &str| crate::win::MenuEntry {
        label: label.into(),
        id,
        children: Vec::new(),
    };
    let entries = vec![
        entry(1, "鼠标穿透（从托盘或设置页恢复）"),
        entry(2, "设置…"),
        entry(3, "关闭悬浮条"),
    ];
    window
        .spawn(cx, async move |cx| {
            // Windows activates the bar after this handler returns, which would close the menu.
            cx.background_executor()
                .timer(std::time::Duration::from_millis(50))
                .await;
            let chosen =
                cx.update(|window, _| crate::win::popup_menu_clear_of(entries, Some(window)));
            let Ok(chosen) = chosen else { return };
            let chosen = chosen.await.unwrap_or(0);
            monitor.update(cx, |monitor, cx| match chosen {
                1 => monitor.toggle_click_through(cx),
                2 => cx.emit(OpenSettings),
                3 => monitor.toggle(cx),
                _ => {}
            });
        })
        .detach();
}
