//! Text encodings of the 编码转换 and Base64 tools, matching the old pages.

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};

pub const CHARSETS: [&str; 3] = ["UTF-8", "GBK", "UTF-16"];
pub const MODES: [&str; 8] = [
    "URL 编码",
    "Unicode (\\uXXXX)",
    "HTML 实体",
    "Hex",
    "HTML 命名实体",
    "Punycode（国际化域名）",
    "Quoted-Printable",
    "ROT13",
];
pub const BASES: [&str; 3] = ["Base64", "Base32", "Base58"];

/// Bytes of `text` in the chosen charset; characters GBK lacks become `?`.
pub fn bytes_of(text: &str, charset: usize) -> Vec<u8> {
    match charset {
        1 => {
            let mut out = Vec::new();
            for c in text.chars() {
                let mut buffer = [0; 4];
                let (bytes, _, failed) = encoding_rs::GBK.encode(c.encode_utf8(&mut buffer));
                if failed {
                    out.push(b'?');
                } else {
                    out.extend_from_slice(&bytes);
                }
            }
            out
        }
        2 => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
        _ => text.as_bytes().to_vec(),
    }
}

/// The text in `bytes`, or `None` when they are not valid in the charset.
pub fn strict_text(bytes: &[u8], charset: usize) -> Option<String> {
    let encoding = match charset {
        1 => encoding_rs::GBK,
        2 => encoding_rs::UTF_16LE,
        _ => encoding_rs::UTF_8,
    };
    encoding
        .decode_without_bom_handling_and_without_replacement(bytes)
        .map(|t| t.into_owned())
}

fn lossy_text(bytes: &[u8], charset: usize) -> String {
    let encoding = match charset {
        1 => encoding_rs::GBK,
        2 => encoding_rs::UTF_16LE,
        _ => encoding_rs::UTF_8,
    };
    encoding.decode_without_bom_handling(bytes).0.into_owned()
}

pub fn encode(mode: usize, text: &str, charset: usize, all: bool) -> Result<String, String> {
    Ok(match mode {
        0 => url_encode(text, charset, all),
        1 => text
            .encode_utf16()
            .map(|u| match char::from_u32(u32::from(u)) {
                Some(c) if !all && c.is_ascii() => c.to_string(),
                _ => format!("\\u{u:04x}"),
            })
            .collect(),
        2 if all => text
            .chars()
            .map(|c| format!("&#x{:X};", c as u32))
            .collect(),
        2 => text
            .chars()
            .map(|c| match c {
                '<' => "&lt;".into(),
                '>' => "&gt;".into(),
                '&' => "&amp;".into(),
                '"' => "&quot;".into(),
                '\'' => "&#39;".into(),
                c if c.is_ascii() => c.to_string(),
                c => format!("&#{};", c as u32),
            })
            .collect(),
        3 => hex_bytes(&bytes_of(text, charset)).join(" "),
        4 => text
            .chars()
            .map(|c| match entity_name(c) {
                Some(name) => format!("&{name};"),
                None if !c.is_ascii() || (all && c > ' ') => format!("&#{};", c as u32),
                None => c.to_string(),
            })
            .collect(),
        5 => each_host_part(text, |part| {
            if part.is_ascii() {
                Some(part.into())
            } else {
                idna::domain_to_ascii(part).ok()
            }
        })?,
        6 => quoted_encode(text, charset),
        _ => rot13(text),
    })
}

pub fn decode(mode: usize, text: &str, charset: usize) -> Result<String, String> {
    Ok(match mode {
        0 => url_decode(text, charset),
        1 => unescape(text),
        2 | 4 => html_decode(text),
        3 => hex_decode(text, charset)?,
        5 => each_host_part(text, |part| {
            if part.to_ascii_lowercase().contains("xn--") {
                let (text, result) = idna::domain_to_unicode(part);
                result.ok().map(|()| text)
            } else {
                Some(part.into())
            }
        })?,
        6 => quoted_decode(text, charset),
        _ => rot13(text),
    })
}

