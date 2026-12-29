//! The logic of 正则测试, keeping the .NET behaviour of the old tool where it matters:
//! option bits (favourites are shared), replacement syntax and UTF-16 match positions.

use std::ops::Range;
use std::time::{Duration, Instant};

use fancy_regex::{Captures, Regex};

pub const MAX_MATCHES: usize = 2000;
const BUDGET: Duration = Duration::from_secs(1);

// The values of .NET's RegexOptions, as stored in regex-favorites.json.
pub const IGNORE_CASE: i32 = 1;
pub const MULTILINE: i32 = 2;
pub const EXPLICIT_CAPTURE: i32 = 4;
pub const SINGLELINE: i32 = 16;
pub const IGNORE_WHITESPACE: i32 = 32;
pub const RIGHT_TO_LEFT: i32 = 64;

pub struct Found {
    /// Byte ranges; group 0 is the whole match, `None` did not take part.
    pub groups: Vec<Option<Range<usize>>>,
}

pub struct Outcome {
    /// Ordered by position, whatever the search direction.
    pub matches: Vec<Found>,
    pub groups: usize,
    pub details: String,
    pub preview: String,
}

/// ExplicitCapture: plain parentheses stop capturing.
fn explicit_capture(pattern: &str) -> String {
    let mut out = String::new();
    let mut chars = pattern.chars().peekable();
    let mut in_class = false;
    while let Some(c) = chars.next() {
        out.push(c);
        match c {
            '\\' => out.extend(chars.next()),
            '[' if !in_class => in_class = true,
            ']' => in_class = false,
            '(' if !in_class && !matches!(chars.peek(), Some('?' | '*')) => out.push_str("?:"),
            _ => {}
        }
    }
    out
}

pub fn build(pattern: &str, options: i32) -> Result<Regex, String> {
    let mut text = pattern.replace(r"\p{IsCJKUnifiedIdeographs}", r"[\u4E00-\u9FFF]");
    if options & EXPLICIT_CAPTURE != 0 {
        text = explicit_capture(&text);
    }
    let flags: String = [
        (IGNORE_CASE, 'i'),
        (MULTILINE, 'm'),
        (SINGLELINE, 's'),
        (IGNORE_WHITESPACE, 'x'),
    ]
    .iter()
    .filter(|(bit, _)| options & bit != 0)
    .map(|(_, flag)| *flag)
    .collect();
    if !flags.is_empty() {
        text = format!("(?{flags}){text}");
    }
    Regex::new(&text).map_err(|e| format!("正则有误：{e}"))
}

fn found(captures: &Captures<str>) -> Found {
    Found {
        groups: (0..captures.len())
            .map(|i| captures.get(i).map(|m| m.range()))
            .collect(),
    }
}

fn check(start: Instant) -> Result<(), String> {
    if start.elapsed() > BUDGET {
        Err(format!("匹配总耗时超过 {} 秒，已中止", BUDGET.as_secs()))
    } else {
        Ok(())
    }
}

fn failed(error: fancy_regex::Error) -> String {
    format!("匹配失败，正则可能存在灾难性回溯：{error}")
}

/// Matches in the order they are found, at most `limit`.
fn search(
    regex: &Regex,
    text: &str,
    right_to_left: bool,
    limit: usize,
) -> Result<Vec<Found>, String> {
    let start = Instant::now();
    let mut all = Vec::new();
    if right_to_left {
        // Walk the start position backwards; a match must end before the previous one.
        let mut end = text.len();
        let positions = text.char_indices().map(|(i, _)| i).chain([text.len()]);
        for pos in positions.collect::<Vec<_>>().into_iter().rev() {
            if all.len() >= limit {
                break;
            }
            check(start)?;
            if pos > end {
                continue;
            }
            if let Some(c) = regex.captures_from_pos(text, pos).map_err(failed)?
                && let Some(m) = c.get(0)
                && m.start() == pos
                && m.end() <= end
            {
                all.push(found(&c));
                end = if m.end() == pos && pos > 0 {
                    pos - 1
                } else {
                    pos
                };
            }
        }
    } else {
        for c in regex.captures_iter(text) {
            if all.len() >= limit {
                break;
            }
            check(start)?;
            all.push(found(&c.map_err(failed)?));
        }
    }
    Ok(all)
}

