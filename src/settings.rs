//! Settings page: autostart, size lock, main hotkey, data and about.

use std::path::PathBuf;

use gpui_kit::component::button::Button;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::diag;
use crate::shell::Shell;
use crate::{backup, dialogs, restore, store, win};

/// "Ctrl+Alt+N" from a key press; None while only modifiers are down.
pub fn hotkey_text(key: &str, modifiers: &Modifiers) -> Option<String> {
    if ["control", "alt", "shift", "platform", "function", "win"].contains(&key) {
        return None;
    }
    let function_key = key.len() > 1 && key.starts_with('f');
    // A plain letter would swallow normal typing everywhere.
    if !function_key
        && !(modifiers.control || modifiers.alt || modifiers.shift || modifiers.platform)
    {
        return None;
    }
    let mut parts = Vec::new();
    for (on, name) in [
        (modifiers.control, "Ctrl"),
        (modifiers.alt, "Alt"),
        (modifiers.shift, "Shift"),
        (modifiers.platform, "Win"),
    ] {
        if on {
            parts.push(name.to_string());
        }
    }
    let mut chars = key.chars();
    let first = chars.next()?.to_uppercase();
    parts.push(format!("{first}{}", chars.as_str()));
    Some(parts.join("+"))
}

fn section(title: &'static str) -> Div {
    div().flex().flex_col().gap_2().child(
        div()
            .text_sm()
            .text_color(rgb(crate::style::MUTED))
            .child(title),
    )
}

/// Hotkey slots from here on are the screen commands.
const SCREEN_SLOTS: usize = 4 + crate::modules::HOTKEYS.len();

