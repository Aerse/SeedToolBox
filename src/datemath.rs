//! Date addition and the breakdown of a duration.

use chrono::{Datelike, Days, Months, NaiveDateTime, TimeDelta, Weekday};

/// Adds years, months, days, hours, minutes and seconds in that order.
pub fn add(start: NaiveDateTime, amounts: [i64; 6]) -> Option<NaiveDateTime> {
    let shift_months = |t: NaiveDateTime, n: i64| {
        let count = Months::new(u32::try_from(n.unsigned_abs()).ok()?);
        if n < 0 {
            t.checked_sub_months(count)
        } else {
            t.checked_add_months(count)
        }
    };
    let [years, months, days, hours, minutes, seconds] = amounts;
    let t = shift_months(start, years.checked_mul(12)?)?;
    let t = shift_months(t, months)?;
    let count = Days::new(days.unsigned_abs());
    let t = if days < 0 {
        t.checked_sub_days(count)
    } else {
        t.checked_add_days(count)
    }?;
    let t = t.checked_add_signed(TimeDelta::try_hours(hours)?)?;
    let t = t.checked_add_signed(TimeDelta::try_minutes(minutes)?)?;
    let t = t.checked_add_signed(TimeDelta::try_seconds(seconds)?)?;
    (1..=9999).contains(&t.year()).then_some(t)
}

/// `a` and `b` as wall clock times in the same offset.
pub fn duration(a: NaiveDateTime, b: NaiveDateTime) -> String {
    let span = b - a;
    let sign = if span < TimeDelta::zero() { "-" } else { "" };
    let total = span.num_seconds().unsigned_abs();
    let (from, to) = if a <= b { (a, b) } else { (b, a) };
    let mut months =
        (to.year() - from.year()) as i64 * 12 + i64::from(to.month()) - i64::from(from.month());
    let after = |n: i64| add(from, [0, n, 0, 0, 0, 0]).unwrap_or(from);
    if after(months) > to {
        months -= 1;
    }
    let rest = (to - after(months)).num_seconds().unsigned_abs();
    let parts = |s: u64| {
        format!(
            "{} 天 {} 小时 {} 分 {} 秒",
            s / 86400,
            s / 3600 % 24,
            s / 60 % 60,
            s % 60
        )
    };
    let decimal = |value: f64, digits: usize| {
        let text = format!("{value:.digits$}");
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    };
    let t = total as f64;
    [
        format!("相差        {sign}{}", parts(total)),
        format!(
            "按年月      {sign}{} 年 {} 个月 {}",
            months / 12,
            months % 12,
            parts(rest)
        ),
        format!("总周数      {sign}{} 周", decimal(t / 604_800.0, 2)),
        format!("总天数      {sign}{} 天", decimal(t / 86400.0, 4)),
        format!("总小时      {sign}{} 小时", decimal(t / 3600.0, 2)),
        format!("总分钟      {sign}{} 分", decimal(t / 60.0, 2)),
        format!("总秒数      {sign}{total} 秒"),
        format!(
            "工作日      {sign}{} 天（周一至周五，不含结束日，不计节假日）",
            work_days(from, to)
        ),
    ]
    .join("\n")
}

fn work_days(from: NaiveDateTime, to: NaiveDateTime) -> i64 {
    let total = (to.date() - from.date()).num_days();
    let weeks = total / 7;
    let rest = (weeks * 7..total)
        .filter_map(|d| from.date().checked_add_days(Days::new(d as u64)))
        .filter(|d| !matches!(d.weekday(), Weekday::Sat | Weekday::Sun))
        .count() as i64;
    weeks * 5 + rest
}
