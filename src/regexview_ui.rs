// Rendering of RegexView.

const OPTION_NAMES: [(i32, &str); 6] = [
    (regexlab::IGNORE_CASE, "忽略大小写"),
    (regexlab::MULTILINE, "多行 ^$"),
    (regexlab::SINGLELINE, "点匹配换行"),
    (regexlab::IGNORE_WHITESPACE, "忽略空白"),
    (regexlab::EXPLICIT_CAPTURE, "仅命名捕获"),
    (regexlab::RIGHT_TO_LEFT, "从右向左"),
];

impl RegexView {
    fn row(label: &'static str, input: &Entity<InputState>, button: Button) -> Div {
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().w(px(52.)).flex_none().child(label))
            .child(div().flex_1().min_w_0().child(Input::new(input)))
            .child(button)
    }

    fn sheet(&self, cx: &mut Context<Self>) -> Div {
        let mut list = div().flex().flex_col();
        for (title, entries) in [
            ("语法（点击插入到光标处）", &TOKENS[..]),
            ("常用正则", &COMMON[..]),
        ] {
            list = list.child(div().pt_2().font_weight(FontWeight::SEMIBOLD).child(title));
            for (pattern, description) in entries {
                let pattern: &'static str = pattern;
                list = list.child(
                    div()
                        .id(SharedString::from(format!("token-{description}")))
                        .flex()
                        .gap_2()
                        .cursor_pointer()
                        .hover(|d| d.bg(rgba(0x80808030)))
                        .child(
                            div()
                                .w(px(220.))
                                .flex_none()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .font_family("Consolas")
                                .child(pattern),
                        )
                        .child(div().text_color(rgb(crate::style::MUTED)).child(*description))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.insert(pattern, window, cx)
                        })),
                );
            }
        }
        list
    }

    fn favorite_list(&self, cx: &mut Context<Self>) -> Div {
        let top = div()
            .flex()
            .items_center()
            .gap_2()
            .child("名称")
            .child(div().flex_1().child(Input::new(&self.name)))
            .child(
                Button::new("favorite-add")
                    .label("收藏当前")
                    .primary()
                    .on_click(cx.listener(|this, _, window, cx| this.add_favorite(window, cx))),
            );
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(top)
            .children(self.favorites.iter().enumerate().map(|(i, f)| {
                let text = if f.name == f.pattern {
                    f.pattern.clone()
                } else {
                    format!("{}    {}", f.name, f.pattern)
                };
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .font_family("Consolas")
                            .child(text),
                    )
                    .child(Button::new(("favorite-load", i)).label("载入").on_click(
                        cx.listener(move |this, _, window, cx| this.load_favorite(i, window, cx)),
                    ))
                    .child(
                        Button::new(("favorite-remove", i))
                            .label("删除")
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.remove_favorite(i, cx)),
                            ),
                    )
            }))
    }
}

impl Render for RegexView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let options = div()
            .flex()
            .flex_wrap()
            .gap_3()
            .children(OPTION_NAMES.iter().map(|(bit, name)| {
                let bit = *bit;
                Checkbox::new(("regex-option", bit as u64))
                    .label(*name)
                    .checked(self.options & bit != 0)
                    .on_click(cx.listener(move |this, checked, _, cx| {
                        this.options = (this.options & !bit) | if *checked { bit } else { 0 };
                        this.schedule(cx);
                        cx.notify();
                    }))
            }));
        let tabs = div()
            .flex()
            .flex_wrap()
            .gap_1()
            .children(TABS.iter().enumerate().map(|(i, name)| {
                Button::new(("regex-tab", i))
                    .label(*name)
                    .when(i == self.tab, |b| b.primary())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tab = i;
                        cx.notify();
                    }))
            }));
        let outcome = self.outcome.as_ref();
        let content = match self.tab {
            0 => div().child(StyledText::new(self.text.clone()).with_highlights(self.highlights())),
            1 => div()
                .font_family("Consolas")
                .child(outcome.map(|o| o.details.clone()).unwrap_or_default()),
            2 => div().child(outcome.map(|o| o.preview.clone()).unwrap_or_default()),
            3 => self.sheet(cx),
            _ => self.favorite_list(cx),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .child(Self::row(
                "正则",
                &self.pattern,
                Button::new("favorite")
                    .label("收藏")
                    .on_click(cx.listener(|this, _, window, cx| this.add_favorite(window, cx))),
            ))
            .child(options)
            .child(Self::row(
                "替换为",
                &self.replace,
                Button::new("copy-replaced")
                    .label("复制替换结果")
                    .on_click(cx.listener(|this, _, _, cx| this.copy_replaced(cx))),
            ))
            .child("测试文本")
            .child(
                div()
                    .id("test-text")
                    .h(px(160.))
                    .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                        if let Some(path) = paths.paths().first() {
                            this.load_file(path, window, cx);
                        }
                    }))
                    .child(Textarea::new(&self.input).h_full()),
            )
            .child(tabs)
            .child(
                div()
                    .id(("regex-content", self.tab))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(content),
            )
            .child(div().text_sm().child(self.status.clone()))
    }
}
