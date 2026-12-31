//! The 图片转换 tool: a list of images and the options applied to all of them.

use std::ops::Range;
use std::path::{Path, PathBuf};

use futures::StreamExt;
use gpui_kit::base::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::hashview::size_text;
use crate::imageconv::{self, FORMATS, Options, Resize};

const RESIZE: [&str; 4] = ["不缩放", "最长边", "百分比", "宽×高"];
const ROTATE: [&str; 4] = ["不旋转", "90°", "180°", "270°"];
const FLAGS: [&str; 5] = [
    "保持比例",
    "水平翻转",
    "垂直翻转",
    "按 EXIF 自动转正",
    "去除元数据",
];

struct Item {
    path: PathBuf,
    info: String,
    result: String,
    state: String,
    output: Option<PathBuf>,
}

pub struct ImageConvertView {
    items: Vec<Item>,
    format: usize,
    resize: usize,
    rotate: usize,
    flags: [bool; 5],
    quality: Entity<InputState>,
    max_side: Entity<InputState>,
    percent: Entity<InputState>,
    width: Entity<InputState>,
    height: Entity<InputState>,
    folder: Entity<InputState>,
    running: bool,
    status: String,
}

impl ImageConvertView {
    pub fn busy(&self) -> bool {
        self.running
    }

    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut field = |value: &'static str| {
            cx.new(|cx| {
                let mut state = InputState::new(window, cx);
                state.set_value(value, window, cx);
                state
            })
        };
        Self {
            items: Vec::new(),
            format: 1,
            resize: 0,
            rotate: 0,
            flags: [true, false, false, true, true],
            quality: field("90"),
            max_side: field("1920"),
            percent: field("50"),
            width: field(""),
            height: field(""),
            folder: field(""),
            running: false,
            status: String::new(),
        }
    }

    fn add(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        if self.running {
            return;
        }
        let mut files = Vec::new();
        for path in paths {
            if path.is_dir() {
                let (found, _) = crate::hashes::list_files(path, true);
                files.extend(found.into_iter().map(|(name, _)| path.join(name)));
            } else {
                files.push(path.clone());
            }
        }
        let mut added = 0;
        for path in files {
            let key = path.to_string_lossy().to_lowercase();
            if !imageconv::accepts(&path)
                || self
                    .items
                    .iter()
                    .any(|i| i.path.to_string_lossy().to_lowercase() == key)
            {
                continue;
            }
            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            self.items.push(Item {
                path,
                info: size_text(size),
                result: String::new(),
                state: "等待".into(),
                output: None,
            });
            added += 1;
        }
        self.status = if added > 0 {
            format!("已添加 {added} 张图片，共 {} 张", self.items.len())
        } else {
            "没有可转换的图片".into()
        };
        cx.notify();
    }

    fn pick(&mut self, directory: bool, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: !directory,
            directories: directory,
            multiple: !directory,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            _ = this.update_in(cx, |this, window, cx| {
                if !directory {
                    this.add(&paths, cx);
                } else if let Some(path) = paths.first() {
                    let text = path.display().to_string();
                    this.folder
                        .update(cx, |state, cx| state.set_value(text, window, cx));
                }
            });
        })
        .detach();
    }

    fn options(&self, cx: &App) -> Result<Options, String> {
        let text = |field: &Entity<InputState>| field.read(cx).value().trim().to_string();
        let number = |field| text(field).parse::<u32>().ok().filter(|n| *n > 0);
        let quality = number(&self.quality)
            .filter(|q| *q <= 100)
            .ok_or("JPG 质量应为 1–100")?;
        let resize = match self.resize {
            1 => Resize::LongestSide(number(&self.max_side).ok_or("最长边应为正整数")?),
            2 => Resize::Percent(
                text(&self.percent)
                    .parse::<f64>()
                    .ok()
                    .filter(|p| *p > 0. && *p <= 1000.)
                    .ok_or("百分比应在 0–1000 之间")?,
            ),
            3 => {
                let width = number(&self.width).unwrap_or(0);
                let height = number(&self.height).unwrap_or(0);
                let keep_ratio = self.flags[0];
                if keep_ratio && width == 0 && height == 0 {
                    return Err("请至少填写宽度或高度".into());
                }
                if !keep_ratio && (width == 0 || height == 0) {
                    return Err("请填写宽度和高度".into());
                }
                Resize::Box {
                    width,
                    height,
                    keep_ratio,
                }
            }
            _ => Resize::None,
        };
        let folder = text(&self.folder);
        let folder = (!folder.is_empty()).then(|| PathBuf::from(folder));
        if let Some(folder) = &folder {
            std::fs::create_dir_all(folder).map_err(|e| format!("输出文件夹无效：{e}"))?;
        }
        Ok(Options {
            format: FORMATS[self.format],
            quality: quality as u8,
            resize,
            rotate: self.rotate as u16 * 90,
            flip_h: self.flags[1],
            flip_v: self.flags[2],
            auto_orient: self.flags[3],
            strip: self.flags[4],
            folder,
        })
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        if self.running {
            return;
        }
        let pending: Vec<(usize, PathBuf)> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, i)| i.state == "等待" || i.state.starts_with("失败"))
            .map(|(index, i)| (index, i.path.clone()))
            .collect();
        let options = if pending.is_empty() {
            Err(if self.items.is_empty() {
                "请先添加图片".into()
            } else {
                "列表中的图片都已处理".into()
            })
        } else {
            self.options(cx)
        };
        let options = match options {
            Ok(options) => options,
            Err(error) => {
                self.status = error;
                cx.notify();
                return;
            }
        };
        for (index, _) in &pending {
            self.items[*index].state = "转换中…".into();
        }
        // The list cannot change while running, so indexes stay valid.
        self.running = true;
        self.status.clear();
        cx.notify();
        let workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let total = pending.len();
            let mut done = 0;
            let mut results = futures::stream::iter(pending)
                .map(|(index, path)| {
                    let options = options.clone();
                    executor.spawn(async move { (index, imageconv::convert(&path, &options)) })
                })
                .buffer_unordered(workers);
            while let Some((index, result)) = results.next().await {
                done += usize::from(result.is_ok());
                _ = this.update(cx, |this, cx| {
                    let item = &mut this.items[index];
                    match result {
                        Ok(converted) => {
                            let name = converted.output.file_name().unwrap_or_default();
                            item.state = format!("完成：{}", name.to_string_lossy());
                            item.info = converted.info;
                            item.result = converted.result;
                            item.output = Some(converted.output);
                        }
                        Err(error) => item.state = format!("失败：{error}"),
                    }
                    cx.notify();
                });
            }
            _ = this.update(cx, |this, cx| {
                this.running = false;
                this.status = format!("已转换 {done} / {total} 张图片");
                cx.notify();
            });
        })
        .detach();
    }

    fn cell(width: f32, text: String) -> Div {
        let cell = div()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .child(text);
        match width {
            0. => cell.flex_1().min_w_0(),
            width => cell.w(px(width)).flex_none(),
        }
    }

    fn line(cells: [String; 4]) -> Div {
        let widths = [0., 140., 140., 150.];
        div().w_full().flex().gap_2().px_1().text_sm().children(
            cells
                .into_iter()
                .zip(widths)
                .map(|(text, width)| Self::cell(width, text)),
        )
    }

    fn row(&self, index: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let item = &self.items[index];
        let name = item.path.file_name().unwrap_or_default();
        let target: PathBuf = item.output.clone().unwrap_or_else(|| item.path.clone());
        Self::line([
            name.to_string_lossy().into_owned(),
            item.info.clone(),
            item.result.clone(),
            item.state.clone(),
        ])
        .id(("image-row", index))
        .on_click(cx.listener(move |_, event: &ClickEvent, _, _| {
            if event.click_count() == 2 {
                show(&target);
            }
        }))
    }

    fn choices(
        &self,
        id: &'static str,
        names: &[&'static str],
        current: usize,
        set: fn(&mut Self, usize),
        cx: &mut Context<Self>,
    ) -> Vec<Button> {
        names
            .iter()
            .enumerate()
            .map(|(i, name)| {
                Button::new((id, i))
                    .label(*name)
                    .when(i == current, |b| b.primary())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        set(this, i);
                        cx.notify();
                    }))
            })
            .collect()
    }

    fn flag(&self, index: usize, cx: &mut Context<Self>) -> Checkbox {
        Checkbox::new(("image-flag", index))
            .label(FLAGS[index])
            .checked(self.flags[index])
            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                this.flags[index] = *checked;
                cx.notify();
            }))
    }
}

