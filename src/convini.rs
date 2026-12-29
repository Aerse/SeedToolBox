//! Reads INI and Java .properties.

use crate::convtext::set;
use crate::jsontree::Json;

pub fn read(text: &str, guess: bool) -> Json {
    let mut root: Vec<(String, Json)> = Vec::new();
    let mut section: Option<String> = None;
    let mut lines = text.trim_start_matches('\u{feff}').lines();
    while let Some(line) = lines.next() {
        let mut line = line.trim().to_string();
        // .properties continues a line that ends with a backslash
        while line.ends_with('\\') {
            let Some(next) = lines.next() else {
                break;
            };
            line.pop();
            line.push_str(next.trim());
        }
        if line.is_empty() || line.starts_with([';', '#', '!']) {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            let name = name.trim().to_string();
            if !root
                .iter()
                .any(|p| p.0 == name && matches!(p.1, Json::Object(_)))
            {
                set(&mut root, &name, Json::Object(Vec::new()));
            }
            section = Some(name);
            continue;
        }
        let (key, value) = line.split_once(['=', ':']).unwrap_or((&line, ""));
        let (key, mut value) = (key.trim(), value.trim());
        for q in ['"', '\''] {
            if value.len() >= 2 && value.starts_with(q) && value.ends_with(q) {
                value = &value[1..value.len() - 1];
                break;
            }
        }
        let value = if guess {
            crate::convtext::infer(value)
        } else {
            Json::Text(value.into())
        };
        match &section {
            None => set(&mut root, key, value),
            Some(name) => {
                if let Some((_, Json::Object(pairs))) = root.iter_mut().find(|p| p.0 == *name) {
                    set(pairs, key, value);
                }
            }
        }
    }
    Json::Object(root)
}
