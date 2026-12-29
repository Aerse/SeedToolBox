//! Item matching (name, pinyin, file name) and the "=" calculator.

use std::sync::LazyLock;

const FIRST: u32 = 0x4E00;
const LAST: u32 = 0x9FFF;

struct Table {
    syllables: Vec<&'static str>,
    index: Vec<u16>,
}

/// assets/pinyin.bin: i32 count, newline-terminated syllables, then one u16 per CJK code point.
static TABLE: LazyLock<Table> = LazyLock::new(|| {
    let bytes: &'static [u8] = include_bytes!("../assets/pinyin.bin");
    let count = i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    let mut parts = bytes[4..].splitn(count + 1, |b| *b == b'\n');
    let syllables = parts
        .by_ref()
        .take(count)
        .map(|s| std::str::from_utf8(s).unwrap_or(""))
        .collect();
    let rest = parts.next().unwrap_or_default();
    let index = rest
        .as_chunks::<2>()
        .0
        .iter()
        .take((LAST - FIRST + 1) as usize)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    Table { syllables, index }
});

fn pinyin(c: char) -> Option<&'static str> {
    let offset = (c as u32).checked_sub(FIRST)?;
    let index = *TABLE.index.get(offset as usize)? as usize;
    TABLE.syllables.get(index.checked_sub(1)?).copied()
}

/// Initials and full spelling; a word starts after a non-letter or at a CamelCase capital.
fn keys(text: &str) -> (String, String) {
    let (mut initials, mut full, mut prev) = (String::new(), String::new(), ' ');
    for c in text.chars() {
        if let Some(py) = pinyin(c) {
            initials.extend(py.chars().next());
            full.push_str(py);
        } else if c.is_alphanumeric() {
            let start = !prev.is_alphabetic()
                || pinyin(prev).is_some()
                || (c.is_uppercase() && prev.is_lowercase());
            if c.is_numeric() || start {
                initials.extend(c.to_lowercase());
            }
            full.extend(c.to_lowercase());
        }
        prev = c;
    }
    (initials, full)
}

pub fn normalize(query: &str) -> String {
    query
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_lowercase()
}

/// Lower is better; None means no match. `query` must be normalized.
pub fn score(name: &str, path: &str, query: &str) -> Option<u8> {
    let lower = name.to_lowercase();
    if lower.starts_with(query) {
        return Some(0);
    }
    if lower.contains(query) {
        return Some(1);
    }
    let (initials, full) = keys(name);
    if initials.starts_with(query) || full.starts_with(query) {
        return Some(2);
    }
    if initials.contains(query) || full.contains(query) {
        return Some(3);
    }
    let target = path.trim_end_matches(['\\', '/']);
    let file = std::path::Path::new(target).file_stem()?;
    file.to_string_lossy()
        .to_lowercase()
        .contains(query)
        .then_some(4)
}

const MAX_DEPTH: usize = 200;

struct Calc<'a> {
    s: &'a [char],
    pos: usize,
    depth: usize,
}

type Value = Result<f64, String>;