/// Selects the file in Explorer.
fn show(path: &Path) {
    drop(crate::win::reveal(path));
}

impl Render for ImageConvertView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let wrap = || div().flex().flex_wrap().items_center().gap_1();
        let field =
            |state: &Entity<InputState>, width: f32| div().w(px(width)).child(Input::new(state));
        let toolbar = wrap()
            .child(
                Button::new("image-add")
                    .label("添加图片")
                    .on_click(cx.listener(|this, _, window, cx| this.pick(false, window, cx))),
            )
            .child(
                Button::new("image-start")
                    .label("开始转换")
                    .primary()
                    .disabled(self.running)
                    .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
            )
            .child(
                Button::new("image-clear")
                    .label("清空列表")
                    .disabled(self.running)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.items.clear();
                        this.status.clear();
                        cx.notify();
                    })),
            );
        let format = wrap()
            .child("转为")
            .children(self.choices(
                "image-format",
                &FORMATS,
                self.format,
                |t, i| t.format = i,
                cx,
            ))
            .when(self.format == 1, |row| {
                row.child("JPG 质量").child(field(&self.quality, 60.))
            });
        let resize = wrap().child("缩放").children(self.choices(
            "image-resize",
            &RESIZE,
            self.resize,
            |t, i| t.resize = i,
            cx,
        ));
        let resize = match self.resize {
            1 => resize.child(field(&self.max_side, 80.)).child("px"),
            2 => resize.child(field(&self.percent, 70.)).child("%"),
            3 => resize
                .child(field(&self.width, 70.))
                .child("×")
                .child(field(&self.height, 70.))
                .child("px")
                .child(self.flag(0, cx)),
            _ => resize,
        };
        let rotate = wrap().child("旋转").children(self.choices(
            "image-rotate",
            &ROTATE,
            self.rotate,
            |t, i| t.rotate = i,
            cx,
        ));
        let flags = wrap().gap_3().children(
            (1..FLAGS.len())
                .map(|i| self.flag(i, cx))
                .collect::<Vec<_>>(),
        );
        let folder = div()
            .flex()
            .items_center()
            .gap_2()
            .child("输出文件夹")
            .child(div().flex_1().child(Input::new(&self.folder)))
            .child(
                Button::new("image-folder")
                    .label("浏览…")
                    .on_click(cx.listener(|this, _, window, cx| this.pick(true, window, cx))),
            );
        let header = Self::line(["文件", "原图", "结果", "状态"].map(String::from));
        let list = if self.items.is_empty() {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child("把图片或文件夹拖到这里")
                .into_any_element()
        } else {
            uniform_list(
                "image-list",
                self.items.len(),
                cx.processor(|this, range: Range<usize>, _, cx| {
                    range.map(|i| this.row(i, cx)).collect::<Vec<_>>()
                }),
            )
            .size_full()
            .into_any_element()
        };
        div()
            .id("image-convert")
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.add(paths.paths(), cx)))
            .child(toolbar)
            .child(format)
            .child(resize)
            .child(rotate)
            .child(flags)
            .child(folder)
            .child(
                div().text_sm().child(
                    "输出文件夹留空则放在原图旁边，重名时自动加序号；双击列表项打开所在位置",
                ),
            )
            .child(header)
            .child(div().flex_1().min_h_0().child(list))
            .child(div().text_sm().child(self.status.clone()))
    }
}

