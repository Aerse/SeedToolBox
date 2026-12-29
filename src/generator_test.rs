use super::*;

#[test]
fn uuid_v5_matches_the_published_example() {
    let dns = namespace("dns").unwrap();
    assert_eq!(
        format_uuid(v5(dns, "python.org"), 0),
        "886313e1-3b8a-5372-9b90-0c9aee199e5d"
    );
    assert_eq!(namespace("6ba7b810-9dad-11d1-80b4-00c04fd430c8"), Some(dns));
    assert_eq!(namespace("nope"), None);
}

#[test]
fn time_based_ids_are_ordered_and_stamped() {
    let (a, b) = (v7(), v7());
    assert!(a < b);
    assert_eq!((a[6] >> 4, a[8] >> 6), (7, 2));
    assert_eq!(v1()[6] >> 4, 1);
    assert_eq!(v4()[6] >> 4, 4);
    assert!(ulid() < ulid());
    assert_eq!(encode_ulid(u128::MAX), "7ZZZZZZZZZZZZZZZZZZZZZZZZZ");
    assert_eq!(nano_id(21).len(), 21);
}

#[test]
fn passwords_use_every_set() {
    let sets = [vec!['a'], vec!['1'], vec!['!']];
    let p = password(8, &sets);
    assert_eq!(p.len(), 8);
    assert!(['a', '1', '!'].iter().all(|c| p.contains(*c)));
}

#[test]
fn phrases_and_filler() {
    assert_eq!(passphrase(4, "-", true, true).split('-').count(), 5);
    let text = lorem(3);
    assert!(text.starts_with("Lorem ipsum dolor sit amet"));
    assert_eq!(text.split("\r\n\r\n").count(), 3);
    assert_eq!(word_count(), 406);
}
