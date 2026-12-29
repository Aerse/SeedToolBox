//! The response body as a JSON tree, or as a picture or page.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui_kit::component::Sizable;
use gpui_kit::component::button::Button;
use gpui_kit::component::text::TextView;
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::Value;

use super::ApiView;
use crate::api::engine::Response;

/// Children shown per node before "show more".
const PAGE: usize = 200;

/// What was worked out from the current response body, so a repaint does not redo it.
#[derive(Default)]
pub(super) struct Cache {
    /// Address of the body the rest belongs to.
    body: usize,
    json: Option<Arc<Value>>,
    image: Option<Arc<Image>>,
    /// Paths (JSON pointers) of the open nodes.
    open: HashSet<String>,
    /// How many children of a node are shown, where more than `PAGE`.
    shown: HashMap<String, usize>,
}

pub(super) struct Line {
    depth: usize,
    path: String,
    text: String,
    kind: Kind,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Leaf,
    Closed,
    Open,
    More,
}

fn flatten(
    value: &Value,
    label: &str,
    path: &str,
    depth: usize,
    cache: &Cache,
    out: &mut Vec<Line>,
) {
    let line = |text: String, kind| Line {
        depth,
        path: path.to_string(),
        text,
        kind,
    };
    let (summary, children): (String, Vec<(String, String, &Value)>) = match value {
        Value::Object(map) => (
            format!("{{}}　{} 个字段", map.len()),
            map.iter()
                .map(|(k, v)| {
                    let pointer = k.replace('~', "~0").replace('/', "~1");
                    (k.clone(), format!("{path}/{pointer}"), v)
                })
                .collect(),
        ),
        Value::Array(list) => (
            format!("[]　{} 项", list.len()),
            list.iter()
                .enumerate()
                .map(|(i, v)| (format!("[{i}]"), format!("{path}/{i}"), v))
                .collect(),
        ),
        other => return out.push(line(format!("{label}: {other}"), Kind::Leaf)),
    };
    let open = cache.open.contains(path);
    let kind = if open { Kind::Open } else { Kind::Closed };
    out.push(line(format!("{label}　{summary}"), kind));
    if !open {
        return;
    }
    let shown = cache.shown.get(path).copied().unwrap_or(PAGE);
    let rest = children.len().saturating_sub(shown);
    for (name, child_path, child) in children.into_iter().take(shown) {
        flatten(child, &name, &child_path, depth + 1, cache, out);
    }
    if rest > 0 {
        out.push(Line {
            depth: depth + 1,
            path: path.to_string(),
            text: format!("… 还有 {rest} 项，点击显示"),
            kind: Kind::More,
        });
    }
}

/// Opens every object and array, using the same paths as `flatten`.
fn expand(value: &Value, path: &str, open: &mut HashSet<String>) {
    match value {
        Value::Object(map) => {
            open.insert(path.to_string());
            for (k, v) in map {
                let pointer = k.replace('~', "~0").replace('/', "~1");
                expand(v, &format!("{path}/{pointer}"), open);
            }
        }
        Value::Array(list) => {
            open.insert(path.to_string());
            for (i, v) in list.iter().enumerate() {
                expand(v, &format!("{path}/{i}"), open);
            }
        }
        _ => {}
    }
}

/// The page without its scripts, which the preview never runs.
fn without_scripts(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let mut out = String::with_capacity(html.len());
    let mut at = 0;
    loop {
        let next = ["<script", "<style"]
            .iter()
            .filter_map(|tag| lower[at..].find(tag).map(|i| (at + i, *tag)))
            .min();
        let Some((start, tag)) = next else {
            out.push_str(&html[at..]);
            return out;
        };
        out.push_str(&html[at..start]);
        let close = format!("</{}", &tag[1..]);
        let Some(end) = lower[start..].find(&close) else {
            return out;
        };
        let Some(gt) = lower[start + end..].find('>') else {
            return out;
        };
        at = start + end + gt + 1;
    }
}

impl ApiView {
    fn cache_for(&mut self, response: &Response) {
        let body = Arc::as_ptr(&response.bytes) as usize;
        if self.preview.body != body {
            self.preview = Cache {
                body,
                open: HashSet::from([String::new()]),
                ..Default::default()
            };
        }
    }

    pub(super) fn tree_view(&mut self, response: &Response, cx: &mut Context<Self>) -> AnyElement {
        self.cache_for(response);
        if self.preview.json.is_none() {
            self.preview.json = serde_json::from_str(&response.text).ok().map(Arc::new);
        }
        let Some(json) = self.preview.json.clone() else {
            return div().child("响应体不是 JSON").into_any_element();
        };
        let all = div()
            .flex()
            .gap_1()
            .child(
                Button::new("expand-all")
                    .small()
                    .label("全部展开")
                    .on_click(cx.listener({
                        let json = json.clone();
                        move |this, _, _, cx| {
                            expand(&json, "", &mut this.preview.open);
                            cx.notify();
                        }
                    })),
            )
            .child(
                Button::new("fold-all")
                    .small()
                    .label("全部折叠")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.preview.open.clear();
                        cx.notify();
                    })),
            );
        let mut lines = Vec::new();
        flatten(&json, "根", "", 0, &self.preview, &mut lines);
        let rows = lines.into_iter().enumerate().map(|(i, line)| {
            let mark = match line.kind {
                Kind::Open => "▾ ",
                Kind::Closed => "▸ ",
                _ => "　",
            };
            let (path, kind) = (line.path, line.kind);
            div()
                .id(("json-node", i))
                .pl(px(16. * line.depth as f32))
                .child(format!("{mark}{}", line.text))
                .when(kind != Kind::Leaf, |d| {
                    d.cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let cache = &mut this.preview;
                            if kind == Kind::More {
                                *cache.shown.entry(path.clone()).or_insert(PAGE) += PAGE;
                            } else if !cache.open.remove(&path) {
                                cache.open.insert(path.clone());
                            }
                            cx.notify();
                        }))
                })
        });
        div()
            .flex()
            .flex_col()
            .child(all)
            .children(rows)
            .into_any_element()
    }

    pub(super) fn preview_view(&mut self, response: &Response) -> AnyElement {
        self.cache_for(response);
        let kind = response.content_type.to_ascii_lowercase();
        if kind.starts_with("image/") {
            let Some(format) = ImageFormat::from_mime_type(&kind) else {
                return div().child("这种图片格式无法预览").into_any_element();
            };
            let image = self.preview.image.get_or_insert_with(|| {
                Arc::new(Image::from_bytes(format, response.bytes.to_vec()))
            });
            return img(image.clone()).into_any_element();
        }
        if kind.contains("html") {
            let html = without_scripts(&response.text);
            return TextView::html("api-preview", html)
                .selectable(true)
                .into_any_element();
        }
        div()
            .child("只有图片和 HTML 响应可以预览")
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Cache, Kind, flatten, without_scripts};

    #[test]
    fn tree_opens_only_what_was_asked_for() {
        let json = serde_json::json!({"a/b": [1, 2], "c": "x"});
        let mut cache = Cache::default();
        cache.open.insert(String::new());
        let mut lines = Vec::new();
        flatten(&json, "根", "", 0, &cache, &mut lines);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[1].path, "/a~1b");
        assert_eq!(lines[1].kind, Kind::Closed);
        assert_eq!(lines[2].text, "c: \"x\"");
    }

    #[test]
    fn scripts_and_styles_are_dropped() {
        let html = "<p>a</p><SCRIPT x>bad()</script><style>p{}</style><p>b</p>";
        assert_eq!(without_scripts(html), "<p>a</p><p>b</p>");
    }
}
