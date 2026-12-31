//! The log and the report, with a marker planted wherever something private could be.

use std::{fs, io, panic::Location, path::Path};

use super::{Cause, Log, file_name, report};
use crate::safefile::testing;

const MARK: &str = "SECRET-7f3a";

fn text(data: &Path, name: &str) -> String {
    fs::read_to_string(data.join("Logs").join(name)).unwrap_or_default()
}

#[test]
fn private_text_never_reaches_the_log_or_the_report() {
    let root = testing::folder("diag-private");
    let data = root.join(MARK);
    fs::create_dir_all(&data).unwrap();
    fs::write(data.join("api.json"), format!("{{\"token\":\"{MARK}\"")).unwrap();
    fs::write(data.join("ssh.json"), format!("\"{MARK}\"")).unwrap();
    fs::write(data.join(format!("{MARK}.json")), "{}").unwrap();

    let mut log = Log::new(&data, "app");
    let error = anyhow::Error::from(io::Error::other(MARK)).context(MARK);
    log.error("backup", "daily", Cause::of(&error), Location::caller());
    let named = file_name(&data.join(format!("{MARK}.json")));
    log.error(named, "read", Cause::DAMAGED, Location::caller());

    let report = report(&data, None, &log.failing());
    for found in [&report, &text(&data, "app.log")] {
        assert!(!found.contains(MARK), "{found}");
    }
    assert!(report.contains("api.json 损坏"), "{report}");
    assert!(report.contains("ssh.json 正常"));
    assert!(report.contains("backup daily io"));
    assert!(text(&data, "app.log").contains("at=diag_test.rs:"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn repeats_are_counted_and_recovery_clears_them() {
    let data = testing::folder("diag-repeat");
    let mut log = Log::new(&data, "app");
    for _ in 0..25 {
        log.error("sync", "run", Cause::OTHER, Location::caller());
    }
    assert_eq!(text(&data, "app.log").lines().count(), 2);
    assert!(log.failing()[0].contains("25 次"));
    log.ok("sync", "run");
    log.ok("sync", "run");
    assert!(log.failing().is_empty());
    let written = text(&data, "app.log");
    assert_eq!(written.lines().count(), 3);
    assert!(written.contains("recovered sync run count=25"));
    fs::remove_dir_all(data).unwrap();
}

#[test]
fn the_log_is_turned_over_and_two_processes_do_not_share_one() {
    let data = testing::folder("diag-rotate");
    let app = Log::new(&data, "app");
    let workbench = Log::new(&data, "workbench");
    std::thread::scope(|scope| {
        for log in [&app, &workbench] {
            scope.spawn(move || {
                for _ in 0..9000 {
                    log.write("info test line that is long enough to fill the file soon");
                }
            });
        }
    });
    for name in ["app", "workbench"] {
        for file in [
            format!("{name}.log"),
            format!("{name}.1.log"),
            format!("{name}.2.log"),
        ] {
            let size = fs::metadata(data.join("Logs").join(&file)).unwrap().len();
            assert!(size <= super::LIMIT, "{file} {size}");
        }
    }
    assert_eq!(fs::read_dir(data.join("Logs")).unwrap().count(), 6);
    fs::remove_dir_all(data).unwrap();
}

#[test]
fn a_log_folder_that_cannot_be_written_is_ignored() {
    let data = testing::folder("diag-blocked");
    fs::write(data.join("Logs"), "in the way").unwrap();
    let mut log = Log::new(&data, "app");
    log.error("a", "b", Cause::OTHER, Location::caller());
    log.ok("a", "b");
    assert!(report(&data, None, &[]).contains("版本"));
    fs::remove_dir_all(data).unwrap();
}

/// Runs only in the process the next test starts.
#[test]
fn panic_in_a_child() {
    let Some(data) = std::env::var_os("STB_PANIC_DIR") else {
        return;
    };
    super::init(Path::new(&data), "app");
    let _ = std::thread::spawn(|| panic!("{MARK}")).join();
}

#[test]
fn a_panic_is_recorded_without_its_message() {
    let data = testing::folder("diag-panic");
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["diag::tests::panic_in_a_child", "--exact"])
        .env("STB_PANIC_DIR", &data)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
    let log = text(&data, "app.log");
    assert!(
        log.contains("error app panic failed at=diag_test.rs:"),
        "{log}"
    );
    assert!(!log.contains(MARK));
    fs::remove_dir_all(data).unwrap();
}
