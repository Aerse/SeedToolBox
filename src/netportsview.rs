//! The 端口占用 tab.

use std::ops::Range;
use std::time::Duration;

use gpui_kit::component::button::Button;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::netports::{self, PortRow};

const HEADERS: [&str; 7] = [
    "协议",
    "本地地址",
    "端口",
    "远程地址",
    "状态",
    "PID",
    "进程",
];
const WIDTHS: [f32; 6] = [44., 92., 44., 110., 78., 44.];

type Key = (&'static str, u16, u32, String, String);

fn key(row: &PortRow) -> Key {
    (
        row.protocol,
        row.port,
        row.pid,
        row.local.clone(),
        row.remote.clone(),
    )
}

fn cell(column: usize) -> Div {
    let base = div().overflow_hidden().whitespace_nowrap().text_ellipsis();
    match WIDTHS.get(column) {
        Some(width) => base.w(px(*width)).flex_none(),
        None => base.flex_1().min_w_0(),
    }
}

fn values(row: &PortRow) -> [String; 7] {
    [
        row.protocol.into(),
        row.local.clone(),
        row.port.to_string(),
        row.remote.clone(),
        row.state.into(),
        row.pid.to_string(),
        row.process.clone(),
    ]
}

pub struct PortsView {
    filter: Entity<InputState>,
    rows: Vec<PortRow>,
    shown: Vec<usize>,
    /// Column and whether it is descending; none keeps port order
    sort: Option<(usize, bool)>,
    selected: Option<Key>,
    listening: bool,
    auto: bool,
    loading: bool,
    /// Set by render, so the timer only refreshes a visible page
    seen: bool,
    started: bool,
    status: String,
    error: bool,
}

impl PortsView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("端口号、进程名或 PID"));
        cx.subscribe(&filter, |this, _, event, cx| {
            if let InputEvent::Change = event {
                this.apply(cx);
            }
        })
        .detach();
        Self {
            filter,
            rows: Vec::new(),
            shown: Vec::new(),
            sort: None,
            selected: None,
            listening: true,
            auto: false,
            loading: false,
            seen: false,
            started: false,
            status: String::new(),
            error: false,
        }
    }

    fn report(&mut self, text: impl Into<String>, error: bool, cx: &mut Context<Self>) {
        self.status = text.into();
        self.error = error;
        cx.notify();
    }

    fn summary(&self) -> String {
        format!(
            "共 {} 条（总计 {}）  右键可结束进程；系统进程需要以管理员身份运行才能结束",
            self.shown.len(),
            self.rows.len()
        )
    }

    fn apply(&mut self, cx: &mut Context<Self>) {
        let query = self.filter.read(cx).value().to_string();
        self.shown = (0..self.rows.len())
            .filter(|&i| {
                let row = &self.rows[i];
                (!self.listening || row.listening()) && row.matches(&query)
            })
            .collect();
        if let Some((column, descending)) = self.sort {
            let rows = &self.rows;
            self.shown.sort_by(|&a, &b| {
                let (a, b) = (&rows[a], &rows[b]);
                let order = match column {
                    2 => a.port.cmp(&b.port),
                    5 => a.pid.cmp(&b.pid),
                    6 => a.process.to_lowercase().cmp(&b.process.to_lowercase()),
                    _ => values(a)[column].cmp(&values(b)[column]),
                };
                if descending { order.reverse() } else { order }
            });
        }
        let text = self.summary();
        self.report(text, false, cx);
    }

    /// `note` replaces the summary once the list is back.
    fn refresh(&mut self, quiet: bool, note: Option<(String, bool)>, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        self.loading = true;
        if !quiet {
            self.report("读取中…", false, cx);
        }
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async { netports::list() })
                .await;
            _ = this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(rows) => {
                        this.rows = rows;
                        this.apply(cx);
                        if let Some((text, error)) = note {
                            this.report(text, error, cx);
                        }
                    }
                    Err(error) => this.report(format!("读取端口失败：{error}"), true, cx),
                }
            });
        })
        .detach();
    }

    fn set_auto(&mut self, auto: bool, cx: &mut Context<Self>) {
        self.auto = auto;
        cx.notify();
        if !auto {
            return;
        }
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(3)).await;
                let going = this.update(cx, |this, cx| {
                    if std::mem::take(&mut this.seen) {
                        this.refresh(true, None, cx);
                    }
                    // A visible page renders again and sets `seen`
                    cx.notify();
                    this.auto
                });
                if !matches!(going, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    fn current(&self) -> Option<&PortRow> {
        let selected = self.selected.as_ref()?;
        self.shown
            .iter()
            .map(|&i| &self.rows[i])
            .find(|r| &key(r) == selected)
    }

    fn kill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.current() else {
            return self.report("先选中一行", true, cx);
        };
        let (pid, name) = (row.pid, row.process.clone());
        if pid <= 4 {
            return self.report("这是系统进程，不能结束", true, cx);
        }
        if pid == std::process::id() {
            return self.report("这是 SeedToolBox 自己", true, cx);
        }
        let question = format!("结束进程 {name}（PID {pid}）？\n未保存的数据会丢失。");
        let view = cx.entity();
        crate::dialogs::confirm(question, window, cx, move |_, cx| {
            let name = name.clone();
            view.update(cx, |_, cx| {
                cx.spawn(async move |this, cx| {
                    let target = name.clone();
                    let result = cx
                        .background_executor()
                        .spawn(async move { netports::kill(pid, &target) })
                        .await;
                    let note = match result {
                        Ok(()) => (format!("已结束 {name}（PID {pid}）"), false),
                        Err(error) => (error, true),
                    };
                    _ = this.update(cx, |this, cx| this.refresh(true, Some(note), cx));
                })
                .detach();
            });
        });
    }

    fn reveal(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.current() else {
            return self.report("先选中一行", true, cx);
        };
        if row.path.is_empty() {
            return self.report("无法取得该进程的文件位置", true, cx);
        }
        drop(crate::win::reveal(std::path::Path::new(&row.path)));
    }

    fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows: Vec<Vec<String>> = self
            .shown
            .iter()
            .map(|&i| values(&self.rows[i]).to_vec())
            .collect();
        let text = crate::listtools::csv(&HEADERS, &rows);
        let directory = crate::store::data_dir();
        crate::listtools::save(
            text,
            &directory,
            "端口占用.csv",
            window,
            cx,
            |this, result| {
                (this.status, this.error) = match result {
                    Ok(path) => (format!("已导出 {path}"), false),
                    Err(error) => (error, true),
                };
            },
        );
    }

    fn row(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let row = &self.rows[self.shown[index]];
        let this_key = key(row);
        let chosen = self.selected.as_ref() == Some(&this_key);
        let line = row.line();
        let view = cx.entity();
        let right = this_key.clone();
        div()
            .id(("port-row", index))
            .w_full()
            .flex()
            .gap_1()
            .px_1()
            .text_xs()
            .when(chosen, |d| d.bg(hsla(0.6, 0.6, 0.5, 0.35)))
            .children(
                values(row)
                    .into_iter()
                    .enumerate()
                    .map(|(i, v)| cell(i).child(v)),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected = Some(this_key.clone());
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, _, cx| {
                    this.selected = Some(right.clone());
                    cx.notify();
                }),
            )
            .context_menu(move |menu, _, _| {
                let (kill, reveal, copy) = (view.clone(), view.clone(), line.clone());
                menu.item(
                    PopupMenuItem::new("结束进程").on_click(move |_, window, cx| {
                        // Let the menu close before the dialog opens
                        let kill = kill.clone();
                        window.defer(cx, move |window, cx| {
                            kill.update(cx, |this, cx| this.kill(window, cx));
                        });
                    }),
                )
                .item(
                    PopupMenuItem::new("打开文件位置").on_click(move |_, _, cx| {
                        reveal.update(cx, |this, cx| this.reveal(cx));
                    }),
                )
                .item(PopupMenuItem::new("复制本行").on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                }))
            })
    }
}

