// The editor's layout, included at the end of editor.rs.

fn choice(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on: bool,
    cx: &mut Context<Editor>,
    set: impl Fn(&mut Editor) + 'static,
) -> Button {
    Button::new(id)
        .label(label)
        .when(on, |b| b.primary())
        .on_click(cx.listener(move |this, _, _, cx| {
            this.pause();
            set(this);
            cx.notify();
        }))
}

fn line() -> Div {
    div().flex().flex_wrap().items_center().gap_2()
}

impl Editor {
    fn trim_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let total = self.clip.duration.max(1) as f32;
        let (start, end) = (self.start as f32 / total, self.end as f32 / total);
        let head = self.position as f32 / total;
        let track = self.track.clone();
        let mark = |at: f32, width: f32, color: u32| {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(relative(at))
                .ml(px(-width / 2.0))
                .w(px(width))
                .bg(rgb(color))
        };
        div()
            .h(px(36.))
            .px_2()
            .child(
                div()
                    .relative()
                    .size_full()
                    .child(
                        canvas(move |bounds, _, _| track.set(bounds), |_, _, _, _| {})
                            .absolute()
                            .size_full(),
                    )
                    .child(
                        div()
                            .absolute()
                            .top(px(12.))
                            .h(px(12.))
                            .w_full()
                            .bg(cx.theme().muted),
                    )
                    .child(
                        div()
                            .absolute()
                            .top(px(12.))
                            .h(px(12.))
                            .left(relative(start))
                            .w(relative(end - start))
                            .bg(rgb(0xa0cdf5)),
                    )
                    .child(mark(start, 8.0, 0x1e90ff))
                    .child(mark(end, 8.0, 0x1e90ff))
                    .child(mark(head, 2.0, 0xe62828)),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, _, cx| this.press(e.position.x, cx)),
            )
    }

    fn frame_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (from, to) = self.selected();
        let label = if self.selection == (None, None) {
            format!("当前帧 {}", time_text(from))
        } else {
            format!(
                "选区 {} – {}（{} 帧）",
                time_text(from),
                time_text(to),
                (to - from) / self.frame_length()
            )
        };
        let button = |id: &'static str,
                      text: &'static str,
                      cx: &mut Context<Self>,
                      run: fn(&mut Self, &mut Context<Self>)| {
            Button::new(id)
                .label(text)
                .on_click(cx.listener(move |this, _, _, cx| run(this, cx)))
        };
        let edits = self.edits.iter().enumerate().map(|(i, e)| {
            let what = match e.action {
                Action::Delete => "删除".to_string(),
                Action::Delay(ms) => format!("延迟 {ms} 毫秒/帧"),
            };
            let (a, b) = (e.start, e.end);
            div()
                .id(("edit", i))
                .cursor_pointer()
                .text_sm()
                .child(format!("{} – {}  {what}", time_text(a), time_text(b)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.selection = (Some(a), Some((b - this.frame_length()).max(a)));
                    this.seek(a, cx);
                }))
        });
        let edits: Vec<_> = edits.collect();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                line()
                    .child("帧编辑")
                    .child(button("in", "选区起点(I)", cx, |t, cx| t.mark(false, cx)))
                    .child(button("out", "选区终点(O)", cx, |t, cx| t.mark(true, cx)))
                    .child(button("clear", "清除选区", cx, |t, cx| {
                        t.selection = (None, None);
                        cx.notify();
                    }))
                    .child(label)
                    .child(button("prev", "◀", cx, |t, cx| t.step(-1, cx)))
                    .child(button("next", "▶", cx, |t, cx| t.step(1, cx))),
            )
            .child(
                line()
                    .child(button("delete", "删除选中帧", cx, |t, cx| {
                        t.add_edit(Action::Delete, cx)
                    }))
                    .child("每帧延迟")
                    .child(div().w(px(90.)).child(Input::new(&self.delay)))
                    .child("ms")
                    .child(button("delay", "设置延迟", cx, Self::set_delay))
                    .child(button("undo", "撤销选中编辑", cx, Self::undo_selected))
                    .child(button("reset", "清除全部编辑", cx, |t, cx| {
                        t.edits.clear();
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id("edits")
                    .max_h(px(70.))
                    .overflow_y_scroll()
                    .children(edits),
            )
    }
}

impl Render for Editor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let picture = div()
            .id("preview")
            .flex_1()
            .min_h_0()
            .bg(rgb(0x000000))
            .flex()
            .items_center()
            .justify_center()
            .on_click(cx.listener(|this, _, _, cx| this.toggle_play(cx)))
            .map(|d| match &self.image {
                Some(image) => d.child(
                    img(image.clone())
                        .size_full()
                        .object_fit(ObjectFit::ScaleDown),
                ),
                None if self.preview.failed() => d.child(
                    div()
                        .text_color(rgb(0xffffff))
                        .child("无法预览（系统缺少播放组件），仍可裁剪和导出"),
                ),
                None => d,
            });
        let kept = self.end - self.start;
        let transport = line()
            .child(
                Button::new("play")
                    .label(if self.playing.is_some() { "暂停" } else { "播放" })
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_play(cx))),
            )
            .child(format!(
                "{} / {}",
                time_text(self.position),
                time_text(self.clip.duration)
            ))
            .child(format!(
                "保留 {} – {}（{:.1} 秒）",
                time_text(self.start),
                time_text(self.end),
                kept as f64 / SECOND as f64
            ));
        let mut format = line()
            .child("导出格式")
            .child(choice("mp4", "MP4", !self.gif, cx, |t| t.gif = false))
            .child(choice("gif", "GIF", self.gif, cx, |t| t.gif = true));
        if self.gif {
            format = format.child("帧率");
            for fps in GIF_RATES {
                let on = self.gif_fps == fps;
                format = format.child(choice(
                    ("fps", fps as usize),
                    fps.to_string(),
                    on,
                    cx,
                    move |t| t.gif_fps = fps,
                ));
            }
            format = format.child("尺寸");
            for scale in GIF_SCALES {
                let on = self.gif_scale == scale;
                format = format.child(choice(
                    ("scale", scale as usize),
                    format!("{scale}%"),
                    on,
                    cx,
                    move |t| t.gif_scale = scale,
                ));
            }
        }
        let mut bottom = line().child(div().flex_1().text_sm().child(self.status.clone()));
        if let Some(path) = self.exported.clone() {
            bottom = bottom.child(
                Button::new("reveal")
                    .label("打开所在文件夹")
                    .on_click(move |_, _, _| reveal(&path)),
            );
        }
        bottom = if self.export.is_some() {
            bottom.child(Button::new("cancel-export").label("取消导出").on_click(
                cx.listener(|this, _, _, _| {
                    if let Some(export) = &this.export {
                        export.progress.cancel.store(true, SeqCst);
                    }
                }),
            ))
        } else {
            bottom
                .child(
                    Button::new("export")
                        .label("导出…")
                        .primary()
                        .on_click(cx.listener(|this, _, window, cx| this.ask_export(window, cx))),
                )
                .child(Button::new("close").label("取消").on_click(cx.listener(
                    |this, _, window, cx| {
                        if this.may_close(window, cx) {
                            window.remove_window();
                        }
                    },
                )))
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                if e.pressed_button != Some(MouseButton::Left) {
                    this.grab = None;
                } else if this.grab.is_some() {
                    this.drag_to(e.position.x, cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.grab = None),
            )
            .child(picture)
            .child(self.trim_bar(cx))
            .child(transport)
            .child(format)
            .when(self.gif, |d| d.child(self.frame_panel(cx)))
            .child(bottom)
    }
}
