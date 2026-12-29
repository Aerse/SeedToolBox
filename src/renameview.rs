//! The 批量重命名 tool: a file list previewed against the rules before renaming.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};

use gpui_kit::base::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::rename::{self, Dates, Presets, Rules, State};

const CASES: [&str; 4] = ["大小写不变", "全部小写", "全部大写", "首字母大写"];
const SORTS: [&str; 3] = ["按添加顺序", "按名称", "按修改时间"];
const CHECKS: [&str; 4] = ["正则", "含扩展名", "只改扩展名为", "包含子文件夹"];
const REGEX: usize = 0;
const WITH_EXT: usize = 1;
const EXT_ONLY: usize = 2;
const RECURSIVE: usize = 3;
/// Order of `fields`.
const FIND: usize = 0;
const REPLACE: usize = 1;
const TEMPLATE: usize = 2;
const START: usize = 3;
const DIGITS: usize = 4;
const NEW_EXT: usize = 5;

struct Item {
    path: PathBuf,
    new_name: String,
    state: State,
}

pub struct RenameView {
    items: Vec<Item>,
    selected: BTreeSet<usize>,
    anchor: usize,
    fields: [Entity<InputState>; 6],
    preset: Entity<InputState>,
    presets: Vec<String>,
    checks: [bool; 4],
    case: usize,
    sort: usize,
    dates: HashMap<PathBuf, Dates>,
    reading: bool,
    /// (index in the list, original path, renamed path)
    undo: Vec<(usize, PathBuf, PathBuf)>,
    focus: FocusHandle,
    status: String,
    error: bool,
    _subscriptions: Vec<Subscription>,
}

fn presets_path() -> PathBuf {
    crate::store::data_dir().join("rename-presets.json")
}

/// An error when the file exists but cannot be read, so it is never overwritten.
fn read_presets() -> Result<Presets, String> {
    match std::fs::read(presets_path()) {
        Ok(bytes) => serde_json::from_str(&crate::import::decode(&bytes))
            .map_err(|e| format!("读取预设失败：{e}")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Presets::new()),
        Err(e) => Err(format!("读取预设失败：{e}")),
    }
}

fn write_presets(presets: &Presets) -> Result<(), String> {
    let path = presets_path();
    let temp = path.with_extension("json.tmp");
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(crate::store::data_dir())?;
        std::fs::write(&temp, serde_json::to_string_pretty(presets)?)?;
        std::fs::rename(&temp, &path)
    };
    write().map_err(|e| format!("保存预设失败：{e}"))
}

fn preset_names() -> Vec<String> {
    let mut names: Vec<String> = read_presets().unwrap_or_default().into_keys().collect();
    names.sort_by(|a, b| rename::natural(a, b));
    names
}

