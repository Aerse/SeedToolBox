//! The workbench against its file, through a virtual window. Temporary folders only.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui_kit::{AppContext, Entity, TestAppContext, VisualTestContext};

use super::{Workbench, data};
use crate::safefile::testing::{folder, lock, pin};

const NAME: &str = "claude-workbench.json";

/// A settings file as the app writes it, with one project and a tab waiting for it.
fn sample(dir: &Path) -> (PathBuf, Vec<u8>) {
    let mut settings = data::parse(
        r#"{"Folders":[{"Id":"f","Path":"D:\\假 项目\\a","Command":"fake --token t0p-secret",
            "Mine":[1]}],"Parked":[{"Id":"t","Folder":"f","SessionId":"s"}],
            "WindowBounds":[10,10,900,600],"Unknown":{"k":true}}"#,
    )
    .unwrap();
    settings.restore_on_startup = true;
    let path = dir.join(NAME);
    let text = data::serialize(&settings).unwrap();
    fs::write(&path, &text).unwrap();
    (path, text.into_bytes())
}

fn open<'a>(
    dir: &Path,
    cx: &'a mut TestAppContext,
) -> (Entity<Workbench>, &'a mut VisualTestContext) {
    cx.update(gpui_kit::component::init);
    let (file, loaded) = data::open(dir);
    cx.add_window_view(|window, cx| Workbench::new(file, loaded.unwrap_or_default(), window, cx))
}

/// Lets the once-a-second save run a few times.
fn rounds(cx: &mut VisualTestContext) {
    for _ in 0..7 {
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
    }
}

fn quit(cx: &mut VisualTestContext) {
    cx.cx.update(|cx| cx.shutdown());
}

