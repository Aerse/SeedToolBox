//! Line and word differences between two texts, and the unified patch.

use std::collections::HashMap;

const MAX_CELLS: u64 = 40_000_000;
/// Above this many diff lines word highlights are skipped.
const LARGE: usize = 5000;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Same,
    Removed,
    Added,
}

#[derive(Clone, Copy, Debug)]
pub struct Line {
    pub kind: Kind,
    /// 1-based line numbers, 0 when the line is not on that side.
    pub left: usize,
    pub right: usize,
}

#[derive(Default, Clone, Copy)]
pub struct Options {
    pub trim: bool,
    pub ignore_case: bool,
}

pub struct Diff {
    pub a: Vec<String>,
    pub b: Vec<String>,
    pub lines: Vec<Line>,
    /// Pieces of changed lines that pair with a line on the other side.
    pub segments: HashMap<usize, Vec<(String, bool)>>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Row {
    /// Hidden unchanged lines.
    Gap,
    Unified(usize),
    Side(Option<usize>, Option<usize>),
}

fn split(text: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    text.split('\n').map(String::from).collect()
}

/// Longest common subsequence after trimming the shared head and tail.
/// `None` when the differing part is too large.
fn script<T: PartialEq>(a: &[T], b: &[T]) -> Option<Vec<Line>> {
    let line = |kind, left, right| Line { kind, left, right };
    let start = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let tail = a[start..]
        .iter()
        .rev()
        .zip(b[start..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (ma, mb) = (&a[start..a.len() - tail], &b[start..b.len() - tail]);
    let (n, m) = (ma.len(), mb.len());
    if (n as u64 + 1) * (m as u64 + 1) > MAX_CELLS {
        return None;
    }
    let width = m + 1;
    let mut lcs = vec![0u32; (n + 1) * width];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i * width + j] = if ma[i] == mb[j] {
                lcs[(i + 1) * width + j + 1] + 1
            } else {
                lcs[(i + 1) * width + j].max(lcs[i * width + j + 1])
            };
        }
    }
    let mut out: Vec<Line> = (1..=start).map(|k| line(Kind::Same, k, k)).collect();
    let (mut x, mut y) = (0, 0);
    while x < n || y < m {
        if x < n && y < m && ma[x] == mb[y] {
            out.push(line(Kind::Same, start + x + 1, start + y + 1));
            x += 1;
            y += 1;
        } else if x < n && (y == m || lcs[(x + 1) * width + y] >= lcs[x * width + y + 1]) {
            out.push(line(Kind::Removed, start + x + 1, 0));
            x += 1;
        } else {
            out.push(line(Kind::Added, 0, start + y + 1));
            y += 1;
        }
    }
    let (ea, eb) = (a.len() - tail, b.len() - tail);
    out.extend((1..=tail).map(|k| line(Kind::Same, ea + k, eb + k)));
    Some(out)
}

