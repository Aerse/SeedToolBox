//! The editor's input controls; one set shows whichever tab is active.

use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::ApiView;
use crate::api::kv::{Changed, Columns, KvEditor};

pub struct Inputs {
    pub name: Entity<InputState>,
    pub url: Entity<InputState>,
    pub token: Entity<InputState>,
    pub username: Entity<InputState>,
    pub password: Entity<InputState>,
    pub key: Entity<InputState>,
    pub value: Entity<InputState>,
    pub file: Entity<InputState>,
    pub timeout: Entity<InputState>,
    pub proxy: Entity<InputState>,
    pub raw: Entity<TextareaState>,
    pub pre: Entity<TextareaState>,
    pub test: Entity<TextareaState>,
    pub description: Entity<TextareaState>,
    pub params: Entity<KvEditor>,
    pub headers: Entity<KvEditor>,
    pub url_encoded: Entity<KvEditor>,
    pub form_data: Entity<KvEditor>,
    _subscriptions: Vec<Subscription>,
}

impl Inputs {
    pub fn new(window: &mut Window, cx: &mut Context<ApiView>) -> Self {
        let mut subscriptions = Vec::new();
        let mut line = |hint: &'static str, window: &mut Window, cx: &mut Context<ApiView>| {
            let state = cx.new(|cx| InputState::new(window, cx).placeholder(hint));
            subscriptions.push(cx.subscribe_in(
                &state,
                window,
                |this: &mut ApiView, state, e: &InputEvent, window, cx| match e {
                    InputEvent::Change => this.pull(window, cx),
                    InputEvent::PressEnter { .. } if *state == this.inputs.url => {
                        this.send(window, cx)
                    }
                    _ => {}
                },
            ));
            state
        };
        let name = line("请求名称", window, cx);
        let url = line("输入 URL，可以用 {{变量}}", window, cx);
        let token = line("Token", window, cx);
        let username = line("用户名", window, cx);
        let password = line("密码", window, cx);
        let key = line("Key，比如 X-Api-Key", window, cx);
        let value = line("Value", window, cx);
        let file = line("文件路径", window, cx);
        let timeout = line("60", window, cx);
        let proxy = line("http://host:port", window, cx);
        let mut area = |hint: &'static str, window: &mut Window, cx: &mut Context<ApiView>| {
            let state = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .soft_wrap(true)
                    .placeholder(hint)
            });
            subscriptions.push(cx.subscribe_in(
                &state,
                window,
                |this: &mut ApiView, _, e: &InputEvent, window, cx| {
                    if matches!(e, InputEvent::Change) {
                        this.pull(window, cx);
                    }
                },
            ));
            state
        };
        let raw = area("请求体", window, cx);
        let pre = area(
            "发送前运行的 JavaScript，可以用 pm.environment.set、pm.request.headers.add 等",
            window,
            cx,
        );
        let test = area(
            "收到响应后运行的 JavaScript，用 pm.test 和 pm.expect 写断言",
            window,
            cx,
        );
        let description = area("说明", window, cx);
        let mut table = |file: bool, window: &mut Window, cx: &mut Context<ApiView>| {
            let columns = Columns {
                file,
                secret: false,
            };
            let editor = cx.new(|cx| KvEditor::new(columns, window, cx));
            subscriptions.push(cx.subscribe_in(
                &editor,
                window,
                |this: &mut ApiView, _, _: &Changed, window, cx| this.pull(window, cx),
            ));
            editor
        };
        let params = table(false, window, cx);
        let headers = table(false, window, cx);
        let url_encoded = table(false, window, cx);
        let form_data = table(true, window, cx);
        Self {
            name,
            url,
            token,
            username,
            password,
            key,
            value,
            file,
            timeout,
            proxy,
            raw,
            pre,
            test,
            description,
            params,
            headers,
            url_encoded,
            form_data,
            _subscriptions: subscriptions,
        }
    }
}
