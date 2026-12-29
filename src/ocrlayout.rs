//! Lays recognized pieces out again as lines of text.

/// A recognized word or line and its box in image pixels.
#[derive(Clone, Debug)]
pub struct Piece {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub text: String,
}

/// Text with CRLF line endings; indentation and visible gaps become spaces.
pub fn layout(pieces: Vec<Piece>) -> String {
    let lines = merge_lines(pieces);
    let Some(left) = lines.iter().map(|l| l[0].x).reduce(f32::min) else {
        return String::new();
    };
    // Indentation is measured from the leftmost line, in average character widths.
    let char_width = lines
        .iter()
        .map(|l| {
            let chars: usize = l.iter().map(|p| p.text.chars().count()).sum();
            l.iter().map(|p| p.w).sum::<f32>() / chars.max(1) as f32
        })
        .sum::<f32>()
        / lines.len() as f32;
    let rows: Vec<String> = lines
        .iter()
        .map(|line| {
            // Word boxes are tight and vary with the letters, so compare gaps to the tallest.
            let height = line.iter().map(|p| p.h).fold(0., f32::max);
            let indent = ((line[0].x - left) / char_width).round() as usize;
            let mut row = " ".repeat(if indent >= 2 { indent } else { 0 });
            row.push_str(&join(line, height));
            half_width(row)
        })
        .collect();
    rows.join("\r\n")
}

fn join(words: &[Piece], height: f32) -> String {
    let mut row = String::new();
    let mut previous: Option<&Piece> = None;
    for piece in words {
        if let Some(p) = previous {
            // Windows splits at punctuation and between Chinese characters.
            let cjk = p.text.chars().last().is_some_and(is_cjk)
                || piece.text.chars().next().is_some_and(is_cjk);
            if piece.x - (p.x + p.w) > height * if cjk { 0.6 } else { 0.2 } {
                row.push(' ');
            }
        }
        row.push_str(piece.text.trim());
        previous = Some(piece);
    }
    row
}

/// The text of the words making up one table cell.
pub fn words_to_cell(words: &[Piece], height: f32) -> String {
    half_width(join(words, height))
}

/// Engines split a line at wide gaps; pieces sharing most of their height are put back together.
pub fn merge_lines(mut pieces: Vec<Piece>) -> Vec<Vec<Piece>> {
    pieces.retain(|p| !p.text.trim().is_empty());
    pieces.sort_by(|a, b| a.y.total_cmp(&b.y));
    let mut rows: Vec<(f32, f32, Vec<Piece>)> = Vec::new();
    for piece in pieces {
        let (top, bottom) = (piece.y, piece.y + piece.h);
        let row = rows
            .iter_mut()
            .find(|r| r.1.min(bottom) - r.0.max(top) > 0.5 * (r.1 - r.0).min(bottom - top));
        match row {
            Some(r) => {
                r.0 = r.0.min(top);
                r.1 = r.1.max(bottom);
                r.2.push(piece);
            }
            None => rows.push((top, bottom, vec![piece])),
        }
    }
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    rows.into_iter()
        .map(|(_, _, mut words)| {
            words.sort_by(|a, b| a.x.total_cmp(&b.x));
            words
        })
        .collect()
}

/// The Chinese model writes full-width punctuation even in English or code; lines without
/// Chinese get ASCII punctuation back.
fn half_width(line: String) -> String {
    let punctuation = |c| matches!(c, '\u{3000}'..='\u{303F}' | '\u{FF00}'..='\u{FFEF}');
    if line.chars().any(|c| is_cjk(c) && !punctuation(c)) {
        return line;
    }
    line.chars()
        .map(|c| match c {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            '\u{3000}' => ' ',
            '、' | '。' | '·' => '.',
            '“' | '”' => '"',
            '‘' | '’' => '\'',
            _ => c,
        })
        .collect()
}

fn is_cjk(c: char) -> bool {
    matches!(c, '\u{2E80}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}' | '\u{FF00}'..='\u{FFEF}' | '\u{AC00}'..='\u{D7AF}')
}

#[cfg(test)]
mod tests {
    use super::{Piece, layout};

    fn piece(x: f32, y: f32, w: f32, text: &str) -> Piece {
        let text = text.to_string();
        Piece {
            x,
            y,
            w,
            h: 20.,
            text,
        }
    }

    #[test]
    fn lines_indent_and_punctuation() {
        let pieces = vec![
            piece(40., 30., 30., "ret（1）"),
            piece(0., 0., 20., "fn"),
            piece(30., 1., 30., "main"),
        ];
        assert_eq!(layout(pieces), "fn main\r\n      ret(1)");
    }

    #[test]
    fn chinese_keeps_full_width_and_joins() {
        let pieces = vec![piece(0., 0., 20., "你"), piece(22., 0., 40., "好，")];
        assert_eq!(layout(pieces), "你好，");
    }
}