fn hex_bytes(bytes: &[u8]) -> Vec<String> {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

fn url_encode(text: &str, charset: usize, all: bool) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if !all && (c.is_ascii_alphanumeric() || "-._~".contains(c)) {
            out.push(c);
        } else {
            let mut buffer = [0; 4];
            for byte in bytes_of(c.encode_utf8(&mut buffer), charset) {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
    }
    out
}

fn hex_pair(bytes: &[u8]) -> Option<u8> {
    let digit = |b: u8| (b as char).to_digit(16);
    Some((digit(*bytes.first()?)? * 16 + digit(*bytes.get(1)?)?) as u8)
}

/// Decodes %XX runs as bytes of the chosen charset, so %C4%E3 works for GBK.
fn url_decode(text: &str, charset: usize) -> String {
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut run = Vec::new();
    let mut plain = 0;
    let mut i = 0;
    while i < bytes.len() {
        let escaped = (bytes[i] == b'%')
            .then(|| hex_pair(&bytes[i + 1..]))
            .flatten();
        match escaped {
            Some(byte) => {
                out.push_str(&text[plain..i].replace('+', " "));
                run.push(byte);
                i += 3;
                plain = i;
            }
            None => {
                if !run.is_empty() {
                    out.push_str(&lossy_text(&run, charset));
                    run.clear();
                }
                i += 1;
            }
        }
    }
    out.push_str(&lossy_text(&run, charset));
    out.push_str(&text[plain..].replace('+', " "));
    out
}

/// Code point of `\u{..}`, `\uXXXX`, `\xXX`, `&#x..;` or `&#..;` at the start, with its length.
fn escape_at(text: &str) -> Option<(u32, usize)> {
    let number = |start: usize, end: usize, radix: u32| {
        let digits = text.get(start..end)?;
        if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
            return None;
        }
        u32::from_str_radix(digits, radix).ok()
    };
    if text.starts_with("\\u{") {
        let close = text.find('}').filter(|&c| c <= 9)?;
        return Some((number(3, close, 16)?, close + 1));
    }
    if text.starts_with("\\u") {
        return Some((number(2, 6, 16)?, 6));
    }
    if text.starts_with("\\x") {
        return Some((number(2, 4, 16)?, 4));
    }
    let (start, radix) = match text.strip_prefix("&#") {
        Some(rest) if rest.starts_with('x') => (3, 16),
        Some(_) => (2, 10),
        None => return None,
    };
    let close = text.find(';').filter(|&c| c <= 12)?;
    Some((number(start, close, radix)?, close + 1))
}

fn unescape(text: &str) -> String {
    // Collected as UTF-16 so that surrogate pairs written as two escapes join up.
    let mut units: Vec<u16> = Vec::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if let Some((code, length)) = escape_at(rest) {
            if code <= 0xFFFF {
                units.push(code as u16);
                rest = &rest[length..];
                continue;
            }
            if let Some(c) = char::from_u32(code) {
                units.extend_from_slice(c.encode_utf16(&mut [0; 2]));
                rest = &rest[length..];
                continue;
            }
        }
        units.extend_from_slice(c.encode_utf16(&mut [0; 2]));
        rest = &rest[c.len_utf8()..];
    }
    String::from_utf16_lossy(&units)
}

