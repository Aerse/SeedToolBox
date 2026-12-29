//! Variable scopes, narrowest first: local, data, environment, collection, global.

use std::collections::{BTreeMap, BTreeSet};

use super::model::{KeyValue, active, new_id};

#[derive(Clone, Default)]
pub struct Variables {
    pub globals: Vec<KeyValue>,
    pub collection: Vec<KeyValue>,
    pub environment: Vec<KeyValue>,
    pub data: BTreeMap<String, String>,
    pub locals: BTreeMap<String, String>,
}

fn random() -> u32 {
    u32::from_str_radix(&new_id()[..8], 16).unwrap_or(0)
}

/// The built-in `{{$...}}` values.
fn dynamic(name: &str) -> Option<String> {
    let now = chrono::Utc::now();
    Some(match name {
        "$timestamp" => now.timestamp().to_string(),
        "$isoTimestamp" | "$isoDate" => now.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
        "$guid" | "$uuid" | "$randomUUID" => {
            let mut h = new_id();
            h.replace_range(12..13, "4");
            h.replace_range(16..17, ["8", "9", "a", "b"][random() as usize % 4]);
            format!(
                "{}-{}-{}-{}-{}",
                &h[..8],
                &h[8..12],
                &h[12..16],
                &h[16..20],
                &h[20..]
            )
        }
        "$randomInt" => (random() % 1001).to_string(),
        "$randomBoolean" => (random() % 2 == 1).to_string(),
        _ => return None,
    })
}

impl Variables {
    pub fn scope(&mut self, name: &str) -> Option<&mut Vec<KeyValue>> {
        match name {
            "globals" => Some(&mut self.globals),
            "collection" => Some(&mut self.collection),
            "environment" => Some(&mut self.environment),
            _ => None,
        }
    }

    /// One line for each `{{name}}` in `text`: its value and where it comes from.
    pub fn describe(&self, text: &str) -> String {
        let mut lines: Vec<String> = Vec::new();
        for part in text.split("{{").skip(1) {
            let Some((name, _)) = part.split_once("}}") else {
                continue;
            };
            let name = name.trim();
            if name.is_empty() {
                continue;
            }
            let found = [
                (&self.environment, "环境"),
                (&self.collection, "集合"),
                (&self.globals, "全局"),
            ]
            .into_iter()
            .find_map(|(rows, scope)| {
                let row = active(rows).filter(|r| r.key == name).last()?;
                Some((row, scope))
            });
            let line = match found {
                Some((row, scope)) if row.secret => format!("{name} = ••••••（{scope}）"),
                Some((row, scope)) => format!("{name} = {}（{scope}）", row.value),
                None if dynamic(name).is_some() => format!("{name}：发送时生成"),
                None => format!("{name}：未定义"),
            };
            if !lines.contains(&line) {
                lines.push(line);
            }
        }
        lines.join("\n")
    }

    pub fn get(&self, name: &str) -> Option<String> {
        if let Some(v) = self.locals.get(name).or_else(|| self.data.get(name)) {
            return Some(v.clone());
        }
        [&self.environment, &self.collection, &self.globals]
            .into_iter()
            .find_map(|rows| active(rows).filter(|r| r.key == name).last())
            .map(|r| r.value.clone())
            .or_else(|| dynamic(name))
    }

    /// Replaces `{{name}}`, a few levels deep so values may refer to other
    /// variables. Unknown names stay as they are and are added to `missing`.
    pub fn expand(&self, text: &str, missing: &mut BTreeSet<String>) -> String {
        let mut text = text.to_string();
        for depth in 0..6 {
            if !text.contains("{{") {
                break;
            }
            let mut out = String::new();
            let mut rest = text.as_str();
            let mut changed = false;
            while let Some(start) = rest.find("{{") {
                let after = &rest[start + 2..];
                let end = after
                    .find(['{', '}'])
                    .filter(|&i| after[i..].starts_with("}}"));
                let Some(end) = end else {
                    out.push_str(&rest[..start + 1]);
                    rest = &rest[start + 1..];
                    continue;
                };
                let name = after[..end].trim();
                out.push_str(&rest[..start]);
                match self.get(name).filter(|_| depth < 5) {
                    Some(value) => {
                        out.push_str(&value);
                        changed = true;
                    }
                    None => {
                        out.push_str(&rest[start..start + end + 4]);
                        if !name.is_empty() {
                            missing.insert(name.to_string());
                        }
                    }
                }
                rest = &after[end + 2..];
            }
            out.push_str(rest);
            text = out;
            if !changed {
                break;
            }
            // Only what is still unknown after the last pass counts as missing
            missing.retain(|n| self.get(n).is_none());
        }
        text
    }

    pub fn set(rows: &mut Vec<KeyValue>, name: &str, value: &str) {
        match rows.iter_mut().rev().find(|r| r.key == name) {
            Some(row) => {
                row.value = value.into();
                row.enabled = true;
            }
            None => rows.push(KeyValue::new(name, value)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_by_scope_and_depth() {
        let mut vars = Variables {
            globals: vec![KeyValue::new("a", "g"), KeyValue::new("host", "{{a}}.com")],
            environment: vec![KeyValue::new("a", "env")],
            ..Variables::default()
        };
        let mut missing = BTreeSet::new();
        let out = vars.expand("{{ host }}/{{none}}/{{{a}}}", &mut missing);
        assert_eq!(out, "env.com/{{none}}/{env}");
        assert_eq!(missing.into_iter().collect::<Vec<_>>(), ["none"]);
        vars.locals.insert("a".into(), "local".into());
        assert_eq!(vars.get("a").as_deref(), Some("local"));
        assert_eq!(vars.get("$guid").map(|g| g.len()), Some(36));
    }

    #[test]
    fn describes_variables_and_hides_secrets() {
        let mut vars = super::Variables::default();
        let mut key = crate::api::model::KeyValue::new("token", "abc");
        key.secret = true;
        vars.globals.push(key);
        let text = vars.describe("{{token}}/{{nope}}/{{token}}");
        assert_eq!(text, "token = ••••••（全局）\nnope：未定义");
    }
}
