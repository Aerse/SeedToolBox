//! The find bar of a terminal, searching its screen and scrollback.

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Boundary, Column, Direction, Line, Point as GridPoint, Side};
use alacritty_terminal::term::Term;
use alacritty_terminal::term::search::{Match, RegexIter, RegexSearch};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::TerminalView;

pub struct Find {
    input: Entity<InputState>,
    case: bool,
    regex: bool,
    /// None while the query is empty or not a valid expression.
    search: Option<RegexSearch>,
    current: Option<Match>,
    missing: bool,
    _watch: Subscription,
}

/// The expression for a query; the flag overrides alacritty's smart case.
fn pattern(query: &str, case: bool, regex: bool) -> String {
    let mut out = String::from(if case { "(?-i)" } else { "(?i)" });
    for c in query.chars() {
        if !regex && r"\.+*?()|[]{}^$#&-~".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The next match after (or before) the current one, wrapping around.
fn step<T>(
    term: &Term<T>,
    search: &mut RegexSearch,
    current: Option<&Match>,
    back: bool,
) -> Option<Match> {
    let offset = term.grid().display_offset() as i32;
    let origin = match current {
        Some(m) => {
            // The grid may have shrunk since the match was found.
            let clamp = |mut p: GridPoint| {
                p.column = p.column.min(term.last_column());
                p.grid_clamp(term, Boundary::Grid)
            };
            if back {
                clamp(*m.start()).sub(term, Boundary::None, 1)
            } else {
                clamp(*m.end()).add(term, Boundary::None, 1)
            }
        }
        None if back => GridPoint::new(
            Line(term.screen_lines() as i32 - 1 - offset),
            term.last_column(),
        ),
        None => GridPoint::new(Line(-offset), Column(0)),
    };
    let (direction, side) = if back {
        (Direction::Left, Side::Right)
    } else {
        (Direction::Right, Side::Left)
    };
    term.search_next(search, origin, direction, side, None)
}

/// Matches on the visible lines, for highlighting.
fn visible<T: EventListener>(term: &Term<T>, search: &mut RegexSearch) -> Vec<Match> {
    let offset = term.grid().display_offset() as i32;
    let start = GridPoint::new(Line(-offset), Column(0));
    let end = GridPoint::new(
        Line(term.screen_lines() as i32 - 1 - offset),
        term.last_column(),
    );
    RegexIter::new(start, end, Direction::Right, term, search).collect()
}

impl TerminalView {
    pub fn show_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("查找"));
            let watch = cx.subscribe_in(&input, window, |this, _, event, _, cx| match event {
                InputEvent::Change => this.update_find(cx),
                InputEvent::PressEnter { shift, .. } => this.find_step(*shift, cx),
                _ => {}
            });
            self.find = Some(Find {
                input,
                case: false,
                regex: false,
                search: None,
                current: None,
                missing: false,
                _watch: watch,
            });
        }
        if let Some(find) = &self.find {
            window.focus(&find.input.focus_handle(cx), cx);
        }
        cx.notify();
    }

    fn hide_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find = None;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// Searches again after the query or an option changed.
    fn update_find(&mut self, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else {
            return;
        };
        let query = find.input.read(cx).value();
        find.search = (!query.is_empty())
            .then(|| RegexSearch::new(&pattern(&query, find.case, find.regex)).ok())
            .flatten();
        find.current = None;
        find.missing = !query.is_empty() && find.search.is_none();
        self.find_step(false, cx);
    }

    fn find_step(&mut self, back: bool, cx: &mut Context<Self>) {
        if let Some(find) = &mut self.find
            && let Some(search) = &mut find.search
        {
            let mut term = self.term.lock();
            find.current = step(&term, search, find.current.as_ref(), back);
            find.missing = find.current.is_none();
            if let Some(m) = &find.current {
                term.scroll_to_point(*m.start());
            }
        }
        cx.notify();
    }

    /// The visible matches and the current one.
    pub(super) fn matches(&mut self) -> (Vec<Match>, Option<Match>) {
        match &mut self.find {
            Some(Find {
                search: Some(search),
                current,
                ..
            }) => (visible(&self.term.lock(), search), current.clone()),
            _ => Default::default(),
        }
    }

    pub(super) fn find_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let find = self.find.as_ref()?;
        let button = |id: &'static str, label: &'static str, on: bool| {
            div()
                .id(id)
                .px_2()
                .cursor_pointer()
                .when(on, |d| d.bg(rgb(0x264f78)))
                .child(label)
        };
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_1()
                .p_1()
                .text_sm()
                .bg(rgb(0x252526))
                .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        cx.stop_propagation();
                        this.hide_find(window, cx);
                    }
                }))
                .child(div().flex_1().min_w_0().child(Input::new(&find.input)))
                .child(
                    button("find-previous", "↑", false)
                        .on_click(cx.listener(|this, _, _, cx| this.find_step(true, cx))),
                )
                .child(
                    button("find-next", "↓", false)
                        .on_click(cx.listener(|this, _, _, cx| this.find_step(false, cx))),
                )
                .child(button("find-case", "Aa", find.case).on_click(cx.listener(
                    |this, _, _, cx| {
                        if let Some(find) = &mut this.find {
                            find.case = !find.case;
                        }
                        this.update_find(cx);
                    },
                )))
                .child(button("find-regex", ".*", find.regex).on_click(cx.listener(
                    |this, _, _, cx| {
                        if let Some(find) = &mut this.find {
                            find.regex = !find.regex;
                        }
                        this.update_find(cx);
                    },
                )))
                .children(
                    find.missing
                        .then(|| div().text_color(rgb(0xcd5c5c)).child("没有找到")),
                )
                .child(
                    button("find-close", "×", false)
                        .on_click(cx.listener(|this, _, w, cx| this.hide_find(w, cx))),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{pattern, step};
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::term::Term;
    use alacritty_terminal::term::search::RegexSearch;
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::vte::ansi::Processor;

    fn term(text: &str) -> Term<VoidListener> {
        let mut term = Term::new(Config::default(), &TermSize::new(20, 3), VoidListener);
        Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new()
            .advance(&mut term, text.as_bytes());
        term
    }

    #[test]
    fn finds_across_scrollback_with_case_and_regex() {
        let term = term("Foo.1\r\nfoo2\r\nbar\r\nfooX1\r\nend");
        let all = |query, case, regex| {
            let mut search = RegexSearch::new(&pattern(query, case, regex)).unwrap();
            let mut lines = Vec::new();
            let mut current = None;
            for _ in 0..8 {
                current = step(&term, &mut search, current.as_ref(), true);
                let Some(m) = &current else { break };
                if lines.contains(&m.start().line.0) {
                    break;
                }
                lines.push(m.start().line.0);
            }
            lines.sort_unstable();
            lines
        };
        // The screen holds lines 0..3; two lines are in the scrollback.
        assert_eq!(all("foo", false, false), [-2, -1, 1]);
        assert_eq!(all("foo", true, false), [-1, 1]);
        assert_eq!(all("foo.1", false, false), [-2]);
        assert_eq!(all("foo.1", false, true), [-2, 1]);
        assert!(all("nothing", false, false).is_empty());
    }
}
