use super::*;

#[test]
fn every_mode_round_trips() {
    let text = "Aa 中文 <a href='x'>&©€😀</a>";
    for mode in [0, 1, 2, 3, 4, 6, 7] {
        for all in [false, true] {
            let encoded = encode(mode, text, 0, all).unwrap();
            assert_eq!(
                decode(mode, &encoded, 0).unwrap(),
                text,
                "mode {mode}: {encoded}"
            );
        }
    }
    assert_eq!(encode(0, "a b中", 0, false).unwrap(), "a%20b%E4%B8%AD");
    assert_eq!(encode(0, "中", 1, false).unwrap(), "%D6%D0");
    assert_eq!(decode(0, "%D6%D0+1%", 1).unwrap(), "中 1%");
    assert_eq!(encode(1, "a😀", 0, false).unwrap(), "a\\ud83d\\ude00");
    assert_eq!(encode(4, "©<", 0, false).unwrap(), "&copy;&lt;");
    assert_eq!(decode(3, "0x48,0x69", 0).unwrap(), "Hi");
    assert!(decode(3, "4g", 0).is_err());
    let host = "https://例子.测试/路径";
    let ascii = encode(5, host, 0, false).unwrap();
    assert!(ascii.starts_with("https://xn--"), "{ascii}");
    assert!(
        decode(5, &ascii, 0)
            .unwrap()
            .starts_with("https://例子.测试/")
    );
}

#[test]
fn bases() {
    let bytes = [0, 0, 1, 250, 251, 252, 253, 254, 255];
    for base in 0..3 {
        let text = pack(base, &bytes, false);
        assert_eq!(unpack(base, &text).unwrap(), bytes, "base {base}: {text}");
    }
    assert_eq!(pack(0, b"hi?>", true), "aGk_Pg");
    assert_eq!(unpack(0, "data:text/plain;base64,aGk=").unwrap(), b"hi");
    assert_eq!(pack(1, b"foo", false), "MZXW6===");
    assert_eq!(pack(2, b"hello world", false), "StV1DL6CwTryKyV");
    assert!(unpack(2, "0").is_none());
    assert!(hex_dump(b"ab").starts_with("00000000  61 62 "));
    assert_eq!(guess_extension(b"%PDF-1.7"), "pdf");
}
