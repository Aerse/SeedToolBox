//! Dragging tiles, through a virtual window. Nothing is launched or saved.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::{
    AppContext as _, Entity, MouseButton, Pixels, Point, TestAppContext, VisualTestContext,
};

use super::Launcher;
use crate::store;

fn open(cx: &mut TestAppContext) -> (Entity<Launcher>, &mut VisualTestContext) {
    cx.update(gpui_kit::init);
    let made: Rc<RefCell<Option<Entity<Launcher>>>> = Default::default();
    let out = made.clone();
    let (_, cx) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| {
            let mut this = Launcher::new(window, cx);
            // Keeps the test away from any file.
            this.broken = true;
            this.message = None;
            this.data = store::Data::default();
            this.data.groups.push(store::Group {
                name: "g".into(),
                items: ["a", "b", "c", "d"]
                    .map(|name| store::Item {
                        name: name.into(),
                        path: format!("Z:\\stb-test-missing\\{name}"),
                        ..Default::default()
                    })
                    .into(),
                ..Default::default()
            });
            for name in ["a much longer group name", "z"] {
                this.data.groups.push(store::Group {
                    name: name.into(),
                    ..Default::default()
                });
            }
            this
        });
        *out.borrow_mut() = Some(view.clone());
        gpui_kit::component::Root::new(view, window, cx)
    });
    cx.run_until_parked();
    let view = made.borrow().clone().unwrap();
    (view, cx)
}

fn names(view: &Entity<Launcher>, cx: &mut VisualTestContext) -> String {
    view.read_with(cx, |this, _| {
        this.data.groups[0]
            .items
            .iter()
            .map(|i| i.name.as_str())
            .collect()
    })
}

fn at(tile: &'static str, cx: &mut VisualTestContext) -> Point<Pixels> {
    cx.debug_bounds(tile).unwrap().center()
}

fn press(position: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_mouse_down(position, MouseButton::Left, Default::default());
}

/// Twice: the first move past the threshold only starts the drag.
fn drag_to(position: Point<Pixels>, cx: &mut VisualTestContext) {
    for _ in 0..2 {
        cx.simulate_mouse_move(position, MouseButton::Left, Default::default());
        cx.run_until_parked();
    }
}

fn release(position: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_mouse_up(position, MouseButton::Left, Default::default());
    cx.run_until_parked();
}

#[gpui_kit::test]
fn tiles_make_room_while_dragging_and_the_drop_keeps_it(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let [a, b, c] = ["tile-a", "tile-b", "tile-c"].map(|t| at(t, cx));

    press(a, cx);
    drag_to(c, cx);
    assert_eq!(at("tile-a", cx), c);
    assert_eq!(at("tile-b", cx), a);
    assert_eq!(at("tile-c", cx), b);
    assert_eq!(names(&view, cx), "abcd", "only a preview so far");

    release(c, cx);
    assert_eq!(names(&view, cx), "bcad");
}

#[gpui_kit::test]
fn leaving_the_list_puts_the_tiles_back(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let [a, c] = ["tile-a", "tile-c"].map(|t| at(t, cx));
    let outside = gpui_kit::point(a.x, gpui_kit::px(4.));

    press(a, cx);
    drag_to(c, cx);
    drag_to(outside, cx);
    assert_eq!(at("tile-a", cx), a);

    release(outside, cx);
    assert_eq!(names(&view, cx), "abcd");
    assert_eq!(at("tile-c", cx), c);
}

#[gpui_kit::test]
fn dropping_on_another_group_moves_the_item_there(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let a = at("tile-a", cx);
    let tab = at("tab-z", cx);

    press(a, cx);
    drag_to(tab, cx);
    release(tab, cx);
    assert_eq!(names(&view, cx), "bcd");
    view.read_with(cx, |this, _| {
        assert_eq!(this.data.groups[2].items[0].name, "a")
    });
}

fn groups(view: &Entity<Launcher>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |this, _| {
        this.data.groups.iter().map(|g| g.name.clone()).collect()
    })
}

#[gpui_kit::test]
fn a_narrow_tab_over_a_wide_one_stays_put(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let narrow = at("tab-g", cx);
    let wide = cx.debug_bounds("tab-a much longer group name").unwrap();
    let inside = gpui_kit::point(wide.left() + gpui_kit::px(3.), wide.center().y);

    press(narrow, cx);
    drag_to(inside, cx);
    let moved = cx.debug_bounds("tab-a much longer group name").unwrap();
    assert!(moved.left() < wide.left(), "the wide tab made room");
    // The wide tab is still under the pointer; moving again must not undo it.
    drag_to(
        inside + gpui_kit::point(gpui_kit::px(1.), gpui_kit::px(0.)),
        cx,
    );
    assert_eq!(
        cx.debug_bounds("tab-a much longer group name").unwrap(),
        moved
    );
    assert_eq!(groups(&view, cx)[0], "g", "only a preview so far");

    release(inside, cx);
    assert_eq!(groups(&view, cx), ["a much longer group name", "g", "z"]);
}

#[gpui_kit::test]
fn switching_groups_mid_drag_still_drops_on_a_tile(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    view.update(cx, |this, cx| {
        this.data.groups[2].items.push(store::Item {
            name: "other".into(),
            path: "Z:\\stb-test-missing\\other".into(),
            ..Default::default()
        });
        cx.notify();
    });
    cx.run_until_parked();
    let [a, b] = ["tile-a", "tile-b"].map(|t| at(t, cx));

    press(a, cx);
    drag_to(b, cx);
    view.update(cx, |this, cx| {
        this.group = 2;
        cx.notify();
    });
    cx.run_until_parked();
    let other = at("tile-other", cx);
    drag_to(other, cx);
    release(other, cx);
    assert_eq!(names(&view, cx), "bcd");
    view.read_with(cx, |this, _| {
        let moved: Vec<_> = this.data.groups[2].items.iter().map(|i| &*i.name).collect();
        assert_eq!(moved, ["a", "other"]);
    });
}
