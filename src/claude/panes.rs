//! Opening, closing and remembering terminals.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use gpui_kit::*;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};

use super::agent::Agent;
use super::data::{self, OpenPane, Parked};
use super::{Pane, Tab, Workbench, sidebar};
use crate::safefile::{Backoff, SafeFile};
use crate::term_settings::TermSettings;
use crate::terminal::{Launch, PaneAction, TerminalView};

/// Pause between starting restored terminals, so they do not all load at once.
const STAGGER: Duration = Duration::from_millis(1200);

/// Process id → parent id of every process.
fn parents() -> HashMap<u32, u32> {
    let mut found = HashMap::new();
    // SAFETY: the entry carries its size and the handle is closed before returning.
    unsafe {
        let Ok(handle) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return found;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut next = Process32FirstW(handle, &mut entry);
        while next.is_ok() {
            found.insert(entry.th32ProcessID, entry.th32ParentProcessID);
            next = Process32NextW(handle, &mut entry);
        }
        let _ = CloseHandle(handle);
    }
    found
}

impl Workbench {
    /// `data` is what `file` held, or the defaults when it held nothing usable.
    pub(super) fn new(
        file: SafeFile,
        data: data::Data,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let weak = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |this, cx| this.may_close(window, cx))
                .unwrap_or(true)
        });
        cx.on_app_quit(|this, cx| {
            this.flush(cx);
            async {}
        })
        .detach();
        cx.observe_window_bounds(window, |this, window, _| {
            let (bounds, maximized) = match window.window_bounds() {
                WindowBounds::Windowed(b) => (b, false),
                WindowBounds::Maximized(b) | WindowBounds::Fullscreen(b) => (b, true),
            };
            let (at, size) = (bounds.origin, bounds.size);
            this.data.window_bounds =
                Some([at.x, at.y, size.width, size.height].map(|v| f64::from(f32::from(v))));
            this.data.window_maximized = maximized;
        })
        .detach();
        cx.spawn(async move |this, cx| {
            for round in 1u32.. {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let alive = this.update(cx, |this, cx| {
                    if round % 5 == 0 {
                        this.track(cx);
                    }
                    this.save(cx);
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let (search, typed) = Workbench::search_box(window, cx);
        let mut this = Workbench {
            data: data::Data::default(),
            backup: file.has_backup(data::checked),
            file,
            error: None,
            retry: Backoff::default(),
            panes: Vec::new(),
            z: Vec::new(),
            queue: Vec::new(),
            starter: None,
            drag: None,
            search,
            filter: sidebar::Filter::All,
            _search: typed,
            area: Bounds::default(),
            saved: String::new(),
            focus,
        };
        this.adopt(data, window, cx);
        this
    }

    /// Takes over settings just read and brings their windows back.
    fn adopt(&mut self, mut data: data::Data, window: &mut Window, cx: &mut Context<Self>) {
        unshare(&mut data.parked, HashSet::new());
        // Restoring gives such a tab a conversation id, which has to reach the file.
        let unnamed: Vec<String> = data
            .parked
            .iter()
            .filter(|p| {
                let named = Agent::parse(&p.agent).is_some_and(Agent::names_sessions);
                !p.shell && named && p.session_id.is_none()
            })
            .map(|p| p.id.clone())
            .collect();
        let migrated = data.migrated;
        self.data = data;
        self.restore(window, cx);
        let mut tabs = self.panes.iter().flat_map(|p| &p.tabs);
        let out_of_date = migrated || tabs.any(|t| unnamed.contains(&t.id));
        // Nothing is written until something differs from what was read.
        self.saved = if out_of_date {
            String::new()
        } else {
            serde_json::to_string(&self.snapshot()).unwrap_or_default()
        };
        cx.notify();
    }

    /// Whether the settings could not be read, so that nothing may be edited.
    pub(super) fn locked(&self) -> bool {
        crate::recovery::locked(&self.file)
    }

    /// Reads the file again after it could not be used.
    pub(super) fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(folder) = self.file.path().parent() else {
            return;
        };
        let (file, data) = data::open(folder);
        self.backup = file.has_backup(data::checked);
        self.file = file;
        if self.file.trouble().is_none() {
            self.adopt(data.unwrap_or_default(), window, cx);
        }
        cx.notify();
    }

    pub(super) fn restore_backup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.file.restore_backup(data::checked) {
            Ok(data) => self.adopt(data, window, cx),
            Err(error) => crate::toast::show(format!("恢复失败：{error}"), cx),
        }
    }

    pub(super) fn start_over(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.file.start_over() {
            Ok(()) => self.adopt(data::Data::default(), window, cx),
            Err(error) => crate::toast::show(format!("无法另存旧配置：{error}"), cx),
        }
    }

    /// Brings back the windows that were open, starting what is on screen one at a time.
    fn restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut stack = Vec::new();
        for open in std::mem::take(&mut self.data.open) {
            if self.folder(&open.folder).is_none() || self.pane_mut(&open.folder).is_some() {
                continue;
            }
            let (mine, others) = std::mem::take(&mut self.data.parked)
                .into_iter()
                .partition::<Vec<_>, _>(|p| p.folder == open.folder);
            self.data.parked = others;
            if mine.is_empty() {
                continue;
            }
            let tabs: Vec<Tab> = mine
                .into_iter()
                .map(|p| self.tab(&open.folder, Some(p), false, true, cx))
                .collect();
            let active = tabs.iter().position(|t| t.id == open.active).unwrap_or(0);
            if !open.minimized {
                stack.push((open.z, open.folder.clone(), tabs[active].id.clone()));
            }
            self.panes.push(Pane {
                folder: open.folder,
                tabs,
                active,
                minimized: open.minimized,
                maximized: open.maximized,
            });
        }
        if stack.is_empty() {
            return;
        }
        stack.sort_by_key(|(z, ..)| *z);
        self.z = stack.iter().map(|(_, f, _)| f.clone()).collect();
        // Topmost first.
        self.queue = stack.into_iter().rev().map(|(.., id)| id).collect();
        if let Some(tab) = self
            .z
            .last()
            .and_then(|f| self.panes.iter().find(|p| &p.folder == f))
            .and_then(|p| p.tabs.get(p.active))
        {
            let handle = tab.view.read(cx).focus_handle.clone();
            handle.focus(window, cx);
        }
        self.run_queue(cx);
    }

    /// Starts the queued tabs, the first at once and the rest one at a time.
    pub(super) fn run_queue(&mut self, cx: &mut Context<Self>) {
        self.starter = Some(cx.spawn(async move |this, cx| {
            loop {
                let more = this.update(cx, |this, cx| {
                    if !this.queue.is_empty() {
                        let id = this.queue.remove(0);
                        this.start(&id, cx);
                    }
                    !this.queue.is_empty()
                });
                if !matches!(more, Ok(true)) {
                    break;
                }
                cx.background_executor().timer(STAGGER).await;
            }
        }));
    }

    /// Starts a tab's program if it has not been, jumping the queue.
    pub(super) fn start(&mut self, tab: &str, cx: &mut Context<Self>) {
        self.queue.retain(|id| id != tab);
        if let Some(t) = self
            .panes
            .iter()
            .flat_map(|p| &p.tabs)
            .find(|t| t.id == tab)
        {
            t.view.update(cx, |view, cx| view.start(cx));
        }
    }

    /// Follows `/resume` and `/clear`, which change a tab's conversation.
    fn track(&mut self, cx: &mut Context<Self>) {
        let running = data::running_conversations();
        let parents = if running.is_empty() {
            HashMap::new()
        } else {
            parents()
        };
        let mut changed = false;
        for tab in self.panes.iter_mut().flat_map(|p| &mut p.tabs) {
            if tab.shell || Agent::parse(&tab.agent) != Some(Agent::Claude) {
                continue;
            }
            let view = tab.view.read(cx);
            let shell = view.pid.get().filter(|_| !view.exited);
            let found = shell.and_then(|shell| {
                let mut found = running.iter();
                found.find(|(pid, _)| data::descends(&parents, **pid, shell))
            });
            if let Some((_, (id, _))) = found {
                tab.session_id = Some(id.clone());
            }
            let reported = found.and_then(|(_, (_, status))| status.clone());
            changed |= tab.reported != reported;
            tab.reported = reported;
        }
        if changed {
            cx.notify();
        }
    }

    /// Saves changes, leaving a failed write alone for a while.
    pub(super) fn save(&mut self, cx: &mut Context<Self>) {
        if !self.retry.waiting() {
            self.flush(cx);
        }
    }

    /// Saves changes now.
    pub(super) fn flush(&mut self, cx: &mut Context<Self>) {
        if self.file.trouble().is_some() {
            return;
        }
        let data = self.snapshot();
        let Ok(plain) = serde_json::to_string(&data) else {
            return;
        };
        let result = if plain == self.saved {
            Ok(())
        } else {
            data::save(&mut self.file, &data)
        };
        match result {
            Ok(()) => {
                self.saved = plain;
                self.retry.succeeded();
                if self.error.take().is_some() {
                    cx.notify();
                }
            }
            Err(error) => {
                self.retry.failed();
                let error = error.to_string();
                if self.error.as_ref() != Some(&error) {
                    crate::toast::show(format!("无法保存工作台设置：{error}"), cx);
                    self.error = Some(error);
                }
                cx.notify();
            }
        }
    }

    /// Whether there are changes the file does not have.
    pub(super) fn unsaved(&self) -> bool {
        serde_json::to_string(&self.snapshot()).is_ok_and(|plain| plain != self.saved)
    }

    /// The parked tabs plus the open Claude ones.
    fn snapshot(&self) -> data::Data {
        let mut data = self.data.clone();
        for pane in &self.panes {
            data.parked
                .extend(pane.tabs.iter().filter(|t| !t.shell).map(|t| Parked {
                    id: t.id.clone(),
                    folder: pane.folder.clone(),
                    session_id: t.session_id.clone(),
                    agent: t.agent.clone(),
                    shell: false,
                }));
        }
        data.open = self
            .panes
            .iter()
            .filter(|p| p.tabs.iter().any(|t| !t.shell))
            .map(|p| OpenPane {
                folder: p.folder.clone(),
                active: p
                    .tabs
                    .get(p.active)
                    .map(|t| t.id.clone())
                    .unwrap_or_default(),
                minimized: p.minimized,
                maximized: p.maximized,
                z: self.z.iter().position(|f| *f == p.folder).unwrap_or(0),
            })
            .collect();
        data
    }

    /// What to run for a tab, choosing its conversation id on the way.
    /// `reopened` is a tab that ran before. An agent this version does not know gets
    /// a plain shell, and keeps what was saved about it.
    fn launch(
        &self,
        folder: &str,
        agent: Option<Agent>,
        session: &mut Option<String>,
        reopened: bool,
    ) -> Launch {
        let folder = self.folder(folder).cloned().unwrap_or_default();
        let program = crate::shells::ALL
            .iter()
            .find(|s| s.id == self.data.shell)
            .unwrap_or_else(|| crate::shells::get("powershell"));
        let command = match agent {
            None => String::new(),
            Some(agent) => {
                // A fresh start needs a fresh id: Pi would continue a known one, and
                // Claude Code refuses to create a conversation that already exists.
                if !folder.resume {
                    *session = None;
                }
                if agent.names_sessions() {
                    session.get_or_insert_with(data::new_guid);
                }
                let resume = folder.resume
                    && match (agent, session.as_deref()) {
                        (Agent::Claude, Some(id)) => data::has_conversation(id),
                        _ => true,
                    };
                let command = data::base_command(&self.data, &folder, agent);
                agent.line(&command, session.as_deref(), reopened, resume)
            }
        };
        Launch {
            // Tests never run a shell or an agent, whatever a redraw may start.
            program: if cfg!(test) {
                "stb-test-no-shell".into()
            } else {
                program.program.clone()
            },
            args: data::shell_args(program.id, &command),
            folder: folder.path.into(),
            shift_enter_newline: agent.is_some(),
        }
    }

    pub(super) fn open_tab(
        &mut self,
        folder: &str,
        parked: Option<Parked>,
        shell: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab = self.tab(folder, parked, shell, false, cx);
        self.add_tab(folder, tab, window, cx);
    }

    /// A new tab running `agent`, whatever the folder's own is.
    pub(super) fn open_agent(
        &mut self,
        folder: &str,
        agent: Agent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let parked = Parked {
            id: data::new_guid().replace('-', ""),
            folder: folder.into(),
            agent: agent.stored(),
            ..Default::default()
        };
        let tab = self.make_tab(folder, parked, false, false, cx);
        self.add_tab(folder, tab, window, cx);
    }

    fn add_tab(&mut self, folder: &str, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        match self.panes.iter_mut().find(|p| p.folder == folder) {
            Some(pane) => {
                pane.tabs.push(tab);
                pane.active = pane.tabs.len() - 1;
                pane.minimized = false;
            }
            None => {
                self.panes.push(Pane {
                    folder: folder.into(),
                    tabs: vec![tab],
                    active: 0,
                    minimized: false,
                    maximized: false,
                });
                self.place_new(folder);
                self.arrange();
            }
        }
        self.activate(folder, window, cx);
    }

    /// A new tab; a `deferred` one does not run until started.
    pub(super) fn tab(
        &self,
        folder: &str,
        parked: Option<Parked>,
        shell: bool,
        deferred: bool,
        cx: &mut Context<Self>,
    ) -> Tab {
        let reopened = parked.is_some();
        let parked = parked.unwrap_or_else(|| Parked {
            id: data::new_guid().replace('-', ""),
            // A new tab runs what the folder is set to.
            agent: self
                .folder(folder)
                .map(|f| f.agent.clone())
                .unwrap_or_default(),
            shell,
            ..Default::default()
        });
        self.make_tab(folder, Parked { shell, ..parked }, reopened, deferred, cx)
    }

    fn make_tab(
        &self,
        folder: &str,
        parked: Parked,
        reopened: bool,
        deferred: bool,
        cx: &mut Context<Self>,
    ) -> Tab {
        let Parked {
            id,
            mut session_id,
            shell,
            mut agent,
            ..
        } = parked;
        if shell {
            agent.clear();
        }
        let running = Agent::parse(&agent).filter(|_| !shell);
        let launch = self.launch(folder, running, &mut session_id, reopened);
        let options = TermSettings::load(&crate::hosts::Book::load());
        let view = cx.new(|cx| {
            if deferred {
                TerminalView::deferred(options, launch, cx)
            } else {
                TerminalView::command(options, launch, cx)
            }
        });
        let tab_id = id.clone();
        let subs = [
            cx.observe(&view, |_, _, cx| cx.notify()),
            cx.subscribe(&view, move |this, _, action, cx| {
                if matches!(action, PaneAction::Relaunch) {
                    this.restart(&tab_id, cx);
                }
            }),
        ];
        Tab {
            id,
            session_id,
            shell,
            agent,
            reported: None,
            view,
            seen: 0,
            _subs: subs,
        }
    }

    pub(super) fn restart(&mut self, tab: &str, cx: &mut Context<Self>) {
        let Some((folder, mut session, agent, view)) = self.panes.iter().find_map(|p| {
            let t = p.tabs.iter().find(|t| t.id == tab)?;
            Some((
                p.folder.clone(),
                t.session_id.clone(),
                Agent::parse(&t.agent).filter(|_| !t.shell),
                t.view.clone(),
            ))
        }) else {
            return;
        };
        let launch = self.launch(&folder, agent, &mut session, true);
        if let Some(t) = self
            .panes
            .iter_mut()
            .flat_map(|p| &mut p.tabs)
            .find(|t| t.id == tab)
        {
            t.session_id = session;
        }
        view.update(cx, |view, cx| view.relaunch(launch, cx));
    }
}

/// Two tabs can reach one conversation through `/resume`. Only the first keeps it, so
/// that reopening them does not run it twice; the others start a new one.
pub(super) fn unshare(parked: &mut [Parked], mut taken: HashSet<String>) {
    for tab in parked {
        if let Some(id) = &tab.session_id
            && !taken.insert(id.clone())
        {
            tab.session_id = None;
        }
    }
}
