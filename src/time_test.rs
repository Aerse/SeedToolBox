use chrono::{DateTime, NaiveDateTime};
use num_bigint::BigInt;

use crate::{datemath, radix, timeconv, timezone};

fn date(text: &str) -> NaiveDateTime {
    timeconv::parse_date(text).unwrap().0
}

#[test]
fn dates_parse_with_and_without_offset() {
    assert_eq!(timeconv::parse_date("2026/9/23 20:30").unwrap().1, None);
    for text in [
        "2026-09-23 20:30:00 +08:00",
        "2026-09-23T20:30:00+08:00",
        "2026年9月23日 20:30:00 +0800",
    ] {
        let (t, offset) = timeconv::parse_date(text).unwrap();
        assert_eq!(
            (t, offset),
            (date("2026-09-23 20:30:00"), Some(28800)),
            "{text}"
        );
    }
    assert_eq!(
        date("2026-09-23 20:30:00.250")
            .and_utc()
            .timestamp_subsec_millis(),
        250
    );
    assert_eq!(timeconv::parse_date("2026-09-23Z").unwrap().1, Some(0));
    assert!(timeconv::parse_date("2026-02-30").is_none());
    assert!(timeconv::parse_date("abc").is_none());
}

#[test]
fn formats_of_the_epoch() {
    let time = DateTime::from_timestamp(0, 0).unwrap().fixed_offset();
    let text = timeconv::formats(time, 0, "UTC");
    assert!(
        text.contains(".NET Ticks       621355968000000000"),
        "{text}"
    );
    assert!(text.contains("116444736000000000"));
    assert!(text.contains("Thu, 01 Jan 1970 00:00:00 GMT"));
}

#[test]
fn date_arithmetic() {
    let end = datemath::add(date("2024-01-31"), [0, 1, 1, 0, 0, 0]);
    assert_eq!(end, Some(date("2024-03-01")));
    let text = datemath::duration(date("2024-03-01"), date("2024-01-31"));
    assert!(text.contains("-30 天 0 小时"), "{text}");
    assert!(text.contains("-0 年 1 个月 1 天"), "{text}");
    assert!(text.contains("工作日      -22 天"), "{text}");
}

#[test]
fn bases_and_floats() {
    let value = radix::parse("-0xF_F", 16).unwrap();
    assert_eq!(value, BigInt::from(-255));
    assert!(radix::parse("12", 2).is_none());
    assert!(radix::parse("中文", 16).is_none());
    assert_eq!(radix::format(&value, 2), "-11111111");
    assert!(radix::bit_view(&value, 16).contains("0xFF01"));
    assert!(radix::bit_view(&value, 8).contains("超出 8 位"));
    assert!(radix::float_view("0.1", true).contains("0x3DCCCCCD"));
    assert!(radix::float_view("0x7FF0000000000000", false).contains("无穷大"));
}

#[test]
fn system_zones_include_china() {
    let (zones, current) = timezone::zones();
    assert!(current < zones.len());
    let noon = date("2026-09-23 12:00:00");
    assert!(
        zones
            .iter()
            .any(|z| z.offset_at_utc(noon) == 28800 && z.offset_at_local(noon) == 28800)
    );
}
