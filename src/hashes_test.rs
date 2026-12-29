use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64};

use crate::hashes::*;

#[test]
fn known_vectors() {
    let out = compute(
        &b"abc"[..],
        &NAMES,
        Some(b"key"),
        &AtomicBool::new(false),
        &AtomicU64::new(0),
    )
    .unwrap();
    let hex: Vec<String> = out.iter().map(|v| hex(v.as_ref().unwrap())).collect();
    assert_eq!(hex[0], "900150983cd24fb0d6963f7d28e17f72");
    assert_eq!(hex[1], "a9993e364706816aba3e25717850c26c9cd0d89d");
    assert!(hex[2].starts_with("ba7816bf8f01cfea"));
    assert!(hex[5].starts_with("3a985da74fe225b2"));
    assert_eq!(hex[6], "352441c2");
    assert_eq!(hex[7], "2cd8094a1a277627");
    assert_eq!(hex[8], "44bc2cf5ad770999");
    assert!(hex[11].starts_with("9c196e32dc017"));
}

#[test]
fn checksum_files() {
    let lines = "# c\n900150983cd24fb0d6963f7d28e17f72 *a b.txt\nSHA256 (x) = abcd\n";
    let got = parse_checksums(lines);
    assert_eq!(got[0].1, "a b.txt");
    assert_eq!(got[1], ("abcd".to_string(), "x".to_string()));
    assert_eq!(algorithm_for("sha3256", 64), Some("SHA3-256"));
    assert_eq!(algorithm_for("txt", 32), Some("MD5"));
    let base = Path::new("C:\\base");
    assert!(resolve(base, "../x").is_none());
    assert!(resolve(base, "C:/Windows/x").is_none());
    assert!(resolve(base, "/x").is_none());
    assert_eq!(resolve(base, "d/x").unwrap(), base.join("d\\x"));
}
