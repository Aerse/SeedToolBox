//! The side panel listing every upload and download.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::Terminals;
use crate::filepanel::size_text;
use crate::transfers::{self, Job, State};
use crate::win;

/// Redraws the badge and the list while something is running.
pub(super) fn watch(cx: &mut Context<Terminals>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        let mut before = 0;
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(400))
                .await;
            let now = transfers::active();
            if (now > 0 || before > 0) && this.update(cx, |_, cx| cx.notify()).is_err() {
                return;
            }
            before = now;
        }
    })
}

fn launch(path: &Path) {
    drop(win::start(&path.display().to_string(), "", "", false));
}

fn open(job: &Job) {
    if !job.upload && job.state() == State::Done {
        launch(&job.local);
    } else {
        drop(win::reveal(&job.local));
    }
}

fn menu(menu: PopupMenu, job: &Arc<Job>) -> PopupMenu {
    let entry = |menu: PopupMenu, label: &'static str, action: fn(&Arc<Job>, &mut App)| {
        let job = job.clone();
        menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
            action(&job, cx);
            cx.refresh_windows();
        }))
    };
    let mut menu = entry(menu, "打开文件", |j, _| open(j));
    menu = entry(menu, "打开所在文件夹", |j, _| {
        drop(win::reveal(&j.local))
    });
    menu = entry(menu, "复制本地路径", |j, cx| {
        let text = j.local.display().to_string();
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    });
    menu = entry(menu, "复制远程路径", |j, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(j.remote.clone()));
    });
    menu = menu.separator();
    if job.active() {
        menu = entry(menu, "取消", |j, _| j.cancel());
    } else if job.state() != State::Done {
        menu = entry(menu, "重试", |j, _| transfers::retry(j));
    }
    entry(menu, "从列表中移除", |j, _| transfers::remove(j))
}

fn card(index: usize, job: Arc<Job>) -> AnyElement {
    let (done, total) = (
        job.progress.done.load(Relaxed),
        job.progress.total.load(Relaxed),
    );
    let (state, color) = match job.state() {
        State::Running if !job.progress.current_stage().is_empty() => {
            (job.progress.current_stage().to_string(), 0x8a8a8a)
        }
        State::Running if job.upload => ("上传中".to_string(), 0x8a8a8a),
        State::Running => ("下载中".to_string(), 0x8a8a8a),
        State::Done => ("完成".to_string(), 0x3cbf6e),
        State::Failed(error) if error == "已取消" => (error, 0x8a8a8a),
        State::Failed(error) => (format!("失败：{error}"), 0xf48771),
    };
    let part = match (job.state(), total) {
        (State::Done, _) => 1.,
        (_, 0) => 0.,
        _ => (done as f32 / total as f32).min(1.),
    };
    let detail = format!(
        "{} / {} · {}/s · {}",
        size_text(done),
        size_text(total),
        size_text(job.speed()),
        job.server
    );
    let arrow = if job.upload { "↑" } else { "↓" };
    let (double, context) = (job.clone(), job.clone());
    div()
        .id(("transfer", index))
        .px_2()
        .py_1()
        .hover(|d| d.bg(rgb(crate::style::HOVER)))
        .child(
            div()
                .text_sm()
                .truncate()
                .child(format!("{arrow} {}", job.name)),
        )
        .child(
            div()
                .text_xs()
                .truncate()
                .text_color(rgb(color))
                .child(state),
        )
        .child(
            div()
                .h(px(4.))
                .w_full()
                .bg(rgb(crate::style::BORDER))
                .child(div().h_full().w(relative(part)).bg(rgb(0x3b8eea))),
        )
        .child(
            div()
                .text_xs()
                .truncate()
                .text_color(rgb(crate::style::MUTED))
                .child(detail),
        )
        .on_click(move |event, _, _| {
            if event.click_count() == 2 {
                open(&double);
            }
        })
        .context_menu(move |m, _, _| menu(m, &context))
        .into_any_element()
}

impl Terminals {
    pub(super) fn transfers_button(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let running = transfers::active();
        let label = if running > 0 {
            format!("传输 {running}")
        } else {
            "传输".to_string()
        };
        div()
            .id("transfers-button")
            .px_2()
            .py_1()
            .text_sm()
            .cursor_pointer()
            .text_color(rgb(crate::style::ACCENT))
            .child(label)
            .on_click(cx.listener(|this, _, w, cx| {
                let shown = this.show_transfers && this.side.is_none() && this.server.is_none();
                this.show_transfers = !shown;
                if this.show_transfers {
                    this.side = None;
                    this.server = None;
                } else {
                    this.focus(w, cx);
                }
                cx.notify();
            }))
    }

    pub(super) fn transfers_panel(&self) -> Option<Div> {
        // Another side panel was opened after this one.
        if !self.show_transfers || self.side.is_some() || self.server.is_some() {
            return None;
        }
        let jobs = transfers::all();
        let running = jobs.iter().filter(|j| j.active()).count();
        let status = if jobs.is_empty() {
            "还没有传输。在「文件」里上传或下载后会显示在这里。".to_string()
        } else if running > 0 {
            format!("{running} 个进行中 / 共 {} 个", jobs.len())
        } else {
            format!("共 {} 个，全部结束 · 双击打开文件", jobs.len())
        };
        let button = |id: &'static str, label: &'static str, action: fn()| {
            Button::new(id).label(label).on_click(move |_, _, cx| {
                action();
                cx.refresh_windows();
            })
        };
        let bar = div()
            .flex()
            .flex_wrap()
            .gap_1()
            .p_1()
            .child(button("open-downloads", "下载目录", || {
                launch(&transfers::last_folder())
            }))
            .child(button("cancel-all", "全部取消", || {
                transfers::all().iter().for_each(|j| j.cancel())
            }))
            .child(button(
                "clear-done",
                "清除已结束",
                transfers::clear_finished,
            ));
        let cards = jobs.into_iter().enumerate().map(|(i, j)| card(i, j));
        Some(
            div()
                .w(px(230.))
                .flex_none()
                .h_full()
                .flex()
                .flex_col()
                .bg(rgb(0xffffff))
                .child(bar)
                .child(
                    div()
                        .id("transfer-rows")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .children(cards),
                )
                .child(
                    div()
                        .p_1()
                        .text_xs()
                        .text_color(rgb(crate::style::MUTED))
                        .child(status),
                ),
        )
    }
}
