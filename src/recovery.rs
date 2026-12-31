//! The bar shown while a settings file cannot be used or saved, with the ways out.

use gpui_kit::component::Sizable;
use gpui_kit::component::button::Button;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::safefile::{SafeFile, Trouble};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Recover {
    /// Read the file again.
    Retry,
    /// Put the previous version in its place.
    Backup,
    /// Go on without the old content.
    Empty,
}

/// Whether nothing read from `file` can be trusted, so that editing makes no sense.
pub fn locked(file: &SafeFile) -> bool {
    file.trouble().is_some_and(|t| *t != Trouble::Changed)
}

/// None while all is well. `reread` offers to read a file changed elsewhere again, and
/// `failed` is why the last save did not work.
pub fn bar<V: 'static>(
    file: &SafeFile,
    backup: bool,
    reread: bool,
    failed: Option<&str>,
    cx: &mut Context<V>,
    act: impl Fn(&mut V, Recover, &mut Window, &mut Context<V>) + Clone + 'static,
) -> Option<Stateful<Div>> {
    let locked = locked(file);
    let text = match (file.explain(), failed) {
        (Some(reason), _) if locked => format!("{reason}。现在不会写入任何内容。"),
        (Some(reason), _) if reread => format!("{reason}。点重试重新读取后保存。"),
        (Some(reason), _) => format!("{reason}。重新打开这个窗口后再改。"),
        (None, Some(error)) => format!("还没有保存成功，稍后自动重试：{error}"),
        (None, None) => return None,
    };
    let wrap = |id: &'static str, button: Button| {
        // The selector lets the tests find the button; it does nothing otherwise.
        div().debug_selector(|| id.into()).child(button)
    };
    let button = |id: &'static str, label: &'static str| Button::new(id).small().label(label);
    // What cannot be read cannot be copied aside, and may well be fine.
    let readable = !matches!(file.trouble(), Some(Trouble::Unreadable(_)));
    let ask = |way: Recover, question: &'static str| {
        let act = act.clone();
        cx.listener(move |_, _: &ClickEvent, window, cx| {
            let this = cx.entity();
            let act = act.clone();
            let yes = move |window: &mut Window, cx: &mut App| {
                let act = act.clone();
                this.update(cx, |this, cx| act(this, way, window, cx));
            };
            match way {
                Recover::Empty => crate::dialogs::confirm_danger(question.into(), window, cx, yes),
                _ => crate::dialogs::confirm(question.into(), window, cx, yes),
            }
        })
    };
    let restore = ask(
        Recover::Backup,
        "用上一次保存的备份恢复？现在的文件会另存一份。",
    );
    let empty = ask(Recover::Empty, "不用旧内容，从空白开始？旧文件会另存一份。");
    Some(
        div()
            // Several bars may stand on one page.
            .id(SharedString::from(file.path().display().to_string()))
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .bg(rgb(0xfef3c7))
            .text_sm()
            .child(div().flex_1().min_w_0().child(text))
            .when(locked || reread && file.trouble().is_some(), |d| {
                let retry =
                    button("reload", "重试").on_click(cx.listener(move |this, _, window, cx| {
                        act(this, Recover::Retry, window, cx)
                    }));
                d.child(wrap("reload", retry))
            })
            .when(locked && backup && readable, |d| {
                let button = button("restore-backup", "从备份恢复").on_click(restore);
                d.child(wrap("restore-backup", button))
            })
            .when(locked && readable, |d| {
                let button = button("start-over", "从空白开始").on_click(empty);
                d.child(wrap("start-over", button))
            }),
    )
}
