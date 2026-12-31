//! How the launcher looks: group tabs, tiles, result rows and their menus.

use gpui_kit::component::Sizable;
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::edit::move_within;
use crate::launcher::{Entry, Launcher, TabPreview};
use crate::style;

const GRAY: u32 = style::MUTED;
const SELECTED: u32 = style::ACCENT_SOFT;

#[derive(Clone)]
struct DragItem(usize, usize, String);

#[derive(Clone)]
struct DragGroup(usize, String);

struct Ghost(String);

impl Render for Ghost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(rgb(SELECTED))
            .text_color(rgb(crate::style::TEXT))
            .child(self.0.clone())
    }
}

/// A menu entry that calls back into the launcher.
fn entry(
    menu: PopupMenu,
    view: &Entity<Launcher>,
    label: &'static str,
    action: impl Fn(&mut Launcher, &mut Window, &mut Context<Launcher>) + 'static,
) -> PopupMenu {
    let view = view.clone();
    menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
        view.update(cx, |this, cx| action(this, window, cx));
    }))
}

impl Launcher {
    /// Click, tooltip and context menu shared by tiles and result rows.
    fn item_element(
        &self,
        base: Stateful<Div>,
        g: usize,
        i: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let item = &self.data.groups[g].items[i];
        let tip = if item.remarks.is_empty() {
            item.path.clone()
        } else {
            format!("{}\n{}", item.remarks, item.path)
        };
        let view = cx.entity();
        base.on_click(cx.listener(move |this, _, window, cx| this.launch(g, i, false, window, cx)))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .context_menu(move |menu, _, _| {
                let menu = entry(menu, &view, "打开", move |this, window, cx| {
                    this.launch(g, i, false, window, cx)
                });
                let menu = entry(
                    menu,
                    &view,
                    "以管理员身份运行",
                    move |this, window, cx| this.launch(g, i, true, window, cx),
                );
                let menu = entry(menu, &view, "打开文件位置", move |this, _, cx| {
                    let path = this.data.groups[g].items[i].path.clone();
                    this.open_location(&path, cx)
                });
                let menu = entry(
                    menu.separator(),
                    &view,
                    "重命名",
                    move |this, window, cx| this.rename_item(g, i, window, cx),
                );
                let menu = entry(menu, &view, "删除", move |this, window, cx| {
                    this.delete_item(g, i, window, cx)
                });
                let menu = entry(
                    menu.separator(),
                    &view,
                    "设置快捷键…",
                    move |this, window, cx| this.item_hotkey(g, i, window, cx),
                );
                entry(menu, &view, "属性…", move |this, window, cx| {
                    this.properties(g, i, window, cx)
                })
            })
            .into_any_element()
    }

