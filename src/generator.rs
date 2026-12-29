//! UUIDs, ULIDs, NanoIDs, passwords, passphrases and filler text from the system RNG.

use std::sync::Mutex;

use ring::rand::{SecureRandom, SystemRandom};
use sha1::{Digest, Sha1};

use crate::wordlists::{LOREM, WORDS};

pub const UPPER: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
pub const LOWER: &str = "abcdefghijklmnopqrstuvwxyz";
pub const DIGITS: &str = "0123456789";
pub const SYMBOLS: &str = "!@#$%^&*()-_=+[]{};:,.?/~";
pub const AMBIGUOUS: &str = "Il1O0o";

const CROCKFORD: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const NANO: &[u8] = b"useandom-26T198340PX75pxJACKVERYMINDBUSHWOLF_GQZbfghjklqvwyzrict";

pub fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    SystemRandom::new()
        .fill(&mut bytes)
        .expect("系统随机数不可用");
    bytes
}

/// Uniform integer in `[0, max)` without modulo bias.
pub fn below(max: usize) -> usize {
    let max = max as u32;
    let limit = u32::MAX - u32::MAX % max;
    loop {
        let value = u32::from_le_bytes(random());
        if value < limit {
            return (value % max) as usize;
        }
    }
}

fn stamp(mut b: [u8; 16], version: u8) -> [u8; 16] {
    b[6] = (b[6] & 0x0f) | (version << 4);
    b[8] = (b[8] & 0x3f) | 0x80;
    b
}

fn unix_time() -> std::time::Duration {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
}

struct Clock {
    v1: u64,
    /// Random node id and clock sequence, fixed for the process.
    node: Option<[u8; 8]>,
    v7_ms: u64,
    v7_counter: u16,
    ulid_ms: u64,
    ulid_random: u128,
}

static CLOCK: Mutex<Clock> = Mutex::new(Clock {
    v1: 0,
    node: None,
    v7_ms: 0,
    v7_counter: 0,
    ulid_ms: 0,
    ulid_random: 0,
});

fn clock() -> std::sync::MutexGuard<'static, Clock> {
    CLOCK.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn v4() -> [u8; 16] {
    stamp(random(), 4)
}

/// Time based: 100 ns ticks since 1582-10-15, strictly increasing within this process.
pub fn v1() -> [u8; 16] {
    let now = (unix_time().as_nanos() / 100) as u64 + 0x01B2_1DD2_1381_4000;
    let (ticks, node) = {
        let mut c = clock();
        c.v1 = now.max(c.v1 + 1);
        let node = *c.node.get_or_insert_with(|| {
            let mut n: [u8; 8] = random();
            // The multicast bit marks a random node id (RFC 9562).
            n[0] |= 1;
            n
        });
        (c.v1, node)
    };
    let mut b = [0; 16];
    b[..4].copy_from_slice(&(ticks as u32).to_be_bytes());
    b[4..6].copy_from_slice(&((ticks >> 32) as u16).to_be_bytes());
    b[6..8].copy_from_slice(&((ticks >> 48) as u16).to_be_bytes());
    b[8..10].copy_from_slice(&node[6..8]);
    b[10..].copy_from_slice(&node[..6]);
    stamp(b, 1)
}

/// Name based, SHA-1.
pub fn v5(namespace: [u8; 16], name: &str) -> [u8; 16] {
    let digest = Sha1::new()
        .chain_update(namespace)
        .chain_update(name.as_bytes())
        .finalize();
    let mut b = [0; 16];
    b.copy_from_slice(&digest[..16]);
    stamp(b, 5)
}

/// Unix milliseconds; a 12 bit counter keeps ids of one millisecond in order.
pub fn v7() -> [u8; 16] {
    let mut b: [u8; 16] = random();
    let seed = u16::from_be_bytes([b[6] & 0x07, b[7]]);
    let (ms, counter) = {
        let mut c = clock();
        let now = unix_time().as_millis() as u64;
        if now > c.v7_ms {
            (c.v7_ms, c.v7_counter) = (now, seed);
        } else {
            c.v7_counter += 1;
            if c.v7_counter > 0xfff {
                c.v7_ms += 1;
                c.v7_counter = seed;
            }
        }
        (c.v7_ms, c.v7_counter)
    };
    b[..6].copy_from_slice(&ms.to_be_bytes()[2..]);
    b[6..8].copy_from_slice(&counter.to_be_bytes());
    stamp(b, 7)
}

