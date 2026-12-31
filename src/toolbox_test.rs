//! Tools are created when first picked, in a virtual window. Their settings are read
//! from the `Data` beside the test binary, never from an installation.

use std::{collections::HashSet, time::Instant};

use gpui_kit::component::Root;
use gpui_kit::{AnyView, AppContext as _, Entity, TestAppContext, VisualTestContext};

use super::{TOOLS, Toolbox, index_of};
use crate::screenpage::ScreenPage;

fn open(cx: &mut TestAppContext) -> (Entity<Toolbox>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
    });
    let mut toolbox = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| Toolbox::new(window, cx));
        toolbox = Some(view.clone());
        Root::new(view, window, cx)
    });
    (toolbox.unwrap(), cx)
}

fn created(toolbox: &Entity<Toolbox>, cx: &mut VisualTestContext) -> Vec<&'static str> {
    let mut ids: Vec<_> = cx.read(|cx| toolbox.read(cx).views.keys().copied().collect());
    ids.sort_unstable();
    ids
}

fn view(toolbox: &Entity<Toolbox>, id: &str, cx: &mut VisualTestContext) -> AnyView {
    cx.read(|cx| toolbox.read(cx).views[id].clone())
}

#[gpui_kit::test]
fn a_tool_is_created_when_first_picked_and_then_kept(cx: &mut TestAppContext) {
    let (toolbox, cx) = open(cx);
    assert!(created(&toolbox, cx).is_empty());
    cx.update(|window, cx| {
        toolbox.update(cx, |t, cx| t.restore(Some("format"), false, window, cx));
    });
    assert_eq!(created(&toolbox, cx), ["format"]);
    let format = view(&toolbox, "format", cx);
    for id in ["encode", "format", "no-such-tool"] {
        cx.update(|window, cx| toolbox.update(cx, |t, cx| t.show(id, window, cx)));
        cx.run_until_parked();
    }
    assert_eq!(created(&toolbox, cx), ["encode", "format"]);
    assert_eq!(view(&toolbox, "format", cx).entity_id(), format.entity_id());
    cx.cx.update(|cx| cx.shutdown());
}

#[gpui_kit::test]
fn every_tool_can_be_created_and_has_its_own_view(cx: &mut TestAppContext) {
    let (toolbox, cx) = open(cx);
    let start = Instant::now();
    cx.update(|window, cx| {
        toolbox.update(cx, |t, cx| t.restore(Some("format"), false, window, cx));
    });
    let one = start.elapsed();
    let start = Instant::now();
    // Not drawn: the monitor page would start a real sampling thread, which the test
    // scheduler does not allow.
    cx.update(|window, cx| {
        toolbox.update(cx, |t, cx| {
            for (_, id, _) in TOOLS {
                if !t.views.contains_key(id) {
                    let view = t.create(id, window, cx);
                    t.views.insert(id, view);
                }
            }
        });
    });
    let rest = start.elapsed();
    cx.run_until_parked();
    println!("first tool {one:?}, the other 29 {rest:?}");
    assert_eq!(created(&toolbox, cx).len(), TOOLS.len());
    let types: HashSet<_> = TOOLS
        .iter()
        .map(|(_, id, _)| view(&toolbox, id, cx).entity_type())
        .collect();
    // 编码 and Base64 are the same view in two modes.
    assert_eq!(types.len(), TOOLS.len() - 1);
    // Its entry used to show the workbench's placeholder.
    assert!(index_of("tools").is_some());
    assert!(view(&toolbox, "tools", cx).downcast::<ScreenPage>().is_ok());
    cx.cx.update(|cx| cx.shutdown());
}

#[gpui_kit::test]
fn switching_again_and_again_adds_nothing(cx: &mut TestAppContext) {
    let (toolbox, cx) = open(cx);
    let pages = ["format", "encode", "processes", "services", "time"];
    let round = |cx: &mut VisualTestContext| {
        for id in pages {
            cx.update(|window, cx| toolbox.update(cx, |t, cx| t.show(id, window, cx)));
            cx.run_until_parked();
        }
        cx.read(|cx| {
            toolbox
                .read(cx)
                .views
                .values()
                .map(AnyView::entity_id)
                .collect()
        })
    };
    let first: HashSet<_> = round(cx);
    for _ in 0..20 {
        assert_eq!(round(cx), first);
    }
    assert_eq!(first.len(), pages.len());
    cx.cx.update(|cx| cx.shutdown());
}

/// Run alone, once per process, for comparable numbers:
/// `STB_TOOLS=1 cargo test --release creation_cost -- --ignored --nocapture`, then `=30`.
#[gpui_kit::test]
#[ignore = "a measurement, only meaningful alone in its process"]
fn creation_cost(cx: &mut TestAppContext) {
    let count: usize = std::env::var("STB_TOOLS").map_or(1, |n| n.parse().unwrap());
    let (toolbox, cx) = open(cx);
    let id = std::process::id();
    let (memory, threads) = crate::win::process_usage(id).unwrap();
    let start = Instant::now();
    cx.update(|window, cx| {
        toolbox.update(cx, |t, cx| {
            // "format" first, as the default page; the rest without showing them.
            let format = index_of("format").unwrap();
            let order =
                std::iter::once(TOOLS[format]).chain(TOOLS.into_iter().filter(|t| t.1 != "format"));
            for (_, id, _) in order.take(count) {
                let view = t.create(id, window, cx);
                t.views.insert(id, view);
            }
        });
    });
    let time = start.elapsed();
    cx.run_until_parked();
    let (after, more) = crate::win::process_usage(id).unwrap();
    println!(
        "tools={count} create={time:?} memory=+{:.1}MB threads=+{}",
        after.saturating_sub(memory) as f64 / 1048576.,
        more.saturating_sub(threads)
    );
    cx.cx.update(|cx| cx.shutdown());
}
