//! The API request page: tabs, the request editor, the response and the sidebar.

mod actions;
mod editor;
mod inputs;
mod panels;
mod preview;
mod response;
mod runner;
mod send;
mod sidebar;
mod snippets;
mod tabs;
mod tree;

use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::prelude::*;
use gpui_kit::*;

use super::engine::Outcome;
use super::model::{self, Data, Request, TabState};
use crate::recovery::Recover;
use crate::safefile::{Backoff, SafeFile};
pub use inputs::Inputs;

struct Tab {
    /// Tells tabs apart while a request is in flight.
    key: usize,
    request_id: String,
    draft: Request,
    outcome: Option<Outcome>,
    sending: Option<tokio::task::AbortHandle>,
}

pub struct ApiView {
    data: Data,
    tabs: Vec<Tab>,
    active: usize,
    /// The tab to close once its "save as" dialog is accepted.
    closing: Option<usize>,
    next_key: usize,
    inputs: Inputs,
    section: usize,
    response_tab: usize,
    /// 0 pretty, 1 raw, 2 JSON tree, 3 preview.
    body_view: usize,
    preview: preview::Cache,
    show_history: bool,
    /// The narrow layout is showing the collections instead of the request.
    browsing: bool,
    /// Folders the user has folded.
    closed: std::collections::HashSet<String>,
    filter: Entity<gpui_kit::component::input::InputState>,
    _filter: Subscription,
    /// Shown instead of the request: folder settings, environments, runner, code.
    panel: Option<AnyView>,
    status: String,
    save_task: Option<Task<()>>,
    file: SafeFile,
    /// Whether `.bak` can be restored.
    backup: bool,
    /// Why the last save did not work, and when to try again.
    failed: Option<String>,
    backoff: Backoff,
    _retry: Task<()>,
    _close: [Subscription; 2],
}

