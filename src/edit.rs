//! Editing groups and items: rename, delete, move, properties.

use gpui_kit::*;

use crate::dialogs::Kind;
use crate::launcher::Launcher;
use crate::{dialogs, store};

pub(crate) fn move_within<T>(list: &mut Vec<T>, from: usize, to: usize) {
    if from < list.len() {
        let value = list.remove(from);
        list.insert(to.min(list.len()), value);
    }
}

impl Launcher {
    pub fn new_group(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity();
        let fields = [("分组名称", "新分组".to_string())];
        dialogs::form("新建分组", &fields, window, cx, move |v, _, cx| {
            if v[0].is_empty() {
                return false;
            }
            view.update(cx, |this, cx| {
                this.data.groups.push(store::Group {
                    name: v[0].clone(),
                    ..Default::default()
                });
                this.group = this.data.groups.len() - 1;
                this.changed(cx);
            });
            true
        });
    }

    pub fn rename_group(&mut self, g: usize, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity();
        let fields = [("分组名称", self.data.groups[g].name.clone())];
        dialogs::form("重命名分组", &fields, window, cx, move |v, _, cx| {
            if v[0].is_empty() {
                return false;
            }
            view.update(cx, |this, cx| {
                this.data.groups[g].name = v[0].clone();
                this.changed(cx);
            });
            true
        });
    }

    pub fn delete_group(&mut self, g: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.data.groups.len() <= 1 {
            self.message = Some("至少要保留一个分组".into());
            cx.notify();
            return;
        }
        let group = &self.data.groups[g];
        if group.items.is_empty() {
            self.data.groups.remove(g);
            self.changed(cx);
            return;
        }
        let text = format!(
            "分组「{}」里有 {} 个项目，确定删除吗？",
            group.name,
            group.items.len()
        );
        let view = cx.entity();
        dialogs::confirm(text, window, cx, move |_, cx| {
            view.update(cx, |this, cx| {
                this.data.groups.remove(g);
                this.changed(cx);
            });
        });
    }

    pub fn move_group(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        move_within(&mut self.data.groups, from, to);
        self.group = to.min(self.data.groups.len() - 1);
        self.changed(cx);
    }

    /// Reorders within a group, or moves to the end of another one.
    pub fn move_item(&mut self, from: (usize, usize), g: usize, i: usize, cx: &mut Context<Self>) {
        if from.0 == g {
            move_within(&mut self.data.groups[g].items, from.1, i);
        } else if from.1 < self.data.groups[from.0].items.len() {
            let item = self.data.groups[from.0].items.remove(from.1);
            let items = &mut self.data.groups[g].items;
            items.insert(i.min(items.len()), item);
        }
        self.changed(cx);
    }

    pub fn delete_item(&mut self, g: usize, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let text = format!(
            "确定删除「{}」吗？（只删除快捷项，不会删除原文件）",
            self.data.groups[g].items[i].name
        );
        let view = cx.entity();
        dialogs::confirm(text, window, cx, move |_, cx| {
            view.update(cx, |this, cx| {
                this.data.groups[g].items.remove(i);
                this.changed(cx);
            });
        });
    }

    pub fn rename_item(&mut self, g: usize, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity();
        let fields = [("名称", self.data.groups[g].items[i].name.clone())];
        dialogs::form("重命名", &fields, window, cx, move |v, _, cx| {
            if v[0].is_empty() {
                return false;
            }
            view.update(cx, |this, cx| {
                this.data.groups[g].items[i].name = v[0].clone();
                this.changed(cx);
            });
            true
        });
    }

    pub fn item_hotkey(&mut self, g: usize, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity();
        let current = self.data.groups[g].items[i].hotkey().to_string();
        crate::hotkeydialog::open(current, window, cx, move |key, _, cx| {
            if let Some(owner) = crate::hotkeys::owner(&format!("item:{g}:{i}"), &key) {
                crate::toast::show(crate::hotkeys::message(&key, &owner), cx);
                return false;
            }
            view.update(cx, |this, cx| {
                this.data.groups[g].items[i].set_hotkey(&key);
                this.changed(cx);
            });
            true
        });
    }

    pub fn properties(&mut self, g: usize, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let item = &self.data.groups[g].items[i];
        let admin = if item.run_as_admin { "是" } else { "否" };
        let fields = [
            ("名称", item.name.clone(), Kind::Text),
            ("目标", item.path.clone(), Kind::File),
            ("参数", item.arguments.clone(), Kind::Text),
            (
                "起始位置（留空为目标所在文件夹）",
                item.working_directory.clone(),
                Kind::Folder,
            ),
            (
                "图标（留空用目标自身的图标）",
                item.icon_path.clone(),
                Kind::File,
            ),
            ("备注", item.remarks.clone(), Kind::Text),
            ("以管理员身份运行", admin.to_string(), Kind::Check),
        ];
        let view = cx.entity();
        dialogs::typed_form("属性", &fields, window, cx, move |v, _, cx| {
            if v[0].is_empty() || v[1].is_empty() {
                view.update(cx, |this, cx| {
                    this.message = Some("名称和目标不能为空".into());
                    cx.notify();
                });
                return false;
            }
            view.update(cx, |this, cx| {
                let item = &mut this.data.groups[g].items[i];
                item.name = v[0].clone();
                item.path = v[1].clone();
                item.arguments = v[2].clone();
                item.working_directory = v[3].clone();
                item.icon_path = v[4].clone();
                item.remarks = v[5].clone();
                item.run_as_admin = v[6] == "是";
                this.changed(cx);
            });
            true
        });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn moves_to_the_requested_position() {
        let mut list = vec![1, 2, 3];
        super::move_within(&mut list, 0, 2);
        assert_eq!(list, [2, 3, 1]);
    }
}
