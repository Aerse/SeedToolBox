//! The 正则测试 tool.

use std::ops::Range;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::regexlab::{self, Outcome};

include!("regexview_data.rs");

const TABS: [&str; 5] = ["高亮", "匹配与分组", "替换预览", "速查", "收藏"];
const MATCH_COLORS: [u32; 2] = [0xffc83d55, 0x3da5ff50];
const GROUP_COLORS: [u32; 6] = [
    0x4cd96470, 0xff6b8b70, 0xa87bff70, 0x2ec4c470, 0xff9f4070, 0x9ccc3c70,
];

#[derive(Serialize, Deserialize, Default, Clone)]
#[serde(rename_all = "PascalCase", default)]
struct Favorite {
    name: String,
    pattern: String,
    replace: String,
    options: i32,
}

fn favorites_path() -> std::path::PathBuf {
    crate::store::data_dir().join("regex-favorites.json")
}

fn load_favorites() -> Vec<Favorite> {
    let Ok(json) = std::fs::read_to_string(favorites_path()) else {
        return Vec::new();
    };
    serde_json::from_str(json.trim_start_matches('\u{feff}')).unwrap_or_else(|_| {
        // Keep the unreadable file aside so the next save doesn't destroy it.
        let _ = std::fs::copy(
            favorites_path(),
            favorites_path().with_extension("json.broken"),
        );
        Vec::new()
    })
}

fn save_favorites(list: &[Favorite]) -> std::io::Result<()> {
    std::fs::create_dir_all(crate::store::data_dir())?;
    let tmp = favorites_path().with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(list)?)?;
    std::fs::rename(tmp, favorites_path())
}

pub struct RegexView {
    pattern: Entity<InputState>,
    replace: Entity<InputState>,
    name: Entity<InputState>,
    input: Entity<TextareaState>,
    options: i32,
    tab: usize,
    /// The text the outcome belongs to.
    text: SharedString,
    outcome: Option<Outcome>,
    favorites: Vec<Favorite>,
    status: String,
    version: u64,
    _subscriptions: Vec<Subscription>,
}