    fn tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let count = self.data.groups.len();
        let dragged = self.tab_preview.filter(|p| p.from < count);
        let mut order: Vec<usize> = (0..count).collect();
        if let Some(preview) = dragged {
            move_within(&mut order, preview.from, preview.to);
        }
        let tabs = order.into_iter().enumerate().map(|(slot, g)| {
            let name = self.data.groups[g].name.clone();
            let menu_view = view.clone();
            div()
                .id(("tab", g))
                .flex_none()
                .px_3()
                .py_1()
                .text_sm()
                .rounded_full()
                .cursor_pointer()
                .when(g == self.group, |d| {
                    d.bg(rgb(style::ACCENT)).text_color(rgb(style::CARD))
                })
                .when(g != self.group, |d| {
                    d.text_color(rgb(style::MUTED))
                        .hover(|d| d.bg(rgb(style::HOVER)))
                })
                .child(name.clone())
                .when(dragged.is_some_and(|p| p.from == g), |d| d.opacity(0.35))
                .debug_selector({
                    let name = name.clone();
                    move || format!("tab-{name}")
                })
                .drag_over::<DragItem>(move |style, drag, _, _| {
                    if drag.0 != g {
                        style.bg(rgb(SELECTED))
                    } else {
                        style
                    }
                })
                .on_drag_move(
                    cx.listener(move |this, e: &DragMoveEvent<DragGroup>, _, cx| {
                        if e.bounds.contains(&e.event.position) {
                            this.hover_tab(g, slot, cx)
                        }
                    }),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.group = g;
                    cx.notify();
                }))
                .on_drag(DragGroup(g, name), |drag, _, _, cx| {
                    cx.new(|_| Ghost(drag.1.clone()))
                })
                .on_drop(cx.listener(move |this, drag: &DragItem, _, cx| {
                    if drag.0 != g {
                        this.move_item((drag.0, drag.1), g, usize::MAX, cx)
                    }
                }))
                .on_drop(cx.listener(move |this, paths: &ExternalPaths, _, cx| {
                    cx.stop_propagation();
                    this.group = g;
                    this.add_dropped(paths, cx)
                }))
                .context_menu(move |menu, _, _| {
                    let menu = entry(menu, &menu_view, "新建分组", |this, window, cx| {
                        this.new_group(window, cx)
                    });
                    let menu = entry(
                        menu,
                        &menu_view,
                        "重命名分组",
                        move |this, window, cx| this.rename_group(g, window, cx),
                    );
                    entry(menu, &menu_view, "删除分组", move |this, window, cx| {
                        this.delete_group(g, window, cx)
                    })
                })
        });
        let current = self.data.groups[self.group].view().to_string();
        let modes = [("Large", "大"), ("Small", "小"), ("List", "列")].map(|(mode, label)| {
            div()
                .id(mode)
                .px_2()
                .py_0p5()
                .text_xs()
                .rounded_md()
                .cursor_pointer()
                .when(current == mode, |d| {
                    d.bg(rgb(style::CARD)).text_color(rgb(style::ACCENT))
                })
                .when(current != mode, |d| d.text_color(rgb(style::MUTED)))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.data.groups[this.group].set_view(mode);
                    this.changed(cx);
                }))
        });
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                div()
                    .id("tabs")
                    .on_drag_move(cx.listener(|this, e: &DragMoveEvent<DragGroup>, _, cx| {
                        let from = e.drag(cx).0;
                        let inside = e.bounds.contains(&e.event.position);
                        let next = inside.then(|| {
                            this.tab_preview.unwrap_or(TabPreview {
                                from,
                                to: from,
                                passed: None,
                            })
                        });
                        if next != this.tab_preview {
                            this.tab_preview = next;
                            cx.notify();
                        }
                    }))
                    .on_drop(cx.listener(|this, drag: &DragGroup, _, cx| {
                        if let Some(preview) = this.tab_preview.take()
                            && preview.from == drag.0
                        {
                            this.move_group(preview.from, preview.to, cx)
                        }
                    }))
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .gap_1()
                    .overflow_x_scroll()
                    .on_scroll(cx.listener(move |this, event: &ScrollEvent, _, cx| {
                        let delta = event.delta.pixel_delta(px(20.)).y;
                        if delta < px(0.) {
                            this.group = (this.group + 1).min(count - 1);
                        } else if delta > px(0.) {
                            this.group = this.group.saturating_sub(1);
                        }
                        cx.notify();
                    }))
                    .children(tabs)
                    .child(
                        div()
                            .id("new-group")
                            .px_2()
                            .py_1()
                            .text_sm()
                            .rounded_full()
                            .text_color(rgb(style::MUTED))
                            .cursor_pointer()
                            .hover(|d| d.bg(rgb(style::HOVER)))
                            .child("+")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.new_group(window, cx)),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .p_0p5()
                    .rounded_lg()
                    .bg(rgb(style::BORDER))
                    .children(modes),
            )
    }

    /// Takes the previewed slot. Without a preview (the wheel switched groups
    /// mid-drag) the item goes to the tile it was dropped on.
    fn drop_item(
        &mut self,
        from: (usize, usize),
        tile: Option<(usize, usize)>,
        cx: &mut Context<Self>,
    ) {
        match (self.tile_preview.take(), tile) {
            (Some((dragged, to)), _) if dragged == from => self.move_item(from, from.0, to, cx),
            (_, Some((g, i))) => self.move_item(from, g, i, cx),
            _ => {}
        }
    }

    /// The pointer of a tab drag is over the tab of group `g`, shown at `slot`.
    fn hover_tab(&mut self, g: usize, slot: usize, cx: &mut Context<Self>) {
        let Some(mut next) = self.tab_preview else {
            return;
        };
        if g == next.from {
            next.passed = None;
        } else if next.passed != Some(g) {
            next.to = slot;
            next.passed = Some(g);
        }
        if Some(next) != self.tab_preview {
            self.tab_preview = Some(next);
            cx.notify();
        }
    }

    fn tiles(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let g = self.group;
        let mode = self.data.groups[g].view().to_string();
        let mut tiles = Vec::new();
        let count = self.data.groups[g].items.len();
        let mut order: Vec<usize> = (0..count).collect();
        let dragged = self
            .tile_preview
            .filter(|&((group, i), _)| group == g && i < count);
        if let Some(((_, from), to)) = dragged {
            move_within(&mut order, from, to);
        }
        for (slot, i) in order.into_iter().enumerate() {
            let item = &self.data.groups[g].items[i];
            let (name, path) = (item.name.clone(), item.path.clone());
            let icon = self.item_icon(g, i);
            let image = |size: f32| {
                icon.clone()
                    .map(|icon| img(ImageSource::Render(icon)).size(px(size)).flex_none())
            };
            let base = div()
                .id(("tile", g * 100_000 + i))
                .flex()
                .items_center()
                .gap_1()
                .p_1()
                .min_w_0()
                .rounded_lg()
                .cursor_pointer()
                .hover(|s| s.bg(rgb(style::HOVER)))
                .debug_selector({
                    let name = name.clone();
                    move || format!("tile-{name}")
                })
                .on_drag(DragItem(g, i, name.clone()), |drag, _, _, cx| {
                    cx.new(|_| Ghost(drag.2.clone()))
                })
                .on_drop(cx.listener(move |this, drag: &DragItem, _, cx| {
                    this.drop_item((drag.0, drag.1), Some((g, i)), cx)
                }))
                .when(dragged.is_some_and(|(from, _)| from.1 == i), |d| {
                    d.opacity(0.35).bg(rgb(SELECTED))
                })
                .on_drag_move(
                    cx.listener(move |this, e: &DragMoveEvent<DragItem>, _, cx| {
                        // Unset outside the list, where a scrolled-away tile may still be.
                        if let Some((from, to)) = this.tile_preview
                            && to != slot
                            && from.0 == g
                            && e.bounds.contains(&e.event.position)
                        {
                            this.tile_preview = Some((from, slot));
                            cx.notify();
                        }
                    }),
                );
            let tile = match mode.as_str() {
                "Small" => base
                    .gap_2()
                    .p_2()
                    .children(image(16.))
                    .child(div().flex_1().min_w_0().text_sm().truncate().child(name)),
                "List" => base.w_full().gap_2().children(image(24.)).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().child(name))
                        .child(div().text_xs().text_color(rgb(GRAY)).truncate().child(path)),
                ),
                _ => base
                    .h(px(94.))
                    .flex_col()
                    .justify_start()
                    .pt_2()
                    .children(image(36.))
                    .child(
                        div()
                            .w_full()
                            .text_xs()
                            .text_center()
                            .line_clamp(2)
                            .text_ellipsis()
                            .child(name),
                    ),
            };
            tiles.push(self.item_element(tile, g, i, cx));
        }
        tiles
    }

    fn results(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let mut caption = false;
        for index in 0..self.rows.len() {
            let row = &self.rows[index];
            let (kind, title, subtitle) =
                (row.entry.clone(), row.title.clone(), row.subtitle.clone());
            let icon = match &kind {
                Entry::Item(g, i) => self.item_icon(*g, *i),
                Entry::App(_, path) | Entry::File(path) => self.icon(path),
                _ => None,
            };
            if matches!(kind, Entry::App(..)) && !caption {
                caption = true;
                out.push(
                    div()
                        .px_2()
                        .pt_2()
                        .text_xs()
                        .text_color(rgb(GRAY))
                        .child("系统应用")
                        .into_any_element(),
                );
            }
            let base = div()
                .id(("row", index))
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .when(index == self.highlight, |d| d.bg(rgb(SELECTED)))
                .children(icon.map(|icon| img(ImageSource::Render(icon)).size(px(24.))))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().child(title))
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(GRAY))
                                .truncate()
                                .child(subtitle),
                        ),
                );
            out.push(match kind {
                Entry::Item(g, i) => self.item_element(base, g, i, cx),
                Entry::App(name, path) => self.app_element(base, index, name, path, cx),
                _ => base
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.activate(index, false, window, cx)
                    }))
                    .into_any_element(),
            });
        }
        out
    }

    fn app_element(
        &self,
        base: Stateful<Div>,
        index: usize,
        name: String,
        path: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let view = cx.entity();
        base.on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
            if event.click_count() >= 2 {
                this.activate(index, false, window, cx);
            } else {
                this.highlight = index;
                cx.notify();
            }
        }))
        .context_menu(move |menu, _, _| {
            let (a, b, c, d) = (path.clone(), path.clone(), path.clone(), path.clone());
            let name = name.clone();
            let menu = entry(menu, &view, "打开", move |this, window, cx| {
                this.start(&a, false, window, cx)
            });
            let menu = entry(
                menu,
                &view,
                "以管理员身份运行",
                move |this, window, cx| this.start(&b, true, window, cx),
            );
            let menu = entry(menu, &view, "打开文件位置", move |this, _, cx| {
                this.open_location(&c, cx)
            });
            entry(
                menu.separator(),
                &view,
                "添加到启动器",
                move |this, _, cx| this.add_paths(vec![(name.clone(), d.clone())], cx),
            )
        })
        .into_any_element()
    }
}

