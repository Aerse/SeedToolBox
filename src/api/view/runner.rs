//! Runs every request of a collection or folder in order.

use std::collections::BTreeMap;
use std::time::Duration;

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::{ApiView, tree};
use crate::api::engine::{self, Outcome};
use crate::api::model::{Folder, Request};

type Row = BTreeMap<String, String>;
/// A request and the folders above it, outermost first.
type Step = (Vec<Folder>, Request);

#[derive(Default)]
struct Totals {
    sent: usize,
    bad: usize,
    passed: usize,
    failed: usize,
    milliseconds: u128,
}

struct Runner {
    api: Entity<ApiView>,
    title: String,
    info: String,
    collection: String,
    steps: Vec<Step>,
    iterations: Entity<InputState>,
    delay: Entity<InputState>,
    stop_on_error: bool,
    keep: bool,
    data: Vec<Row>,
    data_name: String,
    lines: Vec<String>,
    status: String,
    task: Option<Task<()>>,
    abort: Option<tokio::task::AbortHandle>,
    totals: Totals,
    scroll: UniformListScrollHandle,
}

/// The requests of a folder: its subfolders first, then its own.
fn steps(path: &mut Vec<Folder>, folder: &Folder, out: &mut Vec<Step>) {
    path.push(Folder {
        folders: Vec::new(),
        requests: Vec::new(),
        ..folder.clone()
    });
    for child in &folder.folders {
        steps(path, child, out);
    }
    out.extend(folder.requests.iter().map(|r| (path.clone(), r.clone())));
    path.pop();
}

/// Rows of a CSV file with a header line, or of a JSON array of objects.
fn data_rows(text: &str) -> Result<Vec<Row>, String> {
    let text = text.trim_start_matches('\u{feff}').trim();
    if text.starts_with('[') {
        let items: Vec<serde_json::Map<String, serde_json::Value>> =
            serde_json::from_str(text).map_err(|e| format!("JSON 数据文件有问题：{e}"))?;
        return Ok(items
            .into_iter()
            .map(|item| {
                item.into_iter()
                    .map(|(k, v)| match v {
                        serde_json::Value::String(s) => (k, s),
                        other => (k, other.to_string()),
                    })
                    .collect()
            })
            .collect());
    }
    let rows = crate::convtext::rows(text, Some(','));
    let Some((header, body)) = rows.split_first() else {
        return Ok(Vec::new());
    };
    Ok(body
        .iter()
        .filter(|r| !(r.len() == 1 && r[0].is_empty()))
        .map(|r| {
            header
                .iter()
                .enumerate()
                .map(|(i, name)| (name.clone(), r.get(i).cloned().unwrap_or_default()))
                .collect()
        })
        .collect())
}

/// The position to run after `at`; None ends the iteration.
fn next_step(steps: &[Step], at: usize, next: Option<&str>) -> Option<usize> {
    match next {
        Some("") => None,
        Some(name) => steps
            .iter()
            .position(|(_, r)| r.name == name)
            .or(Some(at + 1)),
        None => Some(at + 1),
    }
    .filter(|&i| i < steps.len())
}

