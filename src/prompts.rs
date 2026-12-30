//! The password and host key questions a connecting session asks.

use std::cell::RefCell;

use futures::channel::oneshot;
use gpui_kit::{App, Window};

use crate::dialogs::{self, Kind};

pub fn ask(
    title: String,
    secret: bool,
    reply: oneshot::Sender<String>,
    window: &mut Window,
    cx: &mut App,
) {
    let reply = RefCell::new(Some(reply));
    let kind = if secret { Kind::Secret } else { Kind::Text };
    let fields = [(title, String::new(), kind)];
    dialogs::typed_form("身份验证", &fields, window, cx, move |values, _, _| {
        if let (Some(reply), Some(value)) = (reply.take(), values.into_iter().next()) {
            let _ = reply.send(value);
        }
        true
    });
}

/// `trusted` receives the address and key once the user accepts them.
pub fn trust_key(
    (address, key, known): (String, String, Option<String>),
    reply: oneshot::Sender<bool>,
    window: &mut Window,
    cx: &mut App,
    trusted: impl Fn((String, String), &mut App) + 'static,
) {
    let text = match &known {
        Some(old) => format!(
            "警告：{address} 的主机密钥已改变，可能有人在冒充服务器。\n原来：{old}\n现在：{key}\n仍然信任并连接？"
        ),
        None => format!("首次连接 {address}\n密钥指纹：{key}\n信任并连接？"),
    };
    let reply = RefCell::new(Some(reply));
    let accept = move |_: &mut Window, cx: &mut App| {
        if let Some(reply) = reply.take() {
            let _ = reply.send(true);
        }
        trusted((address.clone(), key.clone()), cx);
    };
    // A changed key may be an impostor: accepting it must be deliberate.
    match known {
        Some(_) => dialogs::confirm_danger(text, window, cx, accept),
        None => dialogs::confirm(text, window, cx, accept),
    }
}

pub fn confirm(text: String, reply: oneshot::Sender<bool>, window: &mut Window, cx: &mut App) {
    let reply = RefCell::new(Some(reply));
    dialogs::confirm(text, window, cx, move |_, _| {
        if let Some(reply) = reply.take() {
            let _ = reply.send(true);
        }
    });
}
