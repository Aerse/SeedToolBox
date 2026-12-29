use crate::regexlab::*;

#[test]
fn matches_groups_and_replacements() {
    let out = run(
        r"(\w+)@(\w+\.\w+)",
        0,
        "联系 alice@example.com。",
        "$2:$1 $$ $& $9",
    )
    .unwrap();
    assert_eq!(out.matches.len(), 1);
    assert_eq!(out.groups, 2);
    assert!(out.details.starts_with("#1  [3, 长度 17]"));
    assert_eq!(
        out.preview,
        "联系 example.com:alice $ alice@example.com $9。"
    );
    assert_eq!(
        replace(r"(?<k>\d)x", IGNORE_CASE, "1X 2x", "${k}${none}").unwrap(),
        "1${none} 2${none}"
    );
}

#[test]
fn options() {
    assert_eq!(
        run("(a)(?<n>b)", EXPLICIT_CAPTURE, "ab", "")
            .unwrap()
            .groups,
        1
    );
    let rtl = run("aa", RIGHT_TO_LEFT, "aaa", "x").unwrap();
    assert_eq!(rtl.preview, "ax");
    assert_eq!(run("^b$", MULTILINE, "a\nb", "").unwrap().matches.len(), 1);
    assert!(run("(", 0, "", "").is_err());
}

#[test]
fn the_cheat_sheet_compiles() {
    for (pattern, _) in crate::regexview::COMMON {
        assert!(build(pattern, 0).is_ok(), "{pattern}");
    }
    assert!(build(r"\p{IsCJKUnifiedIdeographs}", 0).is_ok());
}
