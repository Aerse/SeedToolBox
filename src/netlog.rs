//! A growing list of output lines fed by one network job.

use std::ops::Range;

use futures::StreamExt;
use futures::channel::mpsc;
use gpui_kit::*;
use tokio::task::AbortHandle;

use crate::netjobs::{Out, Sink};

#[derive(Default)]
pub struct Log {
    lines: Vec<String>,
    pub status: String,
    job: Option<AbortHandle>,
    /// Output of a replaced job is dropped
    serial: u64,
    scroll: UniformListScrollHandle,
}

impl Log {
    pub fn text(&self) -> String {
        self.lines.join("\n")
    }

    fn push(&mut self, text: &str) {
        self.lines.extend(text.split('\n').map(str::to_string));
        let last = self.lines.len() - 1;
        self.scroll.scroll_to_item(last, ScrollStrategy::Bottom);
    }

    pub fn clear(&mut self) {
        if let Some(job) = self.job.take() {
            job.abort();
        }
        self.serial += 1;
        self.lines.clear();
        self.status.clear();
    }

    /// Stops the running job and starts `job`; `of` finds this log in its view again.
    pub fn run<T: 'static, F>(
        &mut self,
        of: fn(&mut T) -> &mut Log,
        job: impl FnOnce(Sink) -> F,
        cx: &mut Context<T>,
    ) where
        F: Future<Output = ()> + Send + 'static,
    {
        if let Some(job) = self.job.take() {
            job.abort();
        }
        self.serial += 1;
        self.status.clear();
        let serial = self.serial;
        let (send, mut receive) = mpsc::unbounded();
        self.job = Some(crate::ssh::RUNTIME.spawn(job(send)).abort_handle());
        cx.spawn(async move |this, cx| {
            while let Some(out) = receive.next().await {
                let alive = this.update(cx, |this, cx| {
                    let log = of(this);
                    if log.serial != serial {
                        return false;
                    }
                    match out {
                        Out::Line(text) => log.push(&text),
                        Out::Status(text) => log.status = text,
                    }
                    cx.notify();
                    true
                });
                if !matches!(alive, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn list<T: 'static>(
        &self,
        id: &'static str,
        of: fn(&mut T) -> &mut Log,
        cx: &mut Context<T>,
    ) -> impl IntoElement + use<T> {
        uniform_list(
            id,
            self.lines.len(),
            cx.processor(move |this, range: Range<usize>, _, _| {
                let log = of(this);
                range
                    .map(|i| {
                        div()
                            .text_xs()
                            .whitespace_nowrap()
                            .child(log.lines[i].clone())
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .flex_1()
        .min_h_0()
        .font_family("Consolas")
    }
}
