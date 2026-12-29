//! Timestamp and date parsing, formatting and arithmetic.

use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, NaiveDateTime};

pub const WEEKDAYS: [&str; 7] = [
    "星期一",
    "星期二",
    "星期三",
    "星期四",
    "星期五",
    "星期六",
    "星期日",
];

/// A date with optional time, and the offset if the text carried one.
pub fn parse_date(text: &str) -> Option<(NaiveDateTime, Option<i32>)> {
    let text = text.trim();
    if let Ok(t) =
        DateTime::parse_from_rfc3339(text).or_else(|_| DateTime::parse_from_rfc2822(text))
    {
        return Some((t.naive_local(), Some(t.offset().local_minus_utc())));
    }
    let (text, offset) = match text.strip_suffix(['Z', 'z']) {
        Some(rest) => (rest, Some(0)),
        None => split_offset(text),
    };
    let clean = text
        .replace(['/', '.', '年', '月'], "-")
        .replace(['日', 'T'], " ");
    let mut parts = clean.splitn(2, ' ').map(str::trim);
    let date = parts.next()?;
    let date = NaiveDate::parse_from_str(date.trim_end_matches('-'), "%Y-%m-%d")
        .or_else(|_| NaiveDate::parse_from_str(date, "%Y%m%d"))
        .ok()?;
    let rest = parts.next().unwrap_or("");
    let time = if rest.is_empty() {
        date.and_hms_opt(0, 0, 0)?
    } else {
        // A '.' before the milliseconds was turned into '-' above.
        let rest = rest.replace('-', ".");
        let time = ["%H:%M:%S%.f", "%H:%M"]
            .iter()
            .find_map(|f| chrono::NaiveTime::parse_from_str(&rest, f).ok())?;
        date.and_time(time)
    };
    Some((time, offset))
}

/// Splits a trailing "+08:00" or "-0530" off a date with a time.
fn split_offset(text: &str) -> (&str, Option<i32>) {
    let Some(at) = text.rfind(['+', '-']) else {
        return (text, None);
    };
    let (head, tail) = text.split_at(at);
    let digits = tail[1..].replace(':', "");
    if !head.contains(':') || digits.len() != 4 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return (text, None);
    }
    let value: i32 = digits.parse().unwrap_or(0);
    let seconds = (value / 100 * 60 + value % 100) * 60;
    let sign = if tail.starts_with('-') { -1 } else { 1 };
    (head.trim_end(), Some(sign * seconds))
}

pub fn offset_text(seconds: i32) -> String {
    let sign = if seconds < 0 { '-' } else { '+' };
    let minutes = seconds.abs() / 60;
    format!("{sign}{:02}:{:02}", minutes / 60, minutes % 60)
}

/// The list of formats of one instant. `zone` is the description of the chosen zone.
pub fn formats(time: DateTime<FixedOffset>, now_millis: i64, zone: &str) -> String {
    let utc = time.to_utc();
    let offset = offset_text(time.offset().local_minus_utc());
    let compact = offset.replace(':', "");
    let weekday = WEEKDAYS[time.weekday().num_days_from_monday() as usize];
    let week = time.iso_week();
    let week_year = if week.year() != time.year() {
        format!("{} 年", week.year())
    } else {
        String::new()
    };
    let hours = (time.timestamp_millis() - now_millis) as f64 / 3_600_000.0;
    let side = if hours < 0.0 { "前" } else { "后" };
    let relative = if hours.abs() < 24.0 {
        format!("{} 小时{side}", number(hours.abs(), 1))
    } else {
        format!("{} 天{side}", number(hours.abs() / 24.0, 1))
    };
    // 100 ns ticks since 0001-01-01 and since 1601-01-01.
    let hundred_ns =
        time.timestamp() as i128 * 10_000_000 + i128::from(time.timestamp_subsec_nanos() / 100);
    let filetime = hundred_ns + 116_444_736_000_000_000;
    let filetime = if filetime < 0 {
        "（超出范围）".into()
    } else {
        filetime.to_string()
    };
    let lines = [
        ("本地格式", time.format("%Y-%m-%d %H:%M:%S").to_string()),
        (
            "ISO 8601",
            time.format("%Y-%m-%dT%H:%M:%S%.3f%:z").to_string(),
        ),
        (
            "ISO 8601 UTC",
            utc.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
        ),
        ("ISO 8601 基本", time.format("%Y%m%dT%H%M%S%z").to_string()),
        ("RFC 3339", time.format("%Y-%m-%dT%H:%M:%S%:z").to_string()),
        (
            "RFC 1123 / HTTP",
            utc.format("%a, %d %b %Y %H:%M:%S GMT").to_string(),
        ),
        (
            "RFC 2822 / 邮件",
            format!("{} {compact}", time.format("%a, %d %b %Y %H:%M:%S")),
        ),
        (
            "中文",
            format!(
                "{}年{}月{}日 {weekday} {}",
                time.year(),
                time.month(),
                time.day(),
                time.format("%H:%M:%S")
            ),
        ),
        (
            ".NET 往返 (o)",
            format!(
                "{}.{:07}{offset}",
                time.format("%Y-%m-%dT%H:%M:%S"),
                time.timestamp_subsec_nanos() / 100
            ),
        ),
        ("Unix 秒", time.timestamp().to_string()),
        ("Unix 毫秒", time.timestamp_millis().to_string()),
        (
            ".NET Ticks",
            (hundred_ns + 621_355_968_000_000_000).to_string(),
        ),
        ("Windows FILETIME", filetime),
        (
            "星期 / 周数",
            format!(
                "{weekday}，ISO {week_year}第 {} 周，一年中第 {} 天",
                week.week(),
                time.ordinal()
            ),
        ),
        ("时区", format!("{zone}，UTC{offset}")),
        ("距离现在", relative),
    ];
    let line = |(name, value): &(&str, String)| {
        let wide = name.chars().filter(|c| !c.is_ascii()).count();
        let pad = 17usize.saturating_sub(name.chars().count() + wide);
        format!("{name}{}{value}", " ".repeat(pad))
    };
    lines.iter().map(line).collect::<Vec<_>>().join("\n")
}

/// At most `digits` decimals, without trailing zeros.
fn number(value: f64, digits: usize) -> String {
    let text = format!("{value:.digits$}");
    match text.contains('.') {
        true => text.trim_end_matches('0').trim_end_matches('.').to_string(),
        false => text,
    }
}
