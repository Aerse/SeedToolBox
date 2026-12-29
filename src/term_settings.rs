//! Terminal settings, kept under "Settings" in terminal.json with the old key names.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::dialogs::Kind;
use crate::hosts::Book;
use crate::{shells, theme};

pub const CURSORS: [(&str, &str); 3] =
    [("block", "方块"), ("bar", "竖线"), ("underline", "下划线")];
const FONTS: &str = "Cascadia Mono, Consolas, Microsoft YaHei UI";

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default, rename_all = "PascalCase")]
pub struct TermSettings {
    pub theme: String,
    /// Comma separated; the first installed one is used.
    pub font_family: String,
    /// The old version reads this as an integer.
    #[serde(serialize_with = "whole")]
    pub font_size: f32,
    pub line_height: f32,
    pub cursor_style: String,
    pub cursor_blink: bool,
    pub scrollback: usize,
    pub copy_on_select: bool,
    pub right_click_paste: bool,
    pub suggestions: bool,
    pub confirm_multiline_paste: bool,
    pub bell_sound: bool,
    pub default_shell: String,
    /// Empty for Data\TerminalLogs.
    pub log_folder: String,
    pub log_always: bool,
}

fn whole<S: serde::Serializer>(value: &f32, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_u32(value.round() as u32)
}

impl Default for TermSettings {
    fn default() -> Self {
        Self {
            theme: "默认深色".into(),
            font_family: FONTS.into(),
            font_size: 14.,
            line_height: 1.1,
            cursor_style: "block".into(),
            cursor_blink: true,
            scrollback: 5000,
            copy_on_select: false,
            right_click_paste: true,
            suggestions: true,
            confirm_multiline_paste: true,
            bell_sound: false,
            default_shell: String::new(),
            log_folder: String::new(),
            log_always: false,
        }
    }
}

impl TermSettings {
    pub fn load(book: &Book) -> Self {
        book.extra
            .get("Settings")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default()
    }

    /// Writes into the book, keeping keys this version does not know.
    pub fn store(&self, book: &mut Book) {
        let slot = book
            .extra
            .entry("Settings".to_string())
            .or_insert(Value::Null);
        if !slot.is_object() {
            *slot = Value::Object(Default::default());
        }
        if let (Some(slot), Ok(Value::Object(new))) =
            (slot.as_object_mut(), serde_json::to_value(self))
        {
            slot.extend(new);
        }
    }

    pub fn fields(&self) -> Vec<(&'static str, String, Kind)> {
        static THEMES: std::sync::LazyLock<Vec<&'static str>> =
            std::sync::LazyLock::new(|| theme::ALL.iter().map(|t| t.name).collect());
        static STYLES: [&str; 3] = [CURSORS[0].1, CURSORS[1].1, CURSORS[2].1];
        let check = |on: bool| if on { "是" } else { "否" }.to_string();
        let cursor = CURSORS
            .iter()
            .find(|c| c.0 == self.cursor_style)
            .map_or(STYLES[0], |c| c.1);
        vec![
            (
                "配色",
                theme::get(&self.theme).name.into(),
                Kind::Choice(&THEMES),
            ),
            (
                "字体（逗号分隔，靠前的优先）",
                self.font_family.clone(),
                Kind::Text,
            ),
            ("字号", self.font_size.to_string(), Kind::Text),
            ("行高", self.line_height.to_string(), Kind::Text),
            ("光标", cursor.into(), Kind::Choice(&STYLES)),
            ("回滚行数", self.scrollback.to_string(), Kind::Text),
            (
                "默认终端",
                shells::get(&self.default_shell).name.into(),
                Kind::Choice(&shells::NAMES),
            ),
            (
                "日志目录（留空为数据目录\\TerminalLogs）",
                self.log_folder.clone(),
                Kind::Folder,
            ),
            ("光标闪烁", check(self.cursor_blink), Kind::Check),
            ("选中即复制", check(self.copy_on_select), Kind::Check),
            (
                "右键粘贴（有选中内容时弹出菜单）",
                check(self.right_click_paste),
                Kind::Check,
            ),
            (
                "输入时根据历史和片段提示补全",
                check(self.suggestions),
                Kind::Check,
            ),
            (
                "粘贴多行内容前确认",
                check(self.confirm_multiline_paste),
                Kind::Check,
            ),
            ("响铃时发出提示音", check(self.bell_sound), Kind::Check),
            ("自动记录所有会话日志", check(self.log_always), Kind::Check),
        ]
    }

    /// The settings from the values of [`Self::fields`]; bad numbers fall back to the default.
    pub fn parse(v: &[String]) -> Self {
        let default = Self::default();
        let number = |text: &str, default: f32, min: f32, max: f32| {
            text.parse::<f32>().map_or(default, |n| n.clamp(min, max))
        };
        let yes = |i: usize| v[i] == "是";
        Self {
            theme: v[0].clone(),
            font_family: if v[1].is_empty() {
                default.font_family
            } else {
                v[1].clone()
            },
            font_size: number(&v[2], default.font_size, 6., 48.).round(),
            line_height: number(&v[3], default.line_height, 1., 2.),
            cursor_style: CURSORS
                .iter()
                .find(|c| c.1 == v[4])
                .map_or(default.cursor_style, |c| c.0.into()),
            scrollback: v[5]
                .parse()
                .map_or(default.scrollback, |n: usize| n.clamp(100, 200_000)),
            default_shell: shells::ALL
                .iter()
                .find(|s| s.name == v[6])
                .map_or(String::new(), |s| s.id.into()),
            log_folder: v[7].clone(),
            cursor_blink: yes(8),
            copy_on_select: yes(9),
            right_click_paste: yes(10),
            suggestions: yes(11),
            confirm_multiline_paste: yes(12),
            bell_sound: yes(13),
            log_always: yes(14),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::TermSettings;
    use crate::hosts::Book;

    #[test]
    fn survives_the_dialog_and_keeps_unknown_keys() {
        let mut book: Book =
            serde_json::from_str(r#"{"Settings":{"Theme":"Nord","Other":1,"Scrollback":900}}"#)
                .unwrap();
        let settings = TermSettings::load(&book);
        assert_eq!(
            (settings.theme.as_str(), settings.scrollback),
            ("Nord", 900)
        );
        let values: Vec<String> = settings.fields().into_iter().map(|f| f.1).collect();
        let mut parsed = TermSettings::parse(&values);
        // Unset means the first shell, which the dialog then names.
        parsed.default_shell.clear();
        assert_eq!(parsed, settings);
        parsed.store(&mut book);
        assert_eq!(book.extra["Settings"]["Other"], 1);
    }
}
