//! Writes the JSON tree as XML.

use crate::jsontree::Json;

fn escape(text: &str, attribute: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if attribute => out.push_str("&quot;"),
            '\n' | '\r' | '\t' if attribute => out.push_str(&format!("&#x{:X};", c as u32)),
            '\n' | '\r' | '\t' => out.push(c),
            c if c < ' ' => out.push_str(&format!("&#x{:X};", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// Characters a name cannot hold become `_x0020_`, as .NET writes them.
fn name(text: &str) -> String {
    let mut out = String::new();
    for (i, c) in text.chars().enumerate() {
        let good = c.is_alphabetic()
            || c == '_'
            || c == ':'
            || (i > 0 && (c.is_numeric() || c == '-' || c == '.'));
        if good {
            out.push(c);
        } else {
            out.push_str(&format!("_x{:04X}_", c as u32));
        }
    }
    if out.is_empty() { "_".into() } else { out }
}

fn scalar(value: &Json) -> String {
    match value {
        Json::Null => String::new(),
        Json::Text(t) => t.clone(),
        other => other.write(None),
    }
}

fn element(tag: &str, value: &Json, depth: usize, out: &mut String) {
    let pad = "  ".repeat(depth);
    let tag = name(tag);
    match value {
        Json::Array(items) => {
            for item in items {
                element(&tag, item, depth, out);
            }
        }
        Json::Object(pairs) => {
            out.push_str(&format!("{pad}<{tag}"));
            for (key, value) in pairs {
                if let Some(key) = key.strip_prefix('@') {
                    let value = escape(&scalar(value), true);
                    out.push_str(&format!(" {}=\"{value}\"", name(key)));
                }
            }
            let mut text = String::new();
            let mut children = String::new();
            for (key, value) in pairs {
                if key == "#text" {
                    text.push_str(&escape(&scalar(value), false));
                } else if key == "#cdata-section" {
                    let body = scalar(value).replace("]]>", "]]]]><![CDATA[>");
                    text.push_str(&format!("<![CDATA[{body}]]>"));
                } else if !key.starts_with('@') {
                    element(key, value, depth + 1, &mut children);
                }
            }
            if text.is_empty() && children.is_empty() {
                out.push_str(" />\n");
            } else if children.is_empty() {
                out.push_str(&format!(">{text}</{tag}>\n"));
            } else {
                // Mixed content keeps the text first, then the child elements
                out.push_str(&format!(">{text}\n{children}{pad}</{tag}>\n"));
            }
        }
        Json::Null => out.push_str(&format!("{pad}<{tag} />\n")),
        other => {
            let text = escape(&scalar(other), false);
            out.push_str(&format!("{pad}<{tag}>{text}</{tag}>\n"));
        }
    }
}

pub fn write(value: &Json) -> String {
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n");
    // XML needs a single root element
    match value {
        Json::Object(pairs) if pairs.len() == 1 && matches!(pairs[0].1, Json::Object(_)) => {
            element(&pairs[0].0, &pairs[0].1, 0, &mut out);
        }
        Json::Array(_) => {
            let root = Json::Object(vec![("item".into(), value.clone())]);
            element("root", &root, 0, &mut out);
        }
        other => element("root", other, 0, &mut out),
    }
    out.truncate(out.trim_end().len());
    out
}
