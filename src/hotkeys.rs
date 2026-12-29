//! Which function already has a key combination, read from the saved files.
//! Ids: "main", "note", "notepage", "clipboard", a module or screen command id,
//! and "item:<group>:<index>".

/// Every function that can have a hotkey: (id, name, key or empty).
pub fn all() -> Vec<(String, String, String)> {
    let mut list = Vec::new();
    let mut add = |id: String, name: &str, key: String| list.push((id, name.to_string(), key));
    let launcher = crate::store::load().unwrap_or_default();
    add("main".into(), "呼出主窗口", launcher.hotkey.clone());
    let notes = crate::notes::saved_hotkeys();
    let [note, page] = notes;
    add("note".into(), "新建便签", note);
    add("notepage".into(), "打开快速笔记", page);
    let clipboard: crate::cliphistory::Settings = crate::store::load_json("clipboard");
    add("clipboard".into(), "剪贴板快速粘贴", clipboard.hotkey);
    let recorded = crate::modules::hotkeys();
    for (id, name) in crate::modules::HOTKEYS.iter() {
        add(
            (*id).into(),
            name,
            recorded.get(*id).cloned().unwrap_or_default(),
        );
    }
    let mut screen = crate::screen::settings();
    for (id, name) in &crate::screen::COMMANDS[..crate::screen::HOTKEYS] {
        let key = screen.hotkey_mut(id).cloned().unwrap_or_default();
        add((*id).into(), name, key);
    }
    for (g, group) in launcher.groups.iter().enumerate() {
        for (i, item) in group.items.iter().enumerate() {
            add(
                format!("item:{g}:{i}"),
                &item.name,
                item.hotkey().to_string(),
            );
        }
    }
    list
}

fn find<'a>(list: &'a [(String, String, String)], me: &str, text: &str) -> Option<&'a str> {
    let wanted = crate::tray::parse(text).ok()?.id();
    list.iter()
        .find(|(id, _, key)| id != me && crate::tray::parse(key).is_ok_and(|k| k.id() == wanted))
        .map(|(_, name, _)| name.as_str())
}

/// The name of the other function that has `text`, if any.
pub fn owner(me: &str, text: &str) -> Option<String> {
    find(&all(), me, text).map(str::to_string)
}

/// The message shown when a combination is refused.
pub fn message(text: &str, owner: &str) -> String {
    format!("{text} 已被「{owner}」占用，未更改")
}

#[cfg(test)]
mod tests {
    #[test]
    fn finds_the_other_owner() {
        let list = [("a".to_string(), "甲".to_string(), "Ctrl+Alt+K".to_string())];
        assert_eq!(super::find(&list, "b", "Alt+Ctrl+K"), Some("甲"));
        assert_eq!(super::find(&list, "a", "Ctrl+Alt+K"), None);
        assert_eq!(super::find(&list, "b", ""), None);
    }
}
