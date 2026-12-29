//! The 截图与屏幕工具 section of the settings page.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::screen::{self, Settings};

const DELAYS: [u32; 3] = [3, 5, 10];
const HINT: u32 = 0x6a6a6a;

pub struct ScreenSettings {
    template: Entity<InputState>,
    folder: Entity<InputState>,
    history: Entity<InputState>,
    translate: Entity<InputState>,
    languages: Vec<(String, String)>,
    status: String,
}

fn folder_of(settings: &Settings) -> String {
    if settings.auto_save_folder.is_empty() {
        screen::pictures_folder().display().to_string()
    } else {
        settings.auto_save_folder.clone()
    }
}

fn hint(text: impl Into<SharedString>) -> Div {
    div().text_xs().text_color(rgb(HINT)).child(text.into())
}

fn row(label: &'static str) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_2()
        .child(div().w(px(100.)).text_sm().child(label))
}

impl ScreenSettings {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings = screen::settings();
        let mut field = |text: String, save: fn(&mut Settings, &str)| {
            let state = cx.new(|cx| InputState::new(window, cx).default_value(text));
            cx.subscribe(&state, move |this, state, e: &InputEvent, cx| {
                if matches!(e, InputEvent::Change) {
                    let value = state.read(cx).value().trim().to_string();
                    this.change(cx, |s| save(s, &value));
                }
            })
            .detach();
            state
        };
        Self {
            template: field(settings.file_name_template.clone(), |s, v| {
                s.file_name_template = v.into();
            }),
            folder: field(folder_of(&settings), |s, v| {
                // The default folder stays unset, so it follows 图片 if that moves.
                s.auto_save_folder = if v == screen::pictures_folder().display().to_string() {
                    String::new()
                } else {
                    v.into()
                };
            }),
            history: field(settings.history_count.to_string(), |s, v| {
                if let Ok(n) = v.parse::<usize>() {
                    s.history_count = n.min(1000);
                }
            }),
            translate: field(settings.translate_url.clone(), |s, v| {
                s.translate_url = v.into();
            }),
            languages: crate::ocrwin::languages(),
            status: String::new(),
        }
    }

    fn change(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Settings)) {
        self.status = screen::update(change)
            .err()
            .map_or_else(String::new, |e| format!("保存失败：{e}"));
        cx.notify();
    }

    fn browse(window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths.first() else { return };
            let text = path.display().to_string();
            let _ = this.update_in(cx, |this, window, cx| {
                this.folder
                    .update(cx, |f, cx| f.set_value(text.clone(), window, cx));
                this.change(cx, |s| s.auto_save_folder = text);
            });
        })
        .detach();
    }
}

type Choose = fn(&mut Settings, u32);
type Toggle = fn(&mut Settings, bool);

impl ScreenSettings {
    fn recording(&self, settings: &Settings, cx: &mut Context<Self>) -> Div {
        let record = &settings.record;
        let choices = |label: &'static str,
                       id: &'static str,
                       values: &[(u32, String)],
                       current: u32,
                       set: Choose,
                       cx: &mut Context<Self>| {
            let buttons: Vec<_> = values
                .iter()
                .map(|(value, text)| {
                    let value = *value;
                    Button::new((id, value as usize))
                        .label(text.clone())
                        .when(value == current, |b| b.primary())
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.change(cx, |s| set(s, value))),
                        )
                })
                .collect();
            row(label).children(buttons)
        };
        let list = |values: &[u32], unit: &str| -> Vec<(u32, String)> {
            values.iter().map(|&v| (v, format!("{v}{unit}"))).collect()
        };
        let toggle = |id: &'static str,
                      label: &'static str,
                      on: bool,
                      set: Toggle,
                      cx: &mut Context<Self>| {
            Checkbox::new(id)
                .label(label)
                .checked(on)
                .on_click(cx.listener(move |this, on: &bool, _, cx| {
                    let on = *on;
                    this.change(cx, |s| set(s, on));
                }))
        };
        let quality = ["低（文件小）", "中", "高（清晰）"];
        let quality: Vec<_> = (0..).zip(quality.map(String::from)).collect();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().text_lg().child("录屏设置"))
            .child(choices(
                "视频帧率",
                "record-fps",
                &list(&[10, 15, 20, 24, 30, 60], " 帧/秒"),
                record.fps,
                |s, v| s.record.fps = v,
                cx,
            ))
            .child(choices(
                "视频画质",
                "record-quality",
                &quality,
                record.quality as u32,
                |s, v| s.record.quality = v as u8,
                cx,
            ))
            .child(choices(
                "GIF 默认帧率",
                "record-gif-fps",
                &list(&[5, 10, 15, 20, 25], ""),
                record.gif_fps,
                |s, v| s.record.gif_fps = v,
                cx,
            ))
            .child(choices(
                "GIF 默认尺寸",
                "record-gif-scale",
                &list(&[100, 75, 50, 33], "%"),
                record.gif_scale,
                |s, v| s.record.gif_scale = v,
                cx,
            ))
            .child(
                row("声音")
                    .child(toggle(
                        "record-system",
                        "录制系统声音",
                        record.system_audio,
                        |s, v| s.record.system_audio = v,
                        cx,
                    ))
                    .child(toggle(
                        "record-mic",
                        "录制麦克风",
                        record.microphone,
                        |s, v| s.record.microphone = v,
                        cx,
                    )),
            )
            .child(
                row("鼠标")
                    .child(toggle(
                        "record-cursor",
                        "显示鼠标指针",
                        record.show_cursor,
                        |s, v| s.record.show_cursor = v,
                        cx,
                    ))
                    .child(toggle(
                        "record-clicks",
                        "显示鼠标点击效果",
                        record.click_effect,
                        |s, v| s.record.click_effect = v,
                        cx,
                    )),
            )
            .child(row("按键").child(toggle(
                "record-keys",
                "在视频中显示按下的按键（密码也会显示）",
                record.show_keys,
                |s, v| s.record.show_keys = v,
                cx,
            )))
            .child(
                row("其他")
                    .child(toggle(
                        "record-countdown",
                        "开始前倒计时 3 秒",
                        record.countdown,
                        |s, v| s.record.countdown = v,
                        cx,
                    ))
                    .child(toggle(
                        "record-copy",
                        "录完直接复制到剪贴板（不打开剪辑窗口）",
                        record.copy_when_done,
                        |s, v| s.record.copy_when_done = v,
                        cx,
                    )),
            )
            .child(hint(
                "录屏热键可在上方「快捷键」中修改；录制中再按一次热键即可停止",
            ))
    }
}

