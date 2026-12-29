//! Batch rename rules: computing new names, checking them, applying and undoing.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Datelike, Local, NaiveDateTime, Timelike};
use serde::{Deserialize, Serialize};
use windows::Win32::UI::Shell::StrCmpLogicalW;
use windows::core::HSTRING;

/// Field names match the old `rename-presets.json`.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Rules {
    pub find: String,
    pub replace: String,
    pub template: String,
    pub start: String,
    pub digits: String,
    pub new_ext: String,
    pub regex: bool,
    pub with_ext: bool,
    pub ext_only: bool,
    pub case: usize,
}

pub type Presets = BTreeMap<String, Rules>;

#[derive(Clone, Copy)]
pub struct Dates {
    pub modified: NaiveDateTime,
    pub taken: Option<NaiveDateTime>,
}

#[derive(Clone, PartialEq, Debug)]
pub enum State {
    Invalid,
    Duplicate,
    Same,
    Exists,
    Change,
    Done,
    Failed(String),
}

impl State {
    pub fn text(&self) -> String {
        match self {
            State::Invalid => "✗ 文件名无效".into(),
            State::Duplicate => "✗ 与其他新文件名重复".into(),
            State::Same => "不变".into(),
            State::Exists => "✗ 目标已存在".into(),
            State::Change => "将重命名".into(),
            State::Done => "✓ 已重命名".into(),
            State::Failed(error) => format!("✗ {error}"),
        }
    }

    pub fn conflict(&self) -> bool {
        matches!(self, State::Invalid | State::Duplicate | State::Exists)
    }
}

pub fn natural(a: &str, b: &str) -> std::cmp::Ordering {
    // SAFETY: both HSTRINGs are null terminated and outlive the call.
    let result = unsafe { StrCmpLogicalW(&HSTRING::from(a), &HSTRING::from(b)) };
    result.cmp(&0)
}

pub fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// Splits like .NET: the extension keeps its dot, and ".gitignore" is all extension.
fn split_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot + 1 < name.len() => name.split_at(dot),
        Some(dot) => (&name[..dot], ""),
        None => (name, ""),
    }
}

/// The parts of .NET date format strings that make sense in a file name.
fn format_date(date: NaiveDateTime, format: &str) -> String {
    let mut out = String::new();
    let mut rest = format;
    while let Some(first) = rest.chars().next() {
        let run = rest.chars().take_while(|c| *c == first).count();
        let pad = |value: u32| format!("{value:0width$}", width = run.min(2));
        match first {
            'y' if run <= 2 => out += &pad(date.year().rem_euclid(100) as u32),
            'y' => out += &format!("{:04}", date.year()),
            'M' if run <= 2 => out += &pad(date.month()),
            'M' => out += &format!("{}月", date.month()),
            'd' if run <= 2 => out += &pad(date.day()),
            'H' => out += &pad(date.hour()),
            'h' => out += &pad(date.hour12().1),
            'm' => out += &pad(date.minute()),
            's' => out += &pad(date.second()),
            'f' => {
                let millis = format!("{:03}", date.nanosecond() / 1_000_000 % 1000);
                out += &millis[..run.min(3)];
            }
            _ => out.extend(std::iter::repeat_n(first, run)),
        }
        rest = &rest[run * first.len_utf8()..];
    }
    out
}

