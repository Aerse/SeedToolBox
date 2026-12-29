//! CSV and INI writers.

use std::collections::{HashMap, HashSet};

use crate::convtext::{flat, plain};
use crate::jsontree::Json;

fn quote(text: &str, separator: char) -> String {
    if text.contains([separator, '"', '\n', '\r']) || text.trim() != text {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_string()
    }
}

pub fn write_csv(value: &Json, separator: char, flatten: bool) -> Result<String, String> {
    let items = match value {
        Json::Array(items) => items.as_slice(),
        other => std::slice::from_ref(other),
    };
    let mut records = Vec::new();
    for item in items {
        let Json::Object(pairs) = item else {
            return Err("CSV 需要对象数组，例如 [{\"a\":1},{\"a\":2}]".into());
        };
        let mut record = Vec::new();
        if flatten {
            flat("", pairs, &mut record);
        } else {
            record = pairs.clone();
        }
        records.push(record);
    }
    let mut seen = HashSet::new();
    let columns: Vec<&String> = records
        .iter()
        .flatten()
        .map(|p| &p.0)
        .filter(|name| seen.insert(*name))
        .collect();
    let joiner = separator.to_string();
    let header: Vec<String> = columns.iter().map(|c| quote(c, separator)).collect();
    let mut out = header.join(&joiner) + "\r\n";
    for record in &records {
        let found: HashMap<&String, &Json> = record.iter().map(|p| (&p.0, &p.1)).collect();
        let cells: Vec<String> = columns
            .iter()
            .map(|c| {
                quote(
                    &found.get(c).map_or_else(String::new, |v| plain(v)),
                    separator,
                )
            })
            .collect();
        out.push_str(&cells.join(&joiner));
        out.push_str("\r\n");
    }
    Ok(out)
}

pub fn write_ini(value: &Json) -> Result<String, String> {
    let Json::Object(root) = value else {
        return Err("INI 需要 JSON 对象".into());
    };
    let mut out = String::new();
    for (name, value) in root {
        if !matches!(value, Json::Object(_)) {
            out.push_str(&format!("{name} = {}\n", plain(value)));
        }
    }
    for (name, value) in root {
        let Json::Object(section) = value else {
            continue;
        };
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!("[{name}]\n"));
        let mut entries = Vec::new();
        flat("", section, &mut entries);
        for (key, value) in &entries {
            out.push_str(&format!("{key} = {}\n", plain(value)));
        }
    }
    Ok(out)
}
