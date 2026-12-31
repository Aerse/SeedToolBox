//! Where the floating windows sit, and closing them.

use gpui_kit::*;

use super::data::Parked;
use super::{Drag, Pane, Workbench};
use crate::dialogs;

pub(super) const MIN_W: f32 = 280.;
pub(super) const MIN_H: f32 = 160.;

/// Shares for `count` windows in a grid; the last row uses the whole width.
pub(super) fn grid(count: usize) -> Vec<[f64; 4]> {
    if count == 0 {
        return Vec::new();
    }
    let cols = (count as f64).sqrt().ceil() as usize;
    let rows = count.div_ceil(cols);
    (0..count)
        .map(|i| {
            let (row, col) = (i / cols, i % cols);
            let here = (count - row * cols).min(cols);
            let (w, h) = (1. / here as f64, 1. / rows as f64);
            [col as f64 * w, row as f64 * h, w, h]
        })
        .collect()
}

#[derive(Clone, Copy)]
pub(super) enum Layout {
    /// Columns and rows.
    Grid(usize, usize),
    /// One large window on the left, the others beside it.
    Main,
}

const MAIN_W: f64 = 0.6;

/// Shares for `count` windows, the one in use first. An area of `size` pixels too small
/// for the layout gets fewer cells; windows beyond the cells lie under the first ones.
pub(super) fn arranged(layout: Layout, count: usize, size: (f32, f32)) -> Vec<[f64; 4]> {
    let fit_cols = ((size.0 / MIN_W) as usize).max(1);
    let fit_rows = ((size.1 / MIN_H) as usize).max(1);
    let cells = |count: usize, cols: usize, rows: usize, left: f64, width: f64| {
        let (w, h) = (width / cols as f64, 1. / rows as f64);
        (0..count)
            .map(|i| {
                let i = i % (cols * rows);
                [left + (i % cols) as f64 * w, (i / cols) as f64 * h, w, h]
            })
            .collect::<Vec<_>>()
    };
    match layout {
        Layout::Grid(cols, rows) => cells(count, cols.min(fit_cols), rows.min(fit_rows), 0., 1.),
        Layout::Main if count < 2 => cells(count, 1, 1, 0., 1.),
        Layout::Main => {
            let side = f64::from(size.0) * (1. - MAIN_W);
            if side < f64::from(MIN_W) {
                return arranged(Layout::Grid(1, count), count, size);
            }
            let others = count - 1;
            let two = others > fit_rows.min(4) && side >= 2. * f64::from(MIN_W);
            let cols = if two { 2 } else { 1 };
            let rows = others.div_ceil(cols).min(fit_rows);
            let mut all = vec![[0., 0., MAIN_W, 1.]];
            all.extend(cells(others, cols, rows, MAIN_W, 1. - MAIN_W));
            all
        }
    }
}

/// The new place and size after dragging the edges `(x, y)` by `(dx, dy)` shares.
pub(super) fn resize(r: [f64; 4], edges: (i8, i8), d: (f64, f64), min: (f64, f64)) -> [f64; 4] {
    let axis = |at: f64, len: f64, edge: i8, d: f64, min: f64| match edge {
        1 => (at, (len + d).max(min)),
        -1 => {
            let d = d.min(len - min);
            (at + d, len - d)
        }
        _ => (at, len),
    };
    let (x, w) = axis(r[0], r[2], edges.0, d.0, min.0);
    let (y, h) = axis(r[1], r[3], edges.1, d.1, min.1);
    [x, y, w, h]
}

impl Workbench {
    pub(super) fn rect(&self, folder: &str) -> [f64; 4] {
        self.folder(folder)
            .and_then(|f| f.window)
            .unwrap_or([0., 0., 0.6, 0.62])
    }

    pub(super) fn set_rect(&mut self, folder: &str, rect: [f64; 4]) {
        if let Some(f) = self.data.folders.iter_mut().find(|f| f.id == folder) {
            f.window = Some(rect);
        }
    }

    /// A folder never placed before is stepped down and right.
    pub(super) fn place_new(&mut self, folder: &str) {
        if self.folder(folder).is_some_and(|f| f.window.is_none()) {
            let i = (self.panes.len().saturating_sub(1) % 8) as f64;
            self.set_rect(folder, [0.03 * i, 0.04 * i, 0.6, 0.62]);
        }
    }

    pub(super) fn tile(&mut self) {
        let shown: Vec<String> = self
            .panes
            .iter_mut()
            .filter(|p| !p.minimized)
            .map(|p| {
                p.maximized = false;
                p.folder.clone()
            })
            .collect();
        for (folder, rect) in shown.iter().zip(grid(shown.len())) {
            self.set_rect(folder, rect);
        }
    }

