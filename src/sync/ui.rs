//! The sync part of the settings page.

use gpui_kit::base::Disableable;
use gpui_kit::component::button::Button;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::dav;
use super::files::Settings;
use super::service::Syncer;
use crate::dialogs::{self, Kind};
use crate::hosts;

const HTTP: &str = "这个地址是 http://，账号密码会明文发送，同一网络里的人可能看到。\n建议改用 https://。仍然使用这个地址？";

fn check(
    syncer: &Entity<Syncer>,
    id: &'static str,
    label: &'static str,
    on: bool,
    set: fn(&mut Settings, bool),
) -> Checkbox {
    let syncer = syncer.clone();
    Checkbox::new(id)
        .label(label)
        .checked(on)
        .on_click(move |checked: &bool, _, cx| {
            syncer.update(cx, |syncer, cx| {
                set(&mut syncer.settings, *checked);
                syncer.save(cx);
            });
        })
}

fn account(syncer: Entity<Syncer>, window: &mut Window, cx: &mut App) {
    let s = &syncer.read(cx).settings;
    let fields = [
        ("服务器地址", s.url.clone(), Kind::Text),
        ("账号", s.user.clone(), Kind::Text),
        ("密码", hosts::reveal(&s.password), Kind::Secret),
        ("云端文件夹", s.folder.clone(), Kind::Text),
        (
            "同步密码（每台电脑填同一个）",
            hosts::reveal(&s.passphrase),
            Kind::Secret,
        ),
    ];
    dialogs::typed_form(
        "同步账号",
        &fields,
        window,
        cx,
        move |values, window, cx| {
            let Ok([url, user, password, folder, passphrase]) = <[String; 5]>::try_from(values)
            else {
                return true;
            };
            let save = {
                let syncer = syncer.clone();
                let url = url.clone();
                move |allow_http: bool, status: String, cx: &mut App| {
                    syncer.update(cx, |syncer, cx| {
                        let s = &mut syncer.settings;
                        s.url = url.clone();
                        s.allow_http = allow_http;
                        s.user = user.clone();
                        s.password = hosts::protect(&password);
                        s.folder = folder.clone();
                        s.passphrase = if passphrase.is_empty() {
                            String::new()
                        } else {
                            hosts::protect(&passphrase)
                        };
                        syncer.status = status.clone();
                        syncer.save(cx);
                    });
                }
            };
            // Plain http across the internet needs a yes; anything else wrong is just reported.
            match dav::check_url(&url, true) {
                Ok(parsed) if parsed.scheme() == "http" && !dav::is_local(&parsed) => {
                    window.defer(cx, move |window, cx| {
                        dialogs::confirm(HTTP.into(), window, cx, move |_, cx| {
                            save(true, String::new(), cx)
                        });
                    });
                }
                checked => save(false, checked.err().unwrap_or_default(), cx),
            }
            true
        },
    );
}

pub fn view(syncer: &Entity<Syncer>, cx: &App) -> Div {
    let state = syncer.read(cx);
    let s = &state.settings;
    let last = match &s.last_sync {
        Some(time) => format!(
            "上次同步 {}",
            time.replace('T', " ").chars().take(16).collect::<String>()
        ),
        None => "还没有同步过".into(),
    };
    let account_text = if s.user.is_empty() {
        "还没有填写账号".to_string()
    } else {
        format!("{}　{}", s.user, s.url)
    };
    let (open, run, mins) = (syncer.clone(), syncer.clone(), syncer.clone());
    let minutes = s.interval_minutes;
    let interval = if minutes == 0 {
        "自动同步：只在手动时".to_string()
    } else {
        format!("自动同步：每 {minutes} 分钟")
    };
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(div().text_sm().text_color(rgb(crate::style::MUTED)).child("同步"))
        .child(check(syncer, "sync-on", "通过 WebDAV 在多台电脑间同步（坚果云、Nextcloud、群晖等）", s.enabled, |s, v| s.enabled = v))
        .child(div().text_xs().child(account_text))
        .child(div().flex().gap_2().child(
            Button::new("sync-account")
                .label("账号和密码…")
                .on_click(move |_, window, cx| account(open.clone(), window, cx)),
        ))
        .child(div().text_xs().child("坚果云：地址 https://dav.jianguoyun.com/dav/，密码填「账户信息 → 安全选项」里生成的应用密码"))
        .child(div().text_xs().child("同步密码用来在上传前加密，服务器上只有密文。每台电脑要填同一个；忘了就只能换个云端文件夹重新同步"))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_3()
                .child(check(syncer, "sync-notes", "快速笔记", s.notes, |s, v| s.notes = v))
                .child(check(syncer, "sync-clips", "剪贴板历史", s.clipboard, |s, v| s.clipboard = v))
                .child(check(syncer, "sync-images", "包括剪贴板图片（流量较大）", s.clipboard_images, |s, v| s.clipboard_images = v))
                .child(check(syncer, "sync-launcher", "启动器项目", s.launcher, |s, v| s.launcher = v))
                .child(check(syncer, "sync-settings", "其他设置和快捷键", s.settings, |s, v| s.settings = v)),
        )
        .child(div().text_xs().child("启动器项目和设置从云端下载后，重启程序才生效"))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(Button::new("sync-interval").label(interval).on_click(move |_, _, cx| {
                    mins.update(cx, |syncer, cx| {
                        let next = [0, 5, 10, 30, 60]
                            .into_iter()
                            .find(|m| *m > syncer.settings.interval_minutes)
                            .unwrap_or(0);
                        syncer.settings.interval_minutes = next;
                        syncer.save(cx);
                    });
                }))
                .child(
                    Button::new("sync-now")
                        .label(if state.running { "正在同步…" } else { "立即同步" })
                        .disabled(state.running)
                        .on_click(move |_, _, cx| run.update(cx, |syncer, cx| syncer.sync(cx))),
                )
                .when(state.restart, |row| {
                    row.child(Button::new("sync-restart").label("重启生效").on_click(|_, _, cx| crate::win::restart(cx)))
                })
                .child(div().text_xs().child(last)),
        )
        .child(div().text_sm().child(state.status.clone()))
}
