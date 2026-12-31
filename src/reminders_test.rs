//! The reminder list against a file in a folder of its own.

use std::{cell::RefCell, fs, path::Path, path::PathBuf, rc::Rc, time::Duration};

use gpui_kit::component::input::InputState;
use gpui_kit::{AppContext as _, Entity, Task, TestAppContext, VisualTestContext};

use super::{Item, Reminders, Repeat};
use crate::safefile::testing;
use crate::store::Kept;

// Far in the future, so that nothing pops up.
const SAVED: &str = r#"{"Items":[{"Id":"a","Text":"mine","Due":"2999-01-01T08:00:00"}]}"#;

fn open(path: PathBuf, cx: &mut TestAppContext) -> (Entity<Reminders>, &mut VisualTestContext) {
    let made: Rc<RefCell<Option<Entity<Reminders>>>> = Default::default();
    let out = made.clone();
    let (_, cx) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| {
            let input = cx.new(|cx| InputState::new(window, cx));
            let subscription = cx.observe(&input, |_, _, _| {});
            let timer: Task<()> = cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    if this
                        .update(cx, |this: &mut Reminders, cx| this.check(false, cx))
                        .is_err()
                    {
                        break;
                    }
                }
            });
            Reminders::open(Kept::open(path), input, subscription, timer, cx)
        });
        *out.borrow_mut() = Some(view.clone());
        gpui_kit::component::Root::new(view, window, cx)
    });
    cx.run_until_parked();
    let view = made.borrow().clone().unwrap();
    (view, cx)
}

fn item() -> Item {
    Item::new(
        "new".into(),
        "2999-02-02T08:00:00".parse().unwrap(),
        Repeat::None,
    )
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

#[gpui_kit::test]
fn an_unreadable_list_is_kept_and_read_once_it_can_be(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = testing::folder("reminders-locked");
    let path = dir.join("reminders.json");
    fs::write(&path, SAVED).unwrap();
    let held = testing::lock(&path);
    let (view, cx) = open(path.clone(), cx);
    cx.update(|_, cx| view.update(cx, |this, cx| assert!(this.push(item(), cx).is_err())));
    wait(cx, 2);
    drop(held);
    assert_eq!(text(&path), SAVED);
    wait(cx, 1);
    cx.update(|_, cx| {
        view.update(cx, |this, cx| {
            assert_eq!(this.file.items[0].text, "mine");
            this.push(item(), cx).unwrap();
        })
    });
    let saved = text(&path);
    assert!(saved.contains("mine") && saved.contains("new"));
    fs::remove_dir_all(dir).unwrap();
}

#[gpui_kit::test]
fn a_failed_save_is_reported_and_repeated(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = testing::folder("reminders-retry");
    let path = dir.join("reminders.json");
    fs::write(&path, SAVED).unwrap();
    let (view, cx) = open(path.clone(), cx);
    let held = testing::pin(&path);
    cx.update(|_, cx| view.update(cx, |this, cx| assert!(this.push(item(), cx).is_err())));
    drop(held);
    // The wait between tries is measured by the real clock.
    std::thread::sleep(Duration::from_millis(2100));
    wait(cx, 1);
    assert!(text(&path).contains("new"));
    assert!(text(&dir.join("reminders.json.bak")).contains("mine"));
    fs::remove_dir_all(dir).unwrap();
}
