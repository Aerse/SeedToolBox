//! The project list: search, 收藏, 最近 and groups.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::ContextMenuExt;
use gpui_kit::component::{Disableable, Selectable, Sizable};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::Workbench;
use super::data::Folder;
use super::view::item;
use crate::search;

const DIM: u32 = 0x9ca3af;
/// How many projects 最近 lists.
const RECENT: usize = 12;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Filter {
    All,
    Favorites,
    Recent,
}

/// The folders to list, under their headings. `query` is normalized.
pub(super) fn listed<'a>(
    folders: &'a [Folder],
    filter: Filter,
    query: &str,
) -> Vec<(Option<String>, Vec<&'a Folder>)> {
    let mut found: Vec<&Folder> = folders
        .iter()
        .filter(|f| match filter {
            Filter::All => true,
            Filter::Favorites => f.favorite,
            Filter::Recent => f.last_used.is_some(),
        })
        .collect();
    if filter == Filter::Recent {
        found.sort_by_key(|f| std::cmp::Reverse(f.last_used));
        found.truncate(RECENT);
    }
    if !query.is_empty() {
        // Names match also by pinyin; the whole path and the group tell equal names apart.
        let rank = |f: &Folder| {
            search::score(&f.title(), &f.path, query).or_else(|| {
                let other = format!("{}\n{}", f.path, f.group);
                search::normalize(&other).contains(query).then_some(5)
            })
        };
        let mut ranked: Vec<_> = found
            .into_iter()
            .filter_map(|f| Some((rank(f)?, f)))
            .collect();
        ranked.sort_by_key(|(rank, _)| *rank);
        return vec![(None, ranked.into_iter().map(|(_, f)| f).collect())];
    }
    let mut groups: Vec<&str> = found.iter().map(|f| f.group.as_str()).collect();
    groups.sort_unstable();
    groups.dedup();
    if filter != Filter::All || groups.iter().all(|g| g.is_empty()) {
        return vec![(None, found)];
    }
    // Ungrouped ones come last.
    groups.sort_by_key(|g| g.is_empty());
    groups
        .into_iter()
        .map(|group| {
            let name = if group.is_empty() { "未分组" } else { group };
            let mine = found.iter().copied().filter(|f| f.group == group).collect();
            (Some(name.to_string()), mine)
        })
        .collect()
}

impl Workbench {
    pub(super) fn search_box(
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<InputState>, Subscription) {
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索项目（支持拼音、路径）"));
        let typed = cx.subscribe_in(&search, window, |this, _, event, window, cx| match event {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { .. } => this.open_first(window, cx),
            _ => {}
        });
        (search, typed)
    }

    fn query(&self, cx: &App) -> String {
        search::normalize(&self.search.read(cx).value())
    }

    /// Enter in the search box opens the best match.
    fn open_first(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.query(cx);
        if query.is_empty() {
            return;
        }
        let first = listed(&self.data.folders, self.filter, &query)
            .into_iter()
            .flat_map(|(_, folders)| folders)
            .next()
            .map(|f| f.id.clone());
        if let Some(id) = first {
            self.show(&id, window, cx);
        }
    }

