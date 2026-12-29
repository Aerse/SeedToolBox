//! Pre-request and test scripts, with a Postman-like `pm` object (see prelude.js).

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use rquickjs::context::EvalOptions;
use rquickjs::{Context, Ctx, Function, Runtime};
use serde_json::{Map, Value, json};

use super::engine::{Prepared, Response};
use super::model::{KeyValue, Request, active};
use super::vars::Variables;

const PRELUDE: &str = include_str!("prelude.js");

/// `__host` as the prelude expects it, over one native function.
const HOST: &str = r#"
var __host = (function (native) {
  var call = function (op, args) {
    var r = native(op, JSON.stringify(args));
    return r === undefined ? null : JSON.parse(r);
  };
  var host = {};
  ['Get', 'Set', 'Unset', 'Clear', 'ToJson', 'Replace', 'GetUrl', 'SetUrl', 'GetMethod', 'SetMethod',
   'HeadersJson', 'UpsertHeader', 'AddHeader', 'RemoveHeader', 'GetBody', 'SetBody', 'Text',
   'ResponseHeadersJson', 'CookiesJson', 'Log', 'Test', 'SetNext', 'Skip'].forEach(function (op) {
    host[op] = function () { return call(op, Array.prototype.slice.call(arguments)); };
  });
  var info = call('Info', []);
  for (var k in info) host[k] = info[k];
  return host;
})(__native);
"#;

#[derive(Clone, Debug, PartialEq)]
pub struct TestResult {
    pub name: String,
    pub passed: bool,
    pub error: String,
}

#[derive(Clone, Default)]
pub struct Info {
    pub request_name: String,
    pub iteration: usize,
    pub iteration_count: usize,
    pub environment_name: String,
}

/// What a script can read and change.
pub struct Host {
    pub vars: Variables,
    pub request: Request,
    /// The request as sent and its response; absent before sending.
    pub sent: Option<(Prepared, Response)>,
    pub info: Info,
    pub console: Vec<String>,
    pub tests: Vec<TestResult>,
    /// `Some("")` when the script asked to stop the run.
    pub next_request: Option<String>,
    pub skipped: bool,
    pub error: Option<String>,
}

fn pairs<'a>(rows: impl Iterator<Item = (&'a String, &'a String)>) -> Value {
    rows.map(|(key, value)| json!({"key": key, "value": value}))
        .collect::<Vec<_>>()
        .into()
}

impl Host {
    pub fn new(vars: Variables, request: Request, info: Info) -> Self {
        Self {
            vars,
            request,
            sent: None,
            info,
            console: Vec::new(),
            tests: Vec::new(),
            next_request: None,
            skipped: false,
            error: None,
        }
    }

