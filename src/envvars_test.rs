use super::*;

#[test]
fn reg_lines() {
    assert_eq!(
        line("A\"b", REG_SZ, &utf16z("c:\\x")),
        "\"A\\\"b\"=\"c:\\\\x\"\r\n"
    );
    assert_eq!(
        line("e", REG_EXPAND_SZ, &utf16z("%")),
        "\"e\"=hex(2):25,00,00,00\r\n"
    );
    assert_eq!(
        line("d", REG_DWORD, &[1, 0, 0, 0]),
        "\"d\"=dword:00000001\r\n"
    );
    let reg = system_reg(&[Change::Delete("X".into())]);
    assert!(reg.ends_with("Session Manager\\Environment]\r\n\"X\"=-\r\n"));
}

#[test]
fn lists() {
    assert_eq!(to_lines("a; b;;c"), "a\nb\nc");
    assert_eq!(from_lines("a\n\n b \r\nc"), "a;b;c");
    assert!(
        check_paths("C:\\Windows;C:\\windows\\")
            .unwrap_err()
            .contains("重复 1 项")
    );
    assert!(
        check_paths("C:\\no-such-folder-stb")
            .unwrap_err()
            .contains("不存在 1 项")
    );
}

/// Against a key of our own, removed afterwards.
#[test]
fn registry_round_trip() {
    let path = format!("Software\\SeedToolBoxTest-{}", std::process::id());
    let wide = HSTRING::from(&path);
    let mut handle = HKEY::default();
    // SAFETY: handle receives the new key.
    assert_eq!(
        unsafe { RegCreateKeyW(HKEY_CURRENT_USER, &wide, &mut handle) },
        ERROR_SUCCESS
    );
    drop(Key(handle));
    let var = Var {
        name: "中文".into(),
        value: "%TEMP%;值".into(),
        expand: true,
    };
    let written = write_key(&path, &[Change::Set(var.clone())]);
    let read = read_key(false, &path);
    let removed = write_key(
        &path,
        &[Change::Delete("中文".into()), Change::Delete("none".into())],
    );
    let after = read_key(false, &path);
    // SAFETY: deletes only the key created above.
    let _ = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, &wide) };
    written.unwrap();
    assert_eq!(read.unwrap(), vec![var]);
    removed.unwrap();
    assert!(after.unwrap().is_empty());
}