const LATIN1: &str = "nbsp iexcl cent pound curren yen brvbar sect uml copy ordf laquo not shy reg macr deg plusmn sup2 sup3 acute micro para middot cedil sup1 ordm raquo frac14 frac12 frac34 iquest Agrave Aacute Acirc Atilde Auml Aring AElig Ccedil Egrave Eacute Ecirc Euml Igrave Iacute Icirc Iuml ETH Ntilde Ograve Oacute Ocirc Otilde Ouml times Oslash Ugrave Uacute Ucirc Uuml Yacute THORN szlig agrave aacute acirc atilde auml aring aelig ccedil egrave eacute ecirc euml igrave iacute icirc iuml eth ntilde ograve oacute ocirc otilde ouml divide oslash ugrave uacute ucirc uuml yacute thorn yuml";
const GREEK: &str = "Alpha Beta Gamma Delta Epsilon Zeta Eta Theta Iota Kappa Lambda Mu Nu Xi Omicron Pi Rho _ Sigma Tau Upsilon Phi Chi Psi Omega";
const OTHERS: &str = "34 quot 38 amp 60 lt 62 gt 39 apos 338 OElig 339 oelig 352 Scaron 353 scaron 376 Yuml 402 fnof 710 circ 732 tilde 962 sigmaf 8194 ensp 8195 emsp 8201 thinsp 8204 zwnj 8205 zwj 8206 lrm 8207 rlm 8211 ndash 8212 mdash 8216 lsquo 8217 rsquo 8218 sbquo 8220 ldquo 8221 rdquo 8222 bdquo 8224 dagger 8225 Dagger 8226 bull 8230 hellip 8240 permil 8242 prime 8243 Prime 8249 lsaquo 8250 rsaquo 8254 oline 8260 frasl 8364 euro 8482 trade 8592 larr 8593 uarr 8594 rarr 8595 darr 8596 harr 8656 lArr 8658 rArr 8660 hArr 8704 forall 8706 part 8707 exist 8709 empty 8711 nabla 8712 isin 8713 notin 8719 prod 8721 sum 8722 minus 8730 radic 8733 prop 8734 infin 8743 and 8744 or 8745 cap 8746 cup 8747 int 8756 there4 8764 sim 8773 cong 8776 asymp 8800 ne 8801 equiv 8804 le 8805 ge 8834 sub 8835 sup 8838 sube 8839 supe 8853 oplus 8869 perp 9674 loz 9824 spades 9827 clubs 9829 hearts 9830 diams";

fn entities() -> &'static [(char, String)] {
    static TABLE: std::sync::OnceLock<Vec<(char, String)>> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = Vec::new();
        let mut add = |code: u32, name: String| {
            if let Some(c) = char::from_u32(code) {
                table.push((c, name));
            }
        };
        for (code, name) in (160..).zip(LATIN1.split(' ')) {
            add(code, name.into());
        }
        for (i, name) in (0..).zip(GREEK.split(' ')) {
            if name != "_" {
                add(0x391 + i, name.into());
                add(0x3B1 + i, name.to_lowercase());
            }
        }
        let mut words = OTHERS.split(' ');
        while let (Some(code), Some(name)) = (words.next(), words.next()) {
            add(code.parse().unwrap_or(0), name.into());
        }
        table
    })
}

fn entity_name(c: char) -> Option<&'static str> {
    entities().iter().find(|e| e.0 == c).map(|e| e.1.as_str())
}