impl Render for Launcher {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A drag can end anywhere, with or without a drop.
        if !cx.has_active_drag() {
            self.tile_preview = None;
            self.tab_preview = None;
        }
        let searching = self.searching(cx);
        // The navigation rail, the margins and the card padding around the grid.
        let room = f32::from(window.viewport_size().width) - 68. - 36. - 16.;
        let columns = match self.data.groups[self.group].view() {
            _ if searching => 1,
            "List" => 1,
            "Small" => (room / 150.).max(2.) as usize,
            _ => (room / 88.).max(3.) as usize,
        };
        let count = if searching {
            self.rows.len()
        } else {
            self.data.groups[self.group].items.len()
        };
        let body = if searching {
            div().children(self.results(cx))
        } else {
            div()
                .grid()
                .grid_cols(columns as u16)
                .gap_1()
                .children(self.tiles(cx))
        };
        let hint = (count == 0).then_some(if searching {
            "没有找到匹配的项目"
        } else {
            "把程序、快捷方式或文件夹拖到这里即可添加（网址请右键此处添加）"
        });
        let view = cx.entity();
        // The empty-area menu sits below the tiles, so it never stacks on a tile's menu.
        let filler = div()
            .id("filler")
            .flex_1()
            .min_h(px(48.))
            .children(hint.map(|t| div().p_2().text_color(rgb(GRAY)).child(t)))
            .context_menu(move |menu, _, _| {
                let menu = entry(menu, &view, "添加程序/文件…", |this, window, cx| {
                    this.choose_files(window, cx)
                });
                entry(menu, &view, "添加网址…", |this, window, cx| {
                    this.add_url(window, cx)
                })
            });
        div()
            .id("launcher")
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .px_3()
            .pt_1()
            .pb_2()
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.add_dropped(paths, cx)))
            .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                let last = count.saturating_sub(1);
                match event.keystroke.key.as_str() {
                    "escape" if searching => this.clear(window, cx),
                    "escape" => this.dismiss(window, cx),
                    "up" => this.highlight = this.highlight.saturating_sub(columns),
                    "down" => this.highlight = (this.highlight + columns).min(last),
                    "left" if !searching => this.highlight = this.highlight.saturating_sub(1),
                    "right" if !searching => this.highlight = (this.highlight + 1).min(last),
                    _ => return,
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .child(
                Input::new(&self.search).large().prefix(
                    div()
                        .font_family(style::ICON_FONT)
                        .text_color(rgb(style::MUTED))
                        .child("\u{E721}"),
                ),
            )
            .child(self.tabs(cx))
            .children(self.message.clone().map(|m| {
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded_lg()
                    .text_xs()
                    .bg(rgb(style::WARN_SOFT))
                    .text_color(rgb(style::WARN))
                    .child(div().flex_1().min_w_0().child(m))
                    .child(
                        div()
                            .id("close-message")
                            .flex_none()
                            .cursor_pointer()
                            .font_family(style::ICON_FONT)
                            .child("\u{E711}")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.message = None;
                                cx.notify();
                            })),
                    )
            }))
            .child(
                div()
                    .id("launcher-body")
                    .on_drag_move(cx.listener(|this, e: &DragMoveEvent<DragItem>, _, cx| {
                        let drag = e.drag(cx);
                        let from = (drag.0, drag.1);
                        let inside = e.bounds.contains(&e.event.position);
                        let next = (inside && from.0 == this.group)
                            .then(|| this.tile_preview.unwrap_or((from, from.1)));
                        if next != this.tile_preview {
                            this.tile_preview = next;
                            cx.notify();
                        }
                    }))
                    .on_drop(cx.listener(|this, drag: &DragItem, _, cx| {
                        this.drop_item((drag.0, drag.1), None, cx)
                    }))
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .p_2()
                    .rounded_xl()
                    .border_1()
                    .border_color(rgb(style::BORDER))
                    .bg(rgb(style::CARD))
                    .overflow_y_scroll()
                    .child(body)
                    .child(filler),
            )
    }
}
