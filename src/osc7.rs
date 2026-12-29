//! The working directory shells report with OSC 7, which the terminal library ignores.

const START: &[u8] = b"\x1b]7;";
const LIMIT: usize = 4096;

/// Makes bash and zsh report their directory before each prompt.
pub const SHELL_INTEGRATION: &str = " if [ -n \"$ZSH_VERSION\" ]; then __stb_cwd(){ printf '\\033]7;file://%s%s\\007' \"$HOST\" \"$PWD\"; }; precmd_functions+=(__stb_cwd); else PROMPT_COMMAND='printf \"\\033]7;file://%s%s\\007\" \"$HOSTNAME\" \"$PWD\"'\"${PROMPT_COMMAND:+;$PROMPT_COMMAND}\"; fi\r";

/// Finds reports in a stream that may split them anywhere.
#[derive(Default)]
pub struct Scanner {
    /// How much of `START` has matched.
    matched: usize,
    url: Vec<u8>,
    pub directory: Option<String>,
}

impl Scanner {
    pub fn feed(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            if self.matched < START.len() {
                self.matched = match byte {
                    b if b == START[self.matched] => self.matched + 1,
                    0x1b => 1,
                    _ => 0,
                };
            } else if byte == 0x07 || byte == 0x1b {
                if let Some(directory) = parse(&self.url) {
                    self.directory = Some(directory);
                }
                self.url.clear();
                self.matched = usize::from(byte == 0x1b);
            } else if self.url.len() < LIMIT {
                self.url.push(byte);
            } else {
                self.url.clear();
                self.matched = 0;
            }
        }
    }
}

/// The path of `file://host/path`, percent-decoded. "/C:/x" loses its leading slash.
fn parse(url: &[u8]) -> Option<String> {
    let rest = url.strip_prefix(b"file://")?;
    let path = &rest[rest.iter().position(|&b| b == b'/')?..];
    let mut out = Vec::with_capacity(path.len());
    let mut at = 0;
    while at < path.len() {
        let hex = (path.get(at + 1..at + 3))
            .filter(|h| path[at] == b'%' && h.iter().all(u8::is_ascii_hexdigit))
            .and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        out.push(hex.unwrap_or(path[at]));
        at += if hex.is_some() { 3 } else { 1 };
    }
    let text = String::from_utf8(out).ok()?;
    let windows = text.len() > 2 && text.as_bytes()[2] == b':';
    Some(if windows { text[1..].to_string() } else { text })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_reports_split_anywhere() {
        let data = b"x\x1b]7;file://box/home/a%20b\x07y\x1b]7;file://pc/C:/w\x1b\\";
        for cut in 0..data.len() {
            let mut scanner = Scanner::default();
            scanner.feed(&data[..cut]);
            scanner.feed(&data[cut..]);
            assert_eq!(scanner.directory.as_deref(), Some("C:/w"), "cut {cut}");
        }
        let mut scanner = Scanner::default();
        scanner.feed(&data[..34]);
        assert_eq!(scanner.directory.as_deref(), Some("/home/a b"));
    }
}
