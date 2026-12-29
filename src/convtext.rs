//! CSV and INI / .properties to and from the JSON tree.

use crate::jsontree::Json;

/// Sets `key`, replacing an earlier value of the same name.
pub fn set(pairs: &mut Vec<(String, Json)>, key: &str, value: Json) {
    match pairs.iter_mut().find(|p| p.0 == key) {
        Some(p) => p.1 = value,
        None => pairs.push((key.to_string(), value)),
    }
}

fn set_path(pairs: &mut Vec<(String, Json)>, path: &[&str], value: Json) {
    let Some((first, rest)) = path.split_first() else {
        return;
    };
    if rest.is_empty() {
        return set(pairs, first, value);
    }
    if !pairs
        .iter()
        .any(|p| p.0 == *first && matches!(p.1, Json::Object(_)))
    {
        set(pairs, first, Json::Object(Vec::new()));
    }
    if let Some((_, Json::Object(child))) = pairs.iter_mut().find(|p| p.0 == *first) {
        set_path(child, rest, value);
    }
}

/// "12", "3.5", "true" become numbers and bools; leading zeros stay text so IDs survive.
pub fn infer(value: &str) -> Json {
    let t = value.trim();
    let digits = t.strip_prefix(['+', '-']).unwrap_or(t).as_bytes();
    if t.is_empty() {
        Json::Null
    } else if t.eq_ignore_ascii_case("true") {
        Json::Bool(true)
    } else if t.eq_ignore_ascii_case("false") {
        Json::Bool(false)
    } else if digits.len() > 1 && digits[0] == b'0' && digits[1].is_ascii_digit() {
        Json::Text(value.into())
    } else {
        crate::convyaml::number(t).map_or_else(|| Json::Text(value.into()), Json::Number)
    }
}

fn cell_value(text: &str, guess: bool) -> Json {
    if guess {
        infer(text)
    } else {
        Json::Text(text.into())
    }
}

pub fn rows(text: &str, chosen: Option<char>) -> Vec<Vec<String>> {
    // Guess from the first line: tabs (pasted from Excel), semicolons, then commas
    let first = text.split('\n').next().unwrap_or("");
    let count = |c| first.matches(c).count();
    let separator = chosen.unwrap_or(if first.contains('\t') && !first.contains(',') {
        '\t'
    } else if count(';') > count(',') {
        ';'
    } else {
        ','
    });
    let (mut rows, mut row, mut field) = (Vec::new(), Vec::new(), String::new());
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            if c != '"' {
                field.push(c);
            } else if chars.next_if_eq(&'"').is_some() {
                field.push('"');
            } else {
                quoted = false;
            }
        } else if c == '"' && field.is_empty() {
            quoted = true;
        } else if c == separator {
            row.push(std::mem::take(&mut field));
        } else if c == '\n' || c == '\r' {
            if c == '\r' {
                chars.next_if_eq(&'\n');
            }
            row.push(std::mem::take(&mut field));
            rows.push(std::mem::take(&mut row));
        } else {
            field.push(c);
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

pub fn read_csv(text: &str, separator: Option<char>, guess: bool, unflatten: bool) -> Json {
    let rows = rows(text.trim_start_matches('\u{feff}'), separator);
    let Some((header, body)) = rows.split_first() else {
        return Json::Array(Vec::new());
    };
    let records = body
        .iter()
        .filter(|row| !(row.len() == 1 && row[0].is_empty()))
        .map(|row| {
            let mut pairs = Vec::new();
            for (i, name) in header.iter().enumerate() {
                let value = cell_value(row.get(i).map_or("", String::as_str), guess);
                if unflatten && name.contains('.') {
                    let path: Vec<&str> = name.split('.').collect();
                    set_path(&mut pairs, &path, value);
                } else {
                    set(&mut pairs, name, value);
                }
            }
            Json::Object(pairs)
        });
    Json::Array(records.collect())
}

/// {"a":{"b":1}} becomes {"a.b":1}; arrays stay as they are.
pub fn flat(prefix: &str, pairs: &[(String, Json)], out: &mut Vec<(String, Json)>) {
    for (name, value) in pairs {
        let key = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}.{name}")
        };
        match value {
            Json::Object(child) if !child.is_empty() => flat(&key, child, out),
            other => set(out, &key, other.clone()),
        }
    }
}

pub fn plain(value: &Json) -> String {
    match value {
        Json::Null => String::new(),
        Json::Text(t) => t.clone(),
        other => other.write(None),
    }
}