    /// Places the windows on screen as chosen and keeps them there.
    pub(super) fn apply_layout(&mut self, layout: Layout) {
        self.data.auto_arrange = false;
        let shown: Vec<String> = self
            .z
            .iter()
            .rev()
            .filter(|f| self.panes.iter().any(|p| p.folder == **f && !p.minimized))
            .cloned()
            .collect();
        let size = (
            f32::from(self.area.size.width),
            f32::from(self.area.size.height),
        );
        for (folder, rect) in shown.iter().zip(arranged(layout, shown.len(), size)) {
            self.set_rect(folder, rect);
        }
        for pane in &mut self.panes {
            pane.maximized = false;
        }
    }

    pub(super) fn cascade(&mut self) {
        self.data.auto_arrange = false;
        let shown: Vec<String> = self
            .z
            .iter()
            .filter(|f| self.panes.iter().any(|p| p.folder == **f && !p.minimized))
            .cloned()
            .collect();
        for (k, folder) in shown.iter().enumerate() {
            let k = (k % 8) as f64;
            self.set_rect(folder, [0.03 * k, 0.045 * k, 0.6, 0.62]);
        }
        for pane in &mut self.panes {
            pane.maximized = false;
        }
    }

    pub(super) fn arrange(&mut self) {
        if self.data.auto_arrange {
            self.tile();
        }
    }

    pub(super) fn dragged(&mut self, to: Point<Pixels>, cx: &mut Context<Self>) {
        let (w, h) = (
            f64::from(f32::from(self.area.size.width)).max(1.),
            f64::from(f32::from(self.area.size.height)).max(1.),
        );
        let share = |start: Point<Pixels>| {
            (
                f64::from(f32::from(to.x - start.x)) / w,
                f64::from(f32::from(to.y - start.y)) / h,
            )
        };
        match &self.drag {
            None => return,
            Some(Drag::Side) => {
                self.data.sidebar_width = f64::from(f32::from(to.x)).clamp(140., 600.);
            }
            Some(Drag::Move {
                folder,
                start,
                rect,
            }) => {
                let (dx, dy) = share(*start);
                // At least 80 px of the title bar stays in reach.
                let x = (rect[0] + dx).clamp(80. / w - rect[2], 1. - 80. / w);
                let y = (rect[1] + dy).clamp(0., (1. - 30. / h).max(0.));
                let (folder, moved) = (folder.clone(), [x, y, rect[2], rect[3]]);
                self.set_rect(&folder, moved);
            }
            Some(Drag::Size {
                folder,
                edges,
                start,
                rect,
            }) => {
                let min = (f64::from(MIN_W) / w, f64::from(MIN_H) / h);
                let sized = resize(*rect, *edges, share(*start), min);
                let folder = folder.clone();
                self.set_rect(&folder, sized);
            }
        }
        cx.notify();
    }

    fn end_tabs(pane: &Pane, cx: &mut App) {
        for tab in &pane.tabs {
            tab.view.update(cx, |view, _| view.shutdown());
        }
    }

    /// Removes the tabs `keep` rejects, then the window if none are left.
    pub(super) fn drop_tabs(
        &mut self,
        folder: &str,
        keep: impl Fn(&str) -> bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.pane_mut(folder) else {
            return;
        };
        let current = pane.tabs.get(pane.active).map(|t| t.id.clone());
        for tab in pane.tabs.iter().filter(|t| !keep(&t.id)) {
            tab.view.update(cx, |view, _| view.shutdown());
        }
        pane.tabs.retain(|t| keep(&t.id));
        pane.active = current
            .and_then(|id| pane.tabs.iter().position(|t| t.id == id))
            .unwrap_or(pane.active.min(pane.tabs.len().saturating_sub(1)));
        if pane.tabs.is_empty() {
            self.panes.retain(|p| p.folder != folder);
            self.z.retain(|f| f != folder);
            self.arrange();
        }
        match self.z.last().cloned() {
            Some(top) => self.activate(&top, window, cx),
            None => self.focus.focus(window, cx),
        }
        cx.notify();
    }

