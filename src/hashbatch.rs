//! Batch hashing of folders and checking against checksum files.

use std::fs::File;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use gpui_kit::base::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::hashes::{self, NAMES, PLAIN};
use crate::hashview::size_text;
use crate::listtools;

#[derive(Clone)]
struct Item {
    name: String,
    /// `None` when a checksum file names something outside its folder.
    path: Option<PathBuf>,
    size: Option<u64>,
    expected: Option<String>,
    hash: String,
    hex: String,
    state: &'static str,
}

const COLUMNS: [(&str, f32); 4] = [("文件", 0.), ("大小", 80.), ("哈希", 170.), ("状态", 70.)];

pub struct HashBatch {
    folder: Entity<InputState>,
    algorithm: &'static str,
    /// The algorithm of the listed results.
    listed: &'static str,
    recursive: bool,
    items: Vec<Item>,
    sort: Option<(usize, bool)>,
    cancel: Arc<AtomicBool>,
    running: bool,
    status: String,
}

impl HashBatch {
    pub fn running(&self) -> bool {
        self.running
    }

    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            folder: cx.new(|cx| InputState::new(window, cx)),
            algorithm: "SHA256",
            listed: "SHA256",
            recursive: true,
            items: Vec::new(),
            sort: None,
            cancel: Default::default(),
            running: false,
            status: String::new(),
        }
    }

    fn folder_path(&self, cx: &App) -> PathBuf {
        PathBuf::from(self.folder.read(cx).value().trim())
    }

    fn set_folder(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let text = path.display().to_string();
        self.folder
            .update(cx, |state, cx| state.set_value(text, window, cx));
    }

    fn pick(&mut self, directory: bool, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: !directory,
            directories: directory,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            _ = this.update_in(cx, |this, window, cx| {
                let Some(path) = paths.first() else { return };
                if directory {
                    this.set_folder(path, window, cx);
                } else {
                    this.verify(path, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn hash_folder(&mut self, cx: &mut Context<Self>) {
        let folder = self.folder_path(cx);
        if !folder.is_dir() {
            self.status = "请选择存在的文件夹".into();
            cx.notify();
            return;
        }
        let recursive = self.recursive;
        self.status = "正在列出文件…".into();
        self.running = true;
        cx.notify();
        let algorithm = self.algorithm;
        let listing = cx.background_executor().spawn(async move {
            let (files, skipped) = hashes::list_files(&folder, recursive);
            let items: Vec<Item> = files
                .into_iter()
                .map(|(name, size)| Item {
                    path: Some(folder.join(&name)),
                    name,
                    size: Some(size),
                    expected: None,
                    hash: String::new(),
                    hex: String::new(),
                    state: "",
                })
                .collect();
            (items, skipped)
        });
        cx.spawn(async move |this, cx| {
            let (items, skipped) = listing.await;
            _ = this.update(cx, |this, cx| {
                if skipped > 0 && items.is_empty() {
                    this.running = false;
                    this.status = format!("没有可读取的文件（跳过 {skipped} 个无权限的文件夹）");
                    cx.notify();
                } else {
                    this.run(items, algorithm, cx);
                }
            });
        })
        .detach();
    }

    fn verify(&mut self, file: &Path, window: &mut Window, cx: &mut Context<Self>) {
        if self.running {
            return;
        }
        let text = match std::fs::metadata(file) {
            Ok(m) if m.len() > 50 * 1024 * 1024 => Err("文件超过 50 MB，太大了".to_string()),
            _ => std::fs::read(file).map_err(|e| format!("读取失败：{e}")),
        };
        let entries = match text {
            Ok(bytes) => hashes::parse_checksums(&crate::import::decode(&bytes)),
            Err(error) => return self.status = error,
        };
        let Some(first) = entries.first() else {
            return self.status = "文件里没有可识别的校验行（hash  文件名）".into();
        };
        let extension = file.extension().unwrap_or_default().to_string_lossy();
        let Some(algorithm) = hashes::algorithm_for(&extension, first.0.len()) else {
            return self.status = format!("无法从 {} 位哈希判断算法", first.0.len());
        };
        let base = file.parent().unwrap_or(Path::new("."));
        self.algorithm = algorithm;
        self.set_folder(base, window, cx);
        let items = entries
            .into_iter()
            .map(|(hash, name)| {
                let path = hashes::resolve(base, &name);
                let size = path
                    .as_ref()
                    .and_then(|p| std::fs::metadata(p).ok())
                    .map(|m| m.len());
                Item {
                    name,
                    path,
                    size,
                    expected: Some(hash),
                    hash: String::new(),
                    hex: String::new(),
                    state: "",
                }
            })
            .collect();
        self.run(items, algorithm, cx);
    }

    /// Hashes the items one by one, marking them against the expected values.
    fn run(&mut self, items: Vec<Item>, algorithm: &'static str, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = cancel.clone();
        self.items = items.clone();
        self.listed = algorithm;
        self.sort = None;
        self.running = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let total = items.len();
            let checking = items.iter().any(|i| i.expected.is_some());
            let (mut ok, mut bad, mut missing) = (0, 0, 0);
            for (index, mut item) in items.into_iter().enumerate() {
                let shown = format!("计算中… {}/{total}  {}", index + 1, item.name);
                _ = this.update(cx, |this, cx| {
                    this.status = shown;
                    cx.notify();
                });
                let (path, flag) = (item.path.clone(), cancel.clone());
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        let path = path.filter(|p| p.is_file())?;
                        Some(File::open(path).and_then(|file| {
                            let done = AtomicU64::new(0);
                            hashes::compute(file, &[algorithm], None, &flag, &done)
                        }))
                    })
                    .await;
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                match result {
                    None => (item.state, missing) = ("缺失", missing + 1),
                    Some(Err(error)) => {
                        (item.state, item.hash) = ("读取失败", error.to_string());
                        missing += 1;
                    }
                    Some(Ok(mut values)) => {
                        let value = values.pop().flatten().unwrap_or_default();
                        item.hex = hashes::hex(&value);
                        item.hash = item.hex.clone();
                        item.state = match &item.expected {
                            None => "完成",
                            Some(e) if e.eq_ignore_ascii_case(&item.hex) => {
                                ok += 1;
                                "✓ 一致"
                            }
                            Some(_) => {
                                bad += 1;
                                "✗ 不一致"
                            }
                        };
                    }
                }
                // Rows are addressed by name because the list may be re-sorted meanwhile.
                _ = this.update(cx, |this, _| {
                    if let Some(row) = this.items.iter_mut().find(|r| r.name == item.name) {
                        *row = item;
                    }
                });
            }
            _ = this.update(cx, |this, cx| {
                // A newer run owns the status.
                if !Arc::ptr_eq(&this.cancel, &cancel) {
                    return;
                }
                this.running = false;
                this.status = if cancel.load(Ordering::Relaxed) {
                    "已停止".into()
                } else if checking {
                    format!(
                        "{algorithm} 校验完成：一致 {ok}，不一致 {bad}，缺失或读取失败 {missing}"
                    )
                } else {
                    format!("已计算 {total} 个文件的 {algorithm}")
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn sort_by(&mut self, column: usize, cx: &mut Context<Self>) {
        let ascending = !matches!(self.sort, Some((c, true)) if c == column);
        self.sort = Some((column, ascending));
        match column {
            0 => self.items.sort_by_key(|i| i.name.to_lowercase()),
            1 => self.items.sort_by_key(|i| i.size),
            2 => self.items.sort_by(|a, b| a.hash.cmp(&b.hash)),
            _ => self.items.sort_by_key(|i| i.state),
        }
        if !ascending {
            self.items.reverse();
        }
        cx.notify();
    }

    fn write_checksums(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let done: Vec<&Item> = self.items.iter().filter(|i| !i.hex.is_empty()).collect();
        if done.is_empty() {
            self.status = "请先计算文件夹".into();
            cx.notify();
            return;
        }
        let text: String = done
            .iter()
            .map(|i| format!("{} *{}\n", i.hex, i.name.replace('\\', "/")))
            .collect();
        let count = done.len();
        let folder = self.folder_path(cx);
        let stem = folder
            .file_name()
            .map_or("checksums".into(), |n| n.to_string_lossy().into_owned());
        let name = format!("{stem}.{}", hashes::extension_of(self.listed));
        listtools::save(text, &folder, &name, window, cx, move |this, result| {
            this.status = match result {
                Ok(path) => format!("已写出 {count} 行到 {path}"),
                Err(error) => error,
            };
        });
    }

    fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.items.is_empty() {
            self.status = "列表是空的".into();
            cx.notify();
            return;
        }
        let rows: Vec<Vec<String>> = self
            .items
            .iter()
            .map(|i| {
                vec![
                    i.name.clone(),
                    i.size.map(size_text).unwrap_or_default(),
                    i.hash.clone(),
                    i.state.to_string(),
                ]
            })
            .collect();
        let text = listtools::csv(&COLUMNS.map(|c| c.0), &rows);
        let count = rows.len();
        let folder = self.folder_path(cx);
        listtools::save(
            text,
            &folder,
            "哈希列表.csv",
            window,
            cx,
            move |this, result| {
                this.status = match result {
                    Ok(path) => format!("已导出 {count} 行到 {path}"),
                    Err(error) => error,
                };
            },
        );
    }

    fn cell(column: usize, text: String) -> Div {
        let cell = div()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .child(text);
        match COLUMNS[column].1 {
            0. => cell.flex_1().min_w_0(),
            width => cell.w(px(width)).flex_none(),
        }
    }

    fn row(&self, index: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let item = &self.items[index];
        let path = item.path.clone();
        div()
            .id(("hash-row", index))
            .w_full()
            .flex()
            .gap_2()
            .px_1()
            .text_sm()
            .child(Self::cell(0, item.name.clone()))
            .child(Self::cell(1, item.size.map(size_text).unwrap_or_default()))
            .child(Self::cell(2, item.hash.clone()))
            .child(Self::cell(3, item.state.into()))
            // Double click shows the file in Explorer.
            .on_click(cx.listener(move |_, event: &ClickEvent, _, _| {
                if event.click_count() == 2
                    && let Some(path) = path.as_ref().filter(|p| p.is_file())
                {
                    drop(crate::win::reveal(path));
                }
            }))
    }
}

impl Render for HashBatch {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let wrap = || div().flex().flex_wrap().items_center().gap_2();
        let button = |id: &'static str, label: &'static str| Button::new(id).label(label);
        let folder = div()
            .id("hash-folder")
            .flex()
            .items_center()
            .gap_2()
            .child("文件夹")
            .child(div().flex_1().child(Input::new(&self.folder)))
            .child(
                button("hash-browse", "浏览…")
                    .on_click(cx.listener(|this, _, window, cx| this.pick(true, window, cx))),
            )
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                if let Some(path) = paths.paths().first().filter(|p| p.is_dir()) {
                    this.set_folder(path, window, cx);
                }
            }));
        let algorithms = wrap().gap_1().children(
            NAMES[..PLAIN]
                .iter()
                .enumerate()
                .map(|(i, name)| {
                    Button::new(("hash-algorithm", i))
                        .label(*name)
                        .when(*name == self.algorithm, |b| b.primary())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.algorithm = name;
                            cx.notify();
                        }))
                })
                .collect::<Vec<_>>(),
        );
        let actions = wrap()
            .child(
                Checkbox::new("hash-recursive")
                    .label("包含子文件夹")
                    .checked(self.recursive)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.recursive = *checked;
                        cx.notify();
                    })),
            )
            .child(
                button("hash-start", "计算文件夹")
                    .primary()
                    .disabled(self.running)
                    .on_click(cx.listener(|this, _, _, cx| this.hash_folder(cx))),
            )
            .child(
                button("hash-verify", "用校验文件验证…")
                    .disabled(self.running)
                    .on_click(cx.listener(|this, _, window, cx| this.pick(false, window, cx))),
            )
            .child(
                button("hash-stop", "停止").on_click(cx.listener(|this, _, _, _| {
                    this.cancel.store(true, Ordering::Relaxed);
                })),
            )
            .child(
                button("hash-write", "写出校验文件…")
                    .on_click(cx.listener(|this, _, window, cx| this.write_checksums(window, cx))),
            )
            .child(
                button("hash-export", "导出 CSV")
                    .on_click(cx.listener(|this, _, window, cx| this.export(window, cx))),
            );
        let header = div().flex().gap_2().px_1().text_sm().children(
            (0..COLUMNS.len())
                .map(|i| {
                    let arrow = match self.sort {
                        Some((c, true)) if c == i => " ▲",
                        Some((c, false)) if c == i => " ▼",
                        _ => "",
                    };
                    Self::cell(i, format!("{}{arrow}", COLUMNS[i].0))
                        .id(("hash-column", i))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| this.sort_by(i, cx)))
                })
                .collect::<Vec<_>>(),
        );
        let list = uniform_list(
            "hash-list",
            self.items.len(),
            cx.processor(|this, range: Range<usize>, _, cx| {
                range.map(|i| this.row(i, cx)).collect::<Vec<_>>()
            }),
        )
        .size_full();
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .child(folder)
            .child(algorithms)
            .child(actions)
            .child(header)
            .child(div().flex_1().min_h_0().child(list))
            .child(div().text_sm().child(self.status.clone()))
    }
}
