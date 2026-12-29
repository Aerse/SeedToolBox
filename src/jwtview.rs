//! The JWT 解码/校验 tool.

use std::path::PathBuf;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::jwt;

const ALGS: [&str; 3] = ["HS256", "HS384", "HS512"];

#[derive(Clone, Copy)]
enum Tone {
    Plain,
    Good,
    Bad,
}

pub struct JwtView {
    token: Entity<TextareaState>,
    key: Entity<TextareaState>,
    header: Entity<TextareaState>,
    payload: Entity<TextareaState>,
    alg: usize,
    status: (String, Tone),
    verify: (String, Tone),
    _subscriptions: Vec<Subscription>,
}

impl JwtView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let area = |window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| TextareaState::new(window, cx).soft_wrap(true))
        };
        let token = area(window, cx);
        let key = area(window, cx);
        let subscriptions = vec![
            cx.subscribe_in(&token, window, |this, _, event, window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.decode(window, cx);
                }
            }),
            cx.subscribe(&key, |this, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    this.check(cx);
                }
            }),
        ];
        Self {
            token,
            key,
            header: area(window, cx),
            payload: area(window, cx),
            alg: 0,
            status: (String::new(), Tone::Plain),
            verify: (String::new(), Tone::Plain),
            _subscriptions: subscriptions,
        }
    }

    /// The token without a pasted "Bearer " prefix.
    fn bare_token(&self, cx: &App) -> String {
        let value = self.token.read(cx).value();
        let text = value.trim();
        match text.get(..7) {
            Some(prefix) if prefix.eq_ignore_ascii_case("bearer ") => text[7..].trim().into(),
            _ => text.into(),
        }
    }

    fn decode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let token = self.bare_token(cx);
        let (mut header, mut payload) = (String::new(), String::new());
        self.status = (String::new(), Tone::Plain);
        if !token.is_empty() {
            match jwt::decode(&token) {
                Ok(d) => {
                    header = format!("{:#}", d.header);
                    payload = format!("{:#}", d.payload);
                    let tone = if jwt::expired(&d.payload) {
                        Tone::Bad
                    } else {
                        Tone::Plain
                    };
                    self.status = (jwt::describe(&d.payload, d.signed), tone);
                    if let Some(i) = ALGS.iter().position(|a| *a == d.alg) {
                        self.alg = i;
                    }
                }
                Err(error) => self.status = (format!("无法解析：{error}"), Tone::Bad),
            }
        }
        self.header
            .update(cx, |state, cx| state.set_value(header, window, cx));
        self.payload
            .update(cx, |state, cx| state.set_value(payload, window, cx));
        self.check(cx);
    }

    /// Verifies the signature with whatever is in the key box.
    fn check(&mut self, cx: &mut Context<Self>) {
        let token = self.bare_token(cx);
        self.verify = verdict(&token, &self.key.read(cx).value());
        cx.notify();
    }

    fn sign(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let secret = self.key.read(cx).value();
        let secret = secret.trim_end_matches(['\r', '\n']);
        let result = if secret.is_empty() {
            Err("请先在密钥框填写签名用的密钥".to_string())
        } else {
            jwt::sign(
                ALGS[self.alg],
                &self.header.read(cx).value(),
                &self.payload.read(cx).value(),
                secret,
            )
        };
        match result {
            Ok(token) => {
                self.token
                    .update(cx, |state, cx| state.set_value(token, window, cx));
                self.decode(window, cx);
            }
            Err(error) => {
                self.verify = (error, Tone::Bad);
                cx.notify();
            }
        }
    }

    /// A file dropped on the token or key box.
    fn load(&mut self, key: bool, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let bytes = match std::fs::metadata(&path) {
            Ok(m) if m.len() > 1024 * 1024 => Err("文件超过 1 MB，太大了".to_string()),
            _ => std::fs::read(&path).map_err(|e| format!("读取失败：{e}")),
        };
        match bytes {
            Ok(bytes) => {
                let text = crate::import::decode(&bytes);
                let state = if key { &self.key } else { &self.token };
                state.update(cx, |state, cx| state.set_value(text, window, cx));
                self.decode(window, cx);
            }
            Err(error) => {
                self.status = (error, Tone::Bad);
                cx.notify();
            }
        }
    }

    fn dropped(
        key: bool,
        cx: &mut Context<Self>,
    ) -> impl Fn(&ExternalPaths, &mut Window, &mut App) + use<> {
        let view = cx.entity();
        move |paths: &ExternalPaths, window, cx| {
            if let Some(path) = paths.paths().first() {
                view.update(cx, |this, cx| this.load(key, path.clone(), window, cx));
            }
        }
    }

    fn titled(title: &'static str, state: &Entity<TextareaState>) -> Div {
        div().flex().flex_col().gap_1().child(title).child(
            div()
                .flex_1()
                .min_h_0()
                .child(Textarea::new(state).h_full()),
        )
    }
}