    /// Ends a folder's window; its Claude tabs come back the next time it is shown.
    pub(super) fn close_pane(&mut self, folder: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pane) = self.panes.iter().find(|p| p.folder == folder) {
            let parked = pane.tabs.iter().filter(|t| !t.shell).map(|t| Parked {
                id: t.id.clone(),
                folder: folder.to_string(),
                session_id: t.session_id.clone(),
                agent: t.agent.clone(),
                shell: false,
            });
            self.data.parked.extend(parked);
        }
        self.drop_tabs(folder, |_| false, window, cx);
    }

    pub(super) fn ask_close_pane(
        &mut self,
        folder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.panes.iter().find(|p| p.folder == folder) else {
            return;
        };
        let running = pane
            .tabs
            .iter()
            .filter(|t| {
                let view = t.view.read(cx);
                !t.shell && !view.exited && !view.pending
            })
            .count();
        if running == 0 {
            return self.close_pane(folder, window, cx);
        }
        let title = self.folder(folder).map(|f| f.title()).unwrap_or_default();
        let text = format!(
            "关闭「{title}」窗口？{running} 个智能体会结束，下次点这个文件夹时重新打开这些页签。"
        );
        let (this, folder) = (cx.entity(), folder.to_string());
        dialogs::confirm(text, window, cx, move |window, cx| {
            this.update(cx, |this, cx| this.close_pane(&folder, window, cx));
        });
    }

    pub(super) fn ask_delete(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.folder(id).map(|f| f.title()).unwrap_or_default();
        let text = format!("从列表中删除「{title}」？它的终端也会关闭，文件夹和会话记录不受影响。");
        let (this, id) = (cx.entity(), id.to_string());
        dialogs::confirm(text, window, cx, move |window, cx| {
            this.update(cx, |this, cx| {
                this.drop_tabs(&id, |_| false, window, cx);
                this.data.folders.retain(|f| f.id != id);
                this.data.parked.retain(|p| p.folder != id);
                cx.notify();
            });
        });
    }

    pub(super) fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.flush(cx);
        // Nothing can have been edited while the file could not be read.
        let lost = !self.locked() && self.unsaved();
        let running = self
            .panes
            .iter()
            .flat_map(|p| &p.tabs)
            .filter(|t| {
                let view = t.view.read(cx);
                !view.exited && !view.pending
            })
            .count();
        if running == 0 && !lost {
            return true;
        }
        let mut text = String::new();
        if lost {
            text += "设置还没有保存成功，关闭窗口会丢掉这次的改动。\n";
        }
        if running > 0 {
            text += &format!(
                "还有 {running} 个终端在运行，关闭窗口会结束它们（智能体页签下次会重新打开）。\n"
            );
        }
        text += "是：关闭 / 否：最小化";
        let this = cx.entity();
        dialogs::yes_no_cancel(
            text,
            window,
            cx,
            move |window, cx| {
                this.update(cx, |this, cx| {
                    this.flush(cx);
                    for pane in &this.panes {
                        Self::end_tabs(pane, cx);
                    }
                });
                window.remove_window();
            },
            |window, _| window.minimize_window(),
        );
        false
    }
}

#[cfg(test)]
mod tests {
    use super::{Layout, MIN_H, MIN_W, arranged};

    #[test]
    fn layouts_stay_on_screen_and_usable() {
        let layouts = [
            Layout::Grid(2, 2),
            Layout::Grid(3, 2),
            Layout::Grid(3, 3),
            Layout::Main,
        ];
        for size in [
            (0., 0.),
            (300., 200.),
            (760., 400.),
            (1400., 900.),
            (3400., 1300.),
        ] {
            for layout in layouts {
                for count in [0, 1, 4, 6, 9, 14] {
                    let rects = arranged(layout, count, size);
                    assert_eq!(rects.len(), count);
                    for [x, y, w, h] in rects {
                        assert!(x >= 0. && y >= 0. && w > 0. && h > 0.);
                        assert!(x + w <= 1.000_001 && y + h <= 1.000_001);
                        // Never narrower or lower than a window may be, if the area is not.
                        assert!(w * f64::from(size.0) >= f64::from(MIN_W.min(size.0)) - 0.01);
                        assert!(h * f64::from(size.1) >= f64::from(MIN_H.min(size.1)) - 0.01);
                    }
                }
            }
        }
        let six = arranged(Layout::Grid(3, 2), 6, (1400., 900.));
        assert_eq!(six[4], [1. / 3., 0.5, 1. / 3., 0.5]);
        // The seventh lies under the first, which is the one in use.
        assert_eq!(arranged(Layout::Grid(3, 2), 7, (1400., 900.))[6], six[0]);
        assert_eq!(
            arranged(Layout::Main, 3, (1400., 900.))[2],
            [0.6, 0.5, 0.4, 0.5]
        );
    }

    #[test]
    fn tiles_and_resizes() {
        assert_eq!(super::grid(1), [[0., 0., 1., 1.]]);
        let three = super::grid(3);
        assert_eq!(three[1], [0.5, 0., 0.5, 0.5]);
        assert_eq!(three[2], [0., 0.5, 1., 0.5]);
        let r = [0.25, 0.25, 0.5, 0.5];
        assert_eq!(
            super::resize(r, (-1, 1), (1., 0.25), (0.25, 0.25)),
            [0.5, 0.25, 0.25, 0.75]
        );
    }
}
