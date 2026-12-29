//! 识别文字: shows the text of an image, or copies it straight away.

use gpui_kit::*;
use image::RgbaImage;

use crate::textresult::Outcome;
use crate::{ocr, ocrtable, screen};

const EMPTY: &str = "未识别到文字";

pub fn recognize(image: RgbaImage, cx: &mut App) {
    let settings = screen::settings();
    let language = settings.ocr_language;
    if !settings.ocr_copy_directly {
        let preview = image.clone();
        crate::textresult::open(
            "识别文字",
            Some(&preview),
            settings.translate_url,
            move || {
                Ok(Outcome {
                    text: ocr::recognize(&image, &language)?,
                    empty: EMPTY,
                    links: Vec::new(),
                    note: String::new(),
                    table: false,
                })
            },
            cx,
        );
        return;
    }
    let found = cx
        .background_executor()
        .spawn(async move { ocr::recognize(&image, &language) });
    cx.spawn(async move |cx| {
        let found = found.await;
        cx.update(|cx| {
            let message = match found {
                Ok(text) if text.is_empty() => EMPTY.to_string(),
                Ok(text) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    "识别结果已复制".into()
                }
                Err(e) => format!("识别失败：{e}"),
            };
            crate::toast::show(message, cx);
        });
    })
    .detach();
}

pub fn recognize_table(image: RgbaImage, cx: &mut App) {
    let language = screen::settings().ocr_language;
    let preview = image.clone();
    crate::textresult::open(
        "识别表格",
        Some(&preview),
        String::new(),
        move || {
            let rows = ocrtable::table(ocr::pieces(&image, &language)?);
            let note = rows.first().map_or_else(String::new, |first| {
                format!(
                    "{} 行 × {} 列，Tab 分隔，复制后可粘贴到 Excel/Word",
                    rows.len(),
                    first.len()
                )
            });
            Ok(Outcome {
                text: ocrtable::to_tsv(&rows),
                empty: "未识别到文字",
                links: Vec::new(),
                note,
                table: true,
            })
        },
        cx,
    );
}
