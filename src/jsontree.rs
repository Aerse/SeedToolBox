//! JSON that keeps key order and the exact text of every number. Accepts the
//! comments, trailing commas, single quotes and bare keys the old app took.

const DEPTH_LIMIT: usize = 128;

#[derive(Clone, PartialEq, Debug)]
pub enum Json {
    Null,
    Bool(bool),
    Number(String),
    Text(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

struct Reader<'a> {
    text: &'a str,
    at: usize,
}

impl Reader<'_> {
    fn fail<T>(&self, message: &str) -> Result<T, String> {
        let done = &self.text[..self.at];
        let line = done.matches('\n').count() + 1;
        let column = done.rsplit('\n').next().unwrap_or("").chars().count() + 1;
        Err(format!(
            "JSON 错误（第 {line} 行，第 {column} 列）：{message}"
        ))
    }

    fn peek(&self) -> Option<char> {
        self.text[self.at..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at += c.len_utf8();
        Some(c)
    }

    fn eat(&mut self, c: char) -> bool {
        let found = self.peek() == Some(c);
        if found {
            self.at += c.len_utf8();
        }
        found
    }

    fn skip(&mut self) {
        loop {
            let rest = &self.text[self.at..];
            let length = if rest.starts_with("//") {
                rest.find('\n').unwrap_or(rest.len())
            } else if rest.starts_with("/*") {
                rest.find("*/").map_or(rest.len(), |i| i + 2)
            } else {
                rest.chars()
                    .take_while(|c| c.is_whitespace() || *c == '\u{feff}')
                    .map(char::len_utf8)
                    .sum()
            };
            if length == 0 {
                return;
            }
            self.at += length;
        }
    }

    fn hex(&mut self) -> Result<u32, String> {
        let digits = self.text.get(self.at..self.at + 4);
        match digits.and_then(|d| u32::from_str_radix(d, 16).ok()) {
            Some(n) => {
                self.at += 4;
                Ok(n)
            }
            None => self.fail("\\u 后面应是 4 位十六进制"),
        }
    }

    fn string(&mut self, quote: char) -> Result<String, String> {
        let mut out = String::new();
        loop {
            match self.bump() {
                None => return self.fail("字符串没有结束"),
                Some(c) if c == quote => return Ok(out),
                Some('\\') => match self.bump() {
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some('b') => out.push('\u{8}'),
                    Some('f') => out.push('\u{c}'),
                    Some(c @ ('"' | '\'' | '\\' | '/')) => out.push(c),
                    Some('u') => {
                        let mut code = self.hex()?;
                        if (0xd800..0xdc00).contains(&code)
                            && self.text[self.at..].starts_with("\\u")
                        {
                            self.at += 2;
                            let low = self.hex()?;
                            code = 0x10000
                                + ((code - 0xd800) << 10)
                                + (low.wrapping_sub(0xdc00) & 0x3ff);
                        }
                        out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                    }
                    _ => return self.fail("无法识别的转义"),
                },
                Some(c) => out.push(c),
            }
        }
    }

    fn word(&mut self) -> &str {
        let start = self.at;
        while self
            .peek()
            .is_some_and(|c| c.is_alphanumeric() || "+-._$".contains(c))
        {
            self.bump();
        }
        &self.text[start..self.at]
    }

    fn value(&mut self, depth: usize) -> Result<Json, String> {
        if depth > DEPTH_LIMIT {
            return self.fail("嵌套层数过多");
        }
        self.skip();
        match self.peek() {
            Some('{') => {
                self.bump();
                let mut pairs: Vec<(String, Json)> = Vec::new();
                let mut index = std::collections::HashMap::new();
                loop {
                    self.skip();
                    if self.eat('}') {
                        return Ok(Json::Object(pairs));
                    }
                    let key = match self.peek() {
                        Some(q @ ('"' | '\'')) => {
                            self.bump();
                            self.string(q)?
                        }
                        _ => self.word().to_string(),
                    };
                    self.skip();
                    if !self.eat(':') {
                        return self.fail("缺少冒号");
                    }
                    let value = self.value(depth + 1)?;
                    // A repeated key replaces the earlier value
                    match index.get(&key) {
                        Some(&i) => {
                            let slot: &mut (String, Json) = &mut pairs[i];
                            slot.1 = value;
                        }
                        None => {
                            index.insert(key.clone(), pairs.len());
                            pairs.push((key, value));
                        }
                    }
                    self.skip();
                    if !self.eat(',') && self.peek() != Some('}') {
                        return self.fail("这里应是逗号或 }");
                    }
                }
            }
            Some('[') => {
                self.bump();
                let mut items = Vec::new();
                loop {
                    self.skip();
                    if self.eat(']') {
                        return Ok(Json::Array(items));
                    }
                    items.push(self.value(depth + 1)?);
                    self.skip();
                    if !self.eat(',') && self.peek() != Some(']') {
                        return self.fail("这里应是逗号或 ]");
                    }
                }
            }
            Some(q @ ('"' | '\'')) => {
                self.bump();
                Ok(Json::Text(self.string(q)?))
            }
            _ => {
                let start = self.at;
                let word = self.word().to_string();
                match word.as_str() {
                    "true" => Ok(Json::Bool(true)),
                    "false" => Ok(Json::Bool(false)),
                    "null" => Ok(Json::Null),
                    "NaN" | "Infinity" | "-Infinity" => Ok(Json::Number(word)),
                    w if w.starts_with(|c: char| c == '-' || c.is_ascii_digit())
                        && w.parse::<f64>().is_ok() =>
                    {
                        Ok(Json::Number(word))
                    }
                    _ => {
                        self.at = start;
                        self.fail("无法识别的内容")
                    }
                }
            }
        }
    }
}

pub fn parse(text: &str) -> Result<Json, String> {
    let mut reader = Reader { text, at: 0 };
    let value = reader.value(0)?;
    reader.skip();
    if reader.at < text.len() {
        return reader.fail("之后还有多余内容");
    }
    Ok(value)
}

pub fn quote(text: &str) -> String {
    serde_json::Value::from(text).to_string()
}

impl Json {
    /// Indented with `unit`, or compact when `unit` is None.
    pub fn write(&self, unit: Option<&str>) -> String {
        let mut out = String::new();
        self.append(unit, 0, &mut out);
        out
    }

