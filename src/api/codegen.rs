//! Turns a prepared request into code in other languages.

use super::engine::Prepared;
use super::model::{KeyValue, active};
use crate::jsontree::quote;

pub const LANGUAGES: [&str; 7] = [
    "cURL (bash)",
    "cURL (cmd)",
    "JavaScript fetch",
    "JavaScript axios",
    "Python requests",
    "C# HttpClient",
    "HTTP",
];

pub fn generate(language: &str, p: &Prepared) -> String {
    match language {
        "cURL (cmd)" => curl(p, true),
        "JavaScript fetch" => fetch(p),
        "JavaScript axios" => axios(p),
        "Python requests" => python(p),
        "C# HttpClient" => csharp(p),
        "HTTP" => http(p),
        _ => curl(p, false),
    }
}

/// The headers worth writing: not the ones every client sends by itself.
fn headers(p: &Prepared, keep_form_type: bool) -> Vec<(&str, &str)> {
    p.headers
        .iter()
        .map(|h| (h.0.as_str(), h.1.as_str()))
        .filter(|(k, v)| {
            let default = (k.eq_ignore_ascii_case("User-Agent") && *v == "SeedToolBox")
                || (k.eq_ignore_ascii_case("Accept") && *v == "*/*");
            let boundary = !keep_form_type
                && p.body.mode == "formdata"
                && k.eq_ignore_ascii_case("Content-Type");
            !default && !boundary
        })
        .collect()
}

fn base(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

fn form_rows(p: &Prepared) -> Vec<&KeyValue> {
    active(&p.body.form_data).collect()
}

fn fields(p: &Prepared) -> Vec<&KeyValue> {
    active(&p.body.url_encoded).collect()
}

fn bash(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// Quoting that survives both cmd.exe and the C runtime's argument parsing.
fn cmd(text: &str) -> String {
    // Backslashes before a quote are doubled, the quote escaped
    let mut inner = String::new();
    let mut slashes = 0;
    for c in text.chars() {
        match c {
            '\\' => slashes += 1,
            '"' => {
                inner.extend(std::iter::repeat_n('\\', slashes * 2 + 1));
                inner.push('"');
                slashes = 0;
            }
            _ => {
                inner.extend(std::iter::repeat_n('\\', slashes));
                inner.push(c);
                slashes = 0;
            }
        }
    }
    inner.extend(std::iter::repeat_n('\\', slashes * 2));

    let mut out = String::from("^\"");
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' => out.push_str("^\r\n\r\n"),
            '%' => {
                out.push('%');
                if chars
                    .peek()
                    .is_some_and(|n| n.is_ascii_alphanumeric() || *n == '_')
                {
                    out.push('^');
                }
            }
            c if c.is_alphanumeric() || c.is_whitespace() || "_-:=+~'/.,?;()*`\\".contains(c) => {
                out.push(c)
            }
            c => {
                out.push('^');
                out.push(c);
            }
        }
    }
    out.push_str("^\"");
    out
}

fn curl(p: &Prepared, windows: bool) -> String {
    let q: fn(&str) -> String = if windows { cmd } else { bash };
    let line = if windows { " ^\r\n  " } else { " \\\r\n  " };
    let mut out = String::from("curl");
    let implied = p.method == "GET" || (p.method == "POST" && p.body.mode != "none");
    if !implied {
        out += &format!(" -X {}", p.method);
    }
    out += &format!(" {}", q(&p.url));
    if p.options.follow_redirects {
        out += " -L";
    }
    if p.options.ignore_ssl {
        out += " -k";
    }
    let mut part = |flag: &str, value: String| {
        out += &format!("{line}{flag} {}", q(&value));
    };
    for (k, v) in headers(p, false) {
        part("-H", format!("{k}: {v}"));
    }
    match p.body.mode.as_str() {
        "raw" if !p.body.raw.is_empty() => part("--data-raw", p.body.raw.clone()),
        "urlencoded" => {
            for f in fields(p) {
                part("--data-urlencode", format!("{}={}", f.key, f.value));
            }
        }
        "formdata" => {
            for f in form_rows(p) {
                let at = if f.r#type == "file" { "@" } else { "" };
                part("-F", format!("{}={at}{}", f.key, f.value));
            }
        }
        "file" if !p.body.file.is_empty() => part("--data-binary", format!("@{}", p.body.file)),
        _ => {}
    }
    out
}

