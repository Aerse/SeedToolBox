//! Arranges recognized pieces in rows and columns, and the clipboard forms of a table.

use crate::ocrlayout::{Piece, merge_lines, words_to_cell};

struct Cell {
    left: f32,
    right: f32,
    text: String,
}

/// Splits each line into cells at wide gaps, then lines the cells up into columns by overlap.
pub fn table(pieces: Vec<Piece>) -> Vec<Vec<String>> {
    let rows: Vec<Vec<Cell>> = merge_lines(pieces)
        .into_iter()
        .map(|line| {
            let height = line.iter().map(|p| p.h).fold(0., f32::max);
            line.chunk_by(|a, b| b.x - (a.x + a.w) <= height * 1.2)
                .map(|words| Cell {
                    left: words[0].x,
                    right: words.iter().map(|p| p.x + p.w).fold(0., f32::max),
                    text: words_to_cell(words, height),
                })
                .collect()
        })
        .collect();
    if rows.is_empty() {
        return Vec::new();
    }
    let overlap = |a: (f32, f32), b: (f32, f32)| a.1.min(b.1) - a.0.max(b.0) > 0.;
    // A title spanning the whole table would join every column, so single cells don't shape them.
    let several = rows.iter().any(|r| r.len() > 1);
    let mut cells: Vec<(f32, f32)> = rows
        .iter()
        .filter(|r| !several || r.len() > 1)
        .flatten()
        .map(|c| (c.left, c.right))
        .collect();
    cells.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut columns: Vec<(f32, f32)> = Vec::new();
    for cell in cells {
        match columns.iter_mut().find(|c| overlap(**c, cell)) {
            Some(c) => *c = (c.0.min(cell.0), c.1.max(cell.1)),
            None => columns.push(cell),
        }
    }
    columns.sort_by(|a, b| a.0.total_cmp(&b.0));
    columns.dedup_by(|next, kept| {
        let joined = next.0 < kept.1;
        if joined {
            kept.1 = kept.1.max(next.1);
        }
        joined
    });
    rows.iter()
        .map(|row| {
            let mut values = vec![String::new(); columns.len()];
            for cell in row {
                let middle = (cell.left + cell.right) / 2.;
                let index = columns
                    .iter()
                    .position(|c| middle >= c.0 && middle <= c.1)
                    .or_else(|| {
                        columns
                            .iter()
                            .position(|&c| overlap(c, (cell.left, cell.right)))
                    })
                    .or_else(|| columns.iter().rposition(|c| c.0 <= cell.left))
                    .unwrap_or(0);
                if !values[index].is_empty() {
                    values[index].push(' ');
                }
                values[index].push_str(&cell.text);
            }
            values
        })
        .collect()
}

/// Tab-separated text, which Excel pastes into cells.
pub fn to_tsv(rows: &[Vec<String>]) -> String {
    rows.iter()
        .map(|r| {
            r.iter()
                .map(|c| c.replace('\t', " "))
                .collect::<Vec<_>>()
                .join("\t")
        })
        .collect::<Vec<_>>()
        .join("\r\n")
}

/// An HTML table for tab-separated text, which Word and Excel paste with borders.
pub fn to_html(tsv: &str) -> String {
    let escape = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    };
    let mut html = String::from("<table border=\"1\" style=\"border-collapse:collapse\">");
    for line in tsv.lines().filter(|l| !l.is_empty()) {
        html.push_str("<tr>");
        for cell in line.split('\t') {
            html.push_str(&format!("<td>{}</td>", escape(cell)));
        }
        html.push_str("</tr>");
    }
    html.push_str("</table>");
    cf_html(&html)
}

/// Wraps a fragment in the "HTML Format" clipboard header; the offsets are in bytes.
fn cf_html(fragment: &str) -> String {
    const HEADER: usize = 105;
    const BEFORE: &str = "<html><body><!--StartFragment-->";
    const AFTER: &str = "<!--EndFragment--></body></html>";
    let start = HEADER + BEFORE.len();
    let end = start + fragment.len();
    format!(
        "Version:0.9\r\nStartHTML:{HEADER:010}\r\nEndHTML:{:010}\r\nStartFragment:{start:010}\r\nEndFragment:{end:010}\r\n{BEFORE}{fragment}{AFTER}",
        end + AFTER.len()
    )
}

#[cfg(test)]
mod tests {
    use crate::ocrlayout::Piece;

    #[test]
    fn columns_and_forms() {
        let piece = |x: f32, y: f32, w: f32, text: &str| {
            let text = text.to_string();
            Piece {
                x,
                y,
                w,
                h: 20.,
                text,
            }
        };
        let rows = super::table(vec![
            piece(0., 0., 300., "Title across"),
            piece(0., 30., 40., "name"),
            piece(200., 30., 40., "price"),
            piece(0., 60., 30., "a<b"),
            piece(205., 60., 20., "5"),
        ]);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1], ["name", "price"]);
        assert_eq!(rows[2], ["a<b", "5"]);
        let tsv = super::to_tsv(&rows);
        assert!(tsv.ends_with("a<b\t5"));
        let html = super::to_html(&tsv);
        assert!(html.contains("<td>a&lt;b</td><td>5</td>"));
        let offset = |key: &str| {
            let at = html.find(key).unwrap() + key.len();
            html[at..at + 10].parse::<usize>().unwrap()
        };
        assert!(html[offset("StartHTML:")..].starts_with("<html>"));
        assert_eq!(offset("EndHTML:"), html.len());
        assert!(html[offset("StartFragment:")..offset("EndFragment:")].starts_with("<table"));
        assert!(html[..offset("EndFragment:")].ends_with("</table>"));
    }
}
