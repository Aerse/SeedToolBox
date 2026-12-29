//! TOML to and from the JSON tree.

use toml_edit::{DocumentMut, Item, Value};

use crate::jsontree::{self, Json};

fn value(v: &Value) -> Json {
    match v {
        Value::String(s) => Json::Text(s.value().clone()),
        Value::Integer(i) => Json::Number(i.value().to_string()),
        Value::Float(f) => Json::Number(float(*f.value())),
        Value::Boolean(b) => Json::Bool(*b.value()),
        // Dates and times are kept as their text
        Value::Datetime(d) => Json::Text(d.value().to_string()),
        Value::Array(a) => Json::Array(a.iter().map(value).collect()),
        Value::InlineTable(t) => {
            Json::Object(t.iter().map(|(k, v)| (k.to_string(), value(v))).collect())
        }
    }
}

fn float(f: f64) -> String {
    if f.is_nan() {
        "NaN".into()
    } else if f.is_infinite() {
        if f > 0. { "Infinity" } else { "-Infinity" }.into()
    } else {
        format!("{f:?}")
    }
}

fn item(i: &Item) -> Json {
    match i {
        Item::None => Json::Null,
        Item::Value(v) => value(v),
        Item::Table(t) => table(t),
        Item::ArrayOfTables(a) => Json::Array(a.iter().map(table).collect()),
    }
}

fn table(t: &toml_edit::Table) -> Json {
    Json::Object(t.iter().map(|(k, v)| (k.to_string(), item(v))).collect())
}

pub fn read(text: &str) -> Result<Json, String> {
    let document: DocumentMut = text
        .trim_start_matches('\u{feff}')
        .parse()
        .map_err(|e: toml_edit::TomlError| format!("TOML 错误：{e}"))?;
    Ok(table(document.as_table()))
}

fn key(name: &str) -> String {
    let bare = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if bare {
        name.to_string()
    } else {
        jsontree::quote(name)
    }
}

fn inline(v: &Json) -> String {
    match v {
        Json::Null => "\"\"".into(),
        Json::Bool(b) => b.to_string(),
        Json::Number(n) => match n.as_str() {
            "NaN" => "nan".into(),
            "Infinity" => "inf".into(),
            "-Infinity" => "-inf".into(),
            // TOML integers are 64 bit; longer ones keep their digits as text
            n if !n.contains(['.', 'e', 'E']) && n.parse::<i64>().is_err() => jsontree::quote(n),
            n => n.to_string(),
        },
        Json::Text(t) => jsontree::quote(t),
        Json::Array(a) => {
            let items: Vec<String> = a.iter().filter(|v| **v != Json::Null).map(inline).collect();
            format!("[{}]", items.join(", "))
        }
        Json::Object(o) => {
            let pairs: Vec<String> = o
                .iter()
                .filter(|p| p.1 != Json::Null)
                .map(|(k, v)| format!("{} = {}", key(k), inline(v)))
                .collect();
            format!("{{ {} }}", pairs.join(", "))
        }
    }
}

fn table_array(v: &Json) -> bool {
    matches!(v, Json::Array(a) if !a.is_empty() && a.iter().all(|i| matches!(i, Json::Object(_))))
}

fn write_table(pairs: &[(String, Json)], prefix: &str, out: &mut String) {
    for (name, v) in pairs {
        if !matches!(v, Json::Object(_) | Json::Null) && !table_array(v) {
            out.push_str(&format!("{} = {}\n", key(name), inline(v)));
        }
    }
    for (name, v) in pairs {
        let path = if prefix.is_empty() {
            key(name)
        } else {
            format!("{prefix}.{}", key(name))
        };
        match v {
            Json::Object(child) => {
                let own =
                    |p: &(String, Json)| !matches!(p.1, Json::Object(_)) && !table_array(&p.1);
                if child.is_empty() || child.iter().any(own) {
                    out.push_str(&format!("\n[{path}]\n"));
                }
                write_table(child, &path, out);
            }
            Json::Array(items) if table_array(v) => {
                for entry in items {
                    if let Json::Object(entry) = entry {
                        out.push_str(&format!("\n[[{path}]]\n"));
                        write_table(entry, &path, out);
                    }
                }
            }
            _ => {}
        }
    }
}

pub fn write(v: &Json) -> Result<String, String> {
    let Json::Object(root) = v else {
        return Err("TOML 需要 JSON 对象".into());
    };
    let mut out = String::new();
    write_table(root, "", &mut out);
    Ok(out.trim_start_matches('\n').to_string())
}