/// `{\n  k: v,\n }` with JSON-quoted keys and values.
fn object(rows: &[(&str, &str)], indent: &str) -> String {
    let mut out = String::from("{\r\n");
    for (k, v) in rows {
        out += &format!("{indent}  {}: {},\r\n", quote(k), quote(v));
    }
    out + indent + "}"
}

fn append_form(p: &Prepared, out: &mut String) -> Option<&'static str> {
    match p.body.mode.as_str() {
        "urlencoded" => {
            *out += "const body = new URLSearchParams();\r\n";
            for f in fields(p) {
                *out += &format!("body.append({}, {});\r\n", quote(&f.key), quote(&f.value));
            }
        }
        "formdata" => {
            *out += "const body = new FormData();\r\n";
            for f in form_rows(p) {
                let value = if f.r#type == "file" {
                    format!("fileInput.files[0], {}", quote(base(&f.value)))
                } else {
                    quote(&f.value)
                };
                *out += &format!("body.append({}, {value});\r\n", quote(&f.key));
            }
        }
        _ => return None,
    }
    Some("body")
}

fn fetch(p: &Prepared) -> String {
    let mut out = String::new();
    let body =
        append_form(p, &mut out)
            .map(str::to_string)
            .or_else(|| match p.body.mode.as_str() {
                "raw" if !p.body.raw.is_empty() => Some(quote(&p.body.raw)),
                "file" if !p.body.file.is_empty() => Some("file".into()),
                _ => None,
            });
    out += &format!("const response = await fetch({}, {{\r\n", quote(&p.url));
    out += &format!("  method: {},\r\n", quote(&p.method));
    let rows = headers(p, false);
    if !rows.is_empty() {
        out += &format!("  headers: {},\r\n", object(&rows, "  "));
    }
    if let Some(body) = body {
        out += &format!("  body: {body},\r\n");
    }
    if !p.options.follow_redirects {
        out += "  redirect: \"manual\",\r\n";
    }
    out + "});\r\nconsole.log(response.status, await response.text());\r\n"
}

fn axios(p: &Prepared) -> String {
    let mut out = String::from("import axios from \"axios\";\r\n");
    let mut data = None;
    match p.body.mode.as_str() {
        "raw" if !p.body.raw.is_empty() => {
            let raw = p.body.raw.trim();
            let json = (raw.starts_with('{') || raw.starts_with('['))
                && crate::jsontree::parse(raw).is_ok();
            data = Some(if json {
                raw.replace("\r\n", "\n").replace('\n', "\r\n  ")
            } else {
                quote(&p.body.raw)
            });
        }
        "urlencoded" => {
            out += "\r\nconst data = new URLSearchParams();\r\n";
            for f in fields(p) {
                out += &format!("data.append({}, {});\r\n", quote(&f.key), quote(&f.value));
            }
            data = Some("data".into());
        }
        "formdata" => {
            out += "import FormData from \"form-data\";\r\nimport fs from \"fs\";\r\n";
            out += "\r\nconst data = new FormData();\r\n";
            for f in form_rows(p) {
                let value = if f.r#type == "file" {
                    format!("fs.createReadStream({})", quote(&f.value))
                } else {
                    quote(&f.value)
                };
                out += &format!("data.append({}, {value});\r\n", quote(&f.key));
            }
            data = Some("data".into());
        }
        "file" if !p.body.file.is_empty() => {
            out += "import fs from \"fs\";\r\n";
            data = Some(format!("fs.createReadStream({})", quote(&p.body.file)));
        }
        _ => {}
    }
    out += "\r\nconst response = await axios({\r\n";
    out += &format!("  method: {},\r\n", quote(&p.method.to_lowercase()));
    out += &format!("  url: {},\r\n", quote(&p.url));
    let rows = headers(p, false);
    if !rows.is_empty() {
        out += &format!("  headers: {},\r\n", object(&rows, "  "));
    }
    match data {
        Some(d) if d == "data" => out += "  data,\r\n",
        Some(d) => out += &format!("  data: {d},\r\n"),
        None => {}
    }
    if !p.options.follow_redirects {
        out += "  maxRedirects: 0,\r\n";
    }
    out + "});\r\nconsole.log(response.status, response.data);\r\n"
}

