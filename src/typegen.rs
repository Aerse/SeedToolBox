//! Builds C#, TypeScript, Java and Go types whose shape matches a JSON sample.

use std::collections::HashSet;

use crate::jsontree::{self, Json};

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Any,
    Int,
    Long,
    Double,
    Bool,
    Text,
    Object,
    Array,
}

#[derive(Clone)]
struct Shape {
    kind: Kind,
    class: String,
    item: Option<Box<Shape>>,
    nullable: bool,
}

struct Class {
    name: String,
    fields: Vec<(String, Shape)>,
}

/// A sample value merged over every record of an array.
enum Sample {
    Leaf(Json),
    Array(Vec<Json>),
    /// name, value, whether some record lacks it or has null
    Object(Vec<(String, Sample, bool)>),
}

fn sample(value: &Json) -> Sample {
    match value {
        Json::Array(items) => Sample::Array(items.clone()),
        Json::Object(_) => merge(&[value]),
        other => Sample::Leaf(other.clone()),
    }
}

/// Combines every object so optional properties are not missed.
fn merge(objects: &[&Json]) -> Sample {
    let mut names: Vec<&String> = Vec::new();
    let mut seen = HashSet::new();
    let pairs = |o: &'_ Json| match o {
        Json::Object(p) => p.clone(),
        _ => Vec::new(),
    };
    let records: Vec<Vec<(String, Json)>> = objects.iter().map(|o| pairs(o)).collect();
    for (name, _) in records.iter().flatten() {
        if seen.insert(name) {
            names.push(name);
        }
    }
    let fields = names.into_iter().map(|name| {
        let found: Vec<Option<&Json>> = records
            .iter()
            .map(|r| r.iter().find(|p| p.0 == *name).map(|p| &p.1))
            .collect();
        let optional = found.iter().any(|v| matches!(v, None | Some(Json::Null)));
        let present: Vec<&Json> = found
            .into_iter()
            .flatten()
            .filter(|v| **v != Json::Null)
            .collect();
        let merged = if present.is_empty() {
            Sample::Leaf(Json::Null)
        } else if present.iter().all(|v| matches!(v, Json::Object(_))) {
            merge(&present)
        } else if present.iter().all(|v| matches!(v, Json::Array(_))) {
            let items = present.iter().flat_map(|v| match v {
                Json::Array(a) => a.clone(),
                _ => Vec::new(),
            });
            Sample::Array(items.collect())
        } else {
            sample(present[0])
        };
        (name.clone(), merged, optional)
    });
    Sample::Object(fields.collect())
}

struct Builder {
    classes: Vec<Class>,
    names: HashSet<String>,
}

fn plain(kind: Kind) -> Shape {
    Shape {
        kind,
        class: String::new(),
        item: None,
        nullable: false,
    }
}

impl Builder {
    fn build(&mut self, name: &str, fields: &[(String, Sample, bool)]) -> String {
        let class = unique(&pascal(name), &mut self.names);
        let fields = fields
            .iter()
            .map(|(name, value, optional)| {
                let mut shape = self.shape(&pascal(name), value);
                shape.nullable |= *optional || matches!(value, Sample::Leaf(Json::Null));
                (name.clone(), shape)
            })
            .collect();
        self.classes.push(Class {
            name: class.clone(),
            fields,
        });
        class
    }

    fn shape(&mut self, name: &str, value: &Sample) -> Shape {
        match value {
            Sample::Leaf(Json::Number(n)) => plain(if n.contains(['.', 'e', 'E', 'N', 'I']) {
                Kind::Double
            } else if n.parse::<i32>().is_ok() {
                Kind::Int
            } else {
                Kind::Long
            }),
            Sample::Leaf(Json::Bool(_)) => plain(Kind::Bool),
            Sample::Leaf(Json::Text(_)) => plain(Kind::Text),
            Sample::Leaf(_) => plain(Kind::Any),
            Sample::Object(fields) => Shape {
                class: self.build(name, fields),
                ..plain(Kind::Object)
            },
            Sample::Array(items) => {
                let item = self.item(name, items);
                Shape {
                    item: Some(Box::new(item)),
                    ..plain(Kind::Array)
                }
            }
        }
    }

    fn item(&mut self, name: &str, items: &[Json]) -> Shape {
        if !items.is_empty() && items.iter().all(|v| matches!(v, Json::Object(_))) {
            let merged = merge(&items.iter().collect::<Vec<_>>());
            return self.shape(&singular(name), &merged);
        }
        let shapes: Vec<Shape> = items
            .iter()
            .filter(|v| **v != Json::Null)
            .map(|v| self.shape(name, &sample(v)))
            .collect();
        let all = |kinds: &[Kind]| shapes.iter().all(|s| kinds.contains(&s.kind));
        match shapes.first() {
            None => plain(Kind::Any),
            Some(first) if all(&[first.kind]) => first.clone(),
            _ if all(&[Kind::Int, Kind::Double]) => plain(Kind::Double),
            _ if all(&[Kind::Int, Kind::Long]) => plain(Kind::Long),
            _ => plain(Kind::Any),
        }
    }
}