/// Replaces `{date[:format]}` and `{exif[:format]}`; other braces stay.
fn expand_dates(template: &str, dates: Dates) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out += &rest[..open];
        rest = &rest[open..];
        let token = rest.find('}').and_then(|close| {
            let (name, format) = match rest[1..close].split_once(':') {
                Some((name, format)) => (name, format),
                None => (&rest[1..close], ""),
            };
            let date = match name.to_ascii_lowercase().as_str() {
                "date" => dates.modified,
                "exif" => dates.taken.unwrap_or(dates.modified),
                _ => return None,
            };
            let format = if format.is_empty() {
                "yyyyMMdd"
            } else {
                format
            };
            Some((format_date(date, format), close + 1))
        });
        match token {
            Some((text, length)) => {
                out += &text;
                rest = &rest[length..];
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

pub fn uses_dates(template: &str) -> bool {
    let lower = template.to_ascii_lowercase();
    lower.contains("{date") || lower.contains("{exif")
}

fn title_case(text: &str) -> String {
    let mut start = true;
    let mut out = String::new();
    for c in text.to_lowercase().chars() {
        if start && c.is_alphabetic() {
            out.extend(c.to_uppercase());
        } else {
            out.push(c);
        }
        start = !c.is_alphanumeric() && c != '\'';
    }
    out
}

/// New names for `paths`, in order. The sequence number follows the list position.
pub fn names(
    paths: &[PathBuf],
    rules: &Rules,
    dates: &HashMap<PathBuf, Dates>,
) -> Result<Vec<String>, String> {
    let start: i64 = rules.start.trim().parse().unwrap_or(1);
    let digits: usize = rules
        .digits
        .trim()
        .parse()
        .ok()
        .filter(|d| (1..=10).contains(d))
        .unwrap_or(1);
    let use_regex = rules.regex && !rules.find.is_empty();
    if use_regex {
        crate::regexlab::build(&rules.find, 0)?;
    }
    let template = if rules.template.is_empty() {
        "*"
    } else {
        &rules.template
    };
    let mut names = Vec::with_capacity(paths.len());
    for (index, path) in paths.iter().enumerate() {
        let name = file_name(path);
        if rules.ext_only {
            let new_ext = rules.new_ext.trim().trim_start_matches('.');
            let stem = split_ext(&name).0;
            names.push(if new_ext.is_empty() {
                stem.to_string()
            } else {
                format!("{stem}.{new_ext}")
            });
            continue;
        }
        let (stem, ext) = if rules.with_ext {
            (name.as_str(), "")
        } else {
            split_ext(&name)
        };
        let stem = if rules.find.is_empty() {
            stem.to_string()
        } else if use_regex {
            // A file that makes the pattern time out keeps its name.
            crate::regexlab::replace(&rules.find, 0, stem, &rules.replace)
                .unwrap_or_else(|_| stem.to_string())
        } else {
            stem.replace(&rules.find, &rules.replace)
        };
        let number = format!("{:0digits$}", start.saturating_add(index as i64));
        let base = match dates.get(path) {
            Some(dates) => expand_dates(template, *dates),
            None => template.to_string(),
        };
        let result = base.replace('#', &number).replace('*', &stem) + ext;
        names.push(match rules.case {
            1 => result.to_lowercase(),
            2 => result.to_uppercase(),
            3 => {
                let (stem, ext) = split_ext(&result);
                title_case(stem) + ext
            }
            _ => result,
        });
    }
    Ok(names)
}

fn key(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

/// Flags bad names and collisions before anything is touched.
pub fn check(paths: &[PathBuf], names: &[String]) -> Vec<State> {
    let targets: Vec<PathBuf> = paths
        .iter()
        .zip(names)
        .map(|(path, name)| path.with_file_name(name))
        .collect();
    let mut counts = HashMap::new();
    for target in &targets {
        *counts.entry(key(target)).or_insert(0) += 1;
    }
    let sources: HashSet<String> = paths.iter().map(|p| key(p)).collect();
    paths
        .iter()
        .zip(names)
        .zip(&targets)
        .map(|((path, name), target)| {
            let invalid = |c: char| c < ' ' || "\"<>|:*?\\/".contains(c);
            if name.trim().is_empty() || name.contains(invalid) || name == "." || name == ".." {
                State::Invalid
            } else if counts[&key(target)] > 1 {
                State::Duplicate
            } else if *name == file_name(path) {
                State::Same
            } else if target.exists() && !sources.contains(&key(target)) {
                State::Exists
            } else {
                State::Change
            }
        })
        .collect()
}

/// One file to move: its index in the list, where it is, where it should go.
pub type Move = (usize, PathBuf, PathBuf);

pub struct Outcome {
    pub index: usize,
    /// Where the file is now.
    pub path: PathBuf,
    pub error: Option<String>,
}

fn temporary(path: &Path, serial: usize) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    path.with_file_name(format!(
        "~stb{:x}{nanos:x}{serial:x}.tmp",
        std::process::id()
    ))
}

/// `std::fs::rename` overwrites; this refuses to.
fn rename_new(from: &Path, to: &Path) -> std::io::Result<()> {
    if to.exists() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "目标已存在",
        ));
    }
    std::fs::rename(from, to)
}

/// Moves in two passes through temporary names so that swaps work.
pub fn apply(moves: &[Move]) -> Vec<Outcome> {
    let mut outcomes = Vec::new();
    let mut staged = Vec::new();
    for (serial, (index, from, to)) in moves.iter().enumerate() {
        let temp = temporary(from, serial);
        match rename_new(from, &temp) {
            Ok(()) => staged.push((*index, from, temp, to)),
            Err(error) => outcomes.push(Outcome {
                index: *index,
                path: from.clone(),
                error: Some(error.to_string()),
            }),
        }
    }
    for (index, from, temp, to) in staged {
        let (path, error) = match rename_new(&temp, to) {
            Ok(()) => (to.clone(), None),
            Err(error) => match rename_new(&temp, from) {
                Ok(()) => (from.clone(), Some(error.to_string())),
                Err(_) => {
                    let message = format!("{error}；停留在临时名 {}", file_name(&temp));
                    (temp, Some(message))
                }
            },
        };
        outcomes.push(Outcome { index, path, error });
    }
    outcomes
}

/// The "date taken" from an EXIF (TIFF) block.
fn exif_date(data: &[u8]) -> Option<NaiveDateTime> {
    let data = data.strip_prefix(b"Exif\0\0").unwrap_or(data);
    let little = data.starts_with(b"II");
    let u16_at = |at: usize| {
        let b: [u8; 2] = data.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if little {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        })
    };
    let u32_at = |at: usize| {
        let b: [u8; 4] = data.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(if little {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        })
    };
    // Offset of the 12 byte entry with this tag in the directory at `directory`.
    let entry = |directory: usize, tag: u16| {
        let count = usize::from(u16_at(directory)?);
        (0..count)
            .map(|i| directory + 2 + i * 12)
            .find(|at| u16_at(*at) == Some(tag))
    };
    let text = |at: usize| {
        let offset = u32_at(at + 8)? as usize;
        let text = std::str::from_utf8(data.get(offset..offset.checked_add(19)?)?).ok()?;
        NaiveDateTime::parse_from_str(text, "%Y:%m:%d %H:%M:%S").ok()
    };
    let root = u32_at(4)? as usize;
    entry(root, 0x8769)
        .and_then(|at| u32_at(at + 8))
        .and_then(|sub| entry(sub as usize, 0x9003))
        .and_then(text)
        .or_else(|| entry(root, 0x0132).and_then(text))
}

fn taken(path: &Path) -> Option<NaiveDateTime> {
    use image::ImageDecoder;
    let reader = image::ImageReader::open(path).ok()?;
    let mut decoder = reader.with_guessed_format().ok()?.into_decoder().ok()?;
    exif_date(&decoder.exif_metadata().ok()??)
}

pub fn dates(path: &Path) -> Dates {
    let modified = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .map(|t| DateTime::<Local>::from(t).naive_local())
        .unwrap_or_default();
    Dates {
        modified,
        taken: taken(path),
    }
}

#[cfg(test)]
#[path = "rename_test.rs"]
mod tests;