fn python(p: &Prepared) -> String {
    let mut out = format!("import requests\r\n\r\nurl = {}\r\n", quote(&p.url));
    let mut extra = String::new();
    let rows = headers(p, false);
    if !rows.is_empty() {
        out += &format!("headers = {}\r\n", object(&rows, ""));
        extra += ", headers=headers";
    }
    match p.body.mode.as_str() {
        "raw" if !p.body.raw.is_empty() => {
            out += &format!("data = {}\r\n", quote(&p.body.raw));
            extra += ", data=data.encode(\"utf-8\")";
        }
        "urlencoded" => {
            let rows: Vec<_> = fields(p)
                .iter()
                .map(|f| (f.key.as_str(), f.value.as_str()))
                .collect();
            out += &format!("data = {}\r\n", object(&rows, ""));
            extra += ", data=data";
        }
        "formdata" => {
            let (files, texts): (Vec<_>, Vec<_>) =
                form_rows(p).into_iter().partition(|f| f.r#type == "file");
            let rows: Vec<_> = texts
                .iter()
                .map(|f| (f.key.as_str(), f.value.as_str()))
                .collect();
            out += &format!("data = {}\r\nfiles = [\r\n", object(&rows, ""));
            for f in files {
                out += &format!(
                    "    ({}, open({}, \"rb\")),\r\n",
                    quote(&f.key),
                    quote(&f.value)
                );
            }
            out += "]\r\n";
            extra += ", data=data, files=files";
        }
        "file" if !p.body.file.is_empty() => {
            out += &format!("data = open({}, \"rb\")\r\n", quote(&p.body.file));
            extra += ", data=data";
        }
        _ => {}
    }
    if !p.options.follow_redirects {
        extra += ", allow_redirects=False";
    }
    if p.options.ignore_ssl {
        extra += ", verify=False";
    }
    if p.options.timeout_seconds > 0 {
        extra += &format!(", timeout={}", p.options.timeout_seconds);
    }
    out + &format!(
        "\r\nresponse = requests.request({}, url{extra})\r\nprint(response.status_code, response.text)\r\n",
        quote(&p.method)
    )
}

/// A C# verbatim string.
fn verbatim(text: &str) -> String {
    format!("@\"{}\"", text.replace('"', "\"\""))
}

fn csharp(p: &Prepared) -> String {
    let mut out = String::new();
    let mut handler = Vec::new();
    if !p.options.follow_redirects {
        handler.push("    AllowAutoRedirect = false,");
    }
    if p.options.ignore_ssl {
        handler.push("    ServerCertificateCustomValidationCallback = (_, _, _, _) => true,");
    }
    if handler.is_empty() {
        out += "using var client = new HttpClient();\r\n";
    } else {
        out += &format!(
            "using var handler = new HttpClientHandler\r\n{{\r\n{}\r\n}};\r\nusing var client = new HttpClient(handler);\r\n",
            handler.join("\r\n")
        );
    }
    let method = match p.method.as_str() {
        "GET" => "HttpMethod.Get".into(),
        "POST" => "HttpMethod.Post".into(),
        "PUT" => "HttpMethod.Put".into(),
        "DELETE" => "HttpMethod.Delete".into(),
        "HEAD" => "HttpMethod.Head".into(),
        "OPTIONS" => "HttpMethod.Options".into(),
        other => format!("new HttpMethod({})", quote(other)),
    };
    out += &format!(
        "using var request = new HttpRequestMessage({method}, {});\r\n",
        verbatim(&p.url)
    );
    let mut content_type = None;
    for (k, v) in headers(p, false) {
        if k.eq_ignore_ascii_case("Content-Type") {
            content_type = Some(v);
        } else {
            out += &format!(
                "request.Headers.TryAddWithoutValidation({}, {});\r\n",
                verbatim(k),
                verbatim(v)
            );
        }
    }
    let mut set_type = false;
    match p.body.mode.as_str() {
        "raw" if !p.body.raw.is_empty() => {
            out += &format!(
                "request.Content = new StringContent({});\r\n",
                verbatim(&p.body.raw)
            );
            set_type = true;
        }
        "urlencoded" => {
            out += "request.Content = new FormUrlEncodedContent(new Dictionary<string, string>\r\n{\r\n";
            for f in fields(p) {
                out += &format!("    [{}] = {},\r\n", verbatim(&f.key), verbatim(&f.value));
            }
            out += "});\r\n";
        }
        "formdata" => {
            out += "var form = new MultipartFormDataContent();\r\n";
            for f in form_rows(p) {
                if f.r#type == "file" {
                    out += &format!(
                        "form.Add(new ByteArrayContent(File.ReadAllBytes({})), {}, {});\r\n",
                        verbatim(&f.value),
                        verbatim(&f.key),
                        verbatim(base(&f.value))
                    );
                } else {
                    out += &format!(
                        "form.Add(new StringContent({}), {});\r\n",
                        verbatim(&f.value),
                        verbatim(&f.key)
                    );
                }
            }
            out += "request.Content = form;\r\n";
        }
        "file" if !p.body.file.is_empty() => {
            out += &format!(
                "request.Content = new ByteArrayContent(File.ReadAllBytes({}));\r\n",
                verbatim(&p.body.file)
            );
            set_type = true;
        }
        _ => {}
    }
    if let (true, Some(kind)) = (set_type, content_type) {
        out += "request.Content.Headers.Remove(\"Content-Type\");\r\n";
        out += &format!(
            "request.Content.Headers.TryAddWithoutValidation(\"Content-Type\", {});\r\n",
            verbatim(kind)
        );
    }
    out + "\r\nusing var response = await client.SendAsync(request);\r\nConsole.WriteLine($\"{(int)response.StatusCode} {await response.Content.ReadAsStringAsync()}\");\r\n"
}