/// The classes of a sample object or object array, the root first.
fn analyze(value: &Json) -> Result<Vec<Class>, String> {
    let objects: Vec<&Json> = match value {
        Json::Array(items) => items
            .iter()
            .filter(|v| matches!(v, Json::Object(_)))
            .collect(),
        Json::Object(_) => vec![value],
        _ => Vec::new(),
    };
    if objects.is_empty() {
        return Err("需要 JSON 对象或对象数组".into());
    }
    let mut builder = Builder {
        classes: Vec::new(),
        names: HashSet::new(),
    };
    if let Sample::Object(fields) = merge(&objects) {
        builder.build("Root", &fields);
    }
    builder.classes.reverse();
    Ok(builder.classes)
}

fn pascal(name: &str) -> String {
    let mut out = String::new();
    for part in name.split(|c: char| !c.is_alphanumeric()) {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase());
            out.push_str(chars.as_str());
        }
    }
    if out.is_empty() {
        "Value".into()
    } else if out.starts_with(|c: char| c.is_numeric()) {
        format!("_{out}")
    } else {
        out
    }
}

fn camel(name: &str) -> String {
    let pascal = pascal(name);
    let mut chars = pascal.chars();
    match chars.next() {
        Some(first) if first != '_' => first.to_lowercase().chain(chars).collect(),
        _ => pascal,
    }
}

fn singular(name: &str) -> String {
    let cut = |n: usize| name[..name.len() - n].to_string();
    if name.ends_with("ies") && name.len() > 3 {
        cut(3) + "y"
    } else if name.ends_with("ses") || name.ends_with("xes") {
        cut(2)
    } else if name.ends_with('s') && !name.ends_with("ss") && name.len() > 1 {
        cut(1)
    } else {
        format!("{name}Item")
    }
}

fn unique(name: &str, used: &mut HashSet<String>) -> String {
    let mut result = name.to_string();
    let mut i = 2;
    while !used.insert(result.clone()) {
        result = format!("{name}{i}");
        i += 1;
    }
    result
}

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn value_type(t: &str) -> bool {
    matches!(t, "int" | "long" | "double" | "bool")
}

fn cs_type(s: &Shape, nullable: bool) -> String {
    let t = match s.kind {
        Kind::Int => "int".into(),
        Kind::Long => "long".into(),
        Kind::Double => "double".into(),
        Kind::Bool => "bool".into(),
        Kind::Text => "string".into(),
        Kind::Object => s.class.clone(),
        Kind::Array => {
            let item = s.item.as_deref().map(|i| cs_type(i, false));
            format!("List<{}>", item.unwrap_or_default())
        }
        Kind::Any => "object".into(),
    };
    // Value types must be nullable when a sample lacks them, or deserializing throws
    if (nullable && (s.nullable || s.kind == Kind::Any)) || (s.nullable && value_type(&t)) {
        t + "?"
    } else {
        t
    }
}

pub fn csharp(value: &Json, record: bool, nullable: bool) -> Result<String, String> {
    let mut out = String::from("using System.Collections.Generic;\nusing Newtonsoft.Json;\n");
    if nullable {
        out.push_str("\n#nullable enable\n");
    }
    for class in analyze(value)? {
        out.push('\n');
        let mut used = HashSet::from([class.name.clone()]);
        let props: Vec<(&String, String, String)> = class
            .fields
            .iter()
            .map(|(json, shape)| {
                let name = unique(&pascal(json), &mut used);
                (json, name, cs_type(shape, nullable))
            })
            .collect();
        if record {
            let list: Vec<String> = props
                .iter()
                .map(|(json, name, t)| {
                    let attribute = if name != *json {
                        format!("[property: JsonProperty(\"{}\")] ", escape(json))
                    } else {
                        String::new()
                    };
                    format!("    {attribute}{t} {name}")
                })
                .collect();
            out.push_str(&format!(
                "public record {}(\n{});\n",
                class.name,
                list.join(",\n")
            ));
            continue;
        }
        out.push_str(&format!("public class {}\n{{\n", class.name));
        for (json, name, t) in &props {
            if name != *json {
                out.push_str(&format!("    [JsonProperty(\"{}\")]\n", escape(json)));
            }
            out.push_str(&format!("    public {t} {name} {{ get; set; }}"));
            if nullable && !t.ends_with('?') && !value_type(t) {
                out.push_str(" = default!;");
            }
            out.push('\n');
        }
        out.push_str("}\n");
    }
    Ok(out)
}

fn ts_type(s: &Shape) -> String {
    match s.kind {
        Kind::Int | Kind::Long | Kind::Double => "number".into(),
        Kind::Bool => "boolean".into(),
        Kind::Text => "string".into(),
        Kind::Object => s.class.clone(),
        Kind::Array => match s.item.as_deref() {
            Some(item) if item.kind != Kind::Any => ts_type(item) + "[]",
            _ => "unknown[]".into(),
        },
        Kind::Any => "unknown".into(),
    }
}

