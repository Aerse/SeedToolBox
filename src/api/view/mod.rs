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
    path: PathBuf,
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
}

impl ApiView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let path = crate::store::data_dir().join("api.json");
        let mut data = model::load(&path);
        tree::add_samples(&mut data);
        let saved = std::mem::take(&mut data.tabs);
        let inputs = Inputs::new(window, cx);
        let filter = cx.new(|cx| {
            gpui_kit::component::input::InputState::new(window, cx).placeholder("搜索请求")
        });
        let filtering = cx.observe(&filter, |_, _, cx| cx.notify());
        let mut this = Self {
            active: data.active_tab,
            closing: None,
            data,
            path,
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
        };
        for tab in saved {
            this.push_tab(tab.request_id, tab.draft);
        }
        if this.tabs.is_empty() {
            this.push_tab(String::new(), Request::default());
        }
        this.active = this.active.min(this.tabs.len() - 1);
        this.load_inputs(window, cx);
        this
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

    /// Writes the data file now.
    fn persist(&mut self) {
        self.data.tabs = self
            .tabs
            .iter()
            .map(|t| TabState {
                request_id: t.request_id.clone(),
                draft: t.draft.clone(),
            })
            .collect();
        self.data.active_tab = self.active;
        if let Err(error) = model::save(&self.data, &self.path) {
            self.status = format!("保存失败：{error}");
        }
        self.data.tabs.clear();
    }

    /// Writes the data file once typing pauses.
    fn persist_later(&mut self, cx: &mut Context<Self>) {
        self.save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(600))
                .await;
            let _ = this.update(cx, |this, _| this.persist());
        }));
    }
}
