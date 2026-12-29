//! CSV export shared by the result lists on the tool pages.

use std::path::Path;

use gpui_kit::*;

fn quote(text: &str) -> String {
    if text.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.into()
    }
}

/// UTF-8 with a BOM so that Excel reads it.
pub fn csv(header: &[&str], rows: &[Vec<String>]) -> String {
    let mut out = String::from("\u{feff}");
    let mut line = |cells: &[String]| {
        let cells: Vec<String> = cells.iter().map(|c| quote(c)).collect();
        out.push_str(&cells.join(","));
        out.push_str("\r\n");
    };
    line(&header.iter().map(|h| h.to_string()).collect::<Vec<_>>());
    for row in rows {
        line(row);
    }
    out
}

/// Asks where to save `text`, then reports the outcome through `status`.
pub fn save<T: 'static>(
    text: String,
    directory: &Path,
    name: &str,
    window: &mut Window,
    cx: &mut Context<T>,
    status: impl FnOnce(&mut T, Result<String, String>) + 'static,
) {
    let picked = cx.prompt_for_new_path(directory, Some(name));
    cx.spawn_in(window, async move |this, cx| {
        let Ok(Ok(Some(path))) = picked.await else {
            return;
        };
        let result = std::fs::write(&path, text)
            .map(|()| path.display().to_string())
            .map_err(|e| format!("保存失败：{e}"));
        _ = this.update(cx, |this, cx| {
            status(this, result);
            cx.notify();
        });
    })
    .detach();
}