    fn call(&mut self, op: &str, args: &[Value]) -> Value {
        let text = |i: usize| args.get(i).and_then(Value::as_str).unwrap_or("");
        let (first, second) = (text(0), text(1));
        let editing = self.sent.is_none();
        let header =
            |rows: &[KeyValue]| rows.iter().rposition(|h| h.key.eq_ignore_ascii_case(first));
        match op {
            "Info" => json!({
                "RequestName": self.info.request_name,
                "Iteration": self.info.iteration,
                "IterationCount": self.info.iteration_count,
                "EnvironmentName": self.info.environment_name,
                "Phase": if editing { "prerequest" } else { "test" },
                "HasResponse": !editing,
                "Code": self.sent.as_ref().map_or(0, |s| s.1.status),
                "Reason": self.sent.as_ref().map_or("", |s| &s.1.reason),
                "Time": self.sent.as_ref().map_or(0, |s| s.1.milliseconds),
                "Size": self.sent.as_ref().map_or(0, |s| s.1.bytes.len()),
            }),
            // Variables; the scope is globals, collection, environment, data, local or all
            "Get" => {
                let value = match first {
                    "all" => self.vars.get(second),
                    "local" => self.vars.locals.get(second).cloned(),
                    "data" => self.vars.data.get(second).cloned(),
                    scope => self.vars.scope(scope).and_then(|rows| {
                        active(rows)
                            .filter(|r| r.key == second)
                            .last()
                            .map(|r| r.value.clone())
                    }),
                };
                value.into()
            }
            "Set" => {
                if matches!(first, "local" | "all") {
                    self.vars.locals.insert(second.into(), text(2).into());
                } else if let Some(rows) = self.vars.scope(first) {
                    Variables::set(rows, second, text(2));
                }
                Value::Null
            }
            "Unset" | "Clear" => {
                let all = op == "Clear";
                if matches!(first, "local" | "all") {
                    self.vars.locals.retain(|k, _| !all && k != second);
                } else if let Some(rows) = self.vars.scope(first) {
                    rows.retain(|r| !all && r.key != second);
                }
                Value::Null
            }
            "ToJson" => {
                let map: Map<String, Value> = match first {
                    "local" => self.vars.locals.clone().into_iter().map(to_entry).collect(),
                    "data" => self.vars.data.clone().into_iter().map(to_entry).collect(),
                    scope => self
                        .vars
                        .scope(scope)
                        .map(|rows| {
                            active(rows)
                                .map(|r| to_entry((r.key.clone(), r.value.clone())))
                                .collect()
                        })
                        .unwrap_or_default(),
                };
                Value::Object(map).to_string().into()
            }
            "Replace" => self.vars.expand(first, &mut Default::default()).into(),
            // The request: editable before sending, what was sent afterwards
            "GetUrl" => match &self.sent {
                Some((p, _)) => p.url.clone().into(),
                None => self.request.url.clone().into(),
            },
            "GetMethod" => match &self.sent {
                Some((p, _)) => p.method.clone().into(),
                None => self.request.method.clone().into(),
            },
            "HeadersJson" => {
                let list = match &self.sent {
                    Some((p, _)) => pairs(p.headers.iter().map(|h| (&h.0, &h.1))),
                    None => pairs(active(&self.request.headers).map(|h| (&h.key, &h.value))),
                };
                list.to_string().into()
            }
            "GetBody" => match &self.sent {
                Some((p, _)) => p.body_text().unwrap_or_default().into(),
                None if self.request.body.mode == "raw" => self.request.body.raw.clone().into(),
                None => "".into(),
            },
            "SetUrl" if editing => {
                self.request.url = first.into();
                Value::Null
            }
            "SetMethod" if editing => {
                self.request.method = first.to_uppercase();
                Value::Null
            }
            "SetBody" if editing => {
                self.request.body.mode = "raw".into();
                self.request.body.raw = first.into();
                Value::Null
            }
            "UpsertHeader" if editing => {
                match header(&self.request.headers) {
                    Some(i) => {
                        self.request.headers[i].value = second.into();
                        self.request.headers[i].enabled = true;
                    }
                    None => self.request.headers.push(KeyValue::new(first, second)),
                }
                Value::Null
            }
            "AddHeader" if editing => {
                self.request.headers.push(KeyValue::new(first, second));
                Value::Null
            }
            "RemoveHeader" if editing => {
                self.request
                    .headers
                    .retain(|h| !h.key.eq_ignore_ascii_case(first));
                Value::Null
            }
            // The response
            "Text" => self.sent.as_ref().map_or("", |s| &s.1.text).into(),
            "ResponseHeadersJson" => {
                let list = self
                    .sent
                    .as_ref()
                    .map(|(_, r)| pairs(r.headers.iter().map(|h| (&h.0, &h.1))));
                list.unwrap_or_else(|| json!([])).to_string().into()
            }
            "CookiesJson" => {
                let list: Vec<Value> = self
                    .sent
                    .iter()
                    .flat_map(|(_, r)| &r.cookies)
                    .map(|c| {
                        json!({"name": c.name, "value": c.value, "domain": c.domain, "path": c.path})
                    })
                    .collect();
                Value::from(list).to_string().into()
            }
            // Results
            "Log" => {
                self.console.push(first.into());
                Value::Null
            }
            "Test" => {
                self.tests.push(TestResult {
                    name: first.into(),
                    passed: args.get(1).and_then(Value::as_bool).unwrap_or(false),
                    error: text(2).into(),
                });
                Value::Null
            }
            "SetNext" => {
                self.next_request = Some(first.into());
                Value::Null
            }
            "Skip" => {
                self.skipped = true;
                Value::Null
            }
            _ => Value::Null,
        }
    }

    fn fail(&mut self, message: &str) {
        self.console.push(format!("脚本出错：{message}"));
        if self.sent.is_none() {
            self.error = Some(format!("前置脚本出错：{message}"));
        } else {
            self.tests.push(TestResult {
                name: "测试脚本出错".into(),
                passed: false,
                error: message.into(),
            });
        }
    }
}

fn to_entry((key, value): (String, String)) -> (String, Value) {
    (key, value.into())
}

/// The exception message, with the line of the user's script when the stack has one.
fn describe(ctx: &Ctx, error: rquickjs::Error, file: &str) -> String {
    if !error.is_exception() {
        return error.to_string();
    }
    let value = ctx.catch();
    let Some(exception) = value.as_exception() else {
        return value
            .as_string()
            .and_then(|s| s.to_string().ok())
            .unwrap_or_else(|| "脚本抛出了异常".into());
    };
    let message = exception.message().unwrap_or_default();
    let line = exception.stack().and_then(|stack| {
        let after = stack.split_once(&format!("{file}:"))?.1;
        let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
        digits.parse::<u32>().ok()
    });
    match line {
        Some(line) => format!("{message}（第 {line} 行）"),
        None => message,
    }
}