fn verdict(token: &str, key: &str) -> (String, Tone) {
    let none = (String::new(), Tone::Plain);
    if token.is_empty() {
        return none;
    }
    let Ok(d) = jwt::decode(token) else {
        return none;
    };
    let alg = d.alg;
    if alg.is_empty() || alg.eq_ignore_ascii_case("none") {
        let text = "⚠ alg 为 none：Token 没有签名，任何人都能伪造，服务端不应接受";
        return (text.into(), Tone::Bad);
    }
    if !d.signed || token.split('.').count() != 3 {
        let text = format!("⚠ 头部声明 {alg}，但 Token 没有签名段");
        return (text, Tone::Bad);
    }
    let key = if jwt::is_rsa(&alg) {
        key
    } else {
        key.trim_end_matches(['\r', '\n'])
    };
    if key.trim().is_empty() {
        return (format!("签名算法 {alg}，填写密钥后自动校验"), Tone::Plain);
    }
    match jwt::verify(&alg, token, key) {
        Err(error) => (format!("无法校验：{error}"), Tone::Bad),
        Ok(false) => (format!("✗ {alg} 签名无效"), Tone::Bad),
        Ok(true) => match jwt::is_hmac(&alg)
            .then(|| jwt::weak_secret(&alg, key))
            .flatten()
        {
            Some(weak) => (
                format!("✓ {alg} 签名有效，但⚠ {weak}，容易被暴力破解"),
                Tone::Bad,
            ),
            None => (format!("✓ {alg} 签名有效"), Tone::Good),
        },
    }
}

fn line(status: &(String, Tone)) -> Div {
    let line = div().text_sm().child(status.0.clone());
    match status.1 {
        Tone::Plain => line,
        Tone::Good => line.text_color(rgb(0x3fae5a)),
        Tone::Bad => line.text_color(rgb(0xe5604d)),
    }
}

impl Render for JwtView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let token = Self::titled("Token", &self.token)
            .id("jwt-token")
            .h(px(130.))
            .on_drop(Self::dropped(false, cx));
        let key = Self::titled(
            "密钥：HS* 填共享密钥，RS* 填 PEM 公钥或证书（可拖入文件）",
            &self.key,
        )
        .id("jwt-key")
        .h(px(90.))
        .on_drop(Self::dropped(true, cx));
        let parts = div()
            .flex_1()
            .min_h_0()
            .flex()
            .gap_2()
            .child(Self::titled("头部 Header（可编辑后签名）", &self.header).flex_1())
            .child(Self::titled("载荷 Payload（可编辑后签名）", &self.payload).flex_1());
        let sign = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child("签发")
            .child(
                Button::new("jwt-alg")
                    .label(ALGS[self.alg])
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.alg = (this.alg + 1) % ALGS.len();
                        cx.notify();
                    })),
            )
            .child(
                Button::new("jwt-sign")
                    .label("用上面的头部、载荷和密钥生成 Token")
                    .primary()
                    .on_click(cx.listener(|this, _, window, cx| this.sign(window, cx))),
            )
            .child(
                Button::new("jwt-copy")
                    .label("复制 Token")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let token = this.token.read(cx).value().trim().to_string();
                        cx.write_to_clipboard(ClipboardItem::new_string(token));
                    })),
            );
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .child(token)
            .child(key)
            .child(parts)
            .child(sign)
            .child(line(&self.verify))
            .child(line(&self.status))
    }
}
