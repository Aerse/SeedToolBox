//! Infers a draft-07 JSON Schema from a sample.

use crate::jsontree::Json;

fn text(s: &str) -> Json {
    Json::Text(s.into())
}

fn typed(kind: &str) -> Vec<(String, Json)> {
    vec![("type".to_string(), text(kind))]
}

fn of(value: &Json) -> Json {
    Json::Object(match value {
        Json::Object(_) => object(&[value]),
        Json::Array(items) => array(items),
        Json::Number(n) if n.contains(['.', 'e', 'E']) => typed("number"),
        Json::Number(_) => typed("integer"),
        Json::Bool(_) => typed("boolean"),
        Json::Null => typed("null"),
        Json::Text(_) => typed("string"),
    })
}

fn array(items: &[Json]) -> Vec<(String, Json)> {
    let mut out = typed("array");
    if items.is_empty() {
        return out;
    }
    let schema = if items.iter().all(|v| matches!(v, Json::Object(_))) {
        Json::Object(object(&items.iter().collect::<Vec<_>>()))
    } else {
        let mut kinds: Vec<Json> = Vec::new();
        for item in items {
            let schema = of(item);
            if !kinds.contains(&schema) {
                kinds.push(schema);
            }
        }
        let integer = Json::Object(typed("integer"));
        let number = Json::Object(typed("number"));
        if kinds.len() == 2 && kinds.contains(&integer) && kinds.contains(&number) {
            kinds = vec![number];
        }
        if kinds.len() == 1 {
            kinds.remove(0)
        } else {
            Json::Object(vec![("anyOf".into(), Json::Array(kinds))])
        }
    };
    out.push(("items".into(), schema));
    out
}

/// Only properties present and non-null in every object are required.
fn object(objects: &[&Json]) -> Vec<(String, Json)> {
    let mut names: Vec<&String> = Vec::new();
    for o in objects {
        if let Json::Object(pairs) = o {
            for (name, _) in pairs {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
    }
    let mut properties = Vec::new();
    let mut required = Vec::new();
    for name in names {
        let found: Vec<Option<&Json>> = objects
            .iter()
            .map(|o| match o {
                Json::Object(p) => p.iter().find(|p| p.0 == *name).map(|p| &p.1),
                _ => None,
            })
            .collect();
        if found.iter().all(|v| !matches!(v, None | Some(Json::Null))) {
            required.push(text(name));
        }
        properties.push((
            name.clone(),
            property(found.into_iter().flatten().collect()),
        ));
    }
    let mut out = typed("object");
    out.push(("properties".into(), Json::Object(properties)));
    if !required.is_empty() {
        out.push(("required".into(), Json::Array(required)));
    }
    out
}

/// One property across all samples: objects merge, arrays pool their items.
fn property(values: Vec<&Json>) -> Json {
    let present: Vec<&Json> = values
        .iter()
        .copied()
        .filter(|v| **v != Json::Null)
        .collect();
    if present.is_empty() {
        return of(&Json::Null);
    }
    if present.iter().all(|v| matches!(v, Json::Object(_))) {
        return Json::Object(object(&present));
    }
    if present.iter().all(|v| matches!(v, Json::Array(_))) {
        let items: Vec<Json> = present
            .iter()
            .flat_map(|v| match v {
                Json::Array(a) => a.clone(),
                _ => Vec::new(),
            })
            .collect();
        return Json::Object(array(&items));
    }
    of(present[0])
}

pub fn generate(value: &Json) -> Json {
    let mut out = vec![(
        "$schema".to_string(),
        text("http://json-schema.org/draft-07/schema#"),
    )];
    if let Json::Object(pairs) = of(value) {
        out.extend(pairs);
    }
    Json::Object(out)
}
