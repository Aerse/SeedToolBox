//! Claude 工作台: a window of Claude Code terminals, one floating panel per folder.

mod actions;
pub mod data;
mod desk;
mod panes;
mod view;

use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::terminal::TerminalView;
use data::Data;

pub(super) struct Tab {
    pub id: String,
    pub session_id: Option<String>,
    pub shell: bool,
    pub view: Entity<TerminalView>,
    /// `view.output` when the tab was last on screen.
    pub seen: u64,
    pub _subs: [Subscription; 2],
}

/// The floating window of one folder.
pub(super) struct Pane {
    pub folder: String,
    pub tabs: Vec<Tab>,
    pub active: usize,
    pub minimized: bool,
    pub maximized: bool,
}

pub(super) enum Drag {
    Side,
    Move {
        folder: String,
        start: Point<Pixels>,
        rect: [f64; 4],
    },
    Size {
        folder: String,
        edges: (i8, i8),
        start: Point<Pixels>,
        rect: [f64; 4],
    },
}

pub struct Workbench {
    data: Data,
    /// In the order they were opened.
    panes: Vec<Pane>,
    /// Folder ids, the topmost last.
    z: Vec<String>,
    /// Ids of restored tabs waiting their turn to start.
    queue: Vec<String>,
    drag: Option<Drag>,
    area: Bounds<Pixels>,
    /// What was last written, to save only changes.
    saved: String,
    focus: FocusHandle,
}

/// The toolbox page.
pub struct Page;

impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::component::button::{Button, ButtonVariants};
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .child("Claude 工作台在单独的窗口里打开")
            .child(
                Button::new("open-claude")
                    .primary()
                    .label("打开 Claude 工作台")
                    .on_click(|_, _, cx| open(cx)),
            )
    }
}

pub const TITLE: &str = "Claude 工作台";
/// The argument that makes the exe run the workbench and nothing else.
pub const ARGUMENT: &str = "--workbench";
pub const MUTEX: &str = "SeedToolBoxRs.Workbench";

pub fn restore_if_wanted(cx: &mut App) {
    // A workbench that is already up stays where it is.
    if data::load(&crate::store::data_dir()).restore_on_startup && !crate::win::has_window(TITLE) {
        open(cx);
    }
}

/// Brings the workbench to the front, starting its process if there is none.
pub fn open(cx: &mut App) {
    if crate::win::show_titled(TITLE) {
        return;
    }
    if let Err(error) = launch() {
        crate::toast::show(format!("无法打开 Claude 工作台：{error}"), cx);
    }
}

/// The workbench runs from a copy of the exe, so the toolbox can be closed,
/// rebuilt or replaced while terminals keep running.
fn launch() -> std::io::Result<()> {
    let own = std::env::current_exe()?;
    let copy = own.with_file_name("seedtoolbox-workbench.exe");
    let stamp = |path: &std::path::Path| {
        let meta = std::fs::metadata(path).ok()?;
        Some((meta.len(), meta.modified().ok()?))
    };
    // A copy that is running cannot be overwritten; it is then started as it is.
    if stamp(&own) != stamp(&copy)
        && let Err(error) = std::fs::copy(&own, &copy)
        && !copy.exists()
    {
        return Err(error);
    }
    std::process::Command::new(copy).arg(ARGUMENT).spawn()?;
    Ok(())
}

/// Opens the window in the workbench process.
pub fn run(cx: &mut App) {
    let data = data::load(&crate::store::data_dir());
    let screen = cx
        .primary_display()
        .map_or(size(px(1600.), px(960.)), |d| d.bounds().size);
    let fallback = size(
        (screen.width * 0.9).min(px(1600.)),
        (screen.height * 0.9).min(px(960.)),
    );
    let bounds = data
        .window_bounds
        .map(|[x, y, w, h]| {
            Bounds::new(
                point(px(x as f32), px(y as f32)),
                size(px(w as f32), px(h as f32)),
            )
        })
        .filter(|b| {
            let strip = point(b.center().x, b.origin.y + px(10.));
            cx.displays().iter().any(|d| d.bounds().contains(&strip))
        })
        .unwrap_or_else(|| Bounds::centered(None, fallback, cx));
    let options = WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some(TITLE.into()),
            ..Default::default()
        }),
        window_bounds: Some(if data.window_maximized {
            WindowBounds::Maximized(bounds)
        } else {
            WindowBounds::Windowed(bounds)
        }),
        window_min_size: Some(size(px(720.), px(420.))),
        display_id: crate::win::display_of(bounds, cx),
        ..Default::default()
    };
    gpui_kit::open_window(options, cx, move |window, cx| {
        cx.new(|cx| Workbench::new(data, window, cx))
    })
    .detach_and_log_err(cx);
}
