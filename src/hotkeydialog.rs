//! A dialog that records a key combination by pressing it.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::component::WindowExt;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::prelude::*;
use gpui_kit::*;

/// `done` gets the combination, empty to clear it, and returns false to keep the dialog open.
pub fn open(
    current: String,
    window: &mut Window,
    cx: &mut App,
    done: impl Fn(String, &mut Window, &mut App) -> bool + 'static,
) {
    let done = Rc::new(done);
    let pressed = Rc::new(RefCell::new(current));
    let focus = cx.focus_handle();
    let field = focus.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        let text = pressed.borrow().clone();
        let text = if text.is_empty() {
            "按下组合键…".to_string()
        } else {
            text
        };
        let keys = pressed.clone();
        let submit = |id: &'static str, label: &'static str, clear: bool| {
            let (done, pressed) = (done.clone(), pressed.clone());
            Button::new(id).label(label).on_click(move |_, window, cx| {
                let value = if clear {
                    String::new()
                } else {
                    pressed.borrow().clone()
                };
                if done(value, window, cx) {
                    window.close_dialog(cx);
                }
            })
        };
        dialog
            .title("设置快捷键")
            .w(px(360.))
            .child(
                div()
                    .id("hotkey-record")
                    .track_focus(&field)
                    .px_2()
                    .py_2()
                    .border_1()
                    .border_color(rgb(0x3b82f6))
                    .rounded_md()
                    .child(text)
                    .on_key_down(move |event: &KeyDownEvent, window, cx| {
                        let key = event.keystroke.key.as_str();
                        // Escape still closes the dialog.
                        if key == "escape" {
                            return;
                        }
                        let text = crate::settings::hotkey_text(key, &event.keystroke.modifiers);
                        if let Some(text) = text {
                            *keys.borrow_mut() = text;
                            window.refresh();
                        }
                        cx.stop_propagation();
                    }),
            )
            .footer(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(submit("hotkey-clear", "清除", true))
                    .child(submit("hotkey-ok", "确定", false).primary()),
            )
    });
    // After the dialog has taken the focus for itself.
    window.defer(cx, move |window, cx| window.focus(&focus, cx));
}