impl Runner {
    fn choose_data(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                let read = std::fs::read(&path)
                    .map_err(|e| e.to_string())
                    .and_then(|b| data_rows(&crate::import::decode(&b)));
                match read {
                    Ok(data) => {
                        this.data_name =
                            format!("{}（{} 行）", crate::rename::file_name(&path), data.len());
                        this.data = data;
                        this.status.clear();
                    }
                    Err(e) => this.status = e,
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn log(&mut self, line: String, cx: &mut Context<Self>) {
        self.lines.extend(line.lines().map(str::to_string));
        self.scroll
            .scroll_to_item(self.lines.len().saturating_sub(1), ScrollStrategy::Bottom);
        cx.notify();
    }

    fn report(&mut self, request: &Request, outcome: &Outcome, cx: &mut Context<Self>) {
        let name = &request.name;
        if outcome.skipped {
            return self.log(format!("– {} {name}  已跳过", request.method), cx);
        }
        let passed = outcome.tests.iter().filter(|t| t.passed).count();
        let failed = outcome.tests.len() - passed;
        self.totals.sent += 1;
        self.totals.passed += passed;
        self.totals.failed += failed;
        let ok = outcome.error.is_none() && failed == 0;
        if !ok {
            self.totals.bad += 1;
        }
        let mark = if ok { "✔" } else { "✘" };
        let mut line = format!("{mark} {} {name}", request.method);
        if let Some(r) = &outcome.response {
            self.totals.milliseconds += r.milliseconds as u128;
            line += &format!(
                "  {} {}  {} ms  {}",
                r.status,
                r.reason,
                r.milliseconds,
                crate::hashview::size_text(r.bytes.len() as u64)
            );
        }
        if let Some(e) = &outcome.error {
            line += &format!("  {e}");
        }
        if !outcome.tests.is_empty() {
            line += &format!("  测试 {passed}/{}", outcome.tests.len());
        }
        self.log(line, cx);
        for t in &outcome.tests {
            let mark = if t.passed { "✔" } else { "✘" };
            self.log(format!("    {mark} {} {}", t.name, t.error), cx);
        }
        for text in &outcome.console {
            self.log(format!("    › {text}"), cx);
        }
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        if self.task.is_some() || self.steps.is_empty() {
            return;
        }
        let number = |state: &Entity<InputState>, cx: &App| {
            state.read(cx).value().trim().parse::<usize>().ok()
        };
        let delay = number(&self.delay, cx).unwrap_or(0) as u64;
        let iterations = if self.data.is_empty() {
            number(&self.iterations, cx).unwrap_or(1).max(1)
        } else {
            self.data.len()
        };
        self.lines.clear();
        self.totals = Totals::default();
        self.status = "运行中…".into();
        let mut context = self.api.read(cx).run_context();
        context.info.iteration_count = iterations;
        let top = self.api.read(cx).data.collections.iter();
        context.vars.collection = top
            .clone()
            .find(|c| c.id == self.collection)
            .map(|c| c.variables.clone())
            .unwrap_or_default();
        context.vars.locals.clear();
        let steps = self.steps.clone();
        let data = self.data.clone();
        self.task = Some(cx.spawn(async move |this, cx| {
            let mut vars = context.vars.clone();
            let mut stopped = false;
            'all: for iteration in 0..iterations {
                if this
                    .update(cx, |this, cx| {
                        this.log(format!("第 {} 轮", iteration + 1), cx)
                    })
                    .is_err()
                {
                    return;
                }
                vars.data = data.get(iteration).cloned().unwrap_or_default();
                let mut at = Some(0);
                // setNextRequest can loop, so an iteration is capped.
                let mut guard = steps.len() * 20;
                while let Some(i) = at.filter(|_| guard > 0) {
                    guard -= 1;
                    let (path, request) = steps[i].clone();
                    let mut run = engine::Context {
                        path: Vec::new(),
                        vars: vars.clone(),
                        info: context.info.clone(),
                    };
                    run.set_path(&path.iter().collect::<Vec<_>>());
                    run.info.iteration = iteration;
                    let task = crate::ssh::RUNTIME.spawn(engine::execute(request.clone(), run));
                    let abort = task.abort_handle();
                    if this.update(cx, |this, _| this.abort = Some(abort)).is_err() {
                        return;
                    }
                    let Ok(outcome) = task.await else {
                        stopped = true;
                        break 'all;
                    };
                    vars = outcome.vars.clone();
                    let broken = outcome.error.is_some();
                    at = next_step(&steps, i, outcome.next_request.as_deref());
                    let Ok(stop) = this.update(cx, |this, cx| {
                        this.report(&request, &outcome, cx);
                        this.stop_on_error && (broken || outcome.tests.iter().any(|t| !t.passed))
                    }) else {
                        return;
                    };
                    if stop {
                        stopped = true;
                        break 'all;
                    }
                    if delay > 0 {
                        cx.background_executor()
                            .timer(Duration::from_millis(delay))
                            .await;
                    }
                }
            }
            let _ = this.update(cx, |this, cx| this.finish(stopped, Some(vars), cx));
        }));
        cx.notify();
    }

    fn finish(
        &mut self,
        stopped: bool,
        vars: Option<crate::api::vars::Variables>,
        cx: &mut Context<Self>,
    ) {
        let t = &self.totals;
        let average = t.milliseconds / t.sent.max(1) as u128;
        self.status = format!(
            "{}发送 {} 个请求（{} 个有问题），测试通过 {}，失败 {}，平均 {average} ms",
            if stopped {
                "已停止。"
            } else {
                "运行完成。"
            },
            t.sent,
            t.bad,
            t.passed,
            t.failed
        );
        let summary = format!(
            "已发送 {} 个请求，测试通过 {}，失败 {}",
            t.sent, t.passed, t.failed
        );
        self.log(summary, cx);
        if let Some(vars) = vars.filter(|_| self.keep) {
            let collection = self.collection.clone();
            self.api.update(cx, |api, cx| {
                api.keep_variables(&collection, &vars);
                api.persist();
                cx.notify();
            });
        }
        self.task = None;
        self.abort = None;
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if self.task.is_none() {
            return;
        }
        if let Some(a) = self.abort.take() {
            a.abort();
        }
        self.finish(true, None, cx);
    }
}

impl Render for Runner {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tool = |id: &'static str, label: String| Button::new(id).small().label(label);
        let check = |on: bool, label: &str| format!("{} {label}", if on { "☑" } else { "☐" });
        let running = self.task.is_some();
        let api = self.api.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().flex().gap_2().child(self.title.clone()).child(
                tool("close-runner", "返回请求".into()).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.stop(cx);
                        api.update(cx, |api, cx| {
                            api.panel = None;
                            cx.notify();
                        })
                    },
                )),
            ))
            .child(self.info.clone())
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .child("轮数")
                    .child(div().w(px(70.)).child(Input::new(&self.iterations)))
                    .child("间隔 ms")
                    .child(div().w(px(70.)).child(Input::new(&self.delay)))
                    .child(
                        tool("stop-on-error", check(self.stop_on_error, "出错就停止")).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.stop_on_error = !this.stop_on_error;
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        tool("keep-vars", check(self.keep, "保留脚本改的变量")).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.keep = !this.keep;
                                cx.notify();
                            }),
                        ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .child("数据文件")
                    .child(
                        tool("choose-data", "选择…".into()).on_click(
                            cx.listener(|this, _, window, cx| this.choose_data(window, cx)),
                        ),
                    )
                    .child(tool("clear-data", "清除".into()).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.data.clear();
                            this.data_name.clear();
                            cx.notify();
                        },
                    )))
                    .child(self.data_name.clone())
                    .child(
                        tool("run", "运行".into())
                            .when(!running, |b| b.primary())
                            .on_click(cx.listener(|this, _, _, cx| this.run(cx))),
                    )
                    .child(
                        tool("stop", "停止".into())
                            .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
                    ),
            )
            .child(
                uniform_list(
                    "run-log",
                    self.lines.len(),
                    cx.processor(|this, range: std::ops::Range<usize>, _, _| {
                        this.lines[range]
                            .iter()
                            .map(|line| div().whitespace_nowrap().child(line.clone()))
                            .collect()
                    }),
                )
                .track_scroll(&self.scroll)
                .flex_1()
                .min_h_0(),
            )
            .child(self.status.clone())
    }
}

