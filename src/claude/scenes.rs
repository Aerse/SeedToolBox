//! Work scenes: a named set of project windows, opened together again.

use std::collections::HashSet;
use std::path::Path;

use gpui_kit::component::Sizable;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::data::{Scene, ScenePane};
use super::{Pane, Workbench};
use crate::dialogs;

/// What opening a scene would do, by project title.
#[derive(Default)]
pub(super) struct Preview {
    pub opens: Vec<String>,
    pub reused: Vec<String>,
    /// The folder is not there any more.
    pub missing: Vec<String>,
    /// Projects taken off the list since the scene was saved.
    pub removed: usize,
}

impl Preview {
    fn text(&self, name: &str) -> String {
        let mut text = format!("打开场景「{name}」？当前的窗口和会话不会关闭。\n");
        for (label, titles) in [
            ("将打开", &self.opens),
            ("已经打开，直接使用", &self.reused),
            ("找不到文件夹，跳过", &self.missing),
        ] {
            if !titles.is_empty() {
                text += &format!("{label}（{}）：{}\n", titles.len(), titles.join("、"));
            }
        }
        if self.removed > 0 {
            text += &format!("{} 个项目已从列表删除，跳过\n", self.removed);
        }
        text
    }
}

impl Workbench {
    /// Keeps the open windows as `name`, replacing a scene of that name.
    pub(super) fn save_scene(&mut self, name: &str) -> bool {
        // Minimized ones are not in the stack; they go underneath it.
        let order = self
            .panes
            .iter()
            .filter(|p| !self.z.contains(&p.folder))
            .map(|p| p.folder.clone())
            .chain(self.z.iter().cloned());
        let panes: Vec<ScenePane> = order
            .filter_map(|folder| {
                let pane = self.panes.iter().find(|p| p.folder == folder)?;
                // Plain terminals are not kept, so they do not make a scene window.
                if pane.tabs.iter().all(|t| t.shell) {
                    return None;
                }
                Some(ScenePane {
                    active: pane.tabs.get(pane.active).map(|t| t.id.clone())?,
                    window: self.folder(&folder).and_then(|f| f.window),
                    minimized: pane.minimized,
                    maximized: pane.maximized,
                    folder,
                })
            })
            .collect();
        if name.is_empty() || panes.is_empty() {
            return false;
        }
        let scene = Scene {
            name: name.to_string(),
            auto_arrange: self.data.auto_arrange,
            panes,
        };
        match self.data.scenes.iter_mut().find(|s| s.name == name) {
            Some(old) => *old = scene,
            None => self.data.scenes.push(scene),
        }
        true
    }

    pub(super) fn preview(&self, name: &str) -> Option<Preview> {
        let scene = self.data.scenes.iter().find(|s| s.name == name)?;
        let mut preview = Preview::default();
        for pane in &scene.panes {
            let Some(folder) = self.folder(&pane.folder) else {
                preview.removed += 1;
                continue;
            };
            let list = if self.panes.iter().any(|p| p.folder == folder.id) {
                &mut preview.reused
            } else if Path::new(&folder.path).is_dir() {
                &mut preview.opens
            } else {
                &mut preview.missing
            };
            list.push(folder.title());
        }
        Some(preview)
    }

    /// Opens the scene's windows beside what is open, starting them one at a time.
    pub(super) fn open_scene(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(scene) = self.data.scenes.iter().find(|s| s.name == name).cloned() else {
            return;
        };
        self.data.auto_arrange = scene.auto_arrange;
        // A conversation that is already open is not started a second time.
        let mut sessions: HashSet<String> = self
            .panes
            .iter()
            .flat_map(|p| &p.tabs)
            .filter_map(|t| t.session_id.clone())
            .collect();
        let mut starting = Vec::new();
        for saved in &scene.panes {
            let Some(path) = self.folder(&saved.folder).map(|f| f.path.clone()) else {
                continue;
            };
            if self.pane_mut(&saved.folder).is_none() {
                if !Path::new(&path).is_dir() {
                    continue;
                }
                let (mine, others) = std::mem::take(&mut self.data.parked)
                    .into_iter()
                    .partition::<Vec<_>, _>(|p| {
                        p.folder == saved.folder
                            && p.session_id
                                .as_ref()
                                .is_none_or(|s| sessions.insert(s.clone()))
                    });
                self.data.parked = others;
                let mut tabs: Vec<_> = mine
                    .into_iter()
                    .map(|p| {
                        let shell = p.shell;
                        self.tab(&saved.folder, Some(p), shell, true, cx)
                    })
                    .collect();
                if tabs.is_empty() {
                    tabs.push(self.tab(&saved.folder, None, false, true, cx));
                }
                sessions.extend(tabs.iter().filter_map(|t| t.session_id.clone()));
                self.panes.push(Pane {
                    folder: saved.folder.clone(),
                    tabs,
                    active: 0,
                    minimized: false,
                    maximized: false,
                });
            }
            let put_away = self.data.parked.iter().position(|p| {
                p.id == saved.active
                    && p.folder == saved.folder
                    && !p.session_id.as_ref().is_some_and(|s| sessions.contains(s))
            });
            if let Some(at) = put_away {
                let parked = self.data.parked.remove(at);
                let shell = parked.shell;
                let tab = self.tab(&saved.folder, Some(parked), shell, true, cx);
                sessions.extend(tab.session_id.clone());
                if let Some(pane) = self.pane_mut(&saved.folder) {
                    pane.tabs.push(tab);
                }
            }
            if let Some(rect) = saved.window {
                self.set_rect(&saved.folder, rect);
            }
            self.touch(&saved.folder);
            self.z.retain(|f| *f != saved.folder);
            let Some(pane) = self.pane_mut(&saved.folder) else {
                continue;
            };
            if let Some(at) = pane.tabs.iter().position(|t| t.id == saved.active) {
                pane.active = at;
            }
            pane.minimized = saved.minimized;
            pane.maximized = saved.maximized;
            if !saved.minimized {
                let tab = pane.tabs.get(pane.active);
                starting.extend(
                    tab.filter(|t| t.view.read(cx).pending)
                        .map(|t| t.id.clone()),
                );
                self.z.push(saved.folder.clone());
            }
        }
        // Topmost first.
        starting.reverse();
        self.queue.retain(|id| !starting.contains(id));
        starting.append(&mut self.queue);
        self.queue = starting;
        let top = self.z.last().and_then(|f| {
            let pane = self.panes.iter().find(|p| &p.folder == f)?;
            pane.tabs.get(pane.active)
        });
        if let Some(tab) = top {
            let handle = tab.view.read(cx).focus_handle.clone();
            handle.focus(window, cx);
        }
        self.run_queue(cx);
        cx.notify();
    }