fn html_decode(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c == '&' {
            let close = rest.find(';').filter(|&at| at <= 12);
            if let Some(close) = close {
                let body = &rest[1..close];
                let found = if body.starts_with('#') {
                    escape_at(rest).and_then(|(code, _)| char::from_u32(code))
                } else {
                    entities().iter().find(|e| e.1 == body).map(|e| e.0)
                };
                if let Some(found) = found {
                    out.push(found);
                    rest = &rest[close + 1..];
                    continue;
                }
            }
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// Applies `convert` to each host-like run, so a whole URL works as well as a bare domain.
fn each_host_part(text: &str, convert: impl Fn(&str) -> Option<String>) -> Result<String, String> {
    let mut out = String::new();
    let separator = |c: char| c.is_whitespace() || "/:?#@[]".contains(c);
    for piece in text.split_inclusive(separator) {
        let end = piece
            .char_indices()
            .next_back()
            .filter(|&(_, c)| separator(c))
            .map_or(piece.len(), |(i, _)| i);
        let (part, tail) = piece.split_at(end);
        if !part.is_empty() {
            out.push_str(&convert(part).ok_or_else(|| format!("无法转换：{part}"))?);
        }
        out.push_str(tail);
    }
    Ok(out)
}

fn quoted_encode(text: &str, charset: usize) -> String {
    let lines: Vec<String> = text
        .replace("\r\n", "\n")
        .split('\n')
        .map(|line| {
            let bytes = bytes_of(line, charset);
            let mut out = String::new();
            let mut column = 0;
            for (i, &b) in bytes.iter().enumerate() {
                // Trailing spaces and tabs must be encoded, others only when not printable.
                let plain = (b.is_ascii_graphic() && b != b'=')
                    || (matches!(b, b' ' | b'\t') && i + 1 < bytes.len());
                let piece = if plain {
                    (b as char).to_string()
                } else {
                    format!("={b:02X}")
                };
                if column + piece.len() > 75 {
                    out.push_str("=\r\n");
                    column = 0;
                }
                column += piece.len();
                out.push_str(&piece);
            }
            out
        })
        .collect();
    lines.join("\r\n")
}

fn quoted_decode(text: &str, charset: usize) -> String {
    let joined = text
        .replace("=\r\n", "")
        .replace("=\n", "")
        .replace('\r', "");
    let bytes = joined.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match (bytes[i] == b'=')
            .then(|| hex_pair(&bytes[i + 1..]))
            .flatten()
        {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    lossy_text(&out, charset)
}

fn rot13(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            'a'..='m' | 'A'..='M' => (c as u8 + 13) as char,
            'n'..='z' | 'N'..='Z' => (c as u8 - 13) as char,
            c => c,
        })
        .collect()
}

fn hex_decode(text: &str, charset: usize) -> Result<String, String> {
    let lower = text
        .to_ascii_lowercase()
        .replace("0x", "")
        .replace("\\x", "");
    let digits: Vec<u8> = lower
        .bytes()
        .filter(|b| !b.is_ascii_whitespace() && !b",:-".contains(b))
        .collect();
    let bytes: Option<Vec<u8>> = digits.chunks(2).map(hex_pair).collect();
    let bytes = bytes.ok_or("不是有效的十六进制")?;
    // With UTF-8 selected the old page guessed between UTF-8 and GBK.
    Ok(if charset == 0 {
        crate::import::decode(&bytes)
    } else {
        lossy_text(&bytes, charset)
    })
}

const BASE32: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
const BASE58: &[u8] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";

pub fn pack(base: usize, bytes: &[u8], url_safe: bool) -> String {
    match base {
        1 => {
            let mut out = String::new();
            let (mut buffer, mut bits) = (0u32, 0);
            for &b in bytes {
                buffer = (buffer << 8) | u32::from(b);
                bits += 8;
                while bits >= 5 {
                    bits -= 5;
                    out.push(BASE32[(buffer >> bits) as usize & 31] as char);
                }
            }
            if bits > 0 {
                out.push(BASE32[(buffer << (5 - bits)) as usize & 31] as char);
            }
            while !out.len().is_multiple_of(8) {
                out.push('=');
            }
            out
        }
        2 => {
            let zeros = bytes.iter().take_while(|&&b| b == 0).count();
            // Base 58 digits, least significant first.
            let mut digits: Vec<u8> = Vec::new();
            for &byte in &bytes[zeros..] {
                let mut carry = u32::from(byte);
                for digit in &mut digits {
                    carry += u32::from(*digit) << 8;
                    *digit = (carry % 58) as u8;
                    carry /= 58;
                }
                while carry > 0 {
                    digits.push((carry % 58) as u8);
                    carry /= 58;
                }
            }
            let ones = std::iter::repeat_n('1', zeros);
            ones.chain(digits.iter().rev().map(|&d| BASE58[d as usize] as char))
                .collect()
        }
        _ if url_safe => URL_SAFE_NO_PAD.encode(bytes),
        _ => STANDARD.encode(bytes),
    }
}

/// Reads Base64 (standard or URL-safe, padding and a data: prefix optional), Base32 or Base58.
pub fn unpack(base: usize, text: &str) -> Option<Vec<u8>> {
    match base {
        1 => {
            let mut out = Vec::new();
            let (mut buffer, mut bits) = (0u32, 0);
            for c in text.chars() {
                if c.is_whitespace() || c == '=' || c == '-' {
                    continue;
                }
                let value = BASE32
                    .iter()
                    .position(|&d| d as char == c.to_ascii_uppercase())?;
                buffer = (buffer << 5) | value as u32;
                bits += 5;
                if bits >= 8 {
                    bits -= 8;
                    out.push((buffer >> bits) as u8);
                }
            }
            Some(out)
        }
        2 => {
            let digits: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
            let zeros = digits.iter().take_while(|&&c| c == '1').count();
            // Bytes, least significant first.
            let mut number: Vec<u8> = Vec::new();
            for &c in &digits[zeros..] {
                let mut carry = BASE58.iter().position(|&d| d as char == c)? as u32;
                for byte in &mut number {
                    carry += u32::from(*byte) * 58;
                    *byte = carry as u8;
                    carry >>= 8;
                }
                while carry > 0 {
                    number.push(carry as u8);
                    carry >>= 8;
                }
            }
            number.extend(std::iter::repeat_n(0, zeros));
            number.reverse();
            Some(number)
        }
        _ => {
            let mut text = text.trim();
            if text
                .get(..5)
                .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
                && let Some((_, data)) = text.split_once(',')
            {
                text = data;
            }
            let clean: String = text
                .chars()
                .filter(|c| !c.is_whitespace() && *c != '=')
                .map(|c| match c {
                    '+' => '-',
                    '/' => '_',
                    c => c,
                })
                .collect();
            URL_SAFE_NO_PAD.decode(clean).ok()
        }
    }
}

/// Offset, 16 hex bytes and their ASCII, like xxd; only the first 64 KB.
pub fn hex_dump(bytes: &[u8]) -> String {
    const LIMIT: usize = 64 * 1024;
    let mut out = String::new();
    for (row, line) in bytes[..bytes.len().min(LIMIT)].chunks(16).enumerate() {
        out.push_str(&format!("{:08X}  ", row * 16));
        for i in 0..16 {
            match line.get(i) {
                Some(b) => out.push_str(&format!("{b:02X} ")),
                None => out.push_str("   "),
            }
            if i == 7 {
                out.push(' ');
            }
        }
        out.push(' ');
        out.extend(line.iter().map(|&c| {
            if (32..127).contains(&c) {
                c as char
            } else {
                '.'
            }
        }));
        out.push('\n');
    }
    if bytes.len() > LIMIT {
        out.push_str(&format!("…（只显示前 64 KB，共 {} 字节）\n", bytes.len()));
    }
    out
}

pub fn guess_extension(bytes: &[u8]) -> &'static str {
    let magic: [(&[u8], &str); 7] = [
        (&[0x89, 0x50, 0x4E, 0x47], "png"),
        (&[0xFF, 0xD8, 0xFF], "jpg"),
        (b"GIF8", "gif"),
        (b"%PDF", "pdf"),
        (&[0x50, 0x4B, 0x03, 0x04], "zip"),
        (&[0x1F, 0x8B], "gz"),
        (b"BM", "bmp"),
    ];
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(&b"WEBP"[..]) {
        return "webp";
    }
    magic
        .iter()
        .find(|m| bytes.starts_with(m.0))
        .map_or("bin", |m| m.1)
}

#[cfg(test)]
#[path = "codec_test.rs"]
mod tests;