    fn append(&self, unit: Option<&str>, depth: usize, out: &mut String) {
        let line = |out: &mut String, depth: usize| {
            if let Some(unit) = unit {
                out.push('\n');
                out.push_str(&unit.repeat(depth));
            }
        };
        match self {
            Json::Null => out.push_str("null"),
            Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Json::Number(n) => out.push_str(n),
            Json::Text(t) => out.push_str(&quote(t)),
            Json::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    line(out, depth + 1);
                    item.append(unit, depth + 1, out);
                }
                if !items.is_empty() {
                    line(out, depth);
                }
                out.push(']');
            }
            Json::Object(pairs) => {
                out.push('{');
                for (i, (key, value)) in pairs.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    line(out, depth + 1);
                    out.push_str(&quote(key));
                    out.push_str(if unit.is_some() { ": " } else { ":" });
                    value.append(unit, depth + 1, out);
                }
                if !pairs.is_empty() {
                    line(out, depth);
                }
                out.push('}');
            }
        }
    }

    /// Keys in ordinal order at every level.
    pub fn sort_keys(&mut self) {
        match self {
            Json::Array(items) => items.iter_mut().for_each(Json::sort_keys),
            Json::Object(pairs) => {
                pairs.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
                pairs.iter_mut().for_each(|p| p.1.sort_keys());
            }
            _ => {}
        }
    }

    fn to_value(&self) -> serde_json::Value {
        use serde_json::Value;
        match self {
            Json::Null => Value::Null,
            Json::Bool(b) => Value::Bool(*b),
            Json::Number(n) => serde_json::from_str(n).unwrap_or(Value::Null),
            Json::Text(t) => Value::from(t.as_str()),
            Json::Array(items) => Value::Array(items.iter().map(Json::to_value).collect()),
            Json::Object(pairs) => Value::Object(
                pairs
                    .iter()
                    .map(|(k, v)| (k.clone(), v.to_value()))
                    .collect(),
            ),
        }
    }

    /// The nodes a JSONPath selects, taken from this tree so numbers stay exact.
    pub fn query(&self, path: &str) -> Result<Vec<Json>, String> {
        use serde_json_path::PathElement;
        let path = serde_json_path::JsonPath::parse(path).map_err(|e| e.to_string())?;
        let value = self.to_value();
        let found = path.query_located(&value);
        let mut out = Vec::new();
        for node in found.iter() {
            let mut current = Some(self);
            for element in node.location().iter() {
                current = current.and_then(|c| match (c, element) {
                    (Json::Object(pairs), PathElement::Name(name)) => {
                        pairs.iter().find(|p| p.0 == *name).map(|p| &p.1)
                    }
                    (Json::Array(items), PathElement::Index(i)) => items.get(*i),
                    _ => None,
                });
            }
            out.extend(current.cloned());
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::{Json, parse};

    #[test]
    fn keeps_order_and_number_text() {
        let json = parse("{b:1e400, 'a': 12345678901234567890.5, // c\n \"x\": [1.50,],}").unwrap();
        assert_eq!(
            json.write(None),
            r#"{"b":1e400,"a":12345678901234567890.5,"x":[1.50]}"#
        );
        let mut sorted = json.clone();
        sorted.sort_keys();
        assert!(sorted.write(Some("  ")).starts_with("{\n  \"a\""));
        assert_eq!(json.query("$.x[0]").unwrap(), [Json::Number("1.50".into())]);
        assert!(parse("{\"a\":1} x").unwrap_err().contains("多余"));
        assert!(parse("[1 2]").is_err());
    }
}
