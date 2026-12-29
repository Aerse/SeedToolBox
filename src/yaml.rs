//! YAML as a tree that keeps scalar styles, and the block/flow writer for it.

use yaml_rust2::parser::{Event, Parser, Tag};
use yaml_rust2::scanner::TScalarStyle;

const DEPTH_LIMIT: usize = 128;

#[derive(Clone)]
pub enum Kind {
    Scalar(String, TScalarStyle),
    Seq(Vec<Node>),
    Map(Vec<(Node, Node)>),
    Alias(usize),
}

#[derive(Clone)]
pub struct Node {
    pub anchor: usize,
    pub tag: Option<String>,
    pub kind: Kind,
}

type Events<'a> = Parser<std::str::Chars<'a>>;

fn next(parser: &mut Events) -> Result<Event, String> {
    parser.next_token().map(|(event, _)| event).map_err(|e| {
        let mark = e.marker();
        format!(
            "YAML 错误（第 {} 行，第 {} 列）：{}",
            mark.line(),
            mark.col() + 1,
            e.info()
        )
    })
}

fn tag_text(tag: Option<Tag>) -> Option<String> {
    tag.map(|t| match t.handle.as_str() {
        "tag:yaml.org,2002:" => format!("!!{}", t.suffix),
        "" => format!("!<{}>", t.suffix),
        handle => format!("{handle}{}", t.suffix),
    })
}

fn node(parser: &mut Events, event: Event, depth: usize) -> Result<Node, String> {
    if depth > DEPTH_LIMIT {
        return Err("YAML 嵌套层数过多".into());
    }
    Ok(match event {
        Event::Alias(id) => Node {
            anchor: 0,
            tag: None,
            kind: Kind::Alias(id),
        },
        Event::Scalar(value, style, anchor, tag) => Node {
            anchor,
            tag: tag_text(tag),
            kind: Kind::Scalar(value, style),
        },
        Event::SequenceStart(anchor, tag) => {
            let mut items = Vec::new();
            loop {
                match next(parser)? {
                    Event::SequenceEnd => break,
                    event => items.push(node(parser, event, depth + 1)?),
                }
            }
            Node {
                anchor,
                tag: tag_text(tag),
                kind: Kind::Seq(items),
            }
        }
        Event::MappingStart(anchor, tag) => {
            let mut pairs = Vec::new();
            loop {
                let key = match next(parser)? {
                    Event::MappingEnd => break,
                    event => node(parser, event, depth + 1)?,
                };
                let event = next(parser)?;
                pairs.push((key, node(parser, event, depth + 1)?));
            }
            Node {
                anchor,
                tag: tag_text(tag),
                kind: Kind::Map(pairs),
            }
        }
        _ => return Err("YAML 结构不完整".into()),
    })
}

/// Every document in the stream.
pub fn parse(text: &str) -> Result<Vec<Node>, String> {
    let mut parser = Parser::new_from_str(text);
    let mut documents = Vec::new();
    loop {
        match next(&mut parser)? {
            Event::StreamEnd => return Ok(documents),
            Event::StreamStart | Event::DocumentStart | Event::DocumentEnd | Event::Nothing => {}
            event => documents.push(node(&mut parser, event, 0)?),
        }
    }
}

/// A `#` comment outside quotes; the writer loses these.
pub fn has_comments(text: &str) -> bool {
    text.lines().any(|line| {
        let mut quote = None;
        let mut space = true;
        for c in line.chars() {
            match quote {
                Some(q) if c == q => quote = None,
                Some(_) => {}
                None if c == '#' && space => return true,
                None if (c == '"' || c == '\'') && space => quote = Some(c),
                None => {}
            }
            space = c == ' ' || c == '\t' || c == '[' || c == '{';
        }
        false
    })
}

pub fn double_quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn inline_scalar(value: &str, style: TScalarStyle, flow: bool) -> String {
    let multiline = value.contains(['\n', '\r']);
    match style {
        TScalarStyle::Plain
            if !multiline && !(flow && value.contains([',', '[', ']', '{', '}'])) =>
        {
            value.to_string()
        }
        TScalarStyle::SingleQuoted if !multiline => format!("'{}'", value.replace('\'', "''")),
        _ => double_quoted(value),
    }
}

/// `&a1 !!str `, whatever the node carries, without the trailing space.
fn properties(node: &Node) -> String {
    let anchor = (node.anchor > 0).then(|| format!("&a{}", node.anchor));
    let parts: Vec<String> = anchor.into_iter().chain(node.tag.clone()).collect();
    parts.join(" ")
}

fn join(a: &str, b: &str) -> String {
    match (a.is_empty(), b.is_empty()) {
        (false, false) => format!("{a} {b}"),
        (true, _) => b.to_string(),
        (_, true) => a.to_string(),
    }
}