impl Render for ScreenSettings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = screen::settings();
        let delays =
            DELAYS.iter().map(|&seconds| {
                Button::new(("delay", seconds as usize))
                    .label(format!("{seconds} 秒"))
                    .when(settings.capture_delay == seconds, |b| b.primary())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.change(cx, |s| s.capture_delay = seconds)
                    }))
            });
        let delay = row("延时截图等待")
            .children(delays.collect::<Vec<_>>())
            .child(hint("快捷键在上方「快捷键」中设置"));
        let example = format!(
            "例：{}.png",
            screen::file_name(
                &settings.file_name_template,
                chrono::Local::now().naive_local()
            )
        );
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().text_lg().child("截图与屏幕工具"))
            .child(delay)
            .child(
                row("文件名模板")
                    .child(div().w(px(260.)).child(Input::new(&self.template)))
                    .child(hint(example)),
            )
            .child(hint(
                "{ } 中是时间格式，如 {yyyyMMdd_HHmmss}、{yyyy-MM-dd HH.mm.ss}",
            ))
            .child(
                Checkbox::new("hide-on-capture")
                    .label("截图时隐藏本程序窗口")
                    .checked(settings.hide_windows_on_capture)
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        let on = *on;
                        this.change(cx, |s| s.hide_windows_on_capture = on);
                    })),
            )
            .child(
                Checkbox::new("auto-save")
                    .label("每次截图后自动保存 PNG 到文件夹")
                    .checked(settings.auto_save)
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        let on = *on;
                        this.change(cx, |s| s.auto_save = on);
                    })),
            )
            .child(
                row("保存到")
                    .child(div().w(px(320.)).child(Input::new(&self.folder)))
                    .child(
                        Button::new("browse")
                            .label("浏览…")
                            .on_click(cx.listener(|_, _, window, cx| Self::browse(window, cx))),
                    )
                    .child(
                        Button::new("open-folder")
                            .label("打开")
                            .on_click(|_, _, _| {
                                let folder = folder_of(&screen::settings());
                                let _ = std::fs::create_dir_all(&folder);
                                drop(crate::win::start(&folder, "", "", false));
                            }),
                    ),
            )
            .child(
                row("截图历史保留")
                    .child(div().w(px(80.)).child(Input::new(&self.history)))
                    .child(hint("张（0 = 不记录），在工具箱「截图历史」中查看")),
            )
            .child(row("识别语言").child({
                let current = settings.ocr_language.clone();
                let label = match self.languages.iter().find(|l| l.0 == current) {
                    Some(l) => format!("Windows OCR：{}", l.1),
                    None if current.is_empty() => "默认（PaddleOCR 中英文）".into(),
                    None => format!("{current}（未安装）"),
                };
                // Cycles through the default and the installed languages.
                let tags: Vec<String> = std::iter::once(String::new())
                    .chain(self.languages.iter().map(|l| l.0.clone()))
                    .collect();
                let at = tags.iter().position(|t| *t == current).unwrap_or(0);
                let next = tags[(at + 1) % tags.len()].clone();
                Button::new("ocr-language")
                    .label(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let next = next.clone();
                        this.change(cx, |s| s.ocr_language = next);
                    }))
            }))
            .child(
                Checkbox::new("ocr-copy")
                    .label("识别文字后直接复制，不显示结果窗口")
                    .checked(settings.ocr_copy_directly)
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        let on = *on;
                        this.change(cx, |s| s.ocr_copy_directly = on);
                    })),
            )
            .child(
                row("翻译网址")
                    .child(div().w(px(420.)).child(Input::new(&self.translate)))
                    .child(Button::new("translate-example").label("填入示例").on_click(
                        cx.listener(|this, _, window, cx| {
                            let url = "https://translate.google.com/?sl=auto&tl=zh-CN&text={text}";
                            this.translate
                                .update(cx, |input, cx| input.set_value(url, window, cx));
                            this.change(cx, |s| s.translate_url = url.into());
                        }),
                    ))
                    .child(hint("{text} 代表识别结果，留空不显示翻译按钮")),
            )
            .child(self.recording(&settings, cx))
            .child(div().text_sm().child(self.status.clone()))
    }
}
