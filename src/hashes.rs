//! Hash algorithms, checksum files and the folder walk behind the 哈希 tool.

use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Digest;

/// The first nine need no key and are offered for batches.
pub const NAMES: [&str; 13] = [
    "MD5",
    "SHA1",
    "SHA256",
    "SHA384",
    "SHA512",
    "SHA3-256",
    "CRC32",
    "CRC64",
    "xxHash64",
    "HMAC-MD5",
    "HMAC-SHA1",
    "HMAC-SHA256",
    "HMAC-SHA512",
];
pub const PLAIN: usize = 9;

static CRC64: crc::Crc<u64> = crc::Crc::<u64>::new(&crc::CRC_64_XZ);

enum Hasher {
    Md5(md5::Md5),
    Sha1(sha1::Sha1),
    Sha256(sha2::Sha256),
    Sha384(sha2::Sha384),
    Sha512(sha2::Sha512),
    Sha3(sha3::Sha3_256),
    Crc32(crc32fast::Hasher),
    Crc64(crc::Digest<'static, u64>),
    Xx64(twox_hash::XxHash64),
    HmacMd5(Hmac<md5::Md5>),
    HmacSha1(Hmac<sha1::Sha1>),
    HmacSha256(Hmac<sha2::Sha256>),
    HmacSha512(Hmac<sha2::Sha512>),
}

impl Hasher {
    /// `None` for an HMAC without a key.
    fn new(name: &str, key: Option<&[u8]>) -> Option<Self> {
        // HMAC takes a key of any length, so construction cannot fail.
        fn mac<M: KeyInit>(key: Option<&[u8]>) -> Option<M> {
            M::new_from_slice(key?).ok()
        }
        Some(match name {
            "MD5" => Self::Md5(Default::default()),
            "SHA1" => Self::Sha1(Default::default()),
            "SHA256" => Self::Sha256(Default::default()),
            "SHA384" => Self::Sha384(Default::default()),
            "SHA512" => Self::Sha512(Default::default()),
            "SHA3-256" => Self::Sha3(Default::default()),
            "CRC32" => Self::Crc32(Default::default()),
            "CRC64" => Self::Crc64(CRC64.digest()),
            "xxHash64" => Self::Xx64(twox_hash::XxHash64::with_seed(0)),
            "HMAC-MD5" => Self::HmacMd5(mac(key)?),
            "HMAC-SHA1" => Self::HmacSha1(mac(key)?),
            "HMAC-SHA256" => Self::HmacSha256(mac(key)?),
            "HMAC-SHA512" => Self::HmacSha512(mac(key)?),
            _ => return None,
        })
    }

    fn update(&mut self, data: &[u8]) {
        match self {
            Self::Md5(h) => h.update(data),
            Self::Sha1(h) => h.update(data),
            Self::Sha256(h) => h.update(data),
            Self::Sha384(h) => h.update(data),
            Self::Sha512(h) => h.update(data),
            Self::Sha3(h) => Digest::update(h, data),
            Self::Crc32(h) => h.update(data),
            Self::Crc64(h) => h.update(data),
            Self::Xx64(h) => std::hash::Hasher::write(h, data),
            Self::HmacMd5(h) => Mac::update(h, data),
            Self::HmacSha1(h) => Mac::update(h, data),
            Self::HmacSha256(h) => Mac::update(h, data),
            Self::HmacSha512(h) => Mac::update(h, data),
        }
    }