impl RenameView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = Vec::new();
        let fields = ["", "", "*", "1", "2", ""].map(|value| {
            let field = cx.new(|cx| {
                let mut state = InputState::new(window, cx);
                state.set_value(value, window, cx);
                state
            });
            subscriptions.push(cx.subscribe(&field, |this: &mut Self, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    this.preview(cx);
                }
            }));
            field
        });
        Self {
            items: Vec::new(),
            selected: BTreeSet::new(),
            anchor: 0,
            fields,
            preset: cx.new(|cx| InputState::new(window, cx)),
            presets: preset_names(),
            checks: [false; 4],
            case: 0,
            sort: 0,
            dates: HashMap::new(),
            reading: false,
            undo: Vec::new(),
            focus: cx.focus_handle(),
            status: String::new(),
            error: false,
            _subscriptions: subscriptions,
        }
    }

    fn report(&mut self, text: impl Into<String>, error: bool, cx: &mut Context<Self>) {
        self.status = text.into();
        self.error = error;
        cx.notify();
    }

    fn rules(&self, cx: &App) -> Rules {
        let text = |i: usize| self.fields[i].read(cx).value().to_string();
        Rules {
            find: text(FIND),
            replace: text(REPLACE),
            template: text(TEMPLATE),
            start: text(START),
            digits: text(DIGITS),
            new_ext: text(NEW_EXT),
            regex: self.checks[REGEX],
            with_ext: self.checks[WITH_EXT],
            ext_only: self.checks[EXT_ONLY],
            case: self.case,
        }
    }

    fn paths(&self) -> Vec<PathBuf> {
        self.items.iter().map(|i| i.path.clone()).collect()
    }

    /// Reads missing file dates in the background, then previews again.
    fn read_dates(&mut self, cx: &mut Context<Self>) {
        if self.reading {
            return;
        }
        let missing: Vec<PathBuf> = self
            .paths()
            .into_iter()
            .filter(|p| !self.dates.contains_key(p))
            .collect();
        if missing.is_empty() {
            return;
        }
        self.reading = true;
        self.report(
            format!("正在读取 {} 个文件的日期…", missing.len()),
            false,
            cx,
        );
        let task = cx.background_executor().spawn(async move {
            missing
                .into_iter()
                .map(|p| {
                    let dates = rename::dates(&p);
                    (p, dates)
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let read = task.await;
            _ = this.update(cx, |this, cx| {
                this.dates.extend(read);
                this.reading = false;
                this.preview(cx);
            });
        })
        .detach();
    }

    /// Recomputes every new name; false when something prevents renaming.
    fn preview(&mut self, cx: &mut Context<Self>) -> bool {
        let rules = self.rules(cx);
        let paths = self.paths();
        if rename::uses_dates(&rules.template)
            && !rules.ext_only
            && paths.iter().any(|p| !self.dates.contains_key(p))
        {
            self.read_dates(cx);
            return false;
        }
        let names = match rename::names(&paths, &rules, &self.dates) {
            Ok(names) => names,
            Err(error) => {
                self.report(error, true, cx);
                return false;
            }
        };
        let states = rename::check(&paths, &names);
        let conflicts = states.iter().filter(|s| s.conflict()).count();
        let changes = states.iter().filter(|s| **s == State::Change).count();
        for ((item, name), state) in self.items.iter_mut().zip(names).zip(states) {
            item.new_name = name;
            item.state = state;
        }
        let status = if self.items.is_empty() {
            String::new()
        } else if conflicts > 0 {
            format!("{conflicts} 个文件有冲突，需先解决")
        } else {
            format!("{changes} 个文件将被重命名")
        };
        self.report(status, conflicts > 0, cx);
        conflicts == 0
    }

    fn add(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        let mut known: HashSet<String> = self
            .items
            .iter()
            .map(|i| i.path.to_string_lossy().to_lowercase())
            .collect();
        for path in paths {
            let mut files = Vec::new();
            if !path.is_dir() {
                files.push(path.clone());
            } else if self.checks[RECURSIVE] {
                let (found, _) = crate::hashes::list_files(path, true);
                files.extend(found.into_iter().map(|(name, _)| path.join(name)));
            } else {
                match std::fs::read_dir(path) {
                    Ok(entries) => files.extend(entries.flatten().map(|e| e.path())),
                    Err(e) => self.report(e.to_string(), true, cx),
                }
            }
            files.sort_by_cached_key(|p| p.to_string_lossy().to_lowercase());
            for path in files {
                if path.is_file() && known.insert(path.to_string_lossy().to_lowercase()) {
                    self.items.push(Item {
                        path,
                        new_name: String::new(),
                        state: State::Same,
                    });
                }
            }
        }
        self.order(cx);
    }

    fn order(&mut self, cx: &mut Context<Self>) {
        match self.sort {
            1 => self.items.sort_by(|a, b| {
                rename::natural(&rename::file_name(&a.path), &rename::file_name(&b.path))
            }),
            2 => self
                .items
                .sort_by_cached_key(|i| std::fs::metadata(&i.path).and_then(|m| m.modified()).ok()),
            _ => {}
        }
        if self.sort != 0 {
            self.selected.clear();
            self.undo.clear();
        }
        self.preview(cx);
    }

    fn pick(&mut self, directories: bool, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: !directories,
            directories,
            multiple: true,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await {
                _ = this.update(cx, |this, cx| this.add(&paths, cx));
            }
        })
        .detach();
    }

    fn shift(&mut self, down: bool, cx: &mut Context<Self>) {
        let mut order: Vec<usize> = self.selected.iter().copied().collect();
        if down {
            order.reverse();
        }
        let mut selected = self.selected.clone();
        for index in order {
            let target = if down {
                Some(index + 1).filter(|t| *t < self.items.len())
            } else {
                index.checked_sub(1)
            };
            let Some(target) = target.filter(|t| !selected.contains(t)) else {
                continue;
            };
            self.items.swap(index, target);
            selected.remove(&index);
            selected.insert(target);
        }
        self.selected = selected;
        self.sort = 0;
        self.undo.clear();
        self.preview(cx);
    }

    fn remove_selected(&mut self, cx: &mut Context<Self>) {
        let mut index = 0;
        self.items.retain(|_| {
            index += 1;
            !self.selected.contains(&(index - 1))
        });
        self.selected.clear();
        self.undo.clear();
        self.preview(cx);
    }

    fn click(&mut self, index: usize, event: &ClickEvent, window: &mut Window, cx: &mut App) {
        self.focus.focus(window, cx);
        let modifiers = event.modifiers();
        if modifiers.shift {
            let (from, to) = (self.anchor.min(index), self.anchor.max(index));
            self.selected = (from..=to).collect();
            return;
        }
        if !modifiers.control {
            self.selected.clear();
        }
        if !self.selected.remove(&index) {
            self.selected.insert(index);
        }
        self.anchor = index;
        if event.click_count() == 2 {
            drop(crate::win::reveal(&self.items[index].path));
        }
    }

    fn apply(&mut self, cx: &mut Context<Self>) {
        if self.reading {
            return self.report("正在读取文件日期，请稍候", true, cx);
        }
        if !self.preview(cx) {
            return;
        }
        let work: Vec<rename::Move> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, i)| i.state == State::Change)
            .map(|(index, i)| {
                let target = i.path.with_file_name(&i.new_name);
                (index, i.path.clone(), target)
            })
            .collect();
        if work.is_empty() {
            return self.report("没有需要重命名的文件", false, cx);
        }
        self.undo.clear();
        let mut failed = Vec::new();
        for outcome in rename::apply(&work) {
            let item = &mut self.items[outcome.index];
            self.dates.remove(&item.path);
            match outcome.error {
                None => {
                    self.undo
                        .push((outcome.index, item.path.clone(), outcome.path.clone()));
                    item.state = State::Done;
                }
                Some(error) => {
                    failed.push(format!("{}（{error}）", rename::file_name(&item.path)));
                    item.state = State::Failed(error);
                }
            }
            item.path = outcome.path;
        }
        let mut status = format!("已重命名 {} 个文件", work.len() - failed.len());
        if !failed.is_empty() {
            status += &format!("，{} 个失败：{}", failed.len(), failed.join("，"));
        }
        self.report(status, !failed.is_empty(), cx);
    }

    fn undo(&mut self, cx: &mut Context<Self>) {
        if self.undo.is_empty() {
            return self.report("没有可撤销的操作", false, cx);
        }
        let back: Vec<rename::Move> = self
            .undo
            .drain(..)
            .map(|(index, from, to)| (index, to, from))
            .collect();
        let mut done = 0;
        let mut failed = Vec::new();
        for outcome in rename::apply(&back) {
            if let Some(error) = outcome.error {
                failed.push(format!("{}（{error}）", rename::file_name(&outcome.path)));
            } else {
                done += 1;
            }
            self.items[outcome.index].path = outcome.path;
        }
        self.preview(cx);
        let mut status = format!("已撤销 {done} 个文件的重命名");
        if !failed.is_empty() {
            status += &format!("，{} 个失败：{}", failed.len(), failed.join("，"));
        }
        self.report(status, !failed.is_empty(), cx);
    }

    fn save_preset(&mut self, cx: &mut Context<Self>) {
        let name = self.preset.read(cx).value().trim().to_string();
        if name.is_empty() {
            return self.report("请先在预设框里输入名称", true, cx);
        }
        let rules = self.rules(cx);
        let result = read_presets().and_then(|mut presets| {
            presets.insert(name.clone(), rules);
            write_presets(&presets)
        });
        match result {
            Ok(()) => {
                self.presets = preset_names();
                self.report(format!("已保存预设「{name}」"), false, cx);
            }
            Err(error) => self.report(error, true, cx),
        }
    }

    fn load_preset(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let rules = match read_presets().map(|mut p| p.remove(&name)) {
            Ok(Some(rules)) => rules,
            Ok(None) => return self.report("没有这个预设", true, cx),
            Err(error) => return self.report(error, true, cx),
        };
        let values = [
            rules.find,
            rules.replace,
            rules.template,
            rules.start,
            rules.digits,
            rules.new_ext,
        ];
        for (field, value) in self.fields.iter().zip(values) {
            field.update(cx, |state, cx| state.set_value(value, window, cx));
        }
        self.preset
            .update(cx, |state, cx| state.set_value(name, window, cx));
        self.checks[REGEX] = rules.regex;
        self.checks[WITH_EXT] = rules.with_ext;
        self.checks[EXT_ONLY] = rules.ext_only;
        self.case = if rules.case < CASES.len() {
            rules.case
        } else {
            0
        };
        self.preview(cx);
    }

    fn delete_preset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.preset.read(cx).value().trim().to_string();
        if !self.presets.contains(&name) {
            return self.report("没有这个预设", true, cx);
        }
        let view = cx.entity();
        let question = format!("删除预设「{name}」？");
        crate::dialogs::confirm(question, window, cx, move |_, cx| {
            view.update(cx, |this, cx| {
                let result = read_presets().and_then(|mut presets| {
                    presets.remove(&name);
                    write_presets(&presets)
                });
                match result {
                    Ok(()) => {
                        this.presets = preset_names();
                        this.report(format!("已删除预设「{name}」"), false, cx);
                    }
                    Err(error) => this.report(error, true, cx),
                }
            });
        });
    }

    fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.items.is_empty() {
            return self.report("列表是空的", true, cx);
        }
        let rows: Vec<Vec<String>> = self
            .items
            .iter()
            .map(|i| {
                vec![
                    rename::file_name(&i.path),
                    i.new_name.clone(),
                    i.state.text(),
                ]
            })
            .collect();
        let count = rows.len();
        let text = crate::listtools::csv(&["原文件名", "新文件名", "状态"], &rows);
        let home = PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default());
        crate::listtools::save(
            text,
            Path::new(&home),
            "重命名预览.csv",
            window,
            cx,
            move |this, result| match result {
                Ok(path) => {
                    this.status = format!("已导出 {count} 行到 {path}");
                    this.error = false;
                }
                Err(error) => {
                    this.status = error;
                    this.error = true;
                }
            },
        );
    }

    fn line(cells: [String; 3]) -> Div {
        div()
            .w_full()
            .flex()
            .gap_2()
            .px_1()
            .text_sm()
            .children(cells.into_iter().enumerate().map(|(column, text)| {
                let cell = div()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(text);
                match column {
                    2 => cell.w(px(130.)).flex_none(),
                    _ => cell.flex_1().min_w_0(),
                }
            }))
    }

    fn row(&self, index: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let item = &self.items[index];
        Self::line([
            rename::file_name(&item.path),
            item.new_name.clone(),
            item.state.text(),
        ])
        .id(("rename-row", index))
        .when(self.selected.contains(&index), |row| {
            row.bg(hsla(0.6, 0.6, 0.5, 0.35))
        })
        .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
            this.click(index, event, window, cx);
            cx.notify();
        }))
    }

    fn check(&self, index: usize, cx: &mut Context<Self>) -> Checkbox {
        Checkbox::new(("rename-check", index))
            .label(CHECKS[index])
            .checked(self.checks[index])
            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                this.checks[index] = *checked;
                if index != RECURSIVE {
                    this.preview(cx);
                }
                cx.notify();
            }))
    }
}

