use super::*;

fn rules(template: &str) -> Rules {
    Rules {
        template: template.into(),
        start: "1".into(),
        digits: "2".into(),
        ..Rules::default()
    }
}

#[test]
fn builds_names() {
    let paths = vec![PathBuf::from(r"C:\x\my photo.JPG"), r"C:\x\b.txt".into()];
    let dates = HashMap::new();
    let names_of = |r: &Rules| names(&paths, r, &dates).unwrap();
    assert_eq!(names_of(&rules("p_#_*"))[0], "p_01_my photo.JPG");

    let mut r = rules("*");
    r.case = 3;
    assert_eq!(names_of(&r)[0], "My Photo.JPG");

    let mut r = rules("*");
    r.regex = true;
    r.find = r"(\w+) (\w+)".into();
    r.replace = "$2-$1".into();
    assert_eq!(names_of(&r)[0], "photo-my.JPG");

    let mut r = rules("*");
    r.ext_only = true;
    r.new_ext = ".md".into();
    assert_eq!(names_of(&r)[1], "b.md");

    let mut r = rules("*");
    r.regex = true;
    r.find = "(".into();
    assert!(names(&paths, &r, &dates).is_err());
}

#[test]
fn expands_dates_and_reads_exif() {
    let date = NaiveDateTime::parse_from_str("2024-03-05 07:08:09", "%Y-%m-%d %H:%M:%S").unwrap();
    let dates = Dates {
        modified: date,
        taken: None,
    };
    assert_eq!(
        expand_dates("{exif:yyyy-MM-dd_HHmmss} {x} {date}", dates),
        "2024-03-05_070809 {x} 20240305"
    );

    let mut tiff = b"II*\0\x08\0\0\0\x01\0\x32\x01\x02\0\x14\0\0\0\x1a\0\0\0\0\0\0\0".to_vec();
    tiff.extend_from_slice(b"2024:03:05 07:08:09\0");
    assert_eq!(exif_date(&tiff), Some(date));
    assert_eq!(exif_date(b"II"), None);
}

#[test]
fn checks_swaps_and_refuses_to_overwrite() {
    let dir = std::env::temp_dir().join(format!("stb-rename-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (a, b, c) = (dir.join("a"), dir.join("b"), dir.join("c"));
    for path in [&a, &b, &c] {
        std::fs::write(path, file_name(path)).unwrap();
    }
    let paths = vec![a.clone(), b.clone()];
    let states = check(&paths, &["c".into(), "b".into()]);
    assert_eq!(states, [State::Exists, State::Same]);
    let states = check(&paths, &["x".into(), "X".into()]);
    assert_eq!(states, [State::Duplicate, State::Duplicate]);

    let done = apply(&[(0, a.clone(), b.clone()), (1, b.clone(), a.clone())]);
    assert!(done.iter().all(|o| o.error.is_none()));
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "b");

    let done = apply(&[(0, a.clone(), c.clone())]);
    assert!(done[0].error.is_some());
    assert_eq!(done[0].path, a);
    assert_eq!(std::fs::read_to_string(&c).unwrap(), "c");
    assert_eq!(natural("file2", "file10"), std::cmp::Ordering::Less);
    std::fs::remove_dir_all(dir).unwrap();
}
