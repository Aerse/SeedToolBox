#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod annotate;
mod api;
mod apps;
mod audio;
mod backup;
mod brightness;
mod capture;
mod claude;
mod cliphistory;
mod clipview;
mod clipwin;
mod codec;
mod codecview;
mod colorpage;
mod colortools;
mod compress;
mod compressview;
mod convert;
mod convertview;
mod convini;
mod convtext;
mod convtextout;
mod convtoml;
mod convxml;
mod convxmlout;
mod convyaml;
mod datemath;
mod diag;
mod dialogs;
mod diff;
mod diffview;
mod diskusage;
mod diskusageview;
mod docker;
mod droptext;
mod duplicates;
mod duplicatesview;
mod edit;
mod elevate;
mod envvars;
mod envvarsview;
mod filepanel;
mod format;
mod formatview;
mod ftp;
mod generator;
mod generatorview;
mod hashbatch;
mod hashes;
mod hashview;
mod historypage;
mod hosts;
mod hostsfile;
mod hostsview;
mod hotkeydialog;
mod hotkeys;
mod imageb64view;
mod imageconv;
mod imageconvview;
mod import;
mod jsontree;
mod jwt;
mod jwtview;
mod keepawake;
mod keepawakeview;
mod launcher;
mod links;
mod listtools;
mod markup;
mod modules;
mod monitor;
mod monitorbar;
mod monitorview;
mod netadapters;
mod netcalc;
mod netdns;
mod nethttp;
mod netjobs;
mod netlog;
mod netping;
mod netports;
mod netportsview;
mod netview;
mod notes;
mod ocr;
mod ocrlayout;
mod ocrtable;
mod ocrview;
mod ocrwin;
mod orca;
mod osc7;
mod pack;
mod pagestate;
mod pin;
mod processes;
mod processview;
mod prompts;
mod proxy;
mod qr;
mod qrview;
mod radix;
mod record;
mod recovery;
mod regexlab;
mod regexview;
mod reminderparse;
mod reminders;
mod remote_edit;
mod rename;
mod renameview;
mod restore;
mod safefile;
mod schema;
mod screen;
mod screenpage;
mod screensettings;
mod scroll;
mod search;
mod services;
mod servicesview;
mod settings;
mod sftp;
mod shell;
mod shells;
mod snippets;
mod soundview;
mod ssh;
mod startup;
mod startupview;
mod stitch;
mod store;
mod style;
mod sync;
mod sysmonitor;
mod tabs;
mod term_settings;
mod terminal;
mod textmask;
mod textresult;
mod theme;
mod timeconv;
mod timeview;
mod timezone;
mod toast;
mod toolbox;
mod topmost;
mod topmostview;
mod transfers;
mod tray;
mod tunnel;
mod typegen;
mod update;
mod view;
mod weblink;
mod wic;
mod win;
mod wordlists;
mod yaml;
mod zmodem;

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::*;

/// Drops what a Claude session leaves behind when it was the one to start us:
/// our terminals would pass it on, losing colours and using its account.
fn forget_parent_session() {
    if std::env::var_os("CLAUDECODE").is_none() {
        return;
    }
    let inherited: Vec<_> = std::env::vars_os()
        .map(|(name, _)| name)
        .filter(|name| {
            let name = name.to_string_lossy().to_ascii_uppercase();
            name == "NO_COLOR"
                || name != "CLAUDE_CONFIG_DIR"
                    && (name.starts_with("CLAUDE") || name.starts_with("ANTHROPIC_"))
        })
        .collect();
    for name in inherited {
        // SAFETY: called first thing in main, before any other thread exists.
        unsafe { std::env::remove_var(name) };
    }
}

