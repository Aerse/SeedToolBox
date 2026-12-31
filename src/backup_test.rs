//! The daily backup in a folder of its own, with the clock given.

use std::{fs, path::Path, path::PathBuf};

use chrono::{NaiveDateTime, TimeDelta};
use zip::ZipArchive;

use super::{Schedule, Status, write};
use crate::safefile::testing;

fn at(text: &str) -> NaiveDateTime {
    text.parse().unwrap()
}

fn setup(name: &str) -> PathBuf {
    let data = testing::folder(name);
    fs::write(data.join("launcher.json"), r#"{"v":1}"#).unwrap();
    data
}

/// The zips in Backups, sorted.
fn names(data: &Path) -> Vec<String> {
    let Ok(dir) = fs::read_dir(data.join("Backups")) else {
        return Vec::new();
    };
    let mut names: Vec<String> = dir
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn check(schedule: &mut Schedule, data: &Path, now: &str) -> Status {
    let mut status = Status::default();
    schedule.check(data, at(now), &mut status);
    status
}

#[test]
fn one_backup_a_day_also_across_midnight_sleep_and_a_clock_set_back() {
    let data = setup("daily");
    let mut schedule = Schedule::default();
    let status = check(&mut schedule, &data, "2025-03-01T08:00:00");
    assert!(status.last.is_some() && status.error.is_none());
    check(&mut schedule, &data, "2025-03-01T23:55:00");
    check(&mut Schedule::default(), &data, "2025-03-01T23:56:00");
    assert_eq!(names(&data).len(), 1);
    check(&mut schedule, &data, "2025-03-02T00:00:00");
    check(&mut schedule, &data, "2025-03-03T00:04:00");
    assert_eq!(names(&data).len(), 3);
    // Asleep for a week: only today is made up.
    check(&mut schedule, &data, "2025-03-10T09:00:00");
    assert_eq!(names(&data).len(), 4);
    check(&mut schedule, &data, "2025-03-02T09:00:00");
    assert_eq!(names(&data).len(), 4);

    let path = data.join("Backups/自动备份_20250310.zip");
    let mut zip = ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
    let file = zip.by_name("launcher.json").unwrap();
    let value: serde_json::Value = serde_json::from_reader(file).unwrap();
    assert_eq!(value["v"], 1);
    fs::remove_dir_all(data).unwrap();
}

#[test]
fn an_empty_or_cut_short_backup_does_not_count() {
    let data = setup("daily-empty");
    fs::create_dir_all(data.join("Backups")).unwrap();
    let today = data.join("Backups/自动备份_20250301.zip");
    fs::write(&today, "PK half").unwrap();
    check(&mut Schedule::default(), &data, "2025-03-01T08:00:00");
    assert!(ZipArchive::new(fs::File::open(today).unwrap()).is_ok());
    assert_eq!(names(&data), ["自动备份_20250301.zip"]);
    fs::remove_dir_all(data).unwrap();
}

#[test]
fn a_failure_is_reported_and_tried_again_ever_more_slowly() {
    let data = setup("daily-fail");
    // Nothing can be written under a file.
    fs::write(data.join("Backups"), "in the way").unwrap();
    let mut schedule = Schedule::default();
    let mut now = at("2025-03-01T08:00:00");
    let mut waits = Vec::new();
    for _ in 0..6 {
        let mut status = Status::default();
        schedule.check(&data, now, &mut status);
        assert!(status.error.is_some() && status.last.is_none());
        let next = status.retry.unwrap();
        let mut wait = 1;
        // Until the next try nothing happens.
        loop {
            let mut quiet = Status::default();
            let mut probe = Schedule {
                failed: schedule.failed,
            };
            probe.check(&data, now + TimeDelta::minutes(wait), &mut quiet);
            if quiet.error.is_some() {
                break;
            }
            wait += 1;
        }
        waits.push(wait);
        now += TimeDelta::minutes(wait);
        assert_eq!(next, now.format("%H:%M").to_string());
    }
    assert_eq!(waits, [5, 10, 20, 40, 60, 60]);
    fs::remove_file(data.join("Backups")).unwrap();
    // A clock set back does not wait.
    let status = check(&mut schedule, &data, "2025-03-01T07:00:00");
    assert!(status.error.is_none() && status.last.is_some());
    fs::remove_dir_all(data).unwrap();
}

#[test]
fn rotation_keeps_seven_and_touches_nothing_else() {
    let data = setup("daily-rotate");
    fs::create_dir_all(data.join("Backups")).unwrap();
    let mine = [
        "手动备份_20200101_000000.zip",
        "恢复前_20200101_000000.zip",
        "自动备份_20200101 (keep).zip",
        "自动备份_old.zip",
    ];
    for name in mine {
        fs::write(data.join("Backups").join(name), "x").unwrap();
    }
    let mut schedule = Schedule::default();
    for day in 1..=7 {
        check(&mut schedule, &data, &format!("2025-03-0{day}T08:00:00"));
    }
    assert_eq!(names(&data).len(), 7 + mine.len());
    check(&mut schedule, &data, "2025-03-08T08:00:00");
    let now = names(&data);
    assert_eq!(now.len(), 7 + mine.len());
    assert!(!now.contains(&"自动备份_20250301.zip".into()));
    // Older than all kept, after the clock was set back: still not thrown away at once.
    check(&mut schedule, &data, "2024-01-01T08:00:00");
    let now = names(&data);
    assert!(now.contains(&"自动备份_20240101.zip".into()));
    assert!(mine.iter().all(|m| now.contains(&m.to_string())));
    assert_eq!(now.len(), 7 + mine.len());
    fs::remove_dir_all(data).unwrap();
}

#[test]
fn manual_and_daily_backups_at_once_are_both_whole() {
    let data = setup("daily-both");
    fs::write(data.join("big.txt"), "x".repeat(4_000_000)).unwrap();
    let manual = data.join("Backups/手动备份_1.zip");
    std::thread::scope(|scope| {
        scope.spawn(|| check(&mut Schedule::default(), &data, "2025-03-01T08:00:00"));
        scope.spawn(|| {
            let _busy = super::busy();
            write(&data, &manual, false).unwrap();
        });
    });
    for name in names(&data) {
        let path = data.join("Backups").join(name);
        assert_eq!(
            ZipArchive::new(fs::File::open(path).unwrap())
                .unwrap()
                .len(),
            2
        );
    }
    assert_eq!(names(&data).len(), 2);
    fs::remove_dir_all(data).unwrap();
}

#[test]
fn zip_round_trip_skips_backups() {
    let root = testing::folder("zip-round-trip");
    let (data, out) = (root.join("data"), root.join("out"));
    fs::create_dir_all(data.join("Backups")).unwrap();
    fs::write(data.join("launcher.json"), "{}").unwrap();
    fs::write(data.join("Backups/old.zip"), "x").unwrap();
    write(&data, &root.join("b.zip"), false).unwrap();
    ZipArchive::new(fs::File::open(root.join("b.zip")).unwrap())
        .unwrap()
        .extract(&out)
        .unwrap();
    assert!(out.join("launcher.json").exists());
    assert!(!out.join("Backups").exists());
    fs::remove_dir_all(root).unwrap();
}
