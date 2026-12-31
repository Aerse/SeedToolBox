//! The page against a file in a folder of its own.

use std::{cell::RefCell, fs, path::Path, path::PathBuf, rc::Rc, time::Duration};

use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};

use super::ApiView;
use crate::safefile::testing;

fn open(path: PathBuf, cx: &mut TestAppContext) -> (Entity<ApiView>, &mut VisualTestContext) {
    let made: Rc<RefCell<Option<Entity<ApiView>>>> = Default::default();
    let out = made.clone();
    let (_, cx) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| ApiView::open(path, window, cx));
        *out.borrow_mut() = Some(view.clone());
        gpui_kit::component::Root::new(view, window, cx)
    });
    cx.run_until_parked();
    let view = made.borrow().clone().unwrap();
    (view, cx)
}

fn text(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

fn wait(cx: &mut VisualTestContext, seconds: u64) {
    for _ in 0..seconds {
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
    }
}

fn click(selector: &'static str, cx: &mut VisualTestContext) {
    let bounds = cx.debug_bounds(selector).unwrap();
    cx.simulate_click(bounds.center(), Default::default());
    cx.run_until_parked();
}

#[gpui_kit::test]
fn a_locked_file_is_not_replaced_and_can_be_read_again(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = testing::folder("api-view-locked");
    let path = dir.join("api.json");
    let saved =
        r#"{"Version":2,"Collections":[{"Name":"mine"}],"Tabs":[{"Draft":{"Url":"http://mine"}}]}"#;
    fs::write(&path, saved).unwrap();
    let held = testing::lock(&path);
    let (view, cx) = open(path.clone(), cx);
    drop(held);

    cx.update(|_, cx| {
        view.update(cx, |this, cx| {
            // No sample collections stand in for what could not be read.
            assert!(this.data.collections.is_empty());
            this.persist();
            this.persist_later(cx);
        })
    });
    wait(cx, 5);
    assert_eq!(text(&path), saved);

    click("reload", cx);
    cx.update(|_, cx| {
        view.read_with(cx, |this, _| {
            assert_eq!(this.data.collections[0].name, "mine");
            assert_eq!(this.tab().draft.url, "http://mine");
            assert!(this.file.trouble().is_none());
        })
    });
    fs::remove_dir_all(dir).unwrap();
}

#[gpui_kit::test]
fn a_failed_save_is_retried_and_kept_through_closing(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = testing::folder("api-view-retry");
    let path = dir.join("api.json");
    fs::write(&path, r#"{"Version":2}"#).unwrap();
    let (view, cx) = open(path.clone(), cx);

    let held = testing::pin(&path);
    cx.update(|_, cx| {
        view.update(cx, |this, cx| {
            this.tabs[0].draft.url = "http://later".into();
            this.persist_later(cx);
        })
    });
    wait(cx, 1);
    cx.update(|_, cx| view.read_with(cx, |this, _| assert!(this.failed.is_some())));
    drop(held);
    // The wait between tries is measured by the real clock.
    std::thread::sleep(Duration::from_millis(2100));
    wait(cx, 1);
    assert!(text(&path).contains("http://later"));

    // Typed and closed before the pause was over.
    cx.update(|_, cx| {
        view.update(cx, |this, cx| {
            this.tabs[0].draft.url = "http://closing".into();
            this.persist_later(cx);
            this.close();
        })
    });
    assert!(text(&path).contains("http://closing"));
    fs::remove_dir_all(dir).unwrap();
}

#[gpui_kit::test]
fn a_first_start_shows_the_samples(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = testing::folder("api-view-first");
    let path = dir.join("api.json");
    let (view, cx) = open(path.clone(), cx);
    cx.update(|_, cx| {
        view.update(cx, |this, _| {
            assert_eq!(this.data.collections.len(), 1);
            this.persist();
        })
    });
    assert!(text(&path).contains("Collections"));
    fs::remove_dir_all(dir).unwrap();
}

#[gpui_kit::test]
fn a_save_that_failed_does_not_say_saved(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = testing::folder("api-view-said");
    let path = dir.join("api.json");
    fs::write(
        &path,
        r#"{"Version":2,"Collections":[{"Name":"c","Requests":[{"Id":"r","Name":"req"}]}]}"#,
    )
    .unwrap();
    let (view, cx) = open(path.clone(), cx);
    let held = testing::pin(&path);
    cx.update(|window, cx| {
        view.update(cx, |this, cx| {
            this.tabs[this.active].request_id = "r".into();
            this.tabs[this.active].draft.url = "http://changed".into();
            this.save(window, cx);
            assert!(this.status.starts_with("保存失败"), "{}", this.status);
        })
    });
    drop(held);
    let _ = fs::remove_dir_all(dir);
}