fn widen(view: &Entity<Workbench>, width: f64, cx: &mut VisualTestContext) {
    view.update(cx, |this, _| this.data.sidebar_width = width);
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn assert_no_secret(dir: &Path) {
    for name in names(dir) {
        let text = fs::read_to_string(dir.join(&name)).unwrap();
        assert!(!text.contains("t0p-secret"), "{name} holds the command");
    }
}

#[gpui_kit::test]
fn reading_and_closing_leaves_the_file_alone(cx: &mut TestAppContext) {
    let dir = folder("wb-idle");
    let (path, original) = sample(&dir);
    let (view, cx) = open(&dir, cx);
    rounds(cx);
    view.update(cx, |this, cx| this.flush(cx));
    quit(cx);
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(names(&dir), [NAME]);
    fs::remove_dir_all(dir).unwrap();
}

#[gpui_kit::test]
fn a_change_is_saved_with_everything_else(cx: &mut TestAppContext) {
    let dir = folder("wb-change");
    let (path, original) = sample(&dir);
    let (view, cx) = open(&dir, cx);
    widen(&view, 300., cx);
    rounds(cx);
    let saved = data::open(&dir).1.unwrap();
    assert_eq!(saved.sidebar_width, 300.);
    assert_eq!(saved.folders[0].command, "fake --token t0p-secret");
    assert_eq!(saved.folders[0].path, "D:\\假 项目\\a");
    assert_eq!(saved.folders[0].other["Mine"][0], 1);
    assert_eq!(saved.parked[0].session_id.as_deref(), Some("s"));
    assert_eq!(saved.other["Unknown"]["k"], true);
    assert_eq!(fs::read(dir.join(format!("{NAME}.bak"))).unwrap(), original);
    assert_ne!(fs::read(&path).unwrap(), original);
    assert_no_secret(&dir);
    fs::remove_dir_all(dir).unwrap();
}

#[gpui_kit::test]
fn a_first_start_creates_the_file_on_the_first_change(cx: &mut TestAppContext) {
    let dir = folder("wb-first");
    let (view, cx) = open(&dir, cx);
    widen(&view, 250., cx);
    rounds(cx);
    let first = fs::read(dir.join(NAME)).unwrap();
    widen(&view, 260., cx);
    rounds(cx);
    assert_eq!(fs::read(dir.join(format!("{NAME}.bak"))).unwrap(), first);
    fs::remove_dir_all(dir).unwrap();
}

#[gpui_kit::test]
fn a_file_that_could_not_be_read_survives_every_save(cx: &mut TestAppContext) {
    let dir = folder("wb-locked");
    let (path, original) = sample(&dir);
    let held = lock(&path);
    let (view, cx) = open(&dir, cx);
    drop(held);
    assert!(view.update(cx, |this, _| this.locked()));
    // Edits, the timer, a manual save, closing and quitting.
    widen(&view, 333., cx);
    rounds(cx);
    cx.update(|window, cx| {
        view.update(cx, |this, cx| {
            this.add_path(std::env::temp_dir(), window, cx);
            this.flush(cx);
            assert!(this.data.folders.is_empty());
            assert!(this.may_close(window, cx));
        })
    });
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(names(&dir), [NAME]);

    // Reading it again opens it for writing.
    cx.update(|window, cx| view.update(cx, |this, cx| this.reload(window, cx)));
    view.update(cx, |this, _| {
        assert!(!this.locked());
        assert_eq!(this.data.folders.len(), 1);
    });
    widen(&view, 280., cx);
    quit(cx);
    assert_eq!(data::open(&dir).1.unwrap().sidebar_width, 280.);
    fs::remove_dir_all(dir).unwrap();
}

#[gpui_kit::test]
fn a_truncated_file_and_its_good_backup_are_both_kept(cx: &mut TestAppContext) {
    let dir = folder("wb-cut");
    let (path, original) = sample(&dir);
    let bak = dir.join(format!("{NAME}.bak"));
    fs::copy(&path, &bak).unwrap();
    let cut = &original[..original.len() / 2];
    fs::write(&path, cut).unwrap();
    let (view, cx) = open(&dir, cx);
    widen(&view, 333., cx);
    rounds(cx);
    view.update(cx, |this, cx| {
        this.flush(cx);
        assert!(this.locked() && this.backup);
    });
    assert_eq!(fs::read(&path).unwrap(), cut);
    assert_eq!(fs::read(&bak).unwrap(), original);
    assert_eq!(names(&dir).len(), 2);

    cx.update(|window, cx| view.update(cx, |this, cx| this.restore_backup(window, cx)));
    view.update(cx, |this, _| {
        assert!(!this.locked());
        assert_eq!(this.data.folders.len(), 1);
    });
    rounds(cx);
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(fs::read(&bak).unwrap(), original);
    let kept = names(&dir)
        .into_iter()
        .find(|n| n.contains(".broken-"))
        .unwrap();
    assert_eq!(fs::read(dir.join(kept)).unwrap(), cut);
    quit(cx);
    fs::remove_dir_all(dir).unwrap();
}

#[gpui_kit::test]
fn two_broken_copies_are_left_until_asked(cx: &mut TestAppContext) {
    let dir = folder("wb-both");
    let bak = dir.join(format!("{NAME}.bak"));
    fs::write(dir.join(NAME), "{").unwrap();
    fs::write(&bak, "[").unwrap();
    let (view, cx) = open(&dir, cx);
    widen(&view, 333., cx);
    rounds(cx);
    view.update(cx, |this, _| assert!(this.locked() && !this.backup));
    assert_eq!(fs::read_to_string(dir.join(NAME)).unwrap(), "{");
    assert_eq!(fs::read_to_string(&bak).unwrap(), "[");

    cx.update(|window, cx| view.update(cx, |this, cx| this.start_over(window, cx)));
    widen(&view, 240., cx);
    rounds(cx);
    assert_eq!(data::open(&dir).1.unwrap().sidebar_width, 240.);
    let mut kept: Vec<String> = names(&dir)
        .iter()
        .filter(|n| n.contains(".broken-"))
        .map(|n| fs::read_to_string(dir.join(n)).unwrap())
        .collect();
    kept.sort();
    assert_eq!(kept, ["[", "{"]);
    quit(cx);
    fs::remove_dir_all(dir).unwrap();
}

#[gpui_kit::test]
fn a_failed_save_is_repeated_without_new_edits(cx: &mut TestAppContext) {
    let dir = folder("wb-retry");
    let (path, original) = sample(&dir);
    let (view, cx) = open(&dir, cx);
    let held = pin(&path);
    widen(&view, 300., cx);
    rounds(cx);
    view.update(cx, |this, _| {
        assert!(this.error.is_some() && this.unsaved());
    });
    // Edited again while the write is failing: the newer value is the one to keep.
    widen(&view, 320., cx);
    assert_eq!(fs::read(&path).unwrap(), original);
    drop(held);
    // The retry waits by the wall clock.
    std::thread::sleep(Duration::from_millis(2100));
    rounds(cx);
    view.update(cx, |this, _| {
        assert!(this.error.is_none() && !this.unsaved())
    });
    assert_eq!(data::open(&dir).1.unwrap().sidebar_width, 320.);
    assert_no_secret(&dir);
    quit(cx);
    fs::remove_dir_all(dir).unwrap();
}

#[gpui_kit::test]
fn an_old_layout_is_written_without_clear_text(cx: &mut TestAppContext) {
    let dir = folder("wb-layout");
    let old = r#"{"Folders":[{"Id":"f","Path":"D:\\x","Command":"fake t0p-secret"}],
        "Layout":{"Tabs":[{"Id":"1","Folder":"f","SessionId":"s"}]}}"#;
    fs::write(dir.join(NAME), old).unwrap();
    let (view, cx) = open(&dir, cx);
    rounds(cx);
    let saved = data::open(&dir).1.unwrap();
    assert!(saved.layout.is_none() && !saved.migrated);
    assert_eq!(saved.parked[0].session_id.as_deref(), Some("s"));
    assert_eq!(names(&dir), [NAME.to_string(), format!("{NAME}.bak")]);
    assert_no_secret(&dir);
    drop(view);
    quit(cx);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn starting_with_the_toolbox_only_looks() {
    let dir = folder("wb-wanted");
    assert_eq!(super::wanted(&dir), (false, None));
    let (path, original) = sample(&dir);
    assert_eq!(super::wanted(&dir), (true, None));
    let held = lock(&path);
    let (wanted, trouble) = super::wanted(&dir);
    assert!(!wanted && trouble.is_some());
    drop(held);
    fs::write(&path, &original[..20]).unwrap();
    let (wanted, trouble) = super::wanted(&dir);
    assert!(!wanted && trouble.is_some());
    assert_eq!(fs::read(&path).unwrap(), &original[..20]);
    assert_eq!(names(&dir), [NAME]);
    fs::remove_dir_all(dir).unwrap();
}

fn click(selector: &'static str, cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let bounds = cx.debug_bounds(selector).expect(selector);
    cx.simulate_click(bounds.center(), gpui_kit::Modifiers::none());
    cx.run_until_parked();
}

fn press_enter(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let keystroke = gpui_kit::Keystroke::parse("enter").unwrap();
    cx.simulate_event(gpui_kit::KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    cx.simulate_event(gpui_kit::KeyUpEvent { keystroke });
    cx.run_until_parked();
}

#[gpui_kit::test]
fn the_buttons_of_the_warning_work(cx: &mut TestAppContext) {
    let dir = folder("wb-buttons");
    let (path, original) = sample(&dir);
    let held = lock(&path);
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_reduce_motion(true);
    });
    let (file, loaded) = data::open(&dir);
    let mut made = None;
    // Dialogs need the root the real window has.
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| Workbench::new(file, loaded.unwrap_or_default(), window, cx));
        made = Some(view.clone());
        gpui_kit::component::Root::new(view, window, cx)
    });
    let view = made.unwrap();
    drop(held);
    click("reload", cx);
    view.update(cx, |this, _| {
        assert!(!this.locked());
        assert_eq!(this.data.folders.len(), 1);
    });

    // Cut the file short, open it again: the good copy is offered.
    fs::write(dir.join(format!("{NAME}.bak")), &original).unwrap();
    fs::write(&path, "{").unwrap();
    cx.update(|window, cx| view.update(cx, |this, cx| this.reload(window, cx)));
    // Starting over opens on 取消, so Enter declines.
    click("start-over", cx);
    press_enter(cx);
    assert_eq!(fs::read_to_string(&path).unwrap(), "{");
    click("restore-backup", cx);
    press_enter(cx);
    view.update(cx, |this, _| assert!(!this.locked()));
    assert_eq!(fs::read(&path).unwrap(), original);
    quit(cx);
    fs::remove_dir_all(dir).unwrap();
}

