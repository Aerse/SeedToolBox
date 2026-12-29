//! Keeps the params table and the URL's query string in step.

use super::model::KeyValue;

/// The query as rows, undecoded so `{{variables}}` survive.
pub fn parse(url: &str) -> Vec<KeyValue> {
    let Some((_, query)) = url.split_once('?') else {
        return Vec::new();
    };
    let query = query.split('#').next().unwrap_or("");
    query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (key, value) = p.split_once('=').unwrap_or((p, ""));
            KeyValue::new(key, value)
        })
        .collect()
}

/// The URL with its query rebuilt from the enabled rows.
pub fn build(url: &str, rows: &[KeyValue]) -> String {
    let question = url.find('?');
    let hash = url[question.unwrap_or(0)..]
        .find('#')
        .map(|i| i + question.unwrap_or(0));
    let fragment = hash.map_or("", |i| &url[i..]);
    let base = &url[..question.or(hash).unwrap_or(url.len())];
    let query: Vec<String> = rows
        .iter()
        .filter(|r| r.enabled && (!r.key.is_empty() || !r.value.is_empty()))
        .map(|r| {
            if r.value.is_empty() {
                r.key.clone()
            } else {
                format!("{}={}", r.key, r.value)
            }
        })
        .collect();
    let mark = if query.is_empty() { "" } else { "?" };
    format!("{base}{mark}{}{fragment}", query.join("&"))
}

/// Percent encoding like .NET's `Uri.EscapeDataString`.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub fn form<'a>(rows: impl Iterator<Item = &'a KeyValue>) -> String {
    rows.map(|r| format!("{}={}", escape(&r.key), escape(&r.value)))
        .collect::<Vec<_>>()
        .join("&")
}

pub fn append(url: &str, key: &str, value: &str) -> String {
    let (url, fragment) = url.split_at(url.find('#').unwrap_or(url.len()));
    let mark = if url.contains('?') { '&' } else { '?' };
    format!("{url}{mark}{}={}{fragment}", escape(key), escape(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_and_fragment() {
        let mut rows = parse("http://x/p?a={{v}}&b#f");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].value, "{{v}}");
        assert_eq!(build("http://x/p?old=1#f", &rows), "http://x/p?a={{v}}&b#f");
        rows.clear();
        assert_eq!(build("http://x/p#f", &rows), "http://x/p#f");
        assert_eq!(
            append("http://x/#f", "k y", "中"),
            "http://x/?k%20y=%E4%B8%AD#f"
        );
    }
}
