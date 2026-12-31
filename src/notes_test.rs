//! Notes against a file in a folder of its own.

use std::{fs, path::Path, path::PathBuf, time::Duration};

use gpui_kit::{AppContext as _, Entity, TestAppContext};

use super::Notes;
use crate::recovery::Recover;
use crate::safefile::testing;
use crate::store::Kept;
use crate::sync::files::{self, State};

const SAVED: &str = r#"{"Notes":[{"Id":"a","Text":"mine"}]}"#;

fn open(path: PathBuf, cx: &mut TestAppContext) -> Entity<Notes> {
    cx.new(|cx| {
        let quit = cx.on_app_quit(|_, _| async {});
        Notes::open(Kept::open(path), quit, cx)
    })
}

fn text(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

fn wait(cx: &mut TestAppContext, seconds: u64) {
    for _ in 0..seconds {
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn an_unreadable_file_is_kept_and_read_once_it_can_be(cx: &mut TestAppContext) {
    let dir = testing::folder("notes-locked");
    let path = dir.join("notes.json");
    fs::write(&path, SAVED).unwrap();
    let held = testing::lock(&path);
    let notes = open(path.clone(), cx);
    cx.update(|cx| {
        notes.update(cx, |notes, cx| {
            assert!(notes.locked());
            assert!(notes.add(cx).is_empty());
            notes.set_hotkeys(["F1".into(), String::new()], cx);
        })
    });
    wait(cx, 2);
    drop(held);
    assert_eq!(text(&path), SAVED);
    wait(cx, 1);
    cx.update(|cx| {
        notes.read_with(cx, |notes, _| {
            assert!(!notes.locked());
            assert_eq!(notes.sync_list()[0].text, "mine");
        })
    });
    fs::remove_dir_all(dir).unwrap();
}

#[gpui_kit::test]
fn a_damaged_file_waits_for_the_user(cx: &mut TestAppContext) {
    let dir = testing::folder("notes-broken");
    let path = dir.join("notes.json");
    fs::write(&path, "half").unwrap();
    fs::write(dir.join("notes.json.bak"), SAVED).unwrap();
    let state = State {
        known_notes: ["a", "newer-than-the-backup"].map(String::from).into(),
        ..Default::default()
    };
    files::save_state(&dir, &state).unwrap();
    let notes = open(path.clone(), cx);
    cx.update(|cx| {
        notes.update(cx, |notes, cx| {
            // The backup is shown but not written back by itself.
            assert_eq!(notes.sync_list().len(), 1);
            notes.remove("a", cx);
            assert_eq!(notes.sync_list().len(), 1);
        })
    });
    wait(cx, 2);
    assert_eq!(text(&path), "half");
    cx.update(|cx| notes.update(cx, |notes, cx| notes.recover(Recover::Backup, cx)));
    assert_eq!(text(&path), SAVED);
    // Sync must not pass on as a deletion what the backup lacks.
    assert!(files::load_state(&dir).unwrap().known_notes.is_empty());
    fs::remove_dir_all(dir).unwrap();
}

#[gpui_kit::test]
fn a_failed_save_is_repeated(cx: &mut TestAppContext) {
    let dir = testing::folder("notes-retry");
    let path = dir.join("notes.json");
    // A first start writes the file, then keeps the previous version.
    let notes = open(path.clone(), cx);
    let id = cx.update(|cx| notes.update(cx, |notes, cx| notes.add(cx)));
    wait(cx, 1);
    assert!(text(&path).contains(&id));

    let held = testing::pin(&path);
    cx.update(|cx| {
        notes.update(cx, |notes, cx| {
            notes.set_text(&id, "later".into(), cx);
        })
    });
    wait(cx, 1);
    cx.update(|cx| notes.read_with(cx, |notes, _| assert!(notes.kept.failed.is_some())));
    drop(held);
    // The wait between tries is measured by the real clock.
    std::thread::sleep(Duration::from_millis(2100));
    wait(cx, 1);
    assert!(text(&path).contains("later"));
    assert!(dir.join("notes.json.bak").exists());
    fs::remove_dir_all(dir).unwrap();
}

#[gpui_kit::test]
fn retrying_after_an_outside_change_deletes_nothing_in_the_cloud(cx: &mut TestAppContext) {
    let dir = testing::folder("notes-changed");
    let path = dir.join("notes.json");
    fs::write(&path, SAVED).unwrap();
    let notes = open(path.clone(), cx);
    // Another program puts an older version in place; the next save notices.
    fs::write(&path, r#"{"Notes":[]}"#).unwrap();
    cx.update(|cx| notes.update(cx, |notes, cx| notes.add(cx)));
    wait(cx, 2);
    let state = State {
        known_notes: ["a".to_string()].into(),
        ..Default::default()
    };
    files::save_state(&dir, &state).unwrap();
    cx.update(|cx| notes.update(cx, |notes, cx| notes.recover(Recover::Retry, cx)));
    assert!(files::load_state(&dir).unwrap().known_notes.is_empty());
    fs::remove_dir_all(dir).unwrap();
}