/// Runs one script; false when it failed, with the reason noted in the host.
pub fn run(script: &str, host: Host) -> (Host, bool) {
    run_within(script, host, Duration::from_secs(10))
}

fn run_within(script: &str, host: Host, limit: Duration) -> (Host, bool) {
    let file = if host.sent.is_none() {
        "prerequest.js"
    } else {
        "test.js"
    };
    let host = Rc::new(RefCell::new(host));
    let deadline = Instant::now() + limit;
    let result = (|| -> Result<(), String> {
        let text = |e: rquickjs::Error| e.to_string();
        let runtime = Runtime::new().map_err(text)?;
        runtime.set_memory_limit(128_000_000);
        runtime.set_max_stack_size(1 << 20);
        runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() > deadline)));
        let context = Context::full(&runtime).map_err(text)?;
        context.with(|ctx| {
            let shared = host.clone();
            let native = Function::new(ctx.clone(), move |op: String, args: String| {
                let args: Vec<Value> = serde_json::from_str(&args).unwrap_or_default();
                shared.borrow_mut().call(&op, &args).to_string()
            })
            .map_err(text)?;
            ctx.globals().set("__native", native).map_err(text)?;
            let eval = |code: &str, name: &str| {
                let mut options = EvalOptions::default();
                options.strict = false;
                options.filename = Some(name.into());
                ctx.eval_with_options::<(), _>(code, options)
                    .map_err(|e| describe(&ctx, e, name))
            };
            eval(HOST, "host.js")?;
            eval(PRELUDE, "prelude.js")?;
            eval(script, file)?;
            eval("__finish();", "finish.js")
        })
    })();
    let mut host = Rc::into_inner(host)
        .expect("the runtime is gone, so is its function")
        .into_inner();
    let ok = result.is_ok();
    if let Err(message) = result {
        if Instant::now() > deadline {
            host.fail("运行超过 10 秒，已停止");
        } else {
            host.fail(&message);
        }
    }
    (host, ok)
}

#[cfg(test)]
mod tests {
    use super::super::engine::Cookie;
    use super::*;

    fn host() -> Host {
        Host::new(Variables::default(), Request::default(), Info::default())
    }

    #[test]
    fn pre_request_edits_variables_and_request() {
        let (h, ok) = run(
            "pm.environment.set('token', {a: 1}); pm.request.headers.upsert({key:'X-A', value:'1'});
             pm.request.url = 'http://y/'; console.log('hi', 2, pm.variables.get('nope'))",
            host(),
        );
        assert!(ok, "{:?}", h.console);
        assert_eq!(h.vars.environment[0].value, "{\"a\":1}");
        assert_eq!(h.request.headers[0].key, "X-A");
        assert_eq!(h.request.url, "http://y/");
        assert_eq!(h.console, ["hi 2 undefined"]);
    }

    #[test]
    fn tests_see_the_response() {
        let mut h = host();
        let response = Response {
            status: 200,
            reason: "OK".into(),
            text: "{\"n\":5}".into(),
            headers: vec![("content-type".into(), "application/json".into())],
            cookies: vec![Cookie {
                name: "s".into(),
                value: "1".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        h.sent = Some((Prepared::default(), response));
        let (h, ok) = run(
            "pm.test('status', () => pm.response.to.have.status(200));
             pm.test('body', () => pm.expect(pm.response.json().n).to.be.above(9));
             pm.test('cookie', () => pm.expect(pm.cookies.get('s')).to.eql('1'));
             tests['old'] = responseCode.code === 200;",
            h,
        );
        assert!(ok, "{:?}", h.console);
        let passed: Vec<bool> = h.tests.iter().map(|t| t.passed).collect();
        assert_eq!(passed, [true, false, true, true]);
        assert!(h.tests[1].error.contains("大于 9"));
    }

    #[test]
    fn errors_and_endless_loops() {
        let (h, ok) = run("var a = 1;\nnope();", host());
        assert!(!ok);
        let error = h.error.unwrap();
        assert!(
            error.contains("nope") && error.contains("第 2 行"),
            "{error}"
        );
        let (h, ok) = run_within("while (true) {}", host(), Duration::from_millis(200));
        assert!(!ok);
        assert!(h.error.unwrap().contains("已停止"));
    }
}
