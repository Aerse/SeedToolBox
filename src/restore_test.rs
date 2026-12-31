//! Restores in a folder of their own, with failures put in on purpose.

use std::{collections::BTreeMap, fs, io, io::Write as _, path::Path, path::PathBuf};

use zip::{ZipWriter, write::SimpleFileOptions};

use super::{Outcome, Step, apply, apply_with, stage, unfinished};
use crate::safefile::testing;

fn zip(path: &Path, entries: &[(&str, &str)]) {
    let mut zip = ZipWriter::new(fs::File::create(path).unwrap());
    for (name, text) in entries {
        zip.start_file(*name, SimpleFileOptions::default()).unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}

/// Every file of the data folder except the backups.
fn snapshot(data: &Path) -> BTreeMap<String, String> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                if path != root.join("Backups") {
                    walk(root, &path, out);
                }
            } else {
                let name = path.strip_prefix(root).unwrap().to_string_lossy();
                out.insert(name.replace('\\', "/"), fs::read_to_string(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(data, data, &mut out);
    out
}

/// A data folder with something in it and a backup that replaces two files and adds one.
fn setup(name: &str) -> (PathBuf, PathBuf) {
    let root = testing::folder(name);
    let data = root.join("Data");
    fs::create_dir_all(&data).unwrap();
    fs::write(data.join("launcher.json"), r#"{"v":"now"}"#).unwrap();
    fs::write(data.join("notes.json"), r#"{"v":"now"}"#).unwrap();
    fs::write(data.join("only-here.json"), "kept").unwrap();
    let backup = root.join("backup.zip");
    zip(
        &backup,
        &[
            ("launcher.json", r#"{"v":"then"}"#),
            ("notes.json", r#"{"v":"then"}"#),
            ("added.txt", "then"),
        ],
    );
    (data, backup)
}

fn done(data: &Path) {
    fs::remove_dir_all(data.parent().unwrap()).unwrap();
}

#[test]
fn replaces_what_the_backup_has_and_nothing_else() {
    let (data, backup) = setup("restore-plain");
    fs::write(data.join("notes.json.bak"), "previous").unwrap();
    stage(&data, &backup).unwrap();
    assert!(unfinished(&data));
    assert_eq!(snapshot(&data)["launcher.json"], r#"{"v":"now"}"#);
    let restored = Outcome::Restored { sync_paused: false };
    assert_eq!(apply(&data, false), restored);
    let now = snapshot(&data);
    assert_eq!(now["launcher.json"], r#"{"v":"then"}"#);
    assert_eq!(now["added.txt"], "then");
    assert_eq!(now["only-here.json"], "kept");
    assert!(!now.contains_key("notes.json.bak"));
    assert!(!data.join("Backups/restore").exists() && !unfinished(&data));
    assert_eq!(apply(&data, false), Outcome::Nothing);
    // The data from before is also in a zip.
    let aside = fs::read_dir(data.join("Backups")).unwrap().count();
    assert_eq!(aside, 1);
    done(&data);
}

#[test]
fn a_bad_backup_changes_nothing() {
    let (data, backup) = setup("restore-bad");
    let before = snapshot(&data);
    for entries in [
        &[("other.json", "{}")][..],
        &[("launcher.json", "{}"), ("notes.json", "half")],
        &[("launcher.json", "{}"), ("../escape.txt", "x")],
    ] {
        zip(&backup, entries);
        assert!(stage(&data, &backup).is_err());
    }
    fs::write(&backup, "not a zip").unwrap();
    assert!(stage(&data, &backup).is_err());
    assert_eq!(snapshot(&data), before);
    assert!(!unfinished(&data) && !data.join("Backups/restore.tmp").exists());
    assert_eq!(apply(&data, false), Outcome::Nothing);
    done(&data);
}

#[test]
fn a_write_that_fails_is_undone_and_not_repeated() {
    for at in ["added.txt", "launcher.json", "notes.json"] {
        let (data, backup) = setup("restore-fail");
        let before = snapshot(&data);
        stage(&data, &backup).unwrap();
        let outcome = apply_with(&data, false, &mut |step, path| match step == Step::Replace
            && path == at
        {
            true => Err(io::Error::other("full")),
            false => Ok(()),
        });
        assert!(matches!(outcome, Outcome::RolledBack(_)), "{outcome:?}");
        assert_eq!(snapshot(&data), before);
        assert_eq!(apply(&data, false), Outcome::Nothing);
        assert_eq!(snapshot(&data), before);
        done(&data);
    }
}

#[test]
fn a_file_that_cannot_be_replaced_stops_the_whole_restore() {
    let (data, backup) = setup("restore-pinned");
    let before = snapshot(&data);
    stage(&data, &backup).unwrap();
    let held = testing::pin(&data.join("notes.json"));
    assert!(matches!(apply(&data, false), Outcome::RolledBack(_)));
    drop(held);
    assert_eq!(snapshot(&data), before);
    done(&data);
}

#[test]
fn an_interrupted_restore_is_undone_at_the_next_start() {
    let (data, backup) = setup("restore-crash");
    let before = snapshot(&data);
    stage(&data, &backup).unwrap();
    let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        apply_with(&data, false, &mut |step, path| {
            assert!(step != Step::Replace || path != "notes.json", "power off");
            Ok(())
        })
    }));
    assert!(crashed.is_err() && unfinished(&data));
    assert_ne!(snapshot(&data), before);
    assert!(matches!(apply(&data, false), Outcome::RolledBack(_)));
    assert_eq!(snapshot(&data), before);
    assert_eq!(apply(&data, false), Outcome::Nothing);
    done(&data);
}

#[test]
fn an_undo_that_fails_keeps_everything_and_is_tried_again() {
    let (data, backup) = setup("restore-undo");
    let before = snapshot(&data);
    stage(&data, &backup).unwrap();
    let outcome = apply_with(&data, false, &mut |step, path| match (step, path) {
        (Step::Replace, "notes.json") | (Step::Undo, "launcher.json") => {
            Err(io::Error::other("locked"))
        }
        _ => Ok(()),
    });
    assert!(matches!(outcome, Outcome::Broken(_)), "{outcome:?}");
    assert!(unfinished(&data));
    assert!(data.join("Backups/restore/old/launcher.json").exists());
    assert!(matches!(apply(&data, false), Outcome::RolledBack(_)));
    assert_eq!(snapshot(&data), before);
    done(&data);
}

#[test]
fn leftovers_that_cannot_be_removed_are_never_applied_again() {
    let (data, backup) = setup("restore-clean");
    stage(&data, &backup).unwrap();
    let keep = &mut |step, _: &str| match step {
        Step::Cleanup => Err(io::Error::other("busy")),
        _ => Ok(()),
    };
    assert!(matches!(
        apply_with(&data, false, keep),
        Outcome::Restored { .. }
    ));
    assert!(!unfinished(&data));
    fs::write(data.join("launcher.json"), "edited since").unwrap();
    assert_eq!(apply_with(&data, false, keep), Outcome::Nothing);
    assert_eq!(apply_with(&data, false, keep), Outcome::Nothing);
    assert_eq!(snapshot(&data)["launcher.json"], "edited since");
    done(&data);
}

#[test]
fn a_running_workbench_cancels() {
    let (data, backup) = setup("restore-busy");
    let before = snapshot(&data);
    stage(&data, &backup).unwrap();
    assert!(matches!(apply(&data, true), Outcome::Cancelled(_)));
    assert_eq!(apply(&data, false), Outcome::Nothing);
    assert_eq!(snapshot(&data), before);
    done(&data);
}

#[test]
fn sync_is_paused_and_cannot_undo_the_restore() {
    let (data, backup) = setup("restore-sync");
    fs::write(data.join("sync.json"), r#"{"Enabled":true,"User":"u"}"#).unwrap();
    fs::create_dir_all(data.join("Sync/pending")).unwrap();
    let state = r#"{"KnownNotes":["a"],"KnownClips":["b"],"PendingOver":{"launcher":"h"}}"#;
    fs::write(data.join("Sync/state.json"), state).unwrap();
    fs::write(data.join("Sync/pending/launcher.json"), r#"{"v":"cloud"}"#).unwrap();
    // What the backup remembers about sync stays in the backup.
    zip(
        &backup,
        &[
            ("launcher.json", r#"{"v":"then"}"#),
            ("Sync/state.json", r#"{"KnownNotes":["zip"]}"#),
        ],
    );
    let before = snapshot(&data);

    stage(&data, &backup).unwrap();
    let held = testing::pin(&data.join("sync.json"));
    assert!(matches!(apply(&data, false), Outcome::RolledBack(_)));
    drop(held);
    assert_eq!(snapshot(&data), before);

    stage(&data, &backup).unwrap();
    let restored = Outcome::Restored { sync_paused: true };
    assert_eq!(apply(&data, false), restored);
    let now = snapshot(&data);
    assert!(now["sync.json"].contains(r#""Enabled": false"#));
    assert!(!now.contains_key("Sync/pending/launcher.json"));
    assert!(
        now.keys()
            .any(|k| k.starts_with("Sync/conflicts/launcher-pending-"))
    );
    let state = crate::sync::files::load_state(&data).unwrap();
    assert!(state.known_notes.is_empty() && state.known_clips.is_empty());
    assert!(state.pending_over.is_empty());
    crate::sync::files::apply_pending(&data);
    assert_eq!(snapshot(&data)["launcher.json"], r#"{"v":"then"}"#);
    done(&data);
}

#[test]
fn a_restore_left_by_an_earlier_version_is_not_applied() {
    let (data, _) = setup("restore-legacy");
    let before = snapshot(&data);
    fs::create_dir_all(data.join("Backups/pending-restore")).unwrap();
    fs::write(data.join("Backups/pending-restore/launcher.json"), "{}").unwrap();
    assert!(matches!(apply(&data, false), Outcome::Cancelled(_)));
    assert_eq!(apply(&data, false), Outcome::Nothing);
    assert_eq!(snapshot(&data), before);
    done(&data);
}