/// Words, runs of spaces, and single other characters.
fn tokens(text: &str) -> Vec<&str> {
    let class = |c: char| {
        if c.is_alphanumeric() || c == '_' {
            1
        } else if c.is_whitespace() {
            2
        } else {
            0
        }
    };
    let mut out = Vec::new();
    let mut start = 0;
    let mut previous = None;
    for (i, c) in text.char_indices() {
        let now = class(c);
        if previous.is_some_and(|p| p != now || now == 0) {
            out.push(&text[start..i]);
            start = i;
        }
        previous = Some(now);
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

fn push(list: &mut Vec<(String, bool)>, text: &str, changed: bool) {
    match list.last_mut() {
        Some(last) if last.1 == changed => last.0.push_str(text),
        _ => list.push((text.to_string(), changed)),
    }
}

impl Diff {
    pub fn new(left: &str, right: &str, options: Options) -> Result<Self, &'static str> {
        let (a, b) = (split(left), split(right));
        let key = |s: &String| {
            let s = if options.trim { s.trim() } else { s };
            if options.ignore_case {
                s.to_lowercase()
            } else {
                s.to_string()
            }
        };
        let ka: Vec<String> = a.iter().map(key).collect();
        let kb: Vec<String> = b.iter().map(key).collect();
        let lines = script(&ka, &kb).ok_or("差异部分太大（超过约 6000×6000 行），无法比较")?;
        let mut diff = Self {
            a,
            b,
            lines,
            segments: HashMap::new(),
        };
        if diff.lines.len() <= LARGE {
            diff.pair_words();
        }
        Ok(diff)
    }

    pub fn text(&self, index: usize) -> &str {
        let line = self.lines[index];
        match line.kind {
            Kind::Removed => &self.a[line.left - 1],
            _ => &self.b[line.right - 1],
        }
    }

    fn end_of(&self, mut i: usize, kind: Kind) -> usize {
        while self.lines.get(i).is_some_and(|l| l.kind == kind) {
            i += 1;
        }
        i
    }

    /// Pairs the removed and added lines of each change block in order.
    fn pair_words(&mut self) {
        let mut segments = HashMap::new();
        let mut i = 0;
        while i < self.lines.len() {
            if self.lines[i].kind != Kind::Removed {
                i += 1;
                continue;
            }
            let removed = i;
            let added = self.end_of(removed, Kind::Removed);
            i = self.end_of(added, Kind::Added);
            for k in 0..(added - removed).min(i - added) {
                let (a, b) = (self.text(removed + k), self.text(added + k));
                let (ta, tb) = (tokens(a), tokens(b));
                if ta.len() as u64 * tb.len() as u64 > 250_000 {
                    continue;
                }
                let Some(words) = script(&ta, &tb) else {
                    continue;
                };
                // Lines with little in common read better as whole-line changes.
                let same: usize = words
                    .iter()
                    .filter(|w| w.kind == Kind::Same)
                    .map(|w| tb[w.right - 1].len())
                    .sum();
                if same * 3 < a.len().max(b.len()) {
                    continue;
                }
                let (mut old, mut new) = (Vec::new(), Vec::new());
                for w in words {
                    if w.kind != Kind::Added {
                        push(&mut old, ta[w.left - 1], w.kind == Kind::Removed);
                    }
                    if w.kind != Kind::Removed {
                        push(&mut new, tb[w.right - 1], w.kind == Kind::Added);
                    }
                }
                segments.insert(removed + k, old);
                segments.insert(added + k, new);
            }
        }
        self.segments = segments;
    }

    pub fn count(&self, kind: Kind) -> usize {
        self.lines.iter().filter(|l| l.kind == kind).count()
    }

    /// The rows to show, and the row each change block starts at.
    pub fn rows(&self, side: bool, only_changes: bool) -> (Vec<Row>, Vec<usize>) {
        let changed = |i: usize| self.lines.get(i).is_some_and(|l| l.kind != Kind::Same);
        let (mut rows, mut changes) = (Vec::new(), Vec::new());
        let mut i = 0;
        while i < self.lines.len() {
            if !changed(i) {
                let near = (i > 0 && changed(i - 1)) || changed(i + 1);
                if only_changes && !near {
                    if rows.last() != Some(&Row::Gap) {
                        rows.push(Row::Gap);
                    }
                } else if side {
                    rows.push(Row::Side(Some(i), Some(i)));
                } else {
                    rows.push(Row::Unified(i));
                }
                i += 1;
                continue;
            }
            changes.push(rows.len());
            let start = i;
            while changed(i) {
                i += 1;
            }
            if !side {
                rows.extend((start..i).map(Row::Unified));
                continue;
            }
            // Removed on the left, added on the right, padded to the same height.
            let of = |kind| (start..i).filter(move |&k| self.lines[k].kind == kind);
            let removed: Vec<usize> = of(Kind::Removed).collect();
            let added: Vec<usize> = of(Kind::Added).collect();
            for k in 0..removed.len().max(added.len()) {
                rows.push(Row::Side(removed.get(k).copied(), added.get(k).copied()));
            }
        }
        (rows, changes)
    }

    /// A unified diff with three lines of context; empty when nothing differs.
    pub fn patch(&self) -> String {
        const CONTEXT: usize = 3;
        let lines = &self.lines;
        let same = |i: usize| lines[i].kind == Kind::Same;
        if self.lines.iter().all(|l| l.kind == Kind::Same) {
            return String::new();
        }
        let mut out = String::from("--- a\n+++ b\n");
        let mut i = 0;
        while i < lines.len() {
            if same(i) {
                i += 1;
                continue;
            }
            let start = i.saturating_sub(CONTEXT);
            let mut end = i;
            // Grow the hunk while the next change is close enough.
            loop {
                while end < lines.len() && !same(end) {
                    end += 1;
                }
                let mut gap = end;
                while gap < lines.len() && same(gap) && gap - end < 2 * CONTEXT {
                    gap += 1;
                }
                if gap < lines.len() && !same(gap) {
                    end = gap;
                    continue;
                }
                end = lines.len().min(end + CONTEXT);
                break;
            }
            let hunk = &lines[start..end];
            // An empty side is numbered by the line before the hunk.
            let range = |number: fn(&Line) -> usize| {
                let count = hunk.iter().filter(|l| number(l) > 0).count();
                let first = hunk.iter().map(number).find(|&n| n > 0);
                let first =
                    first.unwrap_or_else(|| lines[..start].iter().map(number).max().unwrap_or(0));
                if count == 1 {
                    first.to_string()
                } else {
                    format!("{first},{count}")
                }
            };
            let (old, new) = (range(|l| l.left), range(|l| l.right));
            out.push_str(&format!("@@ -{old} +{new} @@\n"));
            for k in start..end {
                out.push(match lines[k].kind {
                    Kind::Same => ' ',
                    Kind::Removed => '-',
                    Kind::Added => '+',
                });
                // Context is printed as the left text has it.
                let text = match lines[k].kind {
                    Kind::Added => &self.b[lines[k].right - 1],
                    _ => &self.a[lines[k].left - 1],
                };
                out.push_str(text);
                out.push('\n');
            }
            i = end;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diff(a: &str, b: &str) -> Diff {
        Diff::new(a, b, Options::default()).unwrap()
    }

    #[test]
    fn finds_changes_and_writes_a_patch() {
        let d = diff("a\nb\nc\nlet x = 1;\ne", "a\nb\nc\nlet x = 2;\ne\nf");
        assert_eq!((d.count(Kind::Removed), d.count(Kind::Added)), (1, 2));
        assert_eq!(
            d.patch(),
            "--- a\n+++ b\n@@ -1,5 +1,6 @@\n a\n b\n c\n-let x = 1;\n+let x = 2;\n e\n+f\n"
        );
        let changed: Vec<&str> = d.segments[&3]
            .iter()
            .filter(|s| s.1)
            .map(|s| s.0.as_str())
            .collect();
        assert_eq!(changed, ["1"]);
        assert_eq!(diff("", "x").patch(), "--- a\n+++ b\n@@ -0,0 +1 @@\n+x\n");
    }

    #[test]
    fn options_and_rows() {
        let options = Options {
            trim: true,
            ignore_case: true,
        };
        let d = Diff::new("  Abc\r\n", "abc\n", options).unwrap();
        assert_eq!(d.patch(), "");
        let d = diff("1\n2\n3\n4\n5", "1\n2\n3\n4\nx\ny");
        let (rows, changes) = d.rows(true, true);
        assert_eq!(rows[0], Row::Gap);
        assert_eq!(rows.len(), 4);
        assert_eq!(changes, [2]);
        assert_eq!(rows[3], Row::Side(None, Some(6)));
        assert_eq!(d.rows(false, false).0.len(), 7);
    }

    #[test]
    fn splits_words() {
        assert_eq!(
            tokens("ab_1  +=中 文"),
            ["ab_1", "  ", "+", "=", "中", " ", "文"]
        );
    }
}
