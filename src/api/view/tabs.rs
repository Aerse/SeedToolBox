//! Tabs and the two-way link between the active draft and the inputs.

use gpui_kit::*;

use super::{ApiView, tree};
use crate::api::model::{KeyValue, Request};
use crate::api::url;

impl ApiView {
    /// Shows the active draft in the inputs.
    pub(super) fn load_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let draft = self.tab().draft.clone();
        let inputs = &self.inputs;
        macro_rules! set {
            ($($field:ident = $value:expr),+) => {$(
                inputs.$field.update(cx, |s, cx| s.set_value($value, window, cx));
            )+};
        }
        set!(
            name = draft.name.clone(),
            url = draft.url.clone(),
            token = draft.auth.token.clone(),
            username = draft.auth.username.clone(),
            password = draft.auth.password.clone(),
            key = draft.auth.key.clone(),
            value = draft.auth.value.clone(),
            file = draft.body.file.clone(),
            timeout = draft.options.timeout_seconds.to_string(),
            proxy = draft.options.proxy.clone(),
            raw = draft.body.raw.clone(),
            pre = draft.pre_script.clone(),
            test = draft.test_script.clone(),
            description = draft.description.clone()
        );
        macro_rules! rows {
            ($($field:ident = $value:expr),+) => {$(
                inputs.$field.update(cx, |s, cx| s.set(&$value, window, cx));
            )+};
        }
        rows!(
            params = draft.params,
            headers = draft.headers,
            url_encoded = draft.body.url_encoded,
            form_data = draft.body.form_data
        );
        cx.notify();
    }

    /// Takes the user's edits into the draft, keeping URL and params in step.
    pub(super) fn pull(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let inputs = &self.inputs;
        let before = self.tabs[self.active].draft.clone();
        let mut d = before.clone();
        macro_rules! text {
            ($field:ident) => {
                inputs.$field.read(cx).value().to_string()
            };
        }
        d.name = text!(name);
        d.url = text!(url);
        d.auth.token = text!(token);
        d.auth.username = text!(username);
        d.auth.password = text!(password);
        d.auth.key = text!(key);
        d.auth.value = text!(value);
        d.body.file = text!(file);
        d.options.proxy = text!(proxy);
        if let Ok(seconds) = text!(timeout).trim().parse() {
            d.options.timeout_seconds = seconds;
        }
        d.body.raw = text!(raw);
        d.pre_script = text!(pre);
        d.test_script = text!(test);
        d.description = text!(description);
        d.headers = inputs.headers.read(cx).items(cx);
        d.body.url_encoded = inputs.url_encoded.read(cx).items(cx);
        d.body.form_data = inputs.form_data.read(cx).items(cx);
        let params = inputs.params.read(cx).items(cx);
        if d.url != before.url {
            d.params = merge(url::parse(&d.url), &before.params);
            let shown = d.params.clone();
            inputs.params.update(cx, |s, cx| s.set(&shown, window, cx));
        } else if params != before.params {
            d.url = url::build(&d.url, &params);
            d.params = params;
            let text = d.url.clone();
            inputs.url.update(cx, |s, cx| s.set_value(text, window, cx));
        }
        if d != before {
            self.tabs[self.active].draft = d;
            self.persist_later(cx);
            cx.notify();
        }
    }

    /// Changes the draft from a button rather than an input.
    pub(super) fn edit(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Request)) {
        change(&mut self.tabs[self.active].draft);
        self.persist_later(cx);
        cx.notify();
    }

    pub(super) fn is_dirty(&self, index: usize) -> bool {
        let tab = &self.tabs[index];
        match tree::find(&self.data, &tab.request_id) {
            Some((_, saved)) => !tab.draft.same_edit(saved),
            None => !tab.draft.same_edit(&Request::default()),
        }
    }

    pub(super) fn select_tab(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.active = i;
        self.browsing = false;
        self.load_inputs(window, cx);
        self.persist();
    }

    pub(super) fn new_tab(
        &mut self,
        request_id: String,
        draft: Request,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.browsing = false;
        self.push_tab(request_id, draft);
        self.select_tab(self.tabs.len() - 1, window, cx);
    }

    /// Closes a tab, asking first when edits would be lost.
    pub(super) fn close_tab(&mut self, key: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(i) = self.tabs.iter().position(|t| t.key == key) else {
            return;
        };
        let tab = &self.tabs[i];
        let empty = tab.request_id.is_empty() && tab.draft.url.is_empty();
        if !self.is_dirty(i) || empty {
            return self.drop_tab(key, window, cx);
        }
        let text = format!("「{}」有没保存的修改，要保存吗？", tab.draft.name);
        let (save, discard) = (cx.entity(), cx.entity());
        crate::dialogs::yes_no_cancel(
            text,
            window,
            cx,
            move |window, cx| {
                // The save dialog can only open once this one has gone.
                let view = save.clone();
                window.defer(cx, move |window, cx| {
                    view.update(cx, |this, cx| this.save_and_close(key, window, cx));
                });
            },
            move |window, cx| {
                discard.update(cx, |this, cx| this.drop_tab(key, window, cx));
            },
        );
    }

    fn save_and_close(&mut self, key: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(i) = self.tabs.iter().position(|t| t.key == key) else {
            return;
        };
        self.select_tab(i, window, cx);
        self.save(window, cx);
        if self.is_dirty(i) || self.tabs[i].request_id.is_empty() {
            // A new request: close it once the save dialog is accepted.
            self.closing = Some(key);
        } else {
            self.drop_tab(key, window, cx);
        }
    }

    pub(super) fn drop_tab(&mut self, key: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(i) = self.tabs.iter().position(|t| t.key == key) else {
            return;
        };
        if let Some(sending) = self.tabs.remove(i).sending {
            sending.abort();
        }
        if self.tabs.is_empty() {
            self.push_tab(String::new(), Request::default());
        }
        let next = if self.active > i {
            self.active - 1
        } else {
            self.active.min(self.tabs.len() - 1)
        };
        self.select_tab(next, window, cx);
    }
}

/// The parsed rows with old descriptions, followed by the rows switched off.
fn merge(mut parsed: Vec<KeyValue>, old: &[KeyValue]) -> Vec<KeyValue> {
    let mut used = vec![false; old.len()];
    for row in &mut parsed {
        let found = (0..old.len()).find(|&i| !used[i] && old[i].enabled && old[i].key == row.key);
        if let Some(i) = found {
            used[i] = true;
            row.description = old[i].description.clone();
        }
    }
    parsed.extend(old.iter().filter(|r| !r.enabled).cloned());
    parsed
}
