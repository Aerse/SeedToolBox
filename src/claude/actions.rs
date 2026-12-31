//! What the menus and buttons do.

use super::agent::Agent;
use std::path::PathBuf;

use gpui_kit::*;

use super::data::{self, Folder};
use super::{Pane, Workbench, panes};
use crate::dialogs::{self, Kind};

impl Workbench {
    pub(super) fn folder(&self, id: &str) -> Option<&Folder> {
        self.data.folders.iter().find(|f| f.id == id)
    }

    pub(super) fn pane_mut(&mut self, folder: &str) -> Option<&mut Pane> {
        self.panes.iter_mut().find(|p| p.folder == folder)
    }

    /// Raises a folder's window and focuses its terminal.
    pub(super) fn activate(&mut self, folder: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.z.retain(|f| f != folder);
        self.z.push(folder.to_string());
        if let Some(pane) = self.pane_mut(folder)
            && let Some(tab) = pane.tabs.get(pane.active)
        {
            let (id, handle) = (tab.id.clone(), tab.view.read(cx).focus_handle.clone());
            handle.focus(window, cx);
            self.start(&id, cx);
        }
        cx.notify();
    }

    /// Opens the folder's window: the one there, else its parked tabs, else a new one.
    pub(super) fn show(&mut self, folder: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.touch(folder);
        if let Some(pane) = self.pane_mut(folder) {
            pane.minimized = false;
            self.arrange();
            return self.activate(folder, window, cx);
        }
        if let Some(i) = self.data.folders.iter().position(|f| f.id == folder) {
            let opened = self.data.folders.remove(i);
            self.data.folders.insert(0, opened);
        }
        let (mut mine, others) = std::mem::take(&mut self.data.parked)
            .into_iter()
            .partition::<Vec<_>, _>(|p| p.folder == folder);
        self.data.parked = others;
        let open = self.panes.iter().flat_map(|p| &p.tabs);
        panes::unshare(
            &mut mine,
            open.filter_map(|t| t.session_id.clone()).collect(),
        );
        if mine.is_empty() {
            return self.open_tab(folder, None, false, window, cx);
        }
        for parked in mine {
            let shell = parked.shell;
            self.open_tab(folder, Some(parked), shell, window, cx);
        }
    }

    /// Notes that a folder was just used.
    pub(super) fn touch(&mut self, folder: &str) {
        if let Some(f) = self.data.folders.iter_mut().find(|f| f.id == folder) {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
            f.last_used = now.ok().map(|d| d.as_secs());
        }
    }

    pub(super) fn toggle_favorite(&mut self, id: &str, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(f) = self.data.folders.iter_mut().find(|f| f.id == id) {
            f.favorite = !f.favorite;
            cx.notify();
        }
    }

    /// Only takes the folder out of 最近; the project and its conversations stay.
    pub(super) fn forget_use(&mut self, id: &str, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(f) = self.data.folders.iter_mut().find(|f| f.id == id) {
            f.last_used = None;
            cx.notify();
        }
    }

    pub(super) fn add_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.locked() {
            return crate::toast::show("设置读取失败，暂时不能添加", cx);
        }
        let path = if path.is_file() {
            path.parent().map(PathBuf::from).unwrap_or(path)
        } else {
            path
        };
        let path = path.display().to_string();
        let known = self
            .data
            .folders
            .iter()
            .find(|f| f.path.to_lowercase() == path.to_lowercase());
        if let Some(id) = known.map(|f| f.id.clone()) {
            return self.show(&id, window, cx);
        }
        let id = data::new_guid().replace('-', "");
        self.data.folders.insert(
            0,
            Folder {
                id: id.clone(),
                path,
                ..Default::default()
            },
        );
        self.show(&id, window, cx);
    }

    pub(super) fn pick_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await
                && let Some(path) = paths.into_iter().next()
            {
                _ = this.update_in(cx, |this, window, cx| this.add_path(path, window, cx));
            }
        })
        .detach();
    }

    pub(super) fn edit(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(folder) = self.folder(id).cloned() else {
            return;
        };
        let hint = format!(
            "启动命令（留空则用默认的「{}」）",
            self.data.default_command
        );
        let fields = [
            ("名称".to_string(), folder.name, Kind::Text),
            ("文件夹".to_string(), folder.path, Kind::Folder),
            (hint, folder.command, Kind::Text),
            (
                "重新打开时每个页签接着自己的会话".to_string(),
                if folder.resume { "是" } else { "否" }.to_string(),
                Kind::Check,
            ),
            ("分组（可留空）".to_string(), folder.group, Kind::Text),
            (
                "新页签运行的智能体（启动命令只用于 claude；已打开的页签不变）".to_string(),
                Agent::parse(&folder.agent).map_or(folder.agent.clone(), |a| a.id().into()),
                Kind::Choice(&["claude", "codex", "pi", "dsh"]),
            ),
        ];
        let (this, id) = (cx.entity(), id.to_string());
        dialogs::typed_form(
            "编辑文件夹",
            &fields,
            window,
            cx,
            move |values, _, cx| {
                let path = values[1].trim().to_string();
                if !std::path::Path::new(&path).is_dir() {
                    crate::toast::show("文件夹不存在", cx);
                    return false;
                }
                this.update(cx, |this, cx| {
                    if let Some(f) = this.data.folders.iter_mut().find(|f| f.id == id) {
                        f.name = values[0].trim().to_string();
                        f.path = path;
                        f.set_command(values[2].trim());
                        f.resume = values[3] == "是";
                        f.group = values[4].trim().to_string();
                        // An agent of a newer version stays unless another is chosen.
                        if let Some(agent) = Agent::parse(&values[5]) {
                            f.agent = agent.stored();
                        }
                    }
                    cx.notify();
                });
                true
            },
        );
    }

    pub(super) fn settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let yes_no = |v: bool| if v { "是" } else { "否" }.to_string();
        let fields = [
            (
                "运行于".to_string(),
                self.data.shell.clone(),
                Kind::Choice(&["powershell", "pwsh", "cmd"]),
            ),
            (
                "默认启动命令（如 claude --dangerously-skip-permissions，每个页签会在末尾加上自己的 --session-id 或 --resume）".to_string(),
                self.data.default_command.clone(),
                Kind::Text,
            ),
            (
                "启动工具箱时自动打开工作台".to_string(),
                yes_no(self.data.restore_on_startup),
                Kind::Check,
            ),
        ];
        let this = cx.entity();
        dialogs::typed_form(
            "工作台设置",
            &fields,
            window,
            cx,
            move |values, _, cx| {
                this.update(cx, |this, cx| {
                    this.data.shell = values[0].clone();
                    this.data.set_default_command(values[1].trim());
                    this.data.restore_on_startup = values[2] == "是";
                    cx.notify();
                });
                true
            },
        );
    }
}