/// The node on one line.
pub fn flow(node: &Node) -> String {
    let body = match &node.kind {
        Kind::Alias(id) => format!("*a{id}"),
        Kind::Scalar(value, style) => inline_scalar(value, *style, true),
        Kind::Seq(items) => {
            let items: Vec<String> = items.iter().map(flow).collect();
            format!("[{}]", items.join(", "))
        }
        Kind::Map(pairs) => {
            let pairs: Vec<String> = pairs
                .iter()
                .map(|(k, v)| format!("{}: {}", flow(k), flow(v)))
                .collect();
            format!("{{{}}}", pairs.join(", "))
        }
    };
    join(&properties(node), &body)
}

/// Writes `node` after `head` (`key:` or `-`, empty at the top) with its
/// children `indent` spaces in.
fn block(node: &Node, head: &str, indent: usize, step: usize, out: &mut String) {
    let pad = " ".repeat(indent);
    let head_pad = " ".repeat(indent.saturating_sub(step));
    let start = join(head, &properties(node));
    let opening = |out: &mut String| {
        if !start.is_empty() {
            out.push_str(&format!("{head_pad}{start}\n"));
        }
    };
    match &node.kind {
        Kind::Seq(items) if !items.is_empty() => {
            opening(out);
            for item in items {
                block(item, "-", indent + step, step, out);
            }
        }
        Kind::Map(pairs) if !pairs.is_empty() => {
            opening(out);
            for (key, value) in pairs {
                let key_text = flow(key);
                // An alias key needs a space before the colon
                let colon = if matches!(key.kind, Kind::Alias(_)) {
                    " :"
                } else {
                    ":"
                };
                block(
                    value,
                    &format!("{key_text}{colon}"),
                    indent + step,
                    step,
                    out,
                );
            }
        }
        Kind::Scalar(value, TScalarStyle::Literal | TScalarStyle::Folded)
            if !value.trim_matches('\n').is_empty() && !value.contains('\r') =>
        {
            let body = value.trim_end_matches('\n');
            let chomp = match value.len() - body.len() {
                0 => "-",
                1 => "",
                _ => "+",
            };
            // Leading blanks would be taken for indentation without the digit
            let digit = if body.starts_with([' ', '\n']) {
                step.to_string()
            } else {
                String::new()
            };
            out.push_str(&format!(
                "{head_pad}{}\n",
                join(&start, &format!("|{digit}{chomp}"))
            ));
            let inner = if indent == 0 {
                " ".repeat(step)
            } else {
                pad.clone()
            };
            for line in body.split('\n') {
                if line.is_empty() {
                    out.push('\n');
                } else {
                    out.push_str(&format!("{inner}{line}\n"));
                }
            }
            for _ in 1..value.len() - body.len() {
                out.push('\n');
            }
        }
        _ => {
            let bare = Node {
                anchor: 0,
                tag: None,
                kind: node.kind.clone(),
            };
            let text = flow(&bare);
            out.push_str(&format!("{head_pad}{}\n", join(&start, &text)));
        }
    }
}

/// Block style when `pretty`, one line per document otherwise.
pub fn write(documents: &[Node], pretty: bool, step: usize) -> String {
    let mut out = String::new();
    for (i, document) in documents.iter().enumerate() {
        if i > 0 {
            out.push_str("---\n");
        }
        if !pretty {
            out.push_str(&flow(document));
            out.push('\n');
            continue;
        }
        // Children of the top node start at column 0
        match &document.kind {
            Kind::Seq(items) if !items.is_empty() => {
                let top = properties(document);
                if !top.is_empty() {
                    out.push_str(&format!("--- {top}\n"));
                }
                for item in items {
                    block(item, "-", step, step, &mut out);
                }
            }
            Kind::Map(pairs) if !pairs.is_empty() => {
                let top = properties(document);
                if !top.is_empty() {
                    out.push_str(&format!("--- {top}\n"));
                }
                for (key, value) in pairs {
                    let colon = if matches!(key.kind, Kind::Alias(_)) {
                        " :"
                    } else {
                        ":"
                    };
                    block(
                        value,
                        &format!("{}{colon}", flow(key)),
                        step,
                        step,
                        &mut out,
                    );
                }
            }
            _ => block(document, "", 0, step, &mut out),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{flow, has_comments, parse, write};

    fn same(a: &str, b: &str) {
        let flat = |t: &str| parse(t).unwrap().iter().map(flow).collect::<Vec<_>>();
        assert_eq!(flat(a), flat(b), "{b}");
    }

    #[test]
    fn round_trips_both_styles() {
        let text = "a: 1\nb:\n  - x: 'y'\n    z: [1, 2]\n  - |\n    line one\n    line two\nc: &n {}\nd: *n\ne:\nf: \"q\\tq\"\n---\n- - 1\n  - 2\n";
        let documents = parse(text).unwrap();
        for pretty in [true, false] {
            same(text, &write(&documents, pretty, 2));
        }
        assert!(write(&documents, true, 2).contains("b:\n  -\n    x: 'y'\n"));
    }

    #[test]
    fn comments_and_errors() {
        assert!(has_comments("a: 1 # note"));
        assert!(!has_comments("a: \"# no\"\nb: x#y"));
        assert!(parse("a: [1,").err().unwrap().contains("第"));
    }
}
