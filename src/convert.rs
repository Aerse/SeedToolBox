//! The 数据格式互转 conversions.

use crate::jsontree::{self, Json};

pub const SOURCES: [&str; 6] = ["JSON", "XML", "YAML", "CSV", "TOML", "INI"];
pub const TARGETS: [&str; 11] = [
    "JSON",
    "XML",
    "YAML",
    "CSV",
    "TOML",
    "INI",
    "C# 类",
    "TypeScript",
    "Java 类",
    "Go 结构体",
    "JSON Schema",
];

#[derive(Clone, Copy, Default)]
pub struct Options {
    /// CSV separator; None guesses when reading and writes commas.
    pub separator: Option<char>,
    pub infer: bool,
    pub flatten: bool,
    pub record: bool,
    pub nullable: bool,
}

/// The source matching a file extension.
pub fn source_of(extension: &str) -> usize {
    match extension.to_ascii_lowercase().as_str() {
        "xml" => 1,
        "yml" | "yaml" => 2,
        "csv" | "tsv" => 3,
        "toml" => 4,
        "ini" | "properties" | "cfg" | "conf" => 5,
        _ => 0,
    }
}

pub fn extension(target: usize) -> &'static str {
    [
        "json", "xml", "yaml", "csv", "toml", "ini", "cs", "ts", "java", "go", "json",
    ][target]
}

pub fn run(from: usize, to: usize, text: &str, options: Options) -> Result<String, String> {
    let value = match from {
        1 => crate::convxml::read(text)?,
        2 => crate::convyaml::read(text)?,
        3 => crate::convtext::read_csv(text, options.separator, options.infer, options.flatten),
        4 => crate::convtoml::read(text)?,
        5 => crate::convini::read(text, options.infer),
        _ => jsontree::parse(text)?,
    };
    let pretty = |v: &Json| v.write(Some("  "));
    Ok(match to {
        1 => crate::convxmlout::write(&value),
        2 => crate::convyaml::write(&value),
        3 => {
            let separator = options.separator.unwrap_or(',');
            crate::convtextout::write_csv(&value, separator, options.flatten)?
        }
        4 => crate::convtoml::write(&value)?,
        5 => crate::convtextout::write_ini(&value)?,
        6 => crate::typegen::csharp(&value, options.record, options.nullable)?,
        7 => crate::typegen::typescript(&value)?,
        8 => crate::typegen::java(&value)?,
        9 => crate::typegen::go(&value)?,
        10 => pretty(&crate::schema::generate(&value)),
        _ => pretty(&value),
    })
}

#[cfg(test)]
mod tests {
    use super::{Options, run};

    fn go(from: usize, to: usize, text: &str) -> String {
        run(from, to, text, Options::default()).unwrap()
    }

    const SAMPLE: &str = r#"{"name":"a","n":12345678901,"ok":true,"tags":["x","true"],"server":{"port":80,"items":[{"id":1},{"id":2,"v":null}]}}"#;

    #[test]
    fn lossless_formats_round_trip() {
        let pretty = go(0, 0, SAMPLE);
        // YAML keeps everything; TOML drops the null
        assert_eq!(go(2, 0, &go(0, 2, SAMPLE)), pretty);
        let toml = go(0, 4, SAMPLE);
        assert!(toml.contains("[[server.items]]\nid = 1\n"), "{toml}");
        assert_eq!(
            go(4, 0, &toml),
            pretty.replace(",\n        \"v\": null", "")
        );
    }

    #[test]
    fn xml_attributes_text_and_arrays() {
        let xml = r#"<?xml version="1.0"?><r a="1&amp;2"><i>x &lt; y</i><i/><t k="v">z</t></r>"#;
        let json = go(1, 0, xml);
        let compact = crate::jsontree::parse(&json).unwrap().write(None);
        assert_eq!(
            compact,
            r##"{"r":{"@a":"1&2","i":["x < y",null],"t":{"@k":"v","#text":"z"}}}"##
        );
        assert_eq!(go(1, 0, &go(0, 1, &json)), json);
        assert!(go(0, 1, "[1,2]").contains("<root>\n  <item>1</item>\n  <item>2</item>\n</root>"));
        assert!(run(1, 0, "<a></b>", Options::default()).is_err());
    }

    #[test]
    fn csv_and_ini() {
        let options = Options {
            infer: true,
            flatten: true,
            ..Options::default()
        };
        let json = run(3, 0, "id,a.b,note\n007,2,\"x,\"\"y\"\n", options).unwrap();
        let compact = crate::jsontree::parse(&json).unwrap().write(None);
        assert_eq!(compact, r#"[{"id":"007","a":{"b":2},"note":"x,\"y"}]"#);
        let csv = run(0, 3, &json, options).unwrap();
        assert_eq!(csv, "id,a.b,note\r\n007,2,\"x,\"\"y\"\r\n");
        let ini = run(5, 5, "k=1\n[s]\n; c\nx : 'q'\n", options).unwrap();
        assert_eq!(ini, "k = 1\n\n[s]\nx = q\n");
    }

    #[test]
    fn types_and_schema() {
        let cs = go(0, 6, SAMPLE);
        assert!(cs.contains("public long N { get; set; }"), "{cs}");
        assert!(cs.contains("public List<Item> Items { get; set; }"), "{cs}");
        assert!(cs.contains("public class Root"), "{cs}");
        let ts = go(0, 7, SAMPLE);
        assert!(ts.contains("  v?: unknown;\n"), "{ts}");
        assert!(go(0, 8, r#"{"class":1}"#).contains("private int classValue;"));
        assert!(go(0, 9, r#"{"a":1,"bb":"x"}"#).contains("\tBb string `json:\"bb\"`"));
        let schema = go(0, 10, SAMPLE);
        assert!(schema.contains("\"required\": [\n"), "{schema}");
    }
}
