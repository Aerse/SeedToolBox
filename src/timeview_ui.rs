// Rendering of `TimeView`; included from timeview.rs.

fn copy(id: impl Into<ElementId>, label: &'static str, text: String) -> Button {
    Button::new(id).label(label).on_click(move |_, _, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))
    })
}

fn mono(text: String) -> Div {
    div()
        .font_family("Consolas")
        .text_sm()
        .flex()
        .flex_col()
        .children(text.split('\n').map(|line| {
            // An empty line still takes its height.
            div().child(if line.is_empty() { " ".to_string() } else { line.to_string() })
        }))
}

fn row() -> Div {
    div().flex().flex_wrap().items_center().gap_2()
}

fn section(title: &'static str) -> Div {
    div().mt_2().font_weight(FontWeight::SEMIBOLD).child(title)
}

fn boxed(input: &Entity<InputState>, width: f32) -> Div {
    div().w(px(width)).child(Input::new(input))
}

impl TimeView {
    fn stamp_tab(&mut self, cx: &mut Context<Self>) -> Div {
        let now = Utc::now();
        let zone = self.zones.get(self.zone).map(|z| z.name.clone()).unwrap_or_default();
        let names: Vec<String> = self.zones.iter().map(|z| z.name.clone()).collect();
        let current = self.zone;
        let this = cx.entity();
        let (stamp_text, stamp_time) = self.stamp_result(cx);
        let date = self.parse(&Self::read(&self.date, cx));
        let date_text = match &date {
            Some((_, utc)) => format!("{} 秒    {} 毫秒", utc.timestamp(), utc.timestamp_millis()),
            None => "无法识别的日期，例如 2026-09-23 20:30:00".into(),
        };
        let shown = match self.from_date {
            true => date.and_then(|(_, utc)| self.in_zone(utc)),
            false => stamp_time,
        };
        let formats = shown
            .map(|t| timeconv::formats(t, now.timestamp_millis(), &zone))
            .unwrap_or_default();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section("当前时间戳"))
            .child(
                row()
                    .child(mono(now.timestamp().to_string()))
                    .child(Button::new("copy-s").label("复制秒").on_click(|_, _, cx| {
                        let text = Utc::now().timestamp().to_string();
                        cx.write_to_clipboard(ClipboardItem::new_string(text))
                    }))
                    .child(Button::new("copy-ms").label("复制毫秒").on_click(|_, _, cx| {
                        let text = Utc::now().timestamp_millis().to_string();
                        cx.write_to_clipboard(ClipboardItem::new_string(text))
                    }))
                    .child(Button::new("use-now").label("用当前时间").on_click(cx.listener(
                        |this, _, window, cx| {
                            let text = Utc::now().timestamp().to_string();
                            this.set(&this.stamp, text, window, cx);
                            this.from_date = false;
                            cx.notify();
                        },
                    ))),
            )
            .child(
                Button::new("zone")
                    .label(format!("时区：{zone}"))
                    .dropdown_menu(move |mut menu, _, _| {
                        menu = menu.max_h(px(420.)).scrollable(true);
                        for (i, name) in names.iter().enumerate() {
                            let this = this.clone();
                            let item = PopupMenuItem::new(name.clone()).checked(i == current);
                            menu = menu.item(item.on_click(move |_, _, cx| {
                                this.update(cx, |this, cx| {
                                    this.zone = i;
                                    cx.notify();
                                })
                            }));
                        }
                        menu
                    }),
            )
            .child(section("时间戳 → 日期"))
            .child(
                row()
                    .child(boxed(&self.stamp, 200.))
                    .child(Button::new("unit").label(UNITS[self.unit]).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.unit = (this.unit + 1) % UNITS.len();
                            this.from_date = false;
                            cx.notify();
                        },
                    ))),
            )
            .child(mono(stamp_text))
            .child(section("日期 → 时间戳（未写时区时按上面选的时区）"))
            .child(boxed(&self.date, 260.))
            .child(mono(date_text))
            .child(row().child(section("各种格式")).child(copy("copy-formats", "复制", formats.clone())))
            .child(mono(formats))
    }

    fn date_tab(&mut self, cx: &mut Context<Self>) -> Div {
        let amounts: Option<Vec<i64>> = self
            .amounts
            .iter()
            .map(|a| {
                let text = Self::read(a, cx);
                match text.trim() {
                    "" => Some(0),
                    t => t.parse::<i32>().ok().map(i64::from),
                }
            })
            .collect();
        let added = match (self.parse(&Self::read(&self.base, cx)), amounts) {
            (None, _) => "无法识别的起始日期".into(),
            (_, None) => "请输入整数".into(),
            (Some((start, _)), Some(n)) => {
                let n = std::array::from_fn(|i| n[i]);
                match datemath::add(start, n) {
                    Some(t) => {
                        let day = chrono::Datelike::weekday(&t).num_days_from_monday();
                        format!("{} {}", t.format(DATE), WEEKDAYS[day as usize])
                    }
                    None => "超出可表示的日期范围".into(),
                }
            }
        };
        let ends = self
            .parse(&Self::read(&self.start, cx))
            .zip(self.parse(&Self::read(&self.end, cx)));
        let duration = match ends {
            // The second date is moved into the first one's offset.
            Some(((a, a_utc), (_, b_utc))) => {
                datemath::duration(a, a + (b_utc - a_utc))
            }
            None => "无法识别的日期".into(),
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section("日期加减（负数为减）"))
            .child(
                row()
                    .child("起始")
                    .child(boxed(&self.base, 220.))
                    .child(Button::new("base-now").label("现在").on_click(cx.listener(
                        |this, _, window, cx| {
                            let text = Local::now().format(DATE).to_string();
                            this.set(&this.base, text, window, cx);
                            cx.notify();
                        },
                    ))),
            )
            .child(row().children(
                self.amounts
                    .iter()
                    .zip(AMOUNTS)
                    .map(|(input, unit)| row().gap_1().child(boxed(input, 56.)).child(unit)),
            ))
            .child(row().child("结果").child(mono(added.clone())).child(copy("copy-add", "复制", added)))
            .child(section("两个日期之间的时长"))
            .child(row().child("开始").child(boxed(&self.start, 220.)))
            .child(
                row()
                    .child("结束")
                    .child(boxed(&self.end, 220.))
                    .child(Button::new("swap").label("交换").on_click(cx.listener(
                        |this, _, window, cx| {
                            let (a, b) = (Self::read(&this.start, cx), Self::read(&this.end, cx));
                            this.set(&this.start, b, window, cx);
                            this.set(&this.end, a, window, cx);
                            cx.notify();
                        },
                    ))),
            )
            .child(mono(duration.clone()))
            .child(row().child(copy("copy-duration", "复制", duration)))
    }

    fn radix_tab(&mut self, cx: &mut Context<Self>) -> Div {
        let bits = self.value.as_ref().map(|v| radix::bit_view(v, self.width));
        let float = radix::float_view(&Self::read(&self.float, cx), self.single);
        let fields: Vec<Div> = self
            .radix
            .iter()
            .enumerate()
            .map(|(i, input)| {
                row()
                    .child(div().w(px(64.)).child(RADIX_NAMES[i]))
                    .child(boxed(input, 330.))
                    .child(copy(("copy-radix", i), "复制", Self::read(input, cx)))
            })
            .collect();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section("进制转换（输入任意一栏，其他栏自动更新）"))
            .children(fields)
            .child(div().text_color(rgb(0xf48771)).child(self.radix_error.clone()))
            .child(section("位视图与补码"))
            .child(row().children([8u32, 16, 32, 64].map(|width| {
                Button::new(("width", width as usize))
                    .label(format!("{width} 位"))
                    .when(width == self.width, |b| b.primary())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.width = width;
                        cx.notify();
                    }))
            })))
            .child(mono(bits.unwrap_or_default()))
            .child(section("IEEE-754 浮点分解"))
            .child(
                row().child("数值").child(boxed(&self.float, 220.)).child(
                    Button::new("float-kind")
                        .label(if self.single { "float (32 位)" } else { "double (64 位)" })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.single = !this.single;
                            cx.notify();
                        })),
                ),
            )
            .child(mono(float))
    }
}

impl Render for TimeView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.tab {
            0 => self.stamp_tab(cx),
            1 => self.date_tab(cx),
            _ => self.radix_tab(cx),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .p_2()
            .gap_1()
            .child(row().children(TABS.iter().enumerate().map(|(i, name)| {
                Button::new(("time-tab", i))
                    .label(*name)
                    .when(i == self.tab, |b| b.primary())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tab = i;
                        cx.notify();
                    }))
            })))
            .child(
                div()
                    .id("time-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(content),
            )
    }
}
