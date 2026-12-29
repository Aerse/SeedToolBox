//! Opening, closing and remembering terminals.

use std::collections::HashMap;
use std::time::Duration;

use gpui_kit::*;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};

use super::data::{self, OpenPane, Parked};
use super::{Pane, Tab, Workbench};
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
    pub(super) fn new(data: data::Data, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let weak = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |this, cx| this.may_close(window, cx))
                .unwrap_or(true)
        });
        cx.on_app_quit(|this, cx| {
            this.save(cx);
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
        let mut this = Workbench {
            data,
            panes: Vec::new(),
            z: Vec::new(),
            queue: Vec::new(),
            drag: None,
            area: Bounds::default(),
            saved: String::new(),
            focus,
        };
        this.restore(window, cx);
        this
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
        cx.spawn(async move |this, cx| {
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
        })
        .detach();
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
        if running.is_empty() {
            return;
        }
        let parents = parents();
        for tab in self.panes.iter_mut().flat_map(|p| &mut p.tabs) {
            let Some(shell) = tab.view.read(cx).pid.get() else {
                continue;
            };
            if tab.shell || tab.view.read(cx).exited {
                continue;
            }
            if let Some((_, id)) = running
                .iter()
                .find(|(pid, _)| data::descends(&parents, **pid, shell))
            {
                tab.session_id = Some(id.clone());
            }
        }
    }

    /// The parked tabs plus the open Claude ones.
    pub(super) fn save(&mut self, _cx: &mut Context<Self>) {
        let mut data = self.data.clone();
        for pane in &self.panes {
            data.parked
                .extend(pane.tabs.iter().filter(|t| !t.shell).map(|t| Parked {
                    id: t.id.clone(),
                    folder: pane.folder.clone(),
                    session_id: t.session_id.clone(),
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
        let Ok(plain) = serde_json::to_string(&data) else {
            return;
        };
        if plain == self.saved {
            return;
        }
        match data::save(&crate::store::data_dir(), &data) {
            Ok(()) => self.saved = plain,
            Err(error) => eprintln!("无法保存工作台设置：{error}"),
        }
    }

    /// What to run for a tab, choosing its conversation id on the way.
    fn launch(&self, folder: &str, session: &mut Option<String>, shell: bool) -> Launch {
        let folder = self.folder(folder).cloned().unwrap_or_default();
        let program = crate::shells::ALL
            .iter()
            .find(|s| s.id == self.data.shell)
            .unwrap_or_else(|| crate::shells::get("powershell"));
        let command = if shell {
            String::new()
        } else {
            let id = session.get_or_insert_with(data::new_guid);
            let resume = folder.resume && data::has_conversation(id);
            data::command_line(&self.data, &folder, id, resume)
        };
        Launch {
            program: program.program.clone(),
            args: data::shell_args(program.id, &command),
            folder: folder.path.into(),
            shift_enter_newline: !shell,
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
    fn tab(
        &self,
        folder: &str,
        parked: Option<Parked>,
        shell: bool,
        deferred: bool,
        cx: &mut Context<Self>,
    ) -> Tab {
        let (id, mut session_id) = match parked {
            Some(p) => (p.id, p.session_id),
            None => (data::new_guid().replace('-', ""), None),
        };
        let launch = self.launch(folder, &mut session_id, shell);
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
            view,
            seen: 0,
            _subs: subs,
        }
    }

    pub(super) fn restart(&mut self, tab: &str, cx: &mut Context<Self>) {
        let Some((folder, mut session, shell, view)) = self.panes.iter().find_map(|p| {
            let t = p.tabs.iter().find(|t| t.id == tab)?;
            Some((
                p.folder.clone(),
                t.session_id.clone(),
                t.shell,
                t.view.clone(),
            ))
        }) else {
            return;
        };
        let launch = self.launch(&folder, &mut session, shell);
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
