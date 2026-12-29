//! Reminders typed in plain Chinese: "10分钟后 喝水", "明天9点 交报告", "每天 8:30 打卡".

use chrono::{Datelike, Duration, Months, NaiveDate, NaiveDateTime};
use fancy_regex::{Captures, Regex};
use std::sync::LazyLock;

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Repeat {
    #[default]
    None,
    Daily,
    Weekdays,
    Weekly,
}

#[derive(Debug, Clone)]
pub struct Parsed {
    pub text: String,
    pub due: NaiveDateTime,
    pub repeat: Repeat,
}

const NUM: &str = r"(?:\d+(?:\.\d+)?|半|[零一二两三四五六七八九十]+)";
const DAY: &str = "[一二三四五六日天]";

static RELATIVE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?i)^(?:(?<parts>(?:{NUM}\s*个?\s*(?:秒钟?|分钟|分|小时|钟头|天)\s*)+)(?:后|之后|以后)|(?<short>(?:\d+\s*(?:h|min|m|s)\s*)+)(?=\s|$))"
    ))
    .expect("relative pattern")
});

static PART: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?i)(?<n>{NUM})\s*个?\s*(?<u>秒钟?|分钟|分|小时|钟头|天|h|min|m|s)"
    ))
    .expect("part pattern")
});

static ABSOLUTE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&[
        &format!(r"^(?:(?<repeat>每天|每日|工作日|每个工作日|每周(?<rw>{DAY})|每星期(?<rw2>{DAY}))\s*)?"),
        &format!(r"(?:(?<day>今天|今晚|明天|明早|明晚|后天|大后天)|(?<next>下个?)?(?:周|星期|礼拜)(?<wd>{DAY})|(?<m>\d{{1,2}})月(?<d>\d{{1,2}})[日号]?|(?<y>\d{{4}})[-/.](?<m2>\d{{1,2}})[-/.](?<d2>\d{{1,2}}))?\s*"),
        r"(?:(?<ampm>上午|早上|早晨|早|中午|下午|傍晚|晚上|夜里|凌晨)\s*)?",
        r"(?:(?<h>\d{1,2}|[零一二两三四五六七八九十]+)\s*(?:[:：](?<min>\d{2})|点\s*(?:(?<half>半)|(?<qm>\d{1,2}|[零一二三四五六七八九十]+)\s*分?|钟)?|时))?",
    ]
    .concat())
    .expect("absolute pattern")
});

/// The first repeat after `after`.
pub fn next(mut due: NaiveDateTime, repeat: Repeat, after: NaiveDateTime) -> NaiveDateTime {
    if repeat == Repeat::None {
        return due;
    }
    loop {
        due += Duration::days(if repeat == Repeat::Weekly { 7 } else { 1 });
        while repeat == Repeat::Weekdays && weekend(due) {
            due += Duration::days(1);
        }
        if due > after {
            return due;
        }
    }
}

fn weekend(t: NaiveDateTime) -> bool {
    t.weekday().num_days_from_monday() >= 5
}

/// Like "明天 09:00（15 小时 3 分钟后）".
pub fn due_text(due: NaiveDateTime, repeat: Repeat, now: NaiveDateTime) -> String {
    let day = match (due.date() - now.date()).num_days() {
        0 => "今天".to_string(),
        1 => "明天".to_string(),
        2 => "后天".to_string(),
        _ if due.year() == now.year() => format!("{}月{}日", due.month(), due.day()),
        _ => format!("{}年{}月{}日", due.year(), due.month(), due.day()),
    };
    let left = (due - now).num_seconds();
    let when = if left < 60 {
        format!("{} 秒后", left.max(0))
    } else if left < 3600 {
        format!("{} 分钟后", (left + 59) / 60)
    } else if left < 86400 {
        format!("{} 小时 {} 分钟后", left / 3600, left % 3600 / 60)
    } else {
        format!("{} 天后", left / 86400)
    };
    let repeat = match repeat {
        Repeat::None => String::new(),
        Repeat::Daily => "每天 ".into(),
        Repeat::Weekdays => "工作日 ".into(),
        Repeat::Weekly => {
            let name = ["一", "二", "三", "四", "五", "六", "日"];
            format!(
                "每周{} ",
                name[due.weekday().num_days_from_monday() as usize]
            )
        }
    };
    format!("{repeat}{day} {}（{when}）", due.format("%H:%M"))
}

