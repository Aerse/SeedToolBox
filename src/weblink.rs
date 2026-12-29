//! Finding web addresses in terminal text.

/// The http(s) address covering character `at` of a line: the range of characters it spans.
pub fn find(line: &[char], at: usize) -> Option<std::ops::Range<usize>> {
    let allowed = |c: &char| c.is_ascii_graphic() && !"\"'<>`{}|\\^".contains(*c);
    let starts = |i: usize| {
        ["http://", "https://"].iter().any(|scheme| {
            line.get(i..i + scheme.len()).is_some_and(|head| {
                head.iter()
                    .zip(scheme.chars())
                    .all(|(a, b)| a.eq_ignore_ascii_case(&b))
            })
        })
    };
    let mut i = 0;
    while i <= at && i < line.len() {
        if !starts(i) {
            i += 1;
            continue;
        }
        let run = i + line[i..].iter().take_while(|c| allowed(c)).count();
        let mut end = run;
        // Punctuation closing a sentence, or a bracket opened outside the address.
        while end > i {
            let last = line[end - 1];
            let unmatched = |open: char| {
                let count = |x: char| line[i..end].iter().filter(|&&c| c == x).count();
                count(last) > count(open)
            };
            if ".,;:!?".contains(last)
                || (last == ')' && unmatched('('))
                || (last == ']' && unmatched('['))
            {
                end -= 1;
            } else {
                break;
            }
        }
        if at < end {
            return Some(i..end);
        }
        i = run;
    }
    None
}

/// Only web addresses are opened; a program can put any URI behind a link.
pub fn safe(uri: &str) -> bool {
    let lower = uri.to_ascii_lowercase();
    (lower.starts_with("http://") || lower.starts_with("https://"))
        && uri.chars().all(|c| !c.is_control() && c != '"')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(line: &str, at: usize) -> Option<String> {
        let chars: Vec<char> = line.chars().collect();
        find(&chars, at).map(|r| chars[r].iter().collect())
    }

    #[test]
    fn finds_addresses() {
        let line = "见 (https://a.cn/x_(1)?q=2). 或 HTTP://b.cn/，好";
        assert_eq!(found(line, 5).as_deref(), Some("https://a.cn/x_(1)?q=2"));
        assert_eq!(found(line, 0), None);
        assert_eq!(found(line, 32).as_deref(), Some("HTTP://b.cn/"));
        assert!(safe("https://a.cn") && !safe("file:///c:/x") && !safe("javascript:1"));
    }
}