pub fn encode_ulid(mut value: u128) -> String {
    let mut chars = [0u8; 26];
    for c in chars.iter_mut().rev() {
        *c = CROCKFORD[(value & 31) as usize];
        value >>= 5;
    }
    String::from_utf8_lossy(&chars).into_owned()
}

/// 48 bit Unix milliseconds and 80 random bits, monotonic within a millisecond.
pub fn ulid() -> String {
    const MASK: u128 = (1 << 80) - 1;
    let fresh = u128::from_le_bytes(random()) & MASK;
    let mut c = clock();
    let now = unix_time().as_millis() as u64;
    if now > c.ulid_ms {
        (c.ulid_ms, c.ulid_random) = (now, fresh);
    } else if c.ulid_random == MASK {
        c.ulid_ms += 1;
        c.ulid_random = fresh;
    } else {
        c.ulid_random += 1;
    }
    encode_ulid((u128::from(c.ulid_ms) << 80) | c.ulid_random)
}

pub fn nano_id(length: usize) -> String {
    (0..length)
        .map(|_| NANO[usize::from(random::<1>()[0] & 63)] as char)
        .collect()
}

/// `style`: 0 lower case, 1 upper case, 2 no hyphens, 3 braces.
pub fn format_uuid(id: [u8; 16], style: usize) -> String {
    let hex = crate::hashes::hex(&id);
    let dashed = format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    );
    match style {
        1 => dashed.to_uppercase(),
        2 => hex,
        3 => format!("{{{dashed}}}"),
        _ => dashed,
    }
}

/// DNS, URL, OID, X500 or any UUID.
pub fn namespace(text: &str) -> Option<[u8; 16]> {
    let text = text.trim();
    let known = [("DNS", 0x10), ("URL", 0x11), ("OID", 0x12), ("X500", 0x14)];
    let hex = match known.iter().find(|k| k.0.eq_ignore_ascii_case(text)) {
        Some(k) => format!("6ba7b8{:02x}9dad11d180b400c04fd430c8", k.1),
        None => text
            .trim_start_matches('{')
            .trim_end_matches('}')
            .replace('-', ""),
    };
    if hex.len() != 32 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u128::from_str_radix(&hex, 16).ok().map(u128::to_be_bytes)
}

/// At least one character from every set, in random order.
pub fn password(length: usize, sets: &[Vec<char>]) -> String {
    let all: Vec<char> = sets.concat();
    let mut chars: Vec<char> = (0..length)
        .map(|i| {
            let set = sets.get(i).unwrap_or(&all);
            set[below(set.len())]
        })
        .collect();
    for i in (1..length).rev() {
        chars.swap(i, below(i + 1));
    }
    chars.into_iter().collect()
}

pub fn word_count() -> usize {
    WORDS.split_whitespace().count()
}

fn capitalized(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

pub fn passphrase(words: usize, separator: &str, capitalize: bool, number: bool) -> String {
    let list: Vec<&str> = WORDS.split_whitespace().collect();
    let mut parts: Vec<String> = (0..words)
        .map(|_| {
            let word = list[below(list.len())];
            if capitalize {
                capitalized(word)
            } else {
                word.into()
            }
        })
        .collect();
    if number {
        parts.push(below(100).to_string());
    }
    parts.join(separator)
}

pub fn lorem(paragraphs: usize) -> String {
    let list: Vec<&str> = LOREM.split_whitespace().collect();
    let paragraph = |p: usize| {
        let sentences = 4 + below(4);
        (0..sentences)
            .map(|s| {
                if p == 0 && s == 0 {
                    return "Lorem ipsum dolor sit amet, consectetur adipiscing elit.".into();
                }
                let count = 6 + below(10);
                let mut words: Vec<String> =
                    (0..count).map(|_| list[below(list.len())].into()).collect();
                words[0] = capitalized(&words[0]);
                // An occasional comma makes it read like prose.
                if count > 9 {
                    words[3 + below(count - 6)].push(',');
                }
                format!("{}.", words.join(" "))
            })
            .collect::<Vec<String>>()
            .join(" ")
    };
    (0..paragraphs)
        .map(paragraph)
        .collect::<Vec<_>>()
        .join("\r\n\r\n")
}

#[cfg(test)]
#[path = "generator_test.rs"]
mod tests;