pub fn parse(input: &str, now: NaiveDateTime) -> Option<Parsed> {
    let mut text = input.trim();
    if let Some(rest) = text
        .strip_prefix("提醒我")
        .or_else(|| text.strip_prefix("提醒"))
    {
        text = rest.trim_start();
    } else if text.get(..3).is_some_and(|p| p.eq_ignore_ascii_case("tx ")) {
        text = text[3..].trim_start();
    }
    if text.is_empty() {
        return None;
    }
    match RELATIVE.captures(text).ok()? {
        Some(c) => relative(text, &c, now),
        None => absolute(text, ABSOLUTE.captures(text).ok()??, now),
    }
}

fn relative(text: &str, c: &Captures<str>, now: NaiveDateTime) -> Option<Parsed> {
    let parts = c.name("parts").or_else(|| c.name("short"))?.as_str();
    let mut seconds = 0.0;
    for part in PART.captures_iter(parts) {
        let part = part.ok()?;
        let unit = match part.name("u")?.as_str().to_lowercase().as_str() {
            "秒" | "秒钟" | "s" => 1.0,
            "分" | "分钟" | "m" | "min" => 60.0,
            "小时" | "钟头" | "h" => 3600.0,
            _ => 86400.0,
        };
        seconds += number(part.name("n")?.as_str())? * unit;
    }
    if !(1.0..=366.0 * 86400.0).contains(&seconds) {
        return None;
    }
    Some(Parsed {
        text: message(&text[c.get(0)?.end()..]),
        due: now + Duration::milliseconds((seconds * 1000.0) as i64),
        repeat: Repeat::None,
    })
}

fn absolute(text: &str, c: Captures<str>, now: NaiveDateTime) -> Option<Parsed> {
    let get = |name: &str| c.name(name).map(|m| m.as_str());
    let whole = c.get(0)?;
    let has_date = ["day", "wd", "m", "y"].iter().any(|n| get(n).is_some());
    let has_time = get("h").is_some();
    let has_repeat = get("repeat").is_some();
    if (!has_date && !has_time) || (has_repeat && !has_time && !has_date) {
        return None;
    }
    // A bare number is not a time, e.g. a search for "3".
    if !has_date
        && !has_repeat
        && get("ampm").is_none()
        && whole.as_str().trim().chars().all(|c| c.is_ascii_digit())
    {
        return None;
    }

    let (mut hour, mut minute) = (9u32, 0u32);
    if let Some(h) = get("h") {
        let h = number(h)?;
        if h > 24.0 {
            return None;
        }
        hour = h as u32;
        if let Some(m) = get("min") {
            minute = m.parse().ok()?;
        } else if get("half").is_some() {
            minute = 30;
        } else if let Some(m) = get("qm") {
            minute = number(m).unwrap_or(0.0) as u32;
        }
        if minute > 59 {
            return None;
        }
    }
    let day = get("day").unwrap_or("");
    let ampm = if day == "今晚" || day == "明晚" {
        "晚上"
    } else {
        get("ampm").unwrap_or("")
    };
    // "晚上12点" is the midnight at the end of that day.
    let mut extra_days = 0;
    match ampm {
        "晚上" | "夜里" if hour == 12 => {
            hour = 0;
            extra_days = 1;
        }
        "下午" | "傍晚" | "晚上" | "夜里" if hour < 12 => hour += 12,
        "中午" if hour < 5 => hour += 12,
        "上午" | "早上" | "早晨" | "早" | "凌晨" if hour == 12 => hour = 0,
        _ => {}
    }
    hour %= 24;

    let mut repeat = match get("repeat") {
        None => Repeat::None,
        Some("每天" | "每日") => Repeat::Daily,
        Some("工作日" | "每个工作日") => Repeat::Weekdays,
        Some(_) => Repeat::Weekly,
    };
    let at = |date: NaiveDate| date.and_hms_opt(hour, minute, 0);
    let mut date = now.date();
    let weekly = get("rw").or_else(|| get("rw2"));
    if matches!(day, "明天" | "明早" | "明晚") {
        date += Duration::days(1);
    } else if day == "后天" {
        date += Duration::days(2);
    } else if day == "大后天" {
        date += Duration::days(3);
    } else if let Some(wd) = get("wd").or(weekly) {
        let target = weekday(wd)?;
        let today = now.weekday().num_days_from_monday() as i64;
        let next_week = get("next").is_some();
        let ahead = if next_week {
            7 - today + target
        } else {
            (target - today + 7) % 7
        };
        date += Duration::days(ahead);
        if !next_week && ahead == 0 && at(date)? <= now {
            date += Duration::days(7);
        }
        if weekly.is_some() {
            repeat = Repeat::Weekly;
        }
    } else if get("m").is_some() || get("y").is_some() {
        let year = match get("y") {
            Some(y) => y.parse().ok()?,
            None => now.year(),
        };
        let month = get("m").or_else(|| get("m2"))?.parse().ok()?;
        let day_of_month = get("d").or_else(|| get("d2"))?.parse().ok()?;
        if !(1..=9998).contains(&year) {
            return None;
        }
        date = NaiveDate::from_ymd_opt(year, month, day_of_month)?;
        if get("y").is_none() && at(date)? <= now {
            date = date.checked_add_months(Months::new(12))?;
        }
    }

    date += Duration::days(extra_days);
    let mut due = at(date)?;
    if due <= now && repeat != Repeat::None {
        due = next(due, repeat, now);
    } else if due <= now && !has_date {
        // "3点" at 14:00 means 15:00, not tomorrow's 03:00.
        due += if ampm.is_empty() && hour < 12 && due + Duration::hours(12) > now {
            Duration::hours(12)
        } else {
            Duration::days(1)
        };
    }
    if due <= now {
        return None;
    }
    if repeat == Repeat::Weekdays && weekend(due) {
        due = next(due, repeat, due);
    }
    Some(Parsed {
        text: message(&text[whole.end()..]),
        due,
        repeat,
    })
}