impl Shell {
    /// One recordable hotkey: 0 main window, 1 new note, 2 notes page, 3 clipboard list.
    fn hotkey_field(
        &mut self,
        slot: usize,
        label: &'static str,
        value: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let capturing = self.capturing == Some(slot);
        let shortcut = if capturing {
            "按下组合键…（Esc 取消）".to_string()
        } else if value.is_empty() {
            "未设置".to_string()
        } else {
            value
        };
        let id = |name: &str| SharedString::from(format!("{name}{slot}"));
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().w(px(110.)).flex_none().text_sm().child(label))
            .child(
                div()
                    .id(id("capture"))
                    .when(capturing, |field| field.track_focus(&self.capture))
                    .flex_1()
                    .px_2()
                    .py_1()
                    .border_1()
                    .border_color(rgb(if capturing { 0x3b82f6 } else { 0xd1d1d1 }))
                    .rounded_md()
                    .cursor_pointer()
                    .child(shortcut)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.capturing = Some(slot);
                        window.focus(&this.capture, cx);
                        cx.notify();
                    }))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                        if this.capturing != Some(slot) {
                            return;
                        }
                        let key = event.keystroke.key.as_str();
                        if key == "escape" {
                            this.capturing = None;
                        } else if let Some(text) = hotkey_text(key, &event.keystroke.modifiers) {
                            this.capturing = None;
                            this.set_hotkey_slot(slot, text, cx);
                        }
                        cx.stop_propagation();
                        cx.notify();
                    })),
            )
            .child(Button::new(id("clear")).label("清除").on_click(
                cx.listener(move |this, _, _, cx| this.set_hotkey_slot(slot, String::new(), cx)),
            ))
            .into_any_element()
    }

    /// The id `crate::hotkeys` knows this row by.
    fn hotkey_id(slot: usize) -> &'static str {
        match slot {
            0 => "main",
            1 => "note",
            2 => "notepage",
            3 => "clipboard",
            s if s >= SCREEN_SLOTS => crate::screen::COMMANDS[s - SCREEN_SLOTS].0,
            s => crate::modules::HOTKEYS[s - 4].0,
        }
    }

    fn set_hotkey_slot(&mut self, slot: usize, text: String, cx: &mut Context<Self>) {
        self.change_hotkey_slot(slot, text, cx);
        self.tray.relabel();
    }

    fn change_hotkey_slot(&mut self, slot: usize, text: String, cx: &mut Context<Self>) {
        if let Some(owner) = crate::hotkeys::owner(Self::hotkey_id(slot), &text) {
            self.status = crate::hotkeys::message(&text, &owner);
            crate::toast::show(&self.status, cx);
            cx.notify();
            return;
        }
        if slot == 0 {
            self.apply_hotkey(text, cx);
            return;
        }
        if slot >= SCREEN_SLOTS {
            let id = crate::screen::COMMANDS[slot - SCREEN_SLOTS].0;
            let mut settings = crate::screen::settings();
            let old = settings.hotkey_mut(id).cloned().unwrap_or_default();
            self.status = if self.tray.set_module_hotkey(id, &text) {
                crate::screen::update(|s| {
                    if let Some(slot) = s.hotkey_mut(id) {
                        *slot = text;
                    }
                })
                .err()
                .map_or_else(|| "快捷键已更新".into(), |e| e.to_string())
            } else {
                self.tray.set_module_hotkey(id, &old);
                format!("{text} 无法注册（已被占用或写法不对），未更改")
            };
            cx.notify();
            return;
        }
        if slot >= 4 {
            let (id, _) = crate::modules::HOTKEYS[slot - 4];
            let old = crate::modules::hotkeys()
                .get(id)
                .cloned()
                .unwrap_or_default();
            self.status = if self.tray.set_module_hotkey(id, &text) {
                crate::modules::set_hotkey(id, text)
                    .err()
                    .unwrap_or_else(|| "快捷键已更新".into())
            } else {
                self.tray.set_module_hotkey(id, &old);
                format!("{text} 无法注册（已被占用或写法不对），未更改")
            };
            cx.notify();
            return;
        }
        if slot == 3 {
            let old = self.clipboard.read(cx).settings.hotkey.clone();
            self.status = if self.tray.set_clipboard_hotkey(&text) {
                self.clipboard
                    .update(cx, |history, cx| {
                        history.settings.hotkey = text;
                        history.save_settings(cx)
                    })
                    .err()
                    .unwrap_or_else(|| "快捷键已更新".into())
            } else {
                self.tray.set_clipboard_hotkey(&old);
                format!("{text} 无法注册（已被占用或写法不对），未更改")
            };
            cx.notify();
            return;
        }
        // These two are kept in notes.json.
        if self.notes.read(cx).locked() {
            self.status = self.notes.read(cx).trouble().unwrap_or_default();
            cx.notify();
            return;
        }
        let mut texts = self.notes.read(cx).hotkeys();
        texts[slot - 1] = text.clone();
        let failed = self.tray.set_note_hotkeys(&texts);
        self.status = if !text.is_empty() && failed.contains(&text) {
            // Put the old pair back.
            let old = self.notes.read(cx).hotkeys();
            self.tray.set_note_hotkeys(&old);
            format!("{text} 无法注册（已被占用或写法不对），未更改")
        } else {
            self.notes
                .update(cx, |notes, cx| notes.set_hotkeys(texts, cx));
            "快捷键已更新".into()
        };
        cx.notify();
    }

    pub fn settings(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let launcher = self.launcher.read(cx);
        let (hotkey, locked) = (launcher.data.hotkey.clone(), launcher.data.size_locked());
        let clipboard = self.clipboard.read(cx).settings.hotkey.clone();
        let general = section("常规")
            .child(
                Checkbox::new("autostart")
                    .label("开机自动启动（在后台运行）")
                    .checked(win::autostart_enabled())
                    .on_click(cx.listener(|_, checked: &bool, _, cx| {
                        if let Err(error) = win::set_autostart(*checked) {
                            win::error_box(&format!(
                                "开机启动设置失败：{error}\n如果装了安全软件，请把本程序加入信任后再试。"
                            ));
                        }
                        cx.notify();
                    })),
            )
            .child(
                Checkbox::new("lock")
                    .label("锁定窗口尺寸")
                    .checked(locked)
                    .on_click(cx.listener(|this, checked: &bool, window, cx| {
                        win::set_resizable(window, !*checked);
                        this.launcher.update(cx, |launcher, _| {
                            launcher.data.set_window("SizeLocked", (*checked).into());
                            launcher.save();
                        });
                        cx.notify();
                    })),
            );
        let [new_note, notes_page] = self.notes.read(cx).hotkeys();
        // As in the old version, five show and the rest open on demand.
        let more = self.more_hotkeys;
        let mut screen = crate::screen::settings();
        let commands = &crate::screen::COMMANDS[..crate::screen::HOTKEYS];
        let mut shot = |this: &mut Self, id: &str, cx: &mut Context<Self>| {
            let at = commands.iter().position(|c| c.0 == id)?;
            let value = screen.hotkey_mut(id).cloned().unwrap_or_default();
            Some(this.hotkey_field(SCREEN_SLOTS + at, commands[at].1, value, cx))
        };
        const COMMON: [&str; 2] = ["screenshot", "record"];
        let mut keys = section("快捷键").child(self.hotkey_field(0, "呼出主窗口", hotkey, cx));
        for id in COMMON {
            keys = keys.children(shot(self, id, cx));
        }
        keys = keys
            .child(self.hotkey_field(3, "剪贴板快速粘贴", clipboard, cx))
            .child(self.hotkey_field(1, "新建便签", new_note, cx));
        if more {
            keys = keys.child(self.hotkey_field(2, "打开快速笔记", notes_page, cx));
            let recorded = crate::modules::hotkeys();
            for (at, (id, label)) in crate::modules::HOTKEYS.into_iter().enumerate() {
                let value = recorded.get(id).cloned().unwrap_or_default();
                keys = keys.child(self.hotkey_field(4 + at, label, value, cx));
            }
            for (id, _) in commands.iter().filter(|c| !COMMON.contains(&c.0)) {
                keys = keys.children(shot(self, id, cx));
            }
        }
        keys = keys.child(
            div()
                .id("more-hotkeys")
                .text_sm()
                .cursor_pointer()
                .text_color(rgb(crate::style::ACCENT))
                .child(if more { "收起" } else { "更多快捷键…" })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.more_hotkeys = !this.more_hotkeys;
                    cx.notify();
                })),
        );
        let backed = backup::status();
        let data =
            section("数据")
                .child(div().text_xs().child(
                    "启动项和设置保存在程序目录的 Data 文件夹，每天自动备份到 \
                     Data\\Backups，保留最近 7 份",
                ))
                .child(div().text_xs().child(
                    "备份不含剪贴板历史、日志和备份目录；每日备份还不含截图、hosts 与环境变量备份、\
                     终端记录等，不是全量备份",
                ))
                .child(div().text_xs().child(match &backed.last {
                    Some(time) => format!("最近一次自动备份：{time}"),
                    None => "还没有自动备份".into(),
                }))
                .children(backed.error.map(|error| {
                    let retry = backed.retry.unwrap_or_default();
                    div()
                        .text_xs()
                        .text_color(rgb(0xb45309))
                        .child(format!("自动备份失败：{error}。{retry} 重试"))
                }))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(Button::new("backup-now").label("立即备份").on_click(
                            cx.listener(|this, _, _, cx| this.back_up(backup::manual_path(), cx)),
                        ))
                        .child(Button::new("backups").label("打开备份文件夹").on_click(
                            |_, _, _| {
                                let dir = store::data_dir().join("Backups");
                                let _ = std::fs::create_dir_all(&dir);
                                drop(win::start(&dir.display().to_string(), "", "", false));
                            },
                        ))
                        .child(
                            Button::new("backup")
                                .label("备份数据…")
                                .on_click(cx.listener(|this, _, _, cx| this.choose_backup(cx))),
                        )
                        .child(Button::new("restore").label("恢复数据…").on_click(
                            cx.listener(|_, _, window, cx| Self::choose_restore(window, cx)),
                        ))
                        .child(
                            Button::new("data")
                                .label("打开数据文件夹")
                                .on_click(|_, _, _| {
                                    let _ = std::fs::create_dir_all(store::data_dir());
                                    let dir = store::data_dir().display().to_string();
                                    drop(win::start(&dir, "", "", false));
                                }),
                        )
                        .child(
                            Button::new("exe")
                                .label("打开程序位置")
                                .on_click(|_, _, _| {
                                    if let Ok(exe) = std::env::current_exe() {
                                        drop(crate::win::reveal(&exe));
                                    }
                                }),
                        ),
                );
        let tools =
            div().child(
                div().flex().flex_wrap().gap_3().children(
                    crate::toolbox::entries()
                        .into_iter()
                        .map(|(id, name, shown)| {
                            Checkbox::new(id)
                                .label(name)
                                .checked(shown)
                                .on_click(cx.listener(move |_, checked: &bool, _, cx| {
                                    if let Err(e) = crate::toolbox::set_shown(id, *checked) {
                                        crate::toast::show(e, cx);
                                    }
                                    cx.notify();
                                }))
                        }),
                ),
            );
        let about = section("关于").child(div().text_xs().child(format!(
            "SeedToolBox {}　github.com/Aerse/SeedToolBox",
            diag::version()
        )));
        let failing = diag::failing();
        let trouble =
            section("诊断与维护")
                .child(div().text_xs().child(
                    "只记录时间、版本、模块和错误类别，不记录内容和路径，也不联网。\
                 工作台进程的记录在单独的日志里，导出时一并带上",
                ))
                .child(div().text_xs().child(match failing.len() {
                    0 => "本次运行没有未恢复的问题".to_string(),
                    n => format!("有 {n} 个问题还没恢复：{}", failing.join("；")),
                }))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(Button::new("diag-view").label("查看诊断报告…").on_click(
                            cx.listener(|this, _, window, cx| this.show_report(window, cx)),
                        ))
                        .child(Button::new("diag-logs").label("打开日志文件夹").on_click(
                            |_, _, _| {
                                let dir = store::data_dir().join("Logs");
                                let _ = std::fs::create_dir_all(&dir);
                                drop(win::start(&dir.display().to_string(), "", "", false));
                            },
                        )),
                );
        let screens = self.screens.clone().into_any_element();
        let sync = crate::sync::ui::view(&self.sync, cx).into_any_element();
        let folds = [
            ("显示的工具", tools.into_any_element()),
            ("截图与录屏", screens),
            ("多设备同步", sync),
            ("诊断与维护", trouble.into_any_element()),
            (
                "数据与关于",
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(data)
                    .child(about)
                    .into_any_element(),
            ),
        ];
        let folds: Vec<_> = folds
            .into_iter()
            .map(|(title, body)| self.fold(title, body, cx))
            .collect();
        div()
            .id("settings")
            .size_full()
            .overflow_y_scroll()
            .p_4()
            .flex()
            .flex_col()
            .gap_4()
            .child(general)
            .child(keys)
            .child(div().text_sm().child(self.status.clone()))
            .child(div().flex().flex_col().gap_2().children(folds))
            .into_any_element()
    }

    /// A section that shows its title only, until clicked. One is open at a time.
    fn fold(&self, title: &'static str, body: AnyElement, cx: &mut Context<Self>) -> Div {
        let open = self.unfolded == Some(title);
        let arrow = if open { "▾" } else { "▸" };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .id(title)
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(crate::style::BORDER))
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(crate::style::HOVER)))
                    .flex()
                    .justify_between()
                    .child(title)
                    .child(arrow)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.unfolded = (this.unfolded != Some(title)).then_some(title);
                        cx.notify();
                    })),
            )
            .when(open, |d| d.child(body))
    }

    /// Collects the report off the UI thread and shows it before anything is written.
    fn show_report(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let failing = diag::failing();
        let last = backup::status().last;
        let made = cx
            .background_executor()
            .spawn(async move { diag::report(&store::data_dir(), last.as_deref(), &failing) });
        cx.spawn_in(window, async move |this, cx| {
            let report = made.await;
            let _ = this.update_in(cx, |_, window, cx| {
                let page = cx.entity();
                let lines = report.lines().map(str::to_string).collect();
                crate::dialogs::report(
                    "诊断报告",
                    lines,
                    "导出…",
                    window,
                    cx,
                    move |_, cx| {
                        page.update(cx, |this, cx| this.export_report(report.clone(), cx));
                    },
                );
            });
        })
        .detach();
    }

    fn export_report(&mut self, report: String, cx: &mut Context<Self>) {
        let name = format!("SeedToolBox诊断_{}.txt", backup::stamp());
        let chosen = cx.prompt_for_new_path(&store::data_dir().join("Logs"), Some(&name));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = chosen.await else {
                return;
            };
            let status = match std::fs::write(&path, report) {
                Ok(()) => format!("已导出到 {}", path.display()),
                Err(error) => format!("导出失败：{error}"),
            };
            let _ = this.update(cx, |this, cx| {
                this.status = status;
                cx.notify();
            });
        })
        .detach();
    }

    fn choose_backup(&mut self, cx: &mut Context<Self>) {
        let name = format!("SeedToolBox备份_{}.zip", backup::stamp());
        let chosen = cx.prompt_for_new_path(&store::data_dir().join("Backups"), Some(&name));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = chosen.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| this.back_up(path, cx));
        })
        .detach();
    }

    fn back_up(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.status = "正在备份…".into();
        cx.notify();
        self.backing_up += 1;
        let to = path.clone();
        let made = cx
            .background_executor()
            .spawn(async move { backup::create(&to) });
        cx.spawn(async move |this, cx| {
            let status = match made.await {
                Ok(()) => {
                    diag::ok("backup", "manual");
                    format!("已备份到 {}", path.display())
                }
                Err(error) => {
                    diag::error("backup", "manual", diag::Cause::of(&error));
                    format!("备份失败：{error:#}")
                }
            };
            let _ = this.update(cx, |this, cx| {
                this.backing_up -= 1;
                this.status = status;
                cx.notify();
            });
        })
        .detach();
    }

    fn choose_restore(window: &mut Window, cx: &mut Context<Self>) {
        let folder = store::data_dir().join("Backups");
        let chosen = win::pick_paths(window, false, false, folder, &[("备份文件", "*.zip")]);
        cx.spawn_in(window, async move |this, cx| {
            let Ok(paths) = chosen.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update_in(cx, |_, window, cx| {
                let view = cx.entity();
                let text = "备份里的文件会替换现在的同名文件，备份里没有的保持不变。\
                            剪贴板历史、日志和备份目录本身不在备份中。\
                            当前数据会先另存一份到 Data\\Backups，多设备同步会暂停，\
                            程序将自动重启。是否继续？";
                dialogs::confirm_danger(text.into(), window, cx, move |_, cx| {
                    view.update(cx, |this, cx| {
                        // The workbench would save its old data over the restored file.
                        if win::has_window(crate::claude::TITLE) {
                            this.status = "请先关闭 Claude 工作台，再恢复备份".into();
                            cx.notify();
                            return;
                        }
                        this.stage_restore(path.clone(), cx);
                    });
                });
            });
        })
        .detach();
    }

    fn stage_restore(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.status = "正在检查备份…".into();
        self.backing_up += 1;
        cx.notify();
        let staged = cx
            .background_executor()
            .spawn(async move { restore::stage(&store::data_dir(), &path) });
        cx.spawn(async move |this, cx| {
            let result = staged.await;
            let _ = this.update(cx, |this, cx| {
                this.backing_up -= 1;
                match result {
                    Ok(()) => win::restart(cx),
                    Err(error) => {
                        this.status = format!("恢复失败：{error:#}");
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::Modifiers;

    #[test]
    fn formats_captured_keys() {
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        assert_eq!(super::hotkey_text("q", &ctrl).as_deref(), Some("Ctrl+Q"));
        assert_eq!(
            super::hotkey_text("f2", &Modifiers::default()).as_deref(),
            Some("F2")
        );
        assert_eq!(super::hotkey_text("q", &Modifiers::default()), None);
        assert_eq!(super::hotkey_text("control", &ctrl), None);
    }
}