impl crate::pagestate::Persist for ImageConvertView {
    fn save(&self, page: &mut crate::pagestate::Page, cx: &App) {
        page.put("format", self.format);
        page.put("resize", self.resize);
        page.put("rotate", self.rotate);
        for (i, value) in self.flags.iter().enumerate() {
            page.put(&format!("flags{i}"), value);
        }
        page.input("quality", &self.quality, cx);
        page.input("max_side", &self.max_side, cx);
        page.input("percent", &self.percent, cx);
        page.input("width", &self.width, cx);
        page.input("height", &self.height, cx);
        page.input("folder", &self.folder, cx);
    }

    fn load(&mut self, page: &crate::pagestate::Page, window: &mut Window, cx: &mut Context<Self>) {
        page.choice("format", FORMATS.len(), &mut self.format);
        page.choice("resize", RESIZE.len(), &mut self.resize);
        page.choice("rotate", ROTATE.len(), &mut self.rotate);
        for (i, value) in self.flags.iter_mut().enumerate() {
            page.get(&format!("flags{i}"), value);
        }
        page.set_input("quality", &self.quality, window, cx);
        page.set_input("max_side", &self.max_side, window, cx);
        page.set_input("percent", &self.percent, window, cx);
        page.set_input("width", &self.width, window, cx);
        page.set_input("height", &self.height, window, cx);
        page.set_input("folder", &self.folder, window, cx);
    }
}