impl Render for PortsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.seen = true;
        if !self.started {
            self.started = true;
            let view = cx.entity();
            cx.defer(move |cx| view.update(cx, |this, cx| this.refresh(false, None, cx)));
        }
        let wrap = || div().flex().flex_wrap().items_center().gap_2();
        let actions = wrap()
            .child(div().w(px(180.)).child(Input::new(&self.filter)))
            .child(
                Checkbox::new("ports-listening")
                    .label("只看监听端口")
                    .checked(self.listening)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.listening = *checked;
                        this.apply(cx);
                    })),
            )
            .child(
                Checkbox::new("ports-auto")
                    .label("自动刷新（3 秒）")
                    .checked(self.auto)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.set_auto(*checked, cx);
                    })),
            )
            .child(
                Button::new("ports-refresh")
                    .label("刷新")
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(false, None, cx))),
            )
            .child(
                Button::new("ports-kill")
                    .label("结束进程")
                    .on_click(cx.listener(|this, _, w, cx| this.kill(w, cx))),
            )
            .child(
                Button::new("ports-reveal")
                    .label("打开位置")
                    .on_click(cx.listener(|this, _, _, cx| this.reveal(cx))),
            )
            .child(
                Button::new("ports-export")
                    .label("导出 CSV")
                    .on_click(cx.listener(|this, _, w, cx| this.export(w, cx))),
            );
        let header = div().w_full().flex().gap_1().px_1().text_xs().children(
            HEADERS.iter().enumerate().map(|(i, name)| {
                let arrow = match self.sort {
                    Some((c, false)) if c == i => " ↑",
                    Some((c, true)) if c == i => " ↓",
                    _ => "",
                };
                cell(i)
                    .id(("ports-header", i))
                    .cursor_pointer()
                    .child(format!("{name}{arrow}"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.sort = Some((i, this.sort == Some((i, false))));
                        this.apply(cx);
                    }))
            }),
        );
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_1()
            .child(actions)
            .child(header)
            .child(
                uniform_list(
                    "ports-list",
                    self.shown.len(),
                    cx.processor(|this, range: Range<usize>, _, cx| {
                        range.map(|i| this.row(i, cx)).collect::<Vec<_>>()
                    }),
                )
                .flex_1()
                .min_h_0(),
            )
            .child(
                div()
                    .text_xs()
                    .when(self.error, |d| d.text_color(hsla(0., 0.8, 0.6, 1.)))
                    .child(self.status.clone()),
            )
    }
}