impl Calc<'_> {
    fn peek(&mut self) -> Option<char> {
        while self.s.get(self.pos).is_some_and(|c| c.is_whitespace()) {
            self.pos += 1;
        }
        self.s.get(self.pos).copied()
    }
    fn eat(&mut self, c: char) -> bool {
        let found = self.peek() == Some(c);
        self.pos += found as usize;
        found
    }
    fn expr(&mut self) -> Value {
        let mut v = self.term()?;
        loop {
            if self.eat('+') {
                v += self.term()?;
            } else if self.eat('-') {
                v -= self.term()?;
            } else {
                return Ok(v);
            }
        }
    }
    fn term(&mut self) -> Value {
        let mut v = self.unary()?;
        loop {
            if self.eat('*') || self.eat('×') {
                v *= self.unary()?;
            } else if self.eat('/') || self.eat('÷') {
                v /= self.unary()?;
            } else if self.eat('%') {
                v %= self.unary()?;
            } else {
                return Ok(v);
            }
        }
    }
    fn unary(&mut self) -> Value {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("表达式嵌套过深".into());
        }
        let v = if self.eat('-') {
            -self.unary()?
        } else if self.eat('+') {
            self.unary()?
        } else {
            let base = self.primary()?;
            if self.eat('^') {
                base.powf(self.unary()?)
            } else {
                base
            }
        };
        self.depth -= 1;
        Ok(v)
    }
    fn primary(&mut self) -> Value {
        let c = self.peek().ok_or("表达式不完整")?;
        if self.eat('(') {
            let v = self.expr()?;
            return if self.eat(')') {
                Ok(v)
            } else {
                Err("缺少右括号".into())
            };
        }
        if c.is_ascii_digit() || c == '.' {
            return self.number();
        }
        if !c.is_alphabetic() {
            return Err(format!("无法识别「{c}」"));
        }
        let start = self.pos;
        while self.s.get(self.pos).is_some_and(|c| c.is_alphanumeric()) {
            self.pos += 1;
        }
        let name = self.s[start..self.pos]
            .iter()
            .collect::<String>()
            .to_lowercase();
        if !self.eat('(') {
            return match name.as_str() {
                "pi" => Ok(std::f64::consts::PI),
                "e" => Ok(std::f64::consts::E),
                _ => Err(format!("未知常量「{name}」")),
            };
        }
        let mut args = Vec::new();
        if !self.eat(')') {
            args.push(self.expr()?);
            while self.eat(',') {
                args.push(self.expr()?);
            }
            if !self.eat(')') {
                return Err("缺少右括号".into());
            }
        }
        call(&name, &args)
    }
    fn number(&mut self) -> Value {
        let start = self.pos;
        let digit = |s: &[char], i: usize| s.get(i).is_some_and(char::is_ascii_digit);
        while digit(self.s, self.pos) || self.s.get(self.pos) == Some(&'.') {
            self.pos += 1;
        }
        // Exponent such as 1e-3; a bare "e" after a number is left alone.
        if matches!(self.s.get(self.pos), Some('e' | 'E')) {
            let sign = matches!(self.s.get(self.pos + 1), Some('+' | '-')) as usize;
            if digit(self.s, self.pos + 1 + sign) {
                self.pos += 1 + sign;
                while digit(self.s, self.pos) {
                    self.pos += 1;
                }
            }
        }
        let text: String = self.s[start..self.pos].iter().collect();
        text.parse().map_err(|_| format!("无效数字「{text}」"))
    }
}

fn call(name: &str, args: &[f64]) -> Value {
    let one = |f: fn(f64) -> f64| match args {
        [x] => Ok(f(*x)),
        _ => Err(format!("{name} 需要 1 个参数")),
    };
    match (name, args) {
        ("log", [x, base]) => Ok(x.log(*base)),
        ("pow", [x, y]) => Ok(x.powf(*y)),
        ("min", [_, ..]) => Ok(args.iter().copied().fold(f64::INFINITY, f64::min)),
        ("max", [_, ..]) => Ok(args.iter().copied().fold(f64::NEG_INFINITY, f64::max)),
        ("pow", _) => Err("pow 需要 2 个参数".into()),
        ("sqrt", _) => one(f64::sqrt),
        ("sin", _) => one(f64::sin),
        ("cos", _) => one(f64::cos),
        ("tan", _) => one(f64::tan),
        ("asin", _) => one(f64::asin),
        ("acos", _) => one(f64::acos),
        ("atan", _) => one(f64::atan),
        ("log", _) => one(f64::log10),
        ("ln", _) => one(f64::ln),
        ("exp", _) => one(f64::exp),
        ("abs", _) => one(f64::abs),
        ("floor", _) => one(f64::floor),
        ("ceil", _) => one(f64::ceil),
        ("round", _) => one(f64::round),
        _ => Err(format!("未知函数「{name}」")),
    }
}

/// Evaluates an expression and formats the result with up to 15 significant digits.
pub fn calculate(expression: &str) -> Result<String, String> {
    let chars: Vec<char> = expression.chars().collect();
    let mut calc = Calc {
        s: &chars,
        pos: 0,
        depth: 0,
    };
    let v = calc.expr()?;
    if let Some(c) = calc.peek() {
        return Err(format!("无法识别「{c}」"));
    }
    if !v.is_finite() {
        return Err("结果不是有效数字".into());
    }
    let rounded: f64 = format!("{v:.14e}").parse().unwrap_or(v);
    Ok(rounded.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calculator() {
        assert_eq!(calculate("2^10+sqrt(9)*(1-3)").unwrap(), "1018");
        assert_eq!(calculate("2^3^2").unwrap(), "512");
        assert_eq!(calculate("0.1+0.2").unwrap(), "0.3");
        assert_eq!(calculate("1e-3*1000").unwrap(), "1");
        assert!(calculate("1/0").is_err());
        assert!(calculate(&"(".repeat(10_000)).is_err());
    }

    #[test]
    fn matching() {
        assert_eq!(score("记事本", "C:\\notepad.exe", "jsb"), Some(2));
        assert_eq!(score("记事本", "C:\\notepad.exe", "jishi"), Some(2));
        assert_eq!(score("记事本", "C:\\notepad.exe", "notepad"), Some(4));
        assert_eq!(score("Visual Studio Code", "", "vsc"), Some(2));
        assert_eq!(score("abc", "", "zz"), None);
    }
}