impl ApiView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::open(crate::store::data_dir().join("api.json"), window, cx)
    }

    fn open(path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (file, data) = model::open(path);
        let backup = file.has_backup(model::checked);
        let data = match file.trouble() {
            None => data.unwrap_or_else(|| {
                let mut data = Data::default();
                tree::add_samples(&mut data);
                data
            }),
            // Shown only; the file refuses to be written.
            Some(_) => file.backup(model::checked).unwrap_or_default(),
        };
        let retry = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |this, cx| this.retry(cx)).is_err() {
                    break;
                }
            }
        });
        // Typing just before the window or the program closes is still unwritten.
        let close = [
            cx.on_app_quit(|this: &mut Self, _| {
                this.close();
                async {}
            }),
            cx.on_release(|this: &mut Self, _| this.close()),
        ];
        let inputs = Inputs::new(window, cx);
        let filter = cx.new(|cx| {
            gpui_kit::component::input::InputState::new(window, cx).placeholder("搜索请求")
        });
        let filtering = cx.observe(&filter, |_, _, cx| cx.notify());
        let mut this = Self {
            active: 0,
            closing: None,
            data,
            tabs: Vec::new(),
            next_key: 0,
            inputs,
            section: 0,
            response_tab: 0,
            body_view: 0,
            preview: Default::default(),
            show_history: false,
            browsing: false,
            closed: Default::default(),
            filter,
            _filter: filtering,
            panel: None,
            status: "就绪".into(),
            save_task: None,
            file,
            backup,
            failed: None,
            backoff: Default::default(),
            _retry: retry,
            _close: close,
        };
        this.open_tabs(window, cx);
        this
    }

    /// Shows the tabs `data` carries.
    fn open_tabs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            if let Some(sending) = &tab.sending {
                sending.abort();
            }
        }
        self.tabs.clear();
        for tab in std::mem::take(&mut self.data.tabs) {
            self.push_tab(tab.request_id, tab.draft);
        }
        if self.tabs.is_empty() {
            self.push_tab(String::new(), Request::default());
        }
        self.active = self.data.active_tab.min(self.tabs.len() - 1);
        self.closing = None;
        self.panel = None;
        self.load_inputs(window, cx);
    }

    fn recover(&mut self, way: Recover, window: &mut Window, cx: &mut Context<Self>) {
        // What was never saved is about to be replaced on screen.
        if self.failed.is_some() && !crate::recovery::locked(&self.file) {
            let kept = model::stored(self.snapshot())
                .map(|text| crate::store::set_unsaved(self.file.path(), text.as_bytes()));
            self.data.tabs.clear();
            if !matches!(kept, Ok(Ok(()))) {
                return self.say("未保存的改动另存失败，没有重读", cx);
            }
        }
        let path = self.file.path().to_path_buf();
        let data = match way {
            Recover::Retry => {
                let (file, data) = model::open(path);
                self.file = file;
                match self.file.trouble() {
                    Some(_) => return self.say("还是读不出来", cx),
                    None => data.unwrap_or_default(),
                }
            }
            Recover::Backup => match self.file.restore_backup(model::checked) {
                Ok(data) => data,
                Err(error) => return self.say(format!("恢复失败：{error}"), cx),
            },
            Recover::Empty => match self.file.start_over() {
                Ok(()) => Data::default(),
                Err(error) => return self.say(format!("操作失败：{error}"), cx),
            },
        };
        self.data = data;
        self.backup = self.file.has_backup(model::checked);
        self.failed = None;
        self.backoff.succeeded();
        self.save_task = None;
        self.open_tabs(window, cx);
        self.say("已重新载入", cx);
    }

    /// The warning above the page, while the file cannot be used or saved.
    fn bar(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let failed = self.failed.as_deref();
        let failed = failed.filter(|_| !crate::recovery::locked(&self.file));
        crate::recovery::bar(&self.file, self.backup, true, failed, cx, Self::recover)
    }

    fn push_tab(&mut self, request_id: String, draft: Request) {
        self.next_key += 1;
        self.tabs.push(Tab {
            key: self.next_key,
            request_id,
            draft,
            outcome: None,
            sending: None,
        });
    }

    fn tab(&self) -> &Tab {
        &self.tabs[self.active]
    }

    fn say(&mut self, status: impl Into<String>, cx: &mut Context<Self>) {
        self.status = status.into();
        cx.notify();
    }

    /// Writes the data file and reports `done`, unless the write failed and said so.
    fn persist_then_say(&mut self, done: impl Into<String>, cx: &mut Context<Self>) {
        self.persist();
        match self.failed {
            None => self.say(done, cx),
            Some(_) => cx.notify(),
        }
    }

    /// `data` with the open tabs; the caller clears them again.
    fn snapshot(&mut self) -> &Data {
        self.data.tabs = self
            .tabs
            .iter()
            .map(|t| TabState {
                request_id: t.request_id.clone(),
                draft: t.draft.clone(),
            })
            .collect();
        self.data.active_tab = self.active;
        &self.data
    }

    /// Writes the data file now.
    fn persist(&mut self) {
        self.snapshot();
        match model::save(&self.data, &mut self.file) {
            Ok(()) => {
                if self.failed.take().is_some() {
                    self.status = "已保存".into();
                }
                self.backoff.succeeded();
            }
            Err(error) => {
                self.status = format!("保存失败：{error}");
                self.failed = Some(error.to_string());
                self.backoff.failed();
            }
        }
        self.data.tabs.clear();
    }

    fn retry(&mut self, cx: &mut Context<Self>) {
        if self.failed.is_some() && self.file.trouble().is_none() && !self.backoff.waiting() {
            self.persist();
            cx.notify();
        }
    }

    fn close(&mut self) {
        if self.save_task.take().is_none() && self.failed.is_none()
            || crate::recovery::locked(&self.file)
        {
            return;
        }
        self.persist();
        if self.failed.is_some() {
            let text = model::stored(self.snapshot());
            self.data.tabs.clear();
            match text {
                Ok(text) => {
                    crate::store::rescue(self.file.path(), text.as_bytes(), self.failed.as_deref())
                }
                Err(e) => crate::win::alert(&format!("API 数据没有保存：{e}")),
            }
            // Said once.
            self.failed = None;
        }
    }

    /// Writes the data file once typing pauses.
    fn persist_later(&mut self, cx: &mut Context<Self>) {
        self.save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(600))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.save_task = None;
                this.persist();
                if this.failed.is_some() {
                    cx.notify();
                }
            });
        }));
    }
}

#[cfg(test)]
#[path = "view_test.rs"]
mod tests;