/// 81 projects, with Chinese names, spaces, equal names and folders that are not there.
fn many(dir: &Path) -> data::Data {
    let mut settings = data::Data::default();
    for i in 0..81 {
        let path = match i % 3 {
            0 => dir.join(format!("组{i}")).join("同名"),
            1 => dir.join(format!("my project {i}")),
            _ => dir.join(format!("不存在 {i}")),
        };
        if i % 3 != 2 {
            fs::create_dir_all(&path).unwrap();
        }
        settings.folders.push(data::Folder {
            id: format!("p{i}"),
            path: path.display().to_string(),
            ..Default::default()
        });
    }
    settings
}

fn ids(sections: &[(Option<String>, Vec<&data::Folder>)]) -> Vec<String> {
    let folders = sections.iter().flat_map(|(_, f)| f);
    folders.map(|f| f.id.clone()).collect()
}

#[test]
fn many_projects_are_found_by_id_after_a_restart() {
    use super::sidebar::{Filter, listed};
    let dir = folder("wb-many");
    let mut settings = many(&dir);
    assert_eq!(ids(&listed(&settings.folders, Filter::All, "")).len(), 81);
    // Equal names stay apart: each has its own id, and the path narrows them down.
    assert_eq!(
        listed(&settings.folders, Filter::All, "同名")[0].1.len(),
        27
    );
    assert_eq!(listed(&settings.folders, Filter::All, "tm")[0].1.len(), 27);
    assert_eq!(
        ids(&listed(&settings.folders, Filter::All, "组42")),
        ["p42"]
    );
    assert_eq!(
        ids(&listed(&settings.folders, Filter::All, "project43")),
        ["p43"]
    );
    assert!(
        listed(&settings.folders, Filter::All, "没有这个")[0]
            .1
            .is_empty()
    );

    settings.folders[5].favorite = true;
    settings.folders[42].favorite = true;
    settings.folders[42].group = "工作".into();
    settings.folders[7].last_used = Some(100);
    settings.folders[60].last_used = Some(200);
    let again = data::parse(&data::serialize(&settings).unwrap()).unwrap();
    assert_eq!(
        ids(&listed(&again.folders, Filter::Favorites, "")),
        ["p5", "p42"]
    );
    assert_eq!(
        ids(&listed(&again.folders, Filter::Recent, "")),
        ["p60", "p7"]
    );
    let grouped = listed(&again.folders, Filter::All, "");
    assert_eq!(grouped[0].0.as_deref(), Some("工作"));
    assert_eq!(grouped[1].0.as_deref(), Some("未分组"));
    assert_eq!(grouped[1].1.len(), 80);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn unused_additions_are_not_written() {
    let dir = folder("wb-plain");
    let text = data::serialize(&many(&dir)).unwrap();
    fs::remove_dir_all(dir).unwrap();
    for key in ["Scenes", "Favorite", "Group", "LastUsed"] {
        assert!(!text.contains(key), "{key}");
    }
}

/// Closing a window raises the next one and starts its tab; in tests that starts nothing.
#[gpui_kit::test]
fn a_scene_reuses_windows_skips_what_is_gone_and_can_be_cancelled(cx: &mut TestAppContext) {
    let dir = folder("wb-scene");
    let path = dir.join(NAME);
    fs::write(&path, data::serialize(&many(&dir)).unwrap()).unwrap();
    let (view, cx) = open(&dir, cx);
    cx.update(|window, cx| {
        view.update(cx, |this, cx| {
            let pane = |this: &mut Workbench, id: &str, cx: &mut gpui_kit::Context<Workbench>| {
                let tab = this.tab(id, None, false, true, cx);
                this.panes.push(super::Pane {
                    folder: id.into(),
                    tabs: vec![tab],
                    active: 0,
                    minimized: false,
                    maximized: false,
                });
                this.z.push(id.into());
                this.set_rect(id, [0.1, 0.2, 0.3, 0.4]);
            };
            for id in ["p0", "p1", "p3"] {
                pane(this, id, cx);
            }
            assert!(this.save_scene("早上"));
            this.data.scenes[0].panes.push(data::ScenePane {
                folder: "p2".into(),
                ..Default::default()
            });
            this.data.scenes[0].panes.push(data::ScenePane {
                folder: "gone".into(),
                ..Default::default()
            });
            // p0 stays open; the other two are closed, keeping their tabs.
            let sessions: Vec<_> = this
                .panes
                .iter()
                .map(|p| p.tabs[0].session_id.clone())
                .collect();
            let kept = this.panes[0].tabs[0].view.clone();
            for id in ["p1", "p3"] {
                this.close_pane(id, window, cx);
            }
            // Closing raised p0; put it back to waiting, so that nothing starts.
            this.panes[0].tabs[0] = this.tab("p0", None, false, true, cx);
            this.panes[0].tabs[0].session_id = sessions[0].clone();
            drop(kept);
            this.set_rect("p1", [0., 0., 1., 1.]);

            let preview = this.preview("早上").unwrap();
            assert_eq!(preview.reused.len(), 1);
            assert_eq!(preview.opens.len(), 2);
            assert_eq!(preview.missing.len(), 1);
            assert_eq!(preview.removed, 1);

            this.open_scene("早上", window, cx);
            assert_eq!(this.panes.len(), 3);
            assert_eq!(this.z, ["p0", "p1", "p3"]);
            assert_eq!(this.rect("p1"), [0.1, 0.2, 0.3, 0.4]);
            let now: Vec<_> = this
                .panes
                .iter()
                .map(|p| p.tabs[0].session_id.clone())
                .collect();
            assert_eq!(now, sessions);
            assert!(this.panes.iter().all(|p| p.tabs.len() == 1));
            assert_eq!(this.queue.len(), 3);

            this.cancel_starting(window, cx);
            assert!(this.panes.is_empty() && this.queue.is_empty());
            // The conversations wait for next time.
            assert_eq!(this.data.parked.len(), 3);

            // Two waiting tabs of one conversation are not both loaded.
            let mut twice = this
                .data
                .parked
                .iter()
                .find(|p| p.folder == "p1")
                .unwrap()
                .clone();
            twice.id = "twice".into();
            this.data.parked.push(twice);
            this.open_scene("早上", window, cx);
            let tabs: usize = this.panes.iter().map(|p| p.tabs.len()).sum();
            assert_eq!((tabs, this.data.parked.len()), (3, 1));
            // A tab of the scene that was put away comes back to its open window.
            let at = this.panes.iter().position(|p| p.folder == "p1").unwrap();
            let shown = this.panes[at].tabs[0].id.clone();
            let session = this.panes[at].tabs[0].session_id.clone();
            let other = this.tab("p1", None, false, true, cx);
            this.panes[at].tabs[0] = other;
            this.data.parked.push(data::Parked {
                id: shown.clone(),
                folder: "p1".into(),
                session_id: session,
                ..Default::default()
            });
            this.open_scene("早上", window, cx);
            let pane = this.panes.iter().find(|p| p.folder == "p1").unwrap();
            assert_eq!(pane.tabs.len(), 2);
            assert_eq!(pane.tabs[pane.active].id, shown);
            this.cancel_starting(window, cx);
            this.flush(cx);
        });
    });
    quit(cx);
    let saved = data::open(&dir).1.unwrap();
    assert_eq!(saved.scenes.len(), 1);
    assert_eq!(saved.scenes[0].name, "早上");
    assert!(saved.parked.len() >= 3);
    // A folder a tab was made for can still be held for a moment.
    let _ = fs::remove_dir_all(dir);
}

/// Tabs are only made to wait here, so none of the agents is run.
#[gpui_kit::test]
fn every_tab_keeps_its_own_agent_and_conversation(cx: &mut TestAppContext) {
    use super::agent::Agent;
    let dir = folder("wb-agent");
    let path = dir.join(NAME);
    let mut settings = many(&dir);
    settings.folders[0].agent = "pi".into();
    settings.folders[1].agent = "codex".into();
    fs::write(&path, data::serialize(&settings).unwrap()).unwrap();
    let (view, cx) = open(&dir, cx);
    cx.update(|_, cx| {
        view.update(cx, |this, cx| {
            let pi = this.tab("p0", None, false, true, cx);
            let codex = this.tab("p1", None, false, true, cx);
            let claude = this.tab("p3", None, false, true, cx);
            let shell = this.tab("p0", None, true, true, cx);
            let named = |t: &super::Tab| (t.agent.clone(), t.session_id.is_some());
            assert_eq!(named(&pi), ("pi".into(), true));
            assert_eq!(named(&codex), ("codex".into(), false));
            assert_eq!(named(&claude), (String::new(), true));
            assert_eq!(named(&shell), (String::new(), false));

            // Another default for the folder leaves what was saved as it is, and so
            // does an agent this version has not heard of.
            for agent in ["codex", "from-a-newer-version"] {
                this.data.folders[0].agent = agent.into();
                let parked = data::Parked {
                    id: "t".into(),
                    folder: "p0".into(),
                    session_id: pi.session_id.clone(),
                    agent: "pi".into(),
                    ..Default::default()
                };
                let again = this.tab("p0", Some(parked), false, true, cx);
                assert_eq!(Agent::parse(&again.agent), Some(Agent::Pi));
                assert_eq!(again.session_id, pi.session_id);
            }
            let unknown = this.tab("p0", None, false, true, cx);
            assert_eq!(unknown.agent, "from-a-newer-version");
            assert!(unknown.session_id.is_none());

            this.panes.push(super::Pane {
                folder: "p0".into(),
                tabs: vec![pi, shell, unknown],
                active: 0,
                minimized: false,
                maximized: false,
            });
            this.flush(cx);
        });
    });
    quit(cx);
    let saved = data::open(&dir).1.unwrap();
    let agents: Vec<_> = saved.parked.iter().map(|p| p.agent.as_str()).collect();
    assert_eq!(agents, ["pi", "from-a-newer-version"]);
    let _ = fs::remove_dir_all(dir);
}

#[gpui_kit::test]
fn two_tabs_on_one_conversation_do_not_both_reopen_it(cx: &mut TestAppContext) {
    let dir = folder("shared");
    let mut settings = data::Data::default();
    settings.restore_on_startup = true;
    for (id, path) in [("a", "甲"), ("b", "乙")] {
        let path = dir.join(path);
        fs::create_dir_all(&path).unwrap();
        settings.folders.push(data::Folder {
            id: id.into(),
            path: path.display().to_string(),
            ..Default::default()
        });
        for n in 1..=2 {
            settings.parked.push(data::Parked {
                id: format!("{id}{n}"),
                folder: id.into(),
                session_id: Some(format!("stb-shared-{id}")),
                ..Default::default()
            });
        }
    }
    // A folder that does not continue conversations starts each tab afresh.
    let path = dir.join("丙");
    fs::create_dir_all(&path).unwrap();
    settings.folders.push(data::Folder {
        id: "c".into(),
        path: path.display().to_string(),
        resume: false,
        ..Default::default()
    });
    settings.parked.push(data::Parked {
        id: "c1".into(),
        folder: "c".into(),
        session_id: Some("stb-shared-c".into()),
        ..Default::default()
    });
    // One window is restored at startup, the other opened by hand.
    settings.open.push(data::OpenPane {
        folder: "a".into(),
        active: "a1".into(),
        ..Default::default()
    });
    fs::write(dir.join(NAME), data::serialize(&settings).unwrap()).unwrap();

    let (view, cx) = open(&dir, cx);
    cx.update(|window, cx| {
        view.update(cx, |this, cx| {
            this.show("b", window, cx);
            // Closing and reopening a window where both tabs resumed one conversation.
            let tabs = &mut this
                .panes
                .iter_mut()
                .find(|p| p.folder == "b")
                .unwrap()
                .tabs;
            tabs[1].session_id = tabs[0].session_id.clone();
            this.close_pane("b", window, cx);
            this.show("b", window, cx);
            this.show("c", window, cx);
        })
    });
    let sessions = cx.read(|cx| {
        let tabs = view.read(cx).panes.iter().flat_map(|p| &p.tabs);
        tabs.map(|t| (t.id.clone(), t.session_id.clone().unwrap()))
            .collect::<std::collections::HashMap<_, _>>()
    });
    for id in ["a", "b"] {
        assert_eq!(sessions[&format!("{id}1")], format!("stb-shared-{id}"));
        assert_ne!(sessions[&format!("{id}2")], format!("stb-shared-{id}"));
    }
    assert_ne!(sessions["c1"], "stb-shared-c");
    rounds(cx);
    let saved = fs::read_to_string(dir.join(NAME)).unwrap();
    assert!(saved.contains(&sessions["a2"]), "{saved}");
    quit(cx);
    let _ = fs::remove_dir_all(dir);
}