pub fn typescript(value: &Json) -> Result<String, String> {
    let mut out = String::new();
    for class in analyze(value)? {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!("export interface {} {{\n", class.name));
        for (json, shape) in &class.fields {
            let identifier = json
                .starts_with(|c: char| c.is_ascii_alphabetic() || c == '_' || c == '$')
                && json
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '_' || c == '$');
            let name = if identifier {
                json.clone()
            } else {
                jsontree::quote(json)
            };
            let optional = if shape.nullable { "?" } else { "" };
            out.push_str(&format!("  {name}{optional}: {};\n", ts_type(shape)));
        }
        out.push_str("}\n");
    }
    Ok(out)
}

fn java_type(s: &Shape, boxed: bool) -> String {
    let boxed = boxed || s.nullable;
    let pick = |a: &str, b: &str| if boxed { a } else { b }.to_string();
    match s.kind {
        Kind::Int => pick("Integer", "int"),
        Kind::Long => pick("Long", "long"),
        Kind::Double => pick("Double", "double"),
        Kind::Bool => pick("Boolean", "boolean"),
        Kind::Text => "String".into(),
        Kind::Object => s.class.clone(),
        Kind::Array => {
            let item = s.item.as_deref().map(|i| java_type(i, true));
            format!("List<{}>", item.unwrap_or_default())
        }
        Kind::Any => "Object".into(),
    }
}

const JAVA_KEYWORDS: &str = "abstract assert boolean break byte case catch char class const continue default do double else enum extends final finally float for goto if implements import instanceof int interface long native new package private protected public return short static strictfp super switch synchronized this throw throws transient try void volatile while true false null var record yield";

pub fn java(value: &Json) -> Result<String, String> {
    let mut out = String::from(
        "import java.util.List;\nimport com.fasterxml.jackson.annotation.JsonProperty;\n",
    );
    for class in analyze(value)? {
        out.push_str(&format!("\npublic class {} {{\n", class.name));
        let mut used = HashSet::new();
        let props: Vec<(&String, String, String)> = class
            .fields
            .iter()
            .map(|(json, shape)| {
                let mut name = camel(json);
                if JAVA_KEYWORDS.split(' ').any(|k| k == name) {
                    name.push_str("Value");
                }
                (json, unique(&name, &mut used), java_type(shape, false))
            })
            .collect();
        for (json, name, t) in &props {
            if name != *json {
                out.push_str(&format!("    @JsonProperty(\"{}\")\n", escape(json)));
            }
            out.push_str(&format!("    private {t} {name};\n"));
        }
        for (_, name, t) in &props {
            let mut chars = name.chars();
            let upper: String = match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect(),
                None => String::new(),
            };
            let get = if t == "boolean" { "is" } else { "get" };
            out.push_str(&format!(
                "\n    public {t} {get}{upper}() {{ return {name}; }}\n"
            ));
            out.push_str(&format!(
                "    public void set{upper}({t} {name}) {{ this.{name} = {name}; }}\n"
            ));
        }
        out.push_str("}\n");
    }
    Ok(out)
}

fn go_type(s: &Shape) -> String {
    let t = match s.kind {
        Kind::Int => "int".into(),
        Kind::Long => "int64".into(),
        Kind::Double => "float64".into(),
        Kind::Bool => "bool".into(),
        Kind::Text => "string".into(),
        Kind::Object => s.class.clone(),
        Kind::Array => format!("[]{}", s.item.as_deref().map(go_type).unwrap_or_default()),
        Kind::Any => "interface{}".into(),
    };
    if s.nullable && !matches!(s.kind, Kind::Array | Kind::Any) {
        format!("*{t}")
    } else {
        t
    }
}

pub fn go(value: &Json) -> Result<String, String> {
    let mut out = String::new();
    for class in analyze(value)? {
        out.push_str(&format!("type {} struct {{\n", class.name));
        let mut used = HashSet::new();
        let fields: Vec<(&String, String, String, bool)> = class
            .fields
            .iter()
            .map(|(json, shape)| {
                let name = unique(&pascal(json), &mut used);
                (json, name, go_type(shape), shape.nullable)
            })
            .collect();
        let width = |f: fn(&(&String, String, String, bool)) -> usize| {
            fields.iter().map(f).max().unwrap_or(0)
        };
        let names = width(|f| f.1.chars().count());
        let types = width(|f| f.2.chars().count());
        for (json, name, t, nullable) in &fields {
            let omit = if *nullable { ",omitempty" } else { "" };
            let json = json.replace('"', "\\\"");
            out.push_str(&format!(
                "\t{name:<names$} {t:<types$} `json:\"{json}{omit}\"`\n"
            ));
        }
        out.push_str("}\n\n");
    }
    Ok(format!("{}\n", out.trim_end()))
}
