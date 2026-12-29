//! YAML to and from the JSON tree.

use std::collections::HashMap;

use yaml_rust2::scanner::TScalarStyle;

use crate::jsontree::{self, Json};
use crate::yaml::{self, Kind, Node};

/// Aliases can multiply a small document into a huge one.
const NODE_LIMIT: usize = 1_000_000;

/// The JSON number for a plain scalar, if it is one. Integers beyond i64 stay text.
pub fn number(text: &str) -> Option<String> {
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
        return text.parse::<i64>().ok().map(|n| n.to_string());
    }
    let start = digits.starts_with(|c: char| c.is_ascii_digit() || c == '.');
    let allowed = digits.chars().all(|c| "0123456789.eE+-".contains(c));
    if !start || !allowed || !digits.contains(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let value: f64 = text.parse().ok().filter(|v: &f64| v.is_finite())?;
    if serde_json::from_str::<serde_json::Number>(text).is_ok() {
        return Some(text.to_string());
    }
    let out = value.to_string();
    Some(if out.contains(['.', 'e']) {
        out
    } else {
        format!("{out}.0")
    })
}

fn resolve(text: &str) -> Json {
    match text {
        "" | "~" | "null" | "Null" | "NULL" => Json::Null,
        "true" | "True" | "TRUE" => Json::Bool(true),
        "false" | "False" | "FALSE" => Json::Bool(false),
        _ => number(text).map_or_else(|| Json::Text(text.into()), Json::Number),
    }
}

fn convert(
    node: &Node,
    anchors: &mut HashMap<usize, (Json, usize)>,
    count: &mut usize,
) -> Result<Json, String> {
    let before = *count;
    *count += 1;
    let value = match &node.kind {
        Kind::Scalar(value, TScalarStyle::Plain) => resolve(value),
        Kind::Scalar(value, _) => Json::Text(value.clone()),
        Kind::Seq(items) => Json::Array(
            items
                .iter()
                .map(|n| convert(n, anchors, count))
                .collect::<Result<_, _>>()?,
        ),
        Kind::Map(pairs) => {
            let mut out: Vec<(String, Json)> = Vec::new();
            let mut seen = std::collections::HashSet::new();
            for (key, value) in pairs {
                let key = match convert(key, anchors, count)? {
                    Json::Text(t) => t,
                    Json::Null => String::new(),
                    Json::Array(_) | Json::Object(_) => return Err("YAML 键必须是标量".into()),
                    other => other.write(None),
                };
                if !seen.insert(key.clone()) {
                    return Err(format!("YAML 有重复的键：{key}"));
                }
                out.push((key, convert(value, anchors, count)?));
            }
            Json::Object(out)
        }
        Kind::Alias(id) => {
            let (value, size) = anchors.get(id).ok_or("YAML 引用了未定义的锚点")?;
            *count += size;
            if *count > NODE_LIMIT {
                return Err("YAML 别名展开后过大".into());
            }
            value.clone()
        }
    };
    if node.anchor > 0 {
        anchors.insert(node.anchor, (value.clone(), *count - before));
    }
    Ok(value)
}

pub fn read(text: &str) -> Result<Json, String> {
    let documents = yaml::parse(text)?;
    let mut anchors = HashMap::new();
    let mut count = 0;
    let mut values = documents
        .iter()
        .map(|d| convert(d, &mut anchors, &mut count))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(match values.len() {
        0 => Json::Null,
        1 => values.remove(0),
        _ => Json::Array(values),
    })
}

fn scalar(text: &str) -> String {
    let special = text.is_empty()
        || !matches!(resolve(text), Json::Text(_))
        || text.starts_with(|c: char| "-?:,[]{}#&*!|>'\"%@` ".contains(c))
        || text.ends_with([' ', ':'])
        || text.contains(": ")
        || text.contains(" #")
        || text.contains(char::is_control);
    if special {
        yaml::double_quoted(text)
    } else {
        text.to_string()
    }
}

/// Lines of `value`, the first one unindented so it can follow `- `.
fn lines(value: &Json) -> Vec<String> {
    let mut out = Vec::new();
    match value {
        Json::Object(pairs) if !pairs.is_empty() => {
            for (key, value) in pairs {
                let key = scalar(key);
                match value {
                    Json::Object(p) if !p.is_empty() => {
                        out.push(format!("{key}:"));
                        out.extend(lines(value).into_iter().map(|l| format!("  {l}")));
                    }
                    // Sequences sit level with their key
                    Json::Array(a) if !a.is_empty() => {
                        out.push(format!("{key}:"));
                        out.extend(lines(value));
                    }
                    _ => out.push(format!("{key}: {}", lines(value).remove(0))),
                }
            }
        }
        Json::Array(items) if !items.is_empty() => {
            for item in items {
                for (i, line) in lines(item).into_iter().enumerate() {
                    out.push(format!("{}{line}", if i == 0 { "- " } else { "  " }));
                }
            }
        }
        Json::Object(_) => out.push("{}".into()),
        Json::Array(_) => out.push("[]".into()),
        Json::Text(t) => out.push(scalar(t)),
        other => out.push(jsontree::Json::write(other, None)),
    }
    out
}

pub fn write(value: &Json) -> String {
    let mut out = lines(value).join("\n");
    out.push('\n');
    out
}