fn message(rest: &str) -> String {
    let mut rest = rest
        .trim()
        .trim_start_matches(['，', ',', '：', ':'])
        .trim();
    if let Some(r) = rest
        .strip_prefix("提醒我")
        .or_else(|| rest.strip_prefix("提醒"))
    {
        rest = r.trim();
    }
    if rest.is_empty() { "提醒" } else { rest }.to_string()
}

fn weekday(c: &str) -> Option<i64> {
    let c = if c == "天" { "日" } else { c };
    "一二三四五六日"
        .chars()
        .position(|d| c.starts_with(d))
        .map(|i| i as i64)
}

/// Digits, 半, or Chinese numerals up to 99.
fn number(s: &str) -> Option<f64> {
    if s == "半" {
        return Some(0.5);
    }
    if let Ok(n) = s.parse() {
        return Some(n);
    }
    let digit = |c: char| match c {
        '两' => Some(2),
        _ => "零一二三四五六七八九".chars().position(|d| d == c),
    };
    let c: Vec<char> = s.chars().collect();
    let Some(ten) = c.iter().position(|&c| c == '十') else {
        return match c[..] {
            [only] => digit(only).map(|n| n as f64),
            _ => None,
        };
    };
    if ten > 1 || c.len() > ten + 2 {
        return None;
    }
    let high = if ten == 0 { 1 } else { digit(c[0])? };
    let low = match c.get(ten + 1) {
        Some(&c) => digit(c)?,
        None => 0,
    };
    Some((high * 10 + low) as f64)
}

#[cfg(test)]
mod tests {
    #[test]
    fn chinese_times() {
        use super::*;
        // Monday 2026-12-28 14:00.
        let now = NaiveDate::from_ymd_opt(2026, 12, 28)
            .unwrap()
            .and_hms_opt(14, 0, 0)
            .unwrap();
        let check = |input: &str, due: &str, text: &str, repeat: Repeat| {
            let r = parse(input, now).unwrap_or_else(|| panic!("{input}"));
            assert_eq!(
                (r.due.format("%m-%d %H:%M").to_string(), r.text, r.repeat),
                (due.to_string(), text.to_string(), repeat),
                "{input}"
            );
        };
        check("10分钟后 喝水", "12-28 14:10", "喝水", Repeat::None);
        check("1小时30分后 开会", "12-28 15:30", "开会", Repeat::None);
        check("半小时后", "12-28 14:30", "提醒", Repeat::None);
        check("2h 走走", "12-28 16:00", "走走", Repeat::None);
        check("下午3点半 打电话", "12-28 15:30", "打电话", Repeat::None);
        check("3点 打电话", "12-28 15:00", "打电话", Repeat::None);
        check("明天9点 交报告", "12-29 09:00", "交报告", Repeat::None);
        check("周五 18:00 写周报", "01-01 18:00", "写周报", Repeat::None);
        check("下周一 8点", "01-04 08:00", "提醒", Repeat::None);
        check("5月20日 纪念日", "05-20 09:00", "纪念日", Repeat::None);
        check("每天 8:30 打卡", "12-29 08:30", "打卡", Repeat::Daily);
        check("工作日 9点 站会", "12-29 09:00", "站会", Repeat::Weekdays);
        check("每周三 十点 例会", "12-30 10:00", "例会", Repeat::Weekly);
        check("提醒我晚上12点睡觉", "12-29 00:00", "睡觉", Repeat::None);
        for bad in ["3", "喝水", "25点", "2月30日 x", "0000-01-01 x", ""] {
            assert!(parse(bad, now).is_none(), "{bad}");
        }
        assert_eq!(
            due_text(now + Duration::minutes(10), Repeat::None, now),
            "今天 14:10（10 分钟后）"
        );
    }
}