fn main() {
    forget_parent_session();
    // After a restore the old process is still on its way out.
    if std::env::args().any(|a| a == "--restarted") {
        std::thread::sleep(std::time::Duration::from_millis(1500));
    }
    let workbench = std::env::args().any(|a| a == claude::ARGUMENT);
    let alone = if workbench {
        win::single_instance(claude::MUTEX, claude::TITLE)
    } else {
        win::single_instance("SeedToolBoxRs.Instance", win::TITLE)
    };
    if !alone {
        return;
    }
    diag::init(
        &store::data_dir(),
        if workbench { "workbench" } else { "app" },
    );
    if workbench && restore::unfinished(&store::data_dir()) {
        win::alert("备份恢复还没有完成，请先启动 SeedToolBox 主程序");
        return;
    }
    // The workbench leaves the shared chores to the toolbox.
    if !workbench {
        match restore::apply(&store::data_dir(), win::has_window(claude::TITLE)) {
            restore::Outcome::Nothing | restore::Outcome::Restored { sync_paused: false } => {}
            restore::Outcome::Restored { sync_paused: true } => win::error_box(
                "备份已恢复。为避免云端内容立即覆盖它，多设备同步已暂停。\n\n\
                 确认数据无误后，可在设置里重新开启；开启后云端较新的内容会合并回来。",
            ),
            restore::Outcome::Cancelled(why) => {
                diag::error("restore", "cancelled", diag::Cause::OTHER);
                win::error_box(&format!("没有恢复备份，现有数据未改动。\n\n{why}"))
            }
            restore::Outcome::RolledBack(why) => {
                diag::error("restore", "rolled-back", diag::Cause::OTHER);
                win::error_box(&format!("恢复备份失败，现有数据已还原。\n\n{why}"))
            }
            // Nothing is loaded, so nothing writes over what could not be put back.
            restore::Outcome::Broken(why) => {
                diag::error("restore", "broken", diag::Cause::OTHER);
                return win::alert(&why);
            }
        }
        // A debug build must not take over the entry of the installed exe.
        if !cfg!(debug_assertions) {
            win::refresh_autostart();
        }
        // Before anything reads the files sync downloaded new versions of.
        let _ = sync::service::KEPT.set(sync::files::apply_pending(&store::data_dir()));
        backup::run_daily();
    }
    let background = std::env::args().any(|a| a == "--background");
    let app = gpui_kit::application().with_assets(gpui_kit::assets::Assets);
    app.run(move |cx| {
        gpui_kit::init(cx);
        terminal::init(cx);
        if !workbench {
            services::start_auto();
            cx.on_app_quit(|_| {
                services::stop_all();
                async {}
            })
            .detach();
        }
        Theme::change(ThemeMode::Light, None, cx);
        // The old version's accent.
        Theme::update(cx, |theme| {
            let colors = &mut theme.colors;
            colors.primary = rgb(crate::style::ACCENT).into();
            colors.primary_hover = rgb(0x1975c5).into();
            colors.primary_active = rgb(0x3183ca).into();
            colors.primary_foreground = rgb(0xffffff).into();
            colors.button_primary = colors.primary;
            colors.button_primary_hover = colors.primary_hover;
            colors.button_primary_active = colors.primary_active;
            colors.button_primary_foreground = colors.primary_foreground;
            colors.title_bar = rgb(style::CANVAS).into();
            colors.title_bar_border = rgb(style::CANVAS).into();
            theme.radius = px(8.);
        });
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        if workbench {
            claude::run(cx);
            cx.activate(true);
            return;
        }
        let (position, (width, height)) = store::load().unwrap_or_default().window_bounds();
        let size = size(px(width), px(height));
        // A saved position is used only if its title strip is still on a screen.
        let saved = position.map(|(x, y)| Bounds::new(point(px(x), px(y)), size));
        let visible = saved.filter(|b| {
            let strip = point(b.origin.x + b.size.width / 2., b.origin.y + px(10.));
            cx.displays().iter().any(|d| d.bounds().contains(&strip))
        });
        let bounds = visible.unwrap_or_else(|| Bounds::centered(None, size, cx));
        let options = WindowOptions {
            // The title stays set: the taskbar and a second instance look for it.
            titlebar: Some(TitlebarOptions {
                title: Some(win::TITLE.into()),
                ..gpui_kit::component::TitleBar::title_bar_options()
            }),
            app_owns_titlebar_drag: true,
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            display_id: win::display_of(bounds, cx),
            window_min_size: Some(gpui_kit::size(px(360.), px(360.))),
            show: !background,
            focus: !background,
            ..Default::default()
        };
        gpui_kit::open_window(options, cx, |window, cx| {
            cx.new(|cx| shell::Shell::new(window, cx))
        })
        .detach_and_log_err(cx);
        claude::restore_if_wanted(cx);
        if !background {
            cx.activate(true);
        }
    });
}
#[cfg(test)]
mod time_test;
