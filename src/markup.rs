//! Line based layout for HTML, CSS and SQL.

use fancy_regex::Regex;

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("fixed pattern")
}

fn all<'a>(pattern: &str, text: &'a str) -> Vec<(usize, &'a str)> {
    regex(pattern)
        .find_iter(text)
        .flatten()
        .map(|m| (m.start(), m.as_str()))
        .collect()
}

fn squash(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

const VOID: [&str; 15] = [
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr", "!doctype",
];
const RAW: [&str; 4] = ["script", "style", "pre", "textarea"];
const INLINE: [&str; 15] = [
    "a", "b", "i", "u", "em", "strong", "span", "code", "small", "sub", "sup", "label", "abbr",
    "kbd", "mark",
];
/// Elements whose end tag HTML lets you leave out.
const OPTIONAL_END: [&str; 14] = [
    "p", "li", "dt", "dd", "tr", "td", "th", "thead", "tbody", "tfoot", "option", "optgroup",
    "head", "body",
];
const HTML_TOKEN: &str = r"<!--[\s\S]*?-->|<[^>]+>|[^<]+";

/// (closing, lower case name) of a tag.
fn tag(token: &str) -> Option<(bool, String)> {
    let found = regex(r"^<\s*(/?)\s*([!?\w:-]+)").captures(token).ok()??;
    Some((&found[1] == "/", found[2].to_ascii_lowercase()))
}

fn self_closing(token: &str, name: &str) -> bool {
    token.ends_with("/>") || VOID.contains(&name) || name.starts_with(['!', '?'])
}

fn line(out: &mut String, unit: &str, depth: usize, text: &str) {
    out.push_str(&unit.repeat(depth));
    out.push_str(text);
    out.push('\n');
}

pub fn html(text: &str, unit: &str) -> String {
    let tokens = all(HTML_TOKEN, text);
    let lower = text.to_ascii_lowercase();
    let mut out = String::new();
    let mut depth = 0usize;
    let mut i = 0;
    while i < tokens.len() {
        let (at, token) = tokens[i];
        i += 1;
        if !token.starts_with('<') {
            let squashed = squash(token);
            if !squashed.is_empty() {
                line(&mut out, unit, depth, &squashed);
            }
            continue;
        }
        let Some((closing, name)) = tag(token).filter(|_| !token.starts_with("<!--")) else {
            line(&mut out, unit, depth, token);
            continue;
        };
        if closing {
            depth = depth.saturating_sub(1);
            line(&mut out, unit, depth, token);
        } else if self_closing(token, &name) {
            line(&mut out, unit, depth, token);
        } else if RAW.contains(&name.as_str()) {
            // The body stays verbatim up to the closing tag
            let body = at + token.len();
            let Some(end) = lower[body..].find(&format!("</{name}")).map(|e| e + body) else {
                line(&mut out, unit, depth, text[at..].trim());
                break;
            };
            let close = text[end..].find('>').map_or(text.len(), |c| end + c + 1);
            line(&mut out, unit, depth, &text[at..close]);
            while i < tokens.len() && tokens[i].0 < close {
                i += 1;
            }
        } else if INLINE.contains(&name.as_str())
            && i + 1 < tokens.len()
            && !tokens[i].1.starts_with('<')
            && tag(tokens[i + 1].1) == Some((true, name.clone()))
        {
            let joined = format!("{token}{}{}", squash(tokens[i].1), tokens[i + 1].1);
            line(&mut out, unit, depth, &joined);
            i += 2;
        } else {
            line(&mut out, unit, depth, token);
            depth += 1;
        }
    }
    format!("{}\n", out.trim_end())
}

/// Reports a tag closed out of order or left open.
pub fn check_html(text: &str) -> Result<(), String> {
    let mut open: Vec<(String, usize)> = Vec::new();
    let mut raw: Option<String> = None;
    for (at, token) in all(HTML_TOKEN, text) {
        let Some((closing, name)) = tag(token).filter(|_| !token.starts_with("<!--")) else {
            continue;
        };
        if let Some(inside) = &raw {
            if !closing || *inside != name {
                continue;
            }
            raw = None;
        }
        let number = text[..at].matches('\n').count() + 1;
        if !closing {
            if !self_closing(token, &name) {
                if RAW.contains(&name.as_str()) {
                    raw = Some(name.clone());
                }
                open.push((name, number));
            }
            continue;
        }
        while open
            .last()
            .is_some_and(|(n, _)| *n != name && OPTIONAL_END.contains(&n.as_str()))
        {
            open.pop();
        }
        if open.pop().is_none_or(|(n, _)| n != name) {
            return Err(format!("第 {number} 行：多余或错位的 </{name}>"));
        }
    }
    match open
        .iter()
        .find(|(n, _)| !OPTIONAL_END.contains(&n.as_str()) && n != "html")
    {
        Some((name, number)) => Err(format!("第 {number} 行：<{name}> 没有闭合")),
        None => Ok(()),
    }
}

/// One declaration or brace per line. The caller has already checked the syntax.
pub fn css(text: &str, unit: &str) -> String {
    let mut out = String::new();
    let mut part = String::new();
    let mut depth = 0usize;
    let mut parens = 0usize;
    let mut chars = text.chars().peekable();
    // `inside` tells a declaration's colon from a pseudo class
    let flush = |out: &mut String, part: &mut String, depth: usize, end: &str, inside: bool| {
        let mut body = part.trim().to_string();
        part.clear();
        if inside && let Some((name, value)) = body.split_once(':') {
            body = format!("{}: {}", name.trim_end(), value.trim_start());
        }
        if !body.is_empty() || !end.is_empty() {
            line(out, unit, depth, format!("{body}{end}").trim_start());
        }
    };
    while let Some(c) = chars.next() {
        match c {
            '/' if chars.peek() == Some(&'*') => {
                let mut comment = String::from("/");
                let mut last = ' ';
                for c in chars.by_ref() {
                    comment.push(c);
                    if last == '*' && c == '/' && comment.len() > 3 {
                        break;
                    }
                    last = c;
                }
                if part.trim().is_empty() {
                    line(&mut out, unit, depth, &comment);
                } else {
                    part.push_str(&comment);
                }
            }
            '"' | '\'' => {
                part.push(c);
                let mut escaped = false;
                for n in chars.by_ref() {
                    part.push(n);
                    if n == c && !escaped {
                        break;
                    }
                    escaped = n == '\\' && !escaped;
                }
            }
            '(' => {
                parens += 1;
                part.push(c);
            }
            ')' => {
                parens = parens.saturating_sub(1);
                part.push(c);
            }
            '{' if parens == 0 => {
                let head = squash(&part);
                part.clear();
                line(&mut out, unit, depth, format!("{head} {{").trim_start());
                depth += 1;
            }
            ';' if parens == 0 => flush(&mut out, &mut part, depth, ";", depth > 0),
            '}' if parens == 0 => {
                if !part.trim().is_empty() {
                    flush(&mut out, &mut part, depth, ";", true);
                }
                part.clear();
                depth = depth.saturating_sub(1);
                line(&mut out, unit, depth, "}");
            }
            c if c.is_whitespace() => {
                if !part.ends_with(' ') && !part.is_empty() {
                    part.push(' ');
                }
            }
            c => part.push(c),
        }
    }
    flush(&mut out, &mut part, depth, "", false);
    out
}

const SQL_KEYWORDS: &str = "select from where and or not in is null like between exists as on join inner left right full outer cross group by order having limit offset union all distinct insert into values update set delete create table alter drop index view primary key foreign references default case when then else end asc desc top with returning if begin commit rollback truncate except intersect over partition unique constraint check add column fetch next rows only declare using";

/// Clauses that start a new line at the statement's level.
const SQL_CLAUSES: [&str; 28] = [
    "select",
    "from",
    "where",
    "group by",
    "order by",
    "having",
    "limit",
    "offset",
    "union",
    "union all",
    "except",
    "intersect",
    "insert into",
    "values",
    "update",
    "set",
    "delete from",
    "delete",
    "join",
    "inner join",
    "left join",
    "right join",
    "full join",
    "left outer join",
    "right outer join",
    "full outer join",
    "cross join",
    "returning",
];

fn needs_space(last: char, next: &str) -> bool {
    !matches!(last, '(' | '.' | ' ' | '\n' | '\t')
        && !matches!(next, ")" | "," | "." | ";")
        && !(next == "(" && (last.is_alphanumeric() || last == '_'))
}

fn new_line(out: &mut String, unit: &str, depth: usize) {
    out.truncate(out.trim_end_matches(' ').len());
    if !out.is_empty() {
        out.push('\n');
    }
    out.push_str(&unit.repeat(depth));
}

fn emit(out: &mut String, start: &mut bool, token: &str) {
    if !*start && out.chars().last().is_some_and(|c| needs_space(c, token)) {
        out.push(' ');
    }
    out.push_str(token);
    *start = false;
}

pub fn sql(text: &str, beautify: bool, unit: &str) -> String {
    let pattern = r#"--[^\n]*|/\*[\s\S]*?\*/|'(?:[^']|'')*'|"(?:[^"]|"")*"|`[^`]*`|\[[^\]]*\]|\d+(?:\.\d+)?|[\w@#$]+|<=|>=|<>|!=|\|\||::|\S"#;
    let tokens: Vec<&str> = all(pattern, text).into_iter().map(|t| t.1).collect();
    let is = |i: usize, word: &str| tokens.get(i).is_some_and(|t| t.eq_ignore_ascii_case(word));
    // A keyword next to "." or after AS is a name and keeps its case
    let word = |i: usize| {
        let token = tokens[i];
        let keyword = SQL_KEYWORDS
            .split(' ')
            .any(|k| k.eq_ignore_ascii_case(token));
        let name = (i > 0 && (tokens[i - 1] == "." || is(i - 1, "as"))) || is(i + 1, ".");
        if keyword && !name {
            token.to_ascii_uppercase()
        } else {
            token.to_string()
        }
    };
    let mut out = String::new();
    if !beautify {
        for (i, token) in tokens.iter().enumerate() {
            // Optimizer hints and MySQL executable comments are part of the statement
            let comment = token.starts_with("--")
                || (token.starts_with("/*")
                    && !token.starts_with("/*+")
                    && !token.starts_with("/*!"));
            if !comment {
                let mut start = out.is_empty();
                emit(&mut out, &mut start, &word(i));
            }
        }
        return out;
    }

    let mut depth = 0usize;
    let mut levels: Vec<bool> = Vec::new();
    let mut start = true;
    let mut i = 0;
    while i < tokens.len() {
        let token = tokens[i];
        // The longest clause starting here, e.g. "left outer join"
        let clause = SQL_CLAUSES
            .iter()
            .chain(&["with"])
            .filter(|c| c.split(' ').enumerate().all(|(n, w)| is(i + n, w)))
            .max_by_key(|c| c.split(' ').count());
        if let Some(clause) = clause {
            new_line(&mut out, unit, depth);
            start = true;
            emit(&mut out, &mut start, &clause.to_ascii_uppercase());
            i += clause.split(' ').count();
            continue;
        }
        let outer = levels.last().is_none_or(|sub| *sub);
        if token.starts_with("--") {
            emit(&mut out, &mut start, token);
            new_line(&mut out, unit, depth + 1);
            start = true;
        } else if is(i, "and") || is(i, "or") {
            new_line(&mut out, unit, depth + 1);
            start = true;
            emit(&mut out, &mut start, &token.to_ascii_uppercase());
        } else if token == "(" {
            let sub = is(i + 1, "select");
            emit(&mut out, &mut start, token);
            levels.push(sub);
            depth += usize::from(sub);
        } else if token == ")" {
            if levels.pop() == Some(true) {
                depth = depth.saturating_sub(1);
                new_line(&mut out, unit, depth);
            }
            out.push(')');
            start = false;
        } else if token == "," {
            out.push(',');
            if outer {
                new_line(&mut out, unit, depth + 1);
                start = true;
            } else {
                out.push(' ');
                start = false;
            }
        } else if token == ";" {
            out.push_str(";\n");
            depth = 0;
            levels.clear();
            start = true;
        } else {
            emit(&mut out, &mut start, &word(i));
        }
        i += 1;
    }
    while out.contains("\n\n\n") {
        out = out.replace("\n\n\n", "\n\n");
    }
    format!("{}\n", out.trim())
}

#[cfg(test)]
mod tests {
    use super::{check_html, css, html, sql};

    #[test]
    fn lays_out_html_css_and_sql() {
        assert_eq!(
            html("<div><a href='#'> x </a><br><pre> a\n b</pre></div>", "  "),
            "<div>\n  <a href='#'>x</a>\n  <br>\n  <pre> a\n b</pre>\n</div>\n"
        );
        assert!(check_html("<ul><li>a<li>b</ul>").is_ok());
        assert!(check_html("<div><span></div>").is_err());
        assert_eq!(
            css("a:hover{color:red;/* c */margin:0}", "  "),
            "a:hover {\n  color: red;\n  /* c */\n  margin: 0;\n}\n"
        );
        assert_eq!(
            sql("select a, b from t where x=1 and y in (1,2);", true, "  "),
            "SELECT a,\n  b\nFROM t\nWHERE x = 1\n  AND y IN(1, 2);\n"
        );
        assert_eq!(
            sql("select t.key -- c\nfrom t", false, "  "),
            "SELECT t.key FROM t"
        );
    }
}
