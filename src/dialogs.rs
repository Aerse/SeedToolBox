//! Small modal dialogs: confirm and a form with a few text fields.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui_kit::component::WindowExt;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::DialogButtonProps;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::*;

/// Returns false to keep the dialog open.
type Submit = Rc<dyn Fn(Vec<String>, &mut Window, &mut App) -> bool>;

fn footer(ok: &str, submit: impl Fn(&mut Window, &mut App) + 'static) -> Div {
    div()
        .flex()
        .justify_end()
        .gap_2()
        .child(
            Button::new("cancel")
                .label("取消")
                .on_click(|_, window, cx| window.close_dialog(cx)),
        )
        .child(
            Button::new("ok")
                .primary()
                .label(ok.to_string())
                .on_click(move |_, window, cx| submit(window, cx)),
        )
}

/// Opens with 确定 focused, so Enter accepts.
pub fn confirm(
    text: String,
    window: &mut Window,
    cx: &mut App,
    yes: impl Fn(&mut Window, &mut App) + 'static,
) {
    let yes = Rc::new(yes);
    window.open_alert_dialog(cx, move |alert, _, _| {
        let yes = yes.clone();
        alert
            .title("确认")
            .w(px(360.))
            .description(text.clone())
            .button_props(
                DialogButtonProps::default()
                    .ok_text("确定")
                    .cancel_text("取消")
                    .show_cancel(true),
            )
            .on_ok(move |_, window, cx| {
                yes(window, cx);
                true
            })
    });
}

/// A scrolling list of lines with a single 确定.
pub fn list(title: &'static str, lines: Vec<String>, window: &mut Window, cx: &mut App) {
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title(title)
            .w(px(440.))
            .children(lines.iter().map(|l| div().text_sm().child(l.clone())))
            .footer(footer("确定", |window, cx| window.close_dialog(cx)))
    });
}

/// 覆盖 / 跳过 / 全部取消 for one existing file. `answer` gets (overwrite, same for the rest);
/// cancelling or closing calls nothing.
pub fn conflict(
    text: String,
    window: &mut Window,
    cx: &mut App,
    answer: impl Fn(bool, bool, &mut Window, &mut App) + 'static,
) {
    let answer = Rc::new(answer);
    let all = Rc::new(Cell::new(false));
    window.open_dialog(cx, move |dialog, _, _| {
        let button = |id: &'static str, label: &'static str, overwrite: bool| {
            let (answer, all) = (answer.clone(), all.clone());
            Button::new(id).label(label).on_click(move |_, window, cx| {
                window.close_dialog(cx);
                answer(overwrite, all.get(), window, cx);
            })
        };
        let state = all.clone();
        dialog
            .title("文件已存在")
            .w(px(420.))
            .child(div().child(text.clone()))
            .child(
                Checkbox::new("conflict-all")
                    .label("后面的冲突都这样处理")
                    .checked(all.get())
                    .on_click(move |on, window, _| {
                        state.set(*on);
                        window.refresh();
                    }),
            )
            .footer(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("stop")
                            .label("全部取消")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(button("skip", "跳过", false))
                    .child(button("overwrite", "覆盖", true).primary()),
            )
    });
}

/// 是 / 否 / 取消. Cancelling calls neither.
pub fn yes_no_cancel(
    text: String,
    window: &mut Window,
    cx: &mut App,
    yes: impl Fn(&mut Window, &mut App) + 'static,
    no: impl Fn(&mut Window, &mut App) + 'static,
) {
    let (yes, no) = (Rc::new(yes), Rc::new(no));
    window.open_dialog(cx, move |dialog, _, _| {
        let (yes, no) = (yes.clone(), no.clone());
        dialog.title("确认").w(px(360.)).child(text.clone()).footer(
            div()
                .flex()
                .justify_end()
                .gap_2()
                .child(
                    Button::new("cancel")
                        .label("取消")
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                )
                .child(
                    Button::new("no")
                        .label("否")
                        .on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            no(window, cx);
                        }),
                )
                .child(
                    Button::new("yes")
                        .primary()
                        .label("是")
                        .on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            yes(window, cx);
                        }),
                ),
        )
    });
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Text,
    /// Text with a "浏览" button picking a file.
    File,
    /// Text with a "浏览" button picking a folder.
    Folder,
    /// Text shown as dots.
    Secret,
    /// Several lines of text.
    Lines,
    /// A checkbox; its value is "是" or "否".
    Check,
    /// One of these, shown as a row of buttons.
    Choice(&'static [&'static str]),
}