impl RegexView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let pattern = cx.new(|cx| InputState::new(window, cx).default_value(r"(\w+)@(\w+\.\w+)"));
        let replace = cx.new(|cx| InputState::new(window, cx));
        let name = cx.new(|cx| InputState::new(window, cx));
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .soft_wrap(true)
                .default_value("联系 alice@example.com 或 bob@test.org 获取帮助。")
        });
        let mut subscriptions = Vec::new();
        for field in [&pattern, &replace] {
            subscriptions.push(cx.subscribe(field, |this: &mut Self, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    this.schedule(cx);
                }
            }));
        }
        subscriptions.push(cx.subscribe(&input, |this: &mut Self, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.schedule(cx);
            }
        }));
        let mut this = Self {
            pattern,
            replace,
            name,
            input,
            options: 0,
            tab: 0,
            text: SharedString::default(),
            outcome: None,
            favorites: load_favorites(),
            status: String::new(),
            version: 0,
            _subscriptions: subscriptions,
        };
        this.schedule(cx);
        this
    }

    /// Puts a dropped file's text into the test box.
    fn load_file(&mut self, path: &std::path::Path, window: &mut Window, cx: &mut Context<Self>) {
        const LIMIT: u64 = 2 * 1024 * 1024;
        let text = match std::fs::metadata(path) {
            Ok(m) if m.len() > LIMIT => Err("文件超过 2 MB".to_string()),
            _ => std::fs::read(path)
                .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                .map_err(|e| format!("读取文件失败：{e}")),
        };
        match text {
            Ok(text) => {
                self.input
                    .update(cx, |state, cx| state.set_value(text, window, cx));
                self.schedule(cx);
            }
            Err(e) => self.status = e,
        }
        cx.notify();
    }

    /// Matches off the UI thread once typing pauses; a newer edit drops this run.
    fn schedule(&mut self, cx: &mut Context<Self>) {
        self.version += 1;
        let version = self.version;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(250))
                .await;
            let Ok(Some((pattern, options, text, replace))) = this.update(cx, |this, cx| {
                (this.version == version).then(|| {
                    (
                        this.pattern.read(cx).value(),
                        this.options,
                        this.input.read(cx).value(),
                        this.replace.read(cx).value(),
                    )
                })
            }) else {
                return;
            };
            let source = text.clone();
            let result = if pattern.is_empty() {
                None
            } else {
                Some(
                    cx.background_executor()
                        .spawn(async move { regexlab::run(&pattern, options, &source, &replace) })
                        .await,
                )
            };
            _ = this.update(cx, |this, cx| {
                if this.version != version {
                    return;
                }
                this.text = text;
                this.outcome = None;
                this.status = match result {
                    None => String::new(),
                    Some(Err(error)) => error,
                    Some(Ok(out)) => {
                        let n = out.matches.len();
                        let status = if n == 0 {
                            "没有匹配".into()
                        } else {
                            let more = if n >= regexlab::MAX_MATCHES { "+" } else { "" };
                            format!("{n}{more} 处匹配，{} 个分组", out.groups)
                        };
                        this.outcome = Some(out);
                        status
                    }
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn copy_replaced(&mut self, cx: &mut Context<Self>) {
        let result = regexlab::replace(
            &self.pattern.read(cx).value(),
            self.options,
            &self.input.read(cx).value(),
            &self.replace.read(cx).value(),
        );
        self.status = match result {
            Ok(text) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                "已复制替换结果".into()
            }
            Err(error) => error,
        };
        cx.notify();
    }

    fn add_favorite(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pattern = self.pattern.read(cx).value().to_string();
        if pattern.is_empty() {
            self.status = "正则是空的".into();
            cx.notify();
            return;
        }
        let mut name = self.name.read(cx).value().trim().to_string();
        if name.is_empty() {
            name = pattern.clone();
        }
        let favorite = Favorite {
            name: name.clone(),
            pattern,
            replace: self.replace.read(cx).value().to_string(),
            options: self.options,
        };
        let existing = self.favorites.iter().position(|f| f.name == name);
        match existing {
            Some(i) => self.favorites[i] = favorite,
            None => self.favorites.push(favorite),
        }
        self.status = match save_favorites(&self.favorites) {
            Ok(()) if existing.is_some() => format!("已更新收藏“{name}”"),
            Ok(()) => format!("已收藏“{name}”"),
            Err(error) => format!("保存收藏失败：{error}"),
        };
        self.name
            .update(cx, |state, cx| state.set_value("", window, cx));
        cx.notify();
    }

    fn load_favorite(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = self.favorites.get(index).cloned() else {
            return;
        };
        self.options = f.options;
        self.pattern
            .update(cx, |state, cx| state.set_value(f.pattern, window, cx));
        self.replace
            .update(cx, |state, cx| state.set_value(f.replace, window, cx));
        self.tab = 0;
        self.schedule(cx);
        cx.notify();
    }

    fn remove_favorite(&mut self, index: usize, cx: &mut Context<Self>) {
        let removed = self.favorites.remove(index);
        self.status = match save_favorites(&self.favorites) {
            Ok(()) => format!("已删除“{}”", removed.name),
            Err(error) => format!("保存收藏失败：{error}"),
        };
        cx.notify();
    }

    /// Inserts a cheat-sheet entry; "(…)" style ones leave the caret where the content goes.
    fn insert(&mut self, snippet: &str, window: &mut Window, cx: &mut Context<Self>) {
        let hole = snippet.find('…');
        let text = snippet.replace('…', "");
        self.pattern.update(cx, |state, cx| {
            state.focus(window, cx);
            state.insert(text.clone(), window, cx);
            if let Some(hole) = hole {
                let caret = state.cursor() - (text.len() - hole);
                state.set_selected_range(caret..caret, cx);
            }
        });
        self.schedule(cx);
    }

    /// Each match tinted, its characters coloured by the innermost group.
    fn highlights(&self) -> Vec<(Range<usize>, HighlightStyle)> {
        let mut out = Vec::new();
        let Some(outcome) = &self.outcome else {
            return out;
        };
        let style = |color: u32| HighlightStyle {
            background_color: Some(rgba(color).into()),
            ..Default::default()
        };
        let mut last = 0;
        for (i, m) in outcome.matches.iter().enumerate() {
            let Some(whole) = m.groups[0].clone() else {
                continue;
            };
            if whole.start < last || whole.is_empty() {
                continue;
            }
            last = whole.end;
            let mut cuts = vec![whole.start, whole.end];
            for r in m.groups.iter().skip(1).flatten() {
                cuts.extend([r.start, r.end].map(|p| p.clamp(whole.start, whole.end)));
            }
            cuts.sort_unstable();
            cuts.dedup();
            for pair in cuts.windows(2) {
                // Later groups are nested or to the right, so the last one covering wins.
                let group = m.groups.iter().enumerate().skip(1).rev().find(|(_, r)| {
                    r.as_ref()
                        .is_some_and(|r| r.start <= pair[0] && r.end >= pair[1])
                });
                let color = match group {
                    Some((n, _)) => GROUP_COLORS[(n - 1) % GROUP_COLORS.len()],
                    None => MATCH_COLORS[i % 2],
                };
                out.push((pair[0]..pair[1], style(color)));
            }
        }
        out
    }
}

include!("regexview_ui.rs");

impl crate::pagestate::Persist for RegexView {
    fn save(&self, page: &mut crate::pagestate::Page, cx: &App) {
        page.input("pattern", &self.pattern, cx);
        page.input("replace", &self.replace, cx);
        page.input("name", &self.name, cx);
        page.area("input", &self.input, cx);
        page.put("options", self.options);
        page.put("tab", self.tab);
    }

    fn load(&mut self, page: &crate::pagestate::Page, window: &mut Window, cx: &mut Context<Self>) {
        page.set_input("pattern", &self.pattern, window, cx);
        page.set_input("replace", &self.replace, window, cx);
        page.set_input("name", &self.name, window, cx);
        page.set_area("input", &self.input, window, cx);
        page.get("options", &mut self.options);
        page.choice("tab", TABS.len(), &mut self.tab);
        self.schedule(cx);
    }
}
