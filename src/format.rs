//! Beautify, minify and check JSON, JavaScript, CSS, XML, HTML, SQL and YAML.

use quick_xml::events::Event;

use crate::jsontree;
use crate::markup;

pub const LANGUAGES: [&str; 7] = ["JSON", "JavaScript", "CSS", "XML", "HTML", "SQL", "YAML"];

pub fn language_of(extension: &str) -> usize {
    match extension {
        "js" | "mjs" | "cjs" | "ts" => 1,
        "css" => 2,
        "xml" | "xaml" | "csproj" | "config" | "svg" | "xsd" => 3,
        "html" | "htm" => 4,
        "sql" => 5,
        "yml" | "yaml" => 6,
        _ => 0,
    }
}

pub fn extension(language: usize) -> &'static str {
    ["json", "js", "css", "xml", "html", "sql", "yaml"][language]
}

pub fn run(
    language: usize,
    text: &str,
    beautify: bool,
    unit: &str,
    sort: bool,
) -> Result<String, String> {
    match language {
        0 => {
            let mut json = jsontree::parse(text)?;
            if sort {
                json.sort_keys();
            }
            Ok(json.write(beautify.then_some(unit)))
        }
        1 => javascript(text, beautify, unit),
        2 => {
            let small = crate::compress::minify_css(text, true)?;
            Ok(if beautify {
                markup::css(text, unit)
            } else {
                small
            })
        }
        3 => xml(text, beautify, unit),
        4 if beautify => Ok(markup::html(text, unit)),
        4 => Ok(crate::compress::minify_html(text, false)),
        5 => Ok(markup::sql(text, beautify, unit)),
        _ => {
            let documents = crate::yaml::parse(text)?;
            Ok(crate::yaml::write(&documents, beautify, 2))
        }
    }
}

/// Indented XML, or `None` when the text is not well-formed XML.
pub fn pretty_xml(text: &str) -> Option<String> {
    xml(text.trim(), true, "  ").ok()
}

/// The message for the 校验 button.
pub fn validate(language: usize, text: &str) -> Result<String, String> {
    match language {
        4 => markup::check_html(text)?,
        5 => return Ok("SQL 只做排版，不做语法校验".into()),
        1 => drop(javascript(text, true, "  ")?),
        _ => drop(run(language, text, true, "  ", false)?),
    }
    Ok(format!("{} 语法正确", LANGUAGES[language]))
}

fn xml(text: &str, beautify: bool, unit: &str) -> Result<String, String> {
    let fail = |e: String| format!("XML 错误（{e}）");
    let compact = crate::compress::minify_svg(text, true).map_err(fail)?;
    if !beautify {
        return Ok(compact);
    }
    let mut reader = quick_xml::Reader::from_str(&compact);
    let pad = if unit == "\t" { '\t' } else { ' ' };
    let mut writer = quick_xml::Writer::new_with_indent(Vec::new(), pad, unit.len());
    loop {
        match reader.read_event().map_err(|e| fail(e.to_string()))? {
            Event::Eof => break,
            event => writer.write_event(event).map_err(|e| fail(e.to_string()))?,
        }
    }
    String::from_utf8(writer.into_inner()).map_err(|e| fail(e.to_string()))
}

fn javascript(text: &str, beautify: bool, unit: &str) -> Result<String, String> {
    if !beautify {
        return crate::compress::minify_js(text, true);
    }
    use oxc_codegen::{Codegen, CodegenOptions, IndentChar};
    let allocator = oxc_allocator::Allocator::default();
    let kind = oxc_span::SourceType::unambiguous();
    let parsed = oxc_parser::Parser::new(&allocator, text, kind).parse();
    if let Some(error) = parsed.diagnostics.iter().next() {
        let offset = error.labels.first().map_or(0, |l| l.offset() as usize);
        let line = text[..offset.min(text.len())].matches('\n').count() + 1;
        return Err(format!("第 {line} 行：{}", error.message));
    }
    let tab = unit == "\t";
    let options = CodegenOptions {
        indent_char: if tab {
            IndentChar::Tab
        } else {
            IndentChar::Space
        },
        indent_width: unit.len(),
        ..Default::default()
    };
    Ok(Codegen::new()
        .with_options(options)
        .build(&parsed.program)
        .code)
}

#[cfg(test)]
mod tests {
    use super::{run, validate};

    #[test]
    fn every_language_formats_and_reports_errors() {
        let good = [
            "{\"a\":1}",
            "function f(a){return a+1}",
            "a{color:red}",
            "<a><b>t</b></a>",
            "<div><p>x</p></div>",
            "select 1",
            "a: [1, 2]",
        ];
        for (language, text) in good.iter().enumerate() {
            for beautify in [true, false] {
                let out = run(language, text, beautify, "    ", false).unwrap();
                assert!(!out.is_empty(), "{language}");
            }
            validate(language, text).unwrap();
        }
        assert_eq!(
            run(3, good[3], true, "  ", false).unwrap(),
            "<a>\n  <b>t</b>\n</a>"
        );
        assert!(
            run(1, good[1], true, "\t", false)
                .unwrap()
                .contains("\n\treturn")
        );
        for (language, bad) in [(0, "{"), (1, "a("), (3, "<a>"), (4, "<i></b>"), (6, "a: [")] {
            assert!(validate(language, bad).is_err(), "{language}");
        }
    }
}