    fn folder_row(&self, folder: &Folder, cx: &mut Context<Self>) -> AnyElement {
        let id = folder.id.clone();
        let running = self
            .panes
            .iter()
            .any(|p| p.folder == id && p.tabs.iter().any(|t| !t.view.read(cx).exited));
        let active = self.z.last() == Some(&id);
        let (this, key) = (cx.weak_entity(), id.clone());
        let (favorite, used) = (folder.favorite, folder.last_used.is_some());
        let title = if favorite {
            format!("★ {}", folder.title())
        } else {
            folder.title()
        };
        div()
            .id(SharedString::from(format!("folder-{id}")))
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .cursor_pointer()
            .hover(|d| d.bg(rgb(crate::style::HOVER)))
            .when(active, |d| d.bg(rgb(crate::style::ACCENT_SOFT)))
            .child(
                div()
                    .flex_none()
                    .size_2()
                    .rounded_full()
                    .bg(rgb(if running { 0x22c55e } else { 0xd1d1d1 })),
            )
            .child(
                div()
                    .min_w_0()
                    .child(div().text_sm().truncate().child(title))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(DIM))
                            .truncate()
                            .child(folder.path.clone()),
                    ),
            )
            .on_click(cx.listener(move |this, _, window, cx| this.show(&id, window, cx)))
            .context_menu(move |menu, _, _| {
                let menu = item(menu, &this, "新建 Claude 页签", &key, Self::new_claude);
                let menu = item(menu, &this, "新建 Codex 页签", &key, Self::new_codex);
                let menu = item(menu, &this, "新建 Pi 页签", &key, Self::new_pi);
                let menu = item(menu, &this, "新建 DSH 页签", &key, Self::new_dsh);
                let menu = item(menu, &this, "新建终端页签", &key, Self::new_shell);
                let label = if favorite { "取消收藏" } else { "收藏" };
                let mut menu = item(menu, &this, label, &key, Self::toggle_favorite);
                if used {
                    menu = item(menu, &this, "从最近中移除", &key, Self::forget_use);
                }
                let mut menu = item(menu, &this, "在资源管理器中打开", &key, Self::explore);
                if crate::orca::installed() {
                    menu = item(menu, &this, "在 Orca 中打开", &key, Self::open_in_orca);
                }
                let menu = item(menu, &this, "复制启动命令", &key, Self::copy_command);
                let menu = item(menu, &this, "编辑…", &key, Self::edit);
                item(menu, &this, "删除", &key, Self::ask_delete)
            })
            .into_any_element()
    }

    pub(super) fn sidebar(&self, cx: &mut Context<Self>) -> Div {
        let mut rows = Vec::new();
        let mut matches = 0;
        for (heading, folders) in listed(&self.data.folders, self.filter, &self.query(cx)) {
            if let Some(heading) = heading {
                rows.push(
                    div()
                        .px_2()
                        .pt_2()
                        .text_xs()
                        .text_color(rgb(DIM))
                        .child(heading)
                        .into_any_element(),
                );
            }
            matches += folders.len();
            rows.extend(folders.into_iter().map(|f| self.folder_row(f, cx)));
        }
        let hint = if self.data.folders.is_empty() {
            "还没有文件夹，点上面的「添加文件夹」。"
        } else if matches == 0 {
            "没有符合的项目"
        } else {
            "单击：打开或切到它的窗口\n右键：新页签、收藏、编辑、删除\n也可以把文件夹直接拖进来"
        };
        let filters = [
            ("all", "全部", Filter::All),
            ("favorites", "收藏", Filter::Favorites),
            ("recent", "最近", Filter::Recent),
        ]
        .map(|(id, label, filter)| {
            Button::new(id)
                .ghost()
                .xsmall()
                .label(label)
                .selected(self.filter == filter)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.filter = filter;
                    cx.notify();
                }))
        });
        div()
            .flex_none()
            .w(px(self.data.sidebar_width.max(140.) as f32))
            .h_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .gap_1()
                    .p_2()
                    .child(
                        Button::new("add")
                            .primary()
                            .label("+ 添加文件夹")
                            .disabled(self.locked())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.pick_folder(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("settings")
                            .ghost()
                            .label("⚙")
                            .disabled(self.locked())
                            .on_click(cx.listener(|this, _, window, cx| this.settings(window, cx))),
                    ),
            )
            .child(div().px_2().child(Input::new(&self.search).small()))
            .child(div().flex().gap_1().px_2().py_1().children(filters))
            .child(
                div()
                    .id("folders")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(rows),
            )
            .child(div().p_2().text_xs().text_color(rgb(DIM)).child(hint))
    }
}