    /// Checksums come out big-endian, as other tools print them.
    fn finish(self) -> Vec<u8> {
        match self {
            Self::Md5(h) => h.finalize().to_vec(),
            Self::Sha1(h) => h.finalize().to_vec(),
            Self::Sha256(h) => h.finalize().to_vec(),
            Self::Sha384(h) => h.finalize().to_vec(),
            Self::Sha512(h) => h.finalize().to_vec(),
            Self::Sha3(h) => h.finalize().to_vec(),
            Self::Crc32(h) => h.finalize().to_be_bytes().to_vec(),
            Self::Crc64(h) => h.finalize().to_be_bytes().to_vec(),
            Self::Xx64(h) => std::hash::Hasher::finish(&h).to_be_bytes().to_vec(),
            Self::HmacMd5(h) => h.finalize().into_bytes().to_vec(),
            Self::HmacSha1(h) => h.finalize().into_bytes().to_vec(),
            Self::HmacSha256(h) => h.finalize().into_bytes().to_vec(),
            Self::HmacSha512(h) => h.finalize().into_bytes().to_vec(),
        }
    }
}

/// Reads the stream once and feeds every algorithm.
pub fn compute(
    mut reader: impl Read,
    names: &[&str],
    key: Option<&[u8]>,
    cancel: &AtomicBool,
    done: &AtomicU64,
) -> io::Result<Vec<Option<Vec<u8>>>> {
    let mut hashers: Vec<Option<Hasher>> = names.iter().map(|n| Hasher::new(n, key)).collect();
    let mut buffer = vec![0; 1 << 20];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "已停止"));
        }
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        for hasher in hashers.iter_mut().flatten() {
            hasher.update(&buffer[..read]);
        }
        done.fetch_add(read as u64, Ordering::Relaxed);
    }
    Ok(hashers.into_iter().map(|h| h.map(Hasher::finish)).collect())
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn format(value: &[u8], upper: bool, base64: bool) -> String {
    if base64 {
        STANDARD.encode(value)
    } else if upper {
        hex(value).to_ascii_uppercase()
    } else {
        hex(value)
    }
}

/// Whether a pasted value, in hex or Base64, is this hash.
pub fn matches(value: &[u8], expected: &str) -> bool {
    hex(value).eq_ignore_ascii_case(expected) || STANDARD.encode(value) == expected
}

/// `hash *name` (GNU) and `NAME (name) = hash` (BSD) lines of a checksum file.
pub fn parse_checksums(text: &str) -> Vec<(String, String)> {
    let is_hex = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_hexdigit());
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.starts_with(['#', ';']) {
                return None;
            }
            let gnu = line.strip_prefix('\\').unwrap_or(line);
            if let Some((hash, file)) = gnu.split_once(char::is_whitespace)
                && is_hex(hash)
                && (8..=128).contains(&hash.len())
            {
                let file = file.trim_start();
                let file = file.strip_prefix('*').unwrap_or(file).trim();
                return (!file.is_empty()).then(|| (hash.to_string(), file.to_string()));
            }
            let (head, hash) = line.rsplit_once('=')?;
            let file = head.trim_end().strip_suffix(')')?.split_once('(')?.1.trim();
            is_hex(hash.trim()).then(|| (hash.trim().to_string(), file.to_string()))
        })
        .collect()
}

pub fn extension_of(algorithm: &str) -> String {
    algorithm.to_ascii_lowercase().replace('-', "")
}

pub fn algorithm_for(extension: &str, hex_length: usize) -> Option<&'static str> {
    let extension = extension.to_ascii_lowercase();
    NAMES[..PLAIN]
        .iter()
        .find(|n| extension_of(n) == extension)
        .copied()
        .or(match hex_length {
            32 => Some("MD5"),
            40 => Some("SHA1"),
            64 => Some("SHA256"),
            96 => Some("SHA384"),
            128 => Some("SHA512"),
            8 => Some("CRC32"),
            _ => None,
        })
}

/// A listed name resolved inside `base`; names that would leave it are refused,
/// so a foreign checksum file cannot probe other paths.
pub fn resolve(base: &Path, name: &str) -> Option<PathBuf> {
    let relative = PathBuf::from(name.replace('/', "\\"));
    let mut clean = PathBuf::new();
    for part in relative.components() {
        match part {
            Component::Normal(p) => clean.push(p),
            Component::CurDir => {}
            Component::ParentDir => {
                if !clean.pop() {
                    return None;
                }
            }
            _ => return None,
        }
    }
    (!clean.as_os_str().is_empty()).then(|| base.join(clean))
}

/// Files under `folder` as (relative name, size), sorted by name, plus how many
/// folders could not be read.
pub fn list_files(folder: &Path, recursive: bool) -> (Vec<(String, u64)>, usize) {
    let mut files = Vec::new();
    let mut skipped = 0;
    let mut pending = vec![folder.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            skipped += 1;
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                if recursive {
                    pending.push(path);
                }
            } else if let Ok(meta) = std::fs::metadata(&path)
                && meta.is_file()
            {
                let name = path.strip_prefix(folder).unwrap_or(&path);
                files.push((name.to_string_lossy().into_owned(), meta.len()));
            }
        }
    }
    files.sort_by_key(|f| f.0.to_lowercase());
    (files, skipped)
}

#[cfg(test)]
#[path = "hashes_test.rs"]
mod tests;