impl Render for RenameView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let wrap = || div().flex().flex_wrap().items_center().gap_1();
        let field = |i: usize, width: f32| div().w(px(width)).child(Input::new(&self.fields[i]));
        let button = |id: &'static str, label: &'static str| Button::new(id).label(label);
        let empty = self.items.is_empty();
        let toolbar = wrap()
            .child(
                button("rename-add", "添加文件")
                    .on_click(cx.listener(|this, _, window, cx| this.pick(false, window, cx))),
            )
            .child(
                button("rename-folder", "添加文件夹")
                    .on_click(cx.listener(|this, _, window, cx| this.pick(true, window, cx))),
            )
            .child(self.check(RECURSIVE, cx))
            .child(
                button("rename-clear", "清空").on_click(cx.listener(|this, _, _, cx| {
                    this.items.clear();
                    this.selected.clear();
                    this.undo.clear();
                    this.dates.clear();
                    this.report("", false, cx);
                })),
            )
            .child(
                button("rename-export", "导出 CSV")
                    .on_click(cx.listener(|this, _, window, cx| this.export(window, cx))),
            );
        let find = wrap()
            .child("查找")
            .child(field(FIND, 130.))
            .child("替换为")
            .child(field(REPLACE, 130.))
            .child(self.check(REGEX, cx))
            .child(self.check(WITH_EXT, cx));
        let template = wrap()
            .child("命名模板")
            .child(field(TEMPLATE, 200.))
            .child("起始")
            .child(field(START, 50.))
            .child("位数")
            .child(field(DIGITS, 50.))
            .child(self.check(EXT_ONLY, cx))
            .child(field(NEW_EXT, 70.));
        let cases = wrap().children(
            CASES
                .iter()
                .enumerate()
                .map(|(i, name)| {
                    Button::new(("rename-case", i))
                        .label(*name)
                        .when(i == self.case, |b| b.primary())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.case = i;
                            this.preview(cx);
                        }))
                })
                .collect::<Vec<_>>(),
        );
        let sorts = wrap().child("排序").children(
            SORTS
                .iter()
                .enumerate()
                .map(|(i, name)| {
                    Button::new(("rename-sort", i))
                        .label(*name)
                        .when(i == self.sort, |b| b.primary())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.sort = i;
                            this.order(cx);
                        }))
                })
                .collect::<Vec<_>>(),
        );
        let presets = wrap()
            .child("预设")
            .child(div().w(px(130.)).child(Input::new(&self.preset)))
            .child(
                button("preset-save", "保存预设")
                    .on_click(cx.listener(|this, _, _, cx| this.save_preset(cx))),
            )
            .child(
                button("preset-delete", "删除预设")
                    .on_click(cx.listener(|this, _, window, cx| this.delete_preset(window, cx))),
            )
            .children(
                self.presets
                    .iter()
                    .enumerate()
                    .map(|(i, name)| {
                        let name = name.clone();
                        Button::new(("preset-load", i))
                            .label(format!("载入 {name}"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.load_preset(name.clone(), window, cx)
                            }))
                    })
                    .collect::<Vec<_>>(),
            );
        let actions = wrap()
            .child(
                button("rename-up", "上移")
                    .on_click(cx.listener(|this, _, _, cx| this.shift(false, cx))),
            )
            .child(
                button("rename-down", "下移")
                    .on_click(cx.listener(|this, _, _, cx| this.shift(true, cx))),
            )
            .child(
                button("rename-apply", "执行重命名")
                    .primary()
                    .disabled(empty)
                    .on_click(cx.listener(|this, _, _, cx| this.apply(cx))),
            )
            .child(
                button("rename-undo", "撤销").on_click(cx.listener(|this, _, _, cx| this.undo(cx))),
            );
        let list = if empty {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child("把文件或文件夹拖到这里（文件夹会添加其中的文件）")
                .into_any_element()
        } else {
            uniform_list(
                "rename-list",
                self.items.len(),
                cx.processor(|this, range: Range<usize>, _, cx| {
                    range.map(|i| this.row(i, cx)).collect::<Vec<_>>()
                }),
            )
            .size_full()
            .into_any_element()
        };
        let hint = "模板：* 原文件名，# 序号，{date:yyyyMMdd} 修改日期，\
                    {exif:yyyyMMdd_HHmmss} 拍摄日期；Ctrl/Shift 多选，Delete 移出列表";
        div()
            .id("rename")
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.add(paths.paths(), cx)))
            .child(toolbar)
            .child(find)
            .child(template)
            .child(cases)
            .child(sorts)
            .child(presets)
            .child(actions)
            .child(div().text_xs().child(hint))
            .child(Self::line(
                ["原文件名", "新文件名", "状态"].map(String::from),
            ))
            .child(
                div()
                    .id("rename-area")
                    .track_focus(&self.focus)
                    .flex_1()
                    .min_h_0()
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                        if event.keystroke.key == "delete" {
                            this.remove_selected(cx);
                        }
                    }))
                    .child(list),
            )
            .child(
                div()
                    .text_sm()
                    .when(self.error, |d| d.text_color(hsla(0., 0.8, 0.6, 1.)))
                    .child(self.status.clone()),
            )
    }
}

impl crate::pagestate::Persist for RenameView {
    fn save(&self, page: &mut crate::pagestate::Page, cx: &App) {
        for (i, field) in self.fields.iter().enumerate() {
            page.input(&format!("fields{i}"), field, cx);
        }
        page.input("preset", &self.preset, cx);
        for (i, value) in self.checks.iter().enumerate() {
            page.put(&format!("checks{i}"), value);
        }
        page.put("case", self.case);
    }

    fn load(&mut self, page: &crate::pagestate::Page, window: &mut Window, cx: &mut Context<Self>) {
        for (i, field) in self.fields.iter().enumerate() {
            page.set_input(&format!("fields{i}"), field, window, cx);
        }
        page.set_input("preset", &self.preset, window, cx);
        for (i, value) in self.checks.iter_mut().enumerate() {
            page.get(&format!("checks{i}"), value);
        }
        page.choice("case", CASES.len(), &mut self.case);
    }
}