/// .NET substitutions: `$1`, `${name}`, `$0`/`$&`, `$$`, ``$` ``, `$'`, `$+`, `$_`.
fn expand(out: &mut String, replacement: &str, text: &str, m: &Found, names: &[Option<String>]) {
    let whole = m.groups[0].clone().unwrap_or_default();
    let group = |out: &mut String, i: usize| {
        if let Some(r) = &m.groups[i] {
            out.push_str(&text[r.clone()]);
        }
    };
    let mut rest = replacement;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        let mut used = 1;
        match rest.chars().next() {
            Some('$') => out.push('$'),
            Some('&') => group(out, 0),
            Some('`') => out.push_str(&text[..whole.start]),
            Some('\'') => out.push_str(&text[whole.end..]),
            Some('_') => out.push_str(text),
            Some('+') => group(out, m.groups.len() - 1),
            Some(c) if c.is_ascii_digit() => {
                let digits =
                    rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
                match rest[..digits].parse::<usize>() {
                    Ok(i) if i < m.groups.len() => group(out, i),
                    _ => {
                        out.push('$');
                        out.push_str(&rest[..digits]);
                    }
                }
                used = digits;
            }
            Some('{') => {
                let index = rest.find('}').and_then(|end| {
                    let key = &rest[1..end];
                    names
                        .iter()
                        .position(|n| n.as_deref() == Some(key))
                        .or_else(|| key.parse().ok().filter(|i| *i < m.groups.len()))
                        .map(|i| (i, end + 1))
                });
                match index {
                    Some((i, length)) => {
                        group(out, i);
                        used = length;
                    }
                    None => {
                        out.push('$');
                        used = 0;
                    }
                }
            }
            _ => {
                out.push('$');
                used = 0;
            }
        }
        rest = &rest[used..];
    }
    out.push_str(rest);
}

fn names(regex: &Regex) -> Vec<Option<String>> {
    regex
        .capture_names()
        .map(|n| n.map(str::to_string))
        .collect()
}

fn escape(s: &str) -> String {
    s.replace('\r', "\\r")
        .replace('\n', "\\n")
        .replace('\t', "\\t")
}

pub fn replace(
    pattern: &str,
    options: i32,
    text: &str,
    replacement: &str,
) -> Result<String, String> {
    let regex = build(pattern, options)?;
    let mut matches = search(&regex, text, options & RIGHT_TO_LEFT != 0, usize::MAX)?;
    matches.sort_by_key(|m| m.groups[0].as_ref().map(|r| r.start));
    Ok(splice(text, &matches, replacement, &names(&regex)))
}

fn splice(text: &str, matches: &[Found], replacement: &str, names: &[Option<String>]) -> String {
    let mut out = String::new();
    let mut last = 0;
    for m in matches {
        let Some(whole) = m.groups[0].clone() else {
            continue;
        };
        if whole.start < last {
            continue;
        }
        out.push_str(&text[last..whole.start]);
        expand(&mut out, replacement, text, m, names);
        last = whole.end;
    }
    out.push_str(&text[last..]);
    out
}

pub fn run(pattern: &str, options: i32, text: &str, replacement: &str) -> Result<Outcome, String> {
    let regex = build(pattern, options)?;
    let right_to_left = options & RIGHT_TO_LEFT != 0;
    let mut matches = search(&regex, text, right_to_left, MAX_MATCHES)?;
    let names = names(&regex);
    let mut details = String::new();
    // Byte offset and the UTF-16 position it corresponds to.
    let units = |r: &Range<usize>| {
        (
            text[..r.start].encode_utf16().count(),
            text[r.clone()].encode_utf16().count(),
        )
    };
    for (n, m) in matches.iter().enumerate() {
        let whole = m.groups[0].clone().unwrap_or_default();
        let (at, length) = units(&whole);
        details += &format!(
            "#{}  [{at}, 长度 {length}]  {}\n",
            n + 1,
            escape(&text[whole])
        );
        for (i, group) in m.groups.iter().enumerate().skip(1) {
            let name = match names.get(i).and_then(|n| n.clone()) {
                Some(name) => name,
                None => format!("${i}"),
            };
            let value = group
                .as_ref()
                .map_or_else(|| "（未匹配）".into(), |r| escape(&text[r.clone()]));
            details += &format!("     {name}: {value}\n");
        }
    }
    matches.sort_by_key(|m| m.groups[0].as_ref().map(|r| r.start));
    let preview = splice(text, &matches, replacement, &names);
    Ok(Outcome {
        groups: regex.captures_len() - 1,
        matches,
        details,
        preview,
    })
}

#[cfg(test)]
#[path = "regexlab_test.rs"]
mod tests;