    /// Gives up on the tabs still waiting to start. A window in which nothing has
    /// started is closed again, its tabs kept for later.
    pub(super) fn cancel_starting(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let waiting = std::mem::take(&mut self.queue);
        self.starter = None;
        let idle: Vec<String> = self
            .panes
            .iter()
            .filter(|p| p.tabs.iter().any(|t| waiting.contains(&t.id)))
            .filter(|p| p.tabs.iter().all(|t| t.view.read(cx).pending))
            .map(|p| p.folder.clone())
            .collect();
        // Closing a window raises the next one, and what is in front gets started.
        for pane in &mut self.panes {
            let front = pane.tabs.get(pane.active);
            if front.is_some_and(|t| waiting.contains(&t.id))
                && let Some(at) = pane.tabs.iter().position(|t| !t.view.read(cx).pending)
            {
                pane.active = at;
            }
        }
        self.z.retain(|f| !idle.contains(f));
        for folder in idle {
            self.close_pane(&folder, window, cx);
        }
        cx.notify();
    }

    fn ask_save_scene(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.panes.is_empty() {
            return crate::toast::show("先打开项目，再保存场景", cx);
        }
        let this = cx.entity();
        let fields = [(
            "场景名称（同名会覆盖）".to_string(),
            String::new(),
            dialogs::Kind::Text,
        )];
        dialogs::typed_form(
            "保存工作场景",
            &fields,
            window,
            cx,
            move |values, _, cx| {
                let name = values[0].trim().to_string();
                if name.is_empty() {
                    crate::toast::show("请填写名称", cx);
                    return false;
                }
                this.update(cx, |this, cx| {
                    let saved = this.save_scene(&name);
                    if !saved {
                        crate::toast::show("只有普通终端的窗口不记入场景，没有可保存的内容", cx);
                    }
                    cx.notify();
                    saved
                })
            },
        );
    }

    fn ask_open_scene(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(preview) = self.preview(name) else {
            return;
        };
        let (this, name) = (cx.entity(), name.to_string());
        dialogs::confirm(preview.text(&name), window, cx, move |window, cx| {
            this.update(cx, |this, cx| this.open_scene(&name, window, cx));
        });
    }

    fn ask_delete_scene(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (this, name) = (cx.entity(), name.to_string());
        let text = format!("删除场景「{name}」？项目和会话不受影响。");
        dialogs::confirm(text, window, cx, move |_, cx| {
            this.update(cx, |this, cx| {
                this.data.scenes.retain(|s| s.name != name);
                cx.notify();
            });
        });
    }

    pub(super) fn scene_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        let names: Vec<String> = self.data.scenes.iter().map(|s| s.name.clone()).collect();
        Button::new("scenes")
            .small()
            .label("场景")
            .dropdown_menu(move |mut menu, _, _| {
                let save = this.clone();
                menu = menu.item(PopupMenuItem::new("保存当前窗口为场景…").on_click(
                    move |_, window, cx| {
                        let _ = save.update(cx, |this, cx| this.ask_save_scene(window, cx));
                    },
                ));
                type Act = fn(&mut Workbench, &str, &mut Window, &mut Context<Workbench>);
                let groups: [(&str, Act); 2] = [
                    ("打开", Workbench::ask_open_scene),
                    ("删除", Workbench::ask_delete_scene),
                ];
                for (verb, act) in groups {
                    if !names.is_empty() {
                        menu = menu.separator();
                    }
                    for name in &names {
                        let (this, name) = (this.clone(), name.clone());
                        let label = format!("{verb}「{name}」");
                        menu =
                            menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                                let _ = this.update(cx, |this, cx| act(this, &name, window, cx));
                            }));
                    }
                }
                menu
            })
    }
}