fn http(p: &Prepared) -> String {
    let parsed = reqwest::Url::parse(&p.url).ok();
    let (target, host) = match &parsed {
        Some(u) => {
            let mut target = u.path().to_string();
            if let Some(q) = u.query() {
                target = format!("{target}?{q}");
            }
            let mut host = u.host_str().unwrap_or("").to_string();
            if let Some(port) = u.port() {
                host = format!("{host}:{port}");
            }
            (target, host)
        }
        None => (p.url.clone(), String::new()),
    };
    let mut out = format!("{} {target} HTTP/1.1\r\nHost: {host}\r\n", p.method);
    for (k, v) in headers(p, true) {
        out += &format!("{k}: {v}\r\n");
    }
    if let Some(body) = p.body_text().filter(|b| !b.is_empty()) {
        out += &format!("\r\n{body}");
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_language() {
        use super::*;
        let mut p = Prepared {
            method: "POST".into(),
            url: "https://x.test:8/a?b=%20c".into(),
            headers: vec![
                ("Content-Type".into(), "application/json".into()),
                ("User-Agent".into(), "SeedToolBox".into()),
            ],
            ..Prepared::default()
        };
        p.body.mode = "raw".into();
        p.body.raw = "{\"a\":\"it's\"}".into();
        for language in LANGUAGES {
            let code = generate(language, &p);
            assert!(code.contains("x.test"), "{language}");
            assert!(!code.contains("SeedToolBox"), "{language}");
        }
        assert!(generate("cURL (bash)", &p).contains(r#"--data-raw '{"a":"it'\''s"}'"#));
        assert_eq!(cmd("a\"b%c&d\\"), "^\"a\\^\"b%^c^&d\\\\^\"");
        assert!(generate("HTTP", &p).starts_with("POST /a?b=%20c HTTP/1.1\r\nHost: x.test:8\r\n"));
    }
}