fn browse(input: Entity<InputState>, folder: bool, window: &mut Window, cx: &mut App) {
    let picked = cx.prompt_for_paths(PathPromptOptions {
        files: !folder,
        directories: folder,
        multiple: false,
        prompt: None,
    });
    window
        .spawn(cx, async move |cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            if let Some(path) = paths.first() {
                let path = path.display().to_string();
                let _ = cx.update(|window, cx| {
                    input.update(cx, |input, cx| input.set_value(path, window, cx));
                });
            }
        })
        .detach();
}

/// `fields` are (label, initial value). The values arrive trimmed, in the same order.
pub fn form(
    title: &'static str,
    fields: &[(&'static str, String)],
    window: &mut Window,
    cx: &mut App,
    submit: impl Fn(Vec<String>, &mut Window, &mut App) -> bool + 'static,
) {
    let fields: Vec<_> = fields
        .iter()
        .map(|(label, value)| (*label, value.clone(), Kind::Text))
        .collect();
    typed_form(title, &fields, window, cx, submit);
}

pub fn typed_form(
    title: &'static str,
    fields: &[(impl Into<SharedString> + Clone, String, Kind)],
    window: &mut Window,
    cx: &mut App,
    submit: impl Fn(Vec<String>, &mut Window, &mut App) -> bool + 'static,
) {
    let inputs: Vec<(SharedString, _, _, _, _, _)> = fields
        .iter()
        .map(|(label, value, kind)| {
            let checked = Rc::new(Cell::new(value == "是"));
            let chosen = Rc::new(RefCell::new(value.clone()));
            let value = value.clone();
            let secret = *kind == Kind::Secret;
            let lines = (*kind == Kind::Lines).then(|| {
                let value = value.clone();
                cx.new(|cx| TextareaState::new(window, cx).default_value(value))
            });
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(secret)
                    .default_value(value)
            });
            (label.clone().into(), input, *kind, checked, lines, chosen)
        })
        .collect();
    if let Some((_, first, ..)) = inputs.first() {
        first.update(cx, |input, cx| input.focus(window, cx));
    }
    let submit: Submit = Rc::new(submit);
    window.open_dialog(cx, move |dialog, _, _| {
        let values = {
            let inputs = inputs.clone();
            move |cx: &App| -> Vec<String> {
                inputs
                    .iter()
                    .map(|(_, input, kind, checked, lines, chosen)| match kind {
                        Kind::Choice(_) => chosen.borrow().clone(),
                        Kind::Check if checked.get() => "是".into(),
                        Kind::Check => "否".into(),
                        Kind::Lines => lines
                            .as_ref()
                            .map_or(String::new(), |l| l.read(cx).value().trim_end().into()),
                        _ => input.read(cx).value().trim().to_string(),
                    })
                    .collect()
            }
        };
        let (click, enter, again) = (submit.clone(), submit.clone(), values.clone());
        let rows = inputs.iter().enumerate().map(
            |(index, (label, input, kind, checked, lines, chosen))| {
                let row = div().mb_2();
                if *kind == Kind::Check {
                    let state = checked.clone();
                    return row.child(
                        Checkbox::new(("check", index))
                            .label(label.clone())
                            .checked(checked.get())
                            .on_click(move |on, window, _| {
                                state.set(*on);
                                window.refresh();
                            }),
                    );
                }
                if let Kind::Choice(options) = *kind {
                    let buttons = options.iter().enumerate().map(|(n, option)| {
                        let (state, option) = (chosen.clone(), *option);
                        Button::new(SharedString::from(format!("choice-{index}-{n}")))
                            .label(option)
                            .when(*chosen.borrow() == option, |b| b.primary())
                            .on_click(move |_, window, _| {
                                *state.borrow_mut() = option.to_string();
                                window.refresh();
                            })
                    });
                    return row
                        .child(div().text_sm().child(label.clone()))
                        .child(div().flex().flex_wrap().gap_1().children(buttons));
                }
                if let Some(lines) = lines {
                    return row
                        .child(div().text_sm().child(label.clone()))
                        .child(Textarea::new(lines).h(px(96.)));
                }
                let pick = matches!(kind, Kind::File | Kind::Folder).then(|| {
                    let (input, folder) = (input.clone(), *kind == Kind::Folder);
                    Button::new(("browse", index))
                        .label("浏览")
                        .on_click(move |_, window, cx| browse(input.clone(), folder, window, cx))
                });
                row.child(div().text_sm().child(label.clone())).child(
                    div()
                        .flex()
                        .gap_2()
                        .child(div().flex_1().min_w_0().child(Input::new(input)))
                        .children(pick),
                )
            },
        );
        dialog
            .title(title)
            .w(px(400.))
            // The dialog body scrolls by itself when the window is too short.
            .children(rows)
            .on_ok(move |_, window, cx| enter(values(cx), window, cx))
            .footer(footer("确定", move |window, cx| {
                if click(again(cx), window, cx) {
                    window.close_dialog(cx);
                }
            }))
    });
}