impl ApiView {
    pub(super) fn open_runner(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let collections = &self.data.collections;
        let Some(folder) = tree::folder(collections, id) else {
            return;
        };
        // The folders above the chosen one still lend their auth and scripts.
        let (mut path, collection) = collections
            .iter()
            .find_map(|c| above(c, id).map(|p| (p, c.id.clone())))
            .unwrap_or_default();
        let mut list = Vec::new();
        steps(&mut path, folder, &mut list);
        let environment = tree::environment(&self.data).map_or("无", |e| e.0);
        let title = format!("运行集合 - {}", folder.name);
        let info = format!(
            "运行“{}”里的 {} 个请求，环境：{environment}",
            folder.name,
            list.len()
        );
        let api = cx.entity();
        let panel = cx.new(|cx| Runner {
            api,
            title,
            info,
            collection,
            steps: list,
            iterations: cx.new(|cx| InputState::new(window, cx).default_value("1")),
            delay: cx.new(|cx| InputState::new(window, cx).default_value("0")),
            stop_on_error: false,
            keep: true,
            data: Vec::new(),
            data_name: String::new(),
            lines: Vec::new(),
            status: String::new(),
            task: None,
            abort: None,
            totals: Totals::default(),
            scroll: UniformListScrollHandle::new(),
        });
        self.panel = Some(panel.into());
        cx.notify();
    }
}

/// Copies of the folders from `folder` down to the parent of `id`.
fn above(folder: &Folder, id: &str) -> Option<Vec<Folder>> {
    if folder.id == id {
        return Some(Vec::new());
    }
    let mut below = folder.folders.iter().find_map(|f| above(f, id))?;
    below.insert(
        0,
        Folder {
            folders: Vec::new(),
            requests: Vec::new(),
            ..folder.clone()
        },
    );
    Some(below)
}

#[cfg(test)]
mod tests {
    use super::{Request, data_rows, next_step};

    #[test]
    fn data_files_and_order() {
        let rows = data_rows("a,b\n1,\"x,y\"\n2,z\n").unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["b"], "x,y");
        assert_eq!(data_rows(r#"[{"n":3}]"#).unwrap()[0]["n"], "3");

        let step = |name: &str| {
            let request = Request {
                name: name.into(),
                ..Request::default()
            };
            (Vec::new(), request)
        };
        let steps = [step("a"), step("b"), step("c")];
        assert_eq!(next_step(&steps, 0, None), Some(1));
        assert_eq!(next_step(&steps, 0, Some("c")), Some(2));
        assert_eq!(next_step(&steps, 0, Some("")), None);
        assert_eq!(next_step(&steps, 2, None), None);
    }
}
