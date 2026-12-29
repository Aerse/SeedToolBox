//! XML to and from the JSON tree, with the old app's conventions: `@name` for
//! attributes, `#text` for mixed text, repeated elements as arrays.

use quick_xml::events::{BytesStart, Event};

use crate::jsontree::Json;

/// Sets `key`, turning a repeated name into an array.
fn add(pairs: &mut Vec<(String, Json)>, key: String, value: Json) {
    match pairs.iter_mut().find(|p| p.0 == key) {
        Some((_, Json::Array(items))) => items.push(value),
        Some((_, old)) => {
            let first = std::mem::replace(old, Json::Null);
            *old = Json::Array(vec![first, value]);
        }
        None => pairs.push((key, value)),
    }
}

fn open(start: &BytesStart) -> Result<(String, Vec<(String, Json)>), String> {
    let mut pairs = Vec::new();
    for attribute in start.attributes() {
        let attribute = attribute.map_err(|e| e.to_string())?;
        let value = attribute
            .normalized_value(quick_xml::XmlVersion::Implicit1_0)
            .map_err(|e| e.to_string())?;
        let key = format!("@{}", attribute.key.as_ref());
        pairs.push((key, Json::Text(value.into_owned())));
    }
    Ok((start.name().as_ref().to_string(), pairs))
}

fn close(mut pairs: Vec<(String, Json)>, text: String) -> Json {
    if !text.trim().is_empty() {
        if pairs.is_empty() {
            return Json::Text(text);
        }
        add(&mut pairs, "#text".into(), Json::Text(text));
    }
    if pairs.is_empty() {
        Json::Null
    } else {
        Json::Object(pairs)
    }
}

pub fn read(text: &str) -> Result<Json, String> {
    let mut reader = quick_xml::Reader::from_str(text);
    // The open elements: name, children so far, text so far.
    let mut stack = vec![(String::new(), Vec::new(), String::new())];
    loop {
        let event = reader.read_event().map_err(|e| format!("XML 错误：{e}"))?;
        let top = stack.last_mut().ok_or("XML 结构错误")?;
        match event {
            Event::Start(start) => {
                if stack.len() > 128 {
                    return Err("XML 嵌套层数过多".into());
                }
                let (name, pairs) = open(&start)?;
                stack.push((name, pairs, String::new()));
            }
            Event::Empty(start) => {
                let (name, pairs) = open(&start)?;
                add(&mut top.1, name, close(pairs, String::new()));
            }
            Event::End(_) => {
                let (name, pairs, text) = stack.pop().ok_or("XML 结构错误")?;
                let parent = stack.last_mut().ok_or("XML 结构错误")?;
                add(&mut parent.1, name, close(pairs, text));
            }
            Event::Text(t) => top.2.push_str(&t.xml10_content()),
            Event::CData(t) => {
                let value = Json::Text(t.xml10_content().into_owned());
                add(&mut top.1, "#cdata-section".into(), value);
            }
            Event::GeneralRef(r) => {
                if let Some(c) = r.resolve_char_ref().map_err(|e| e.to_string())? {
                    top.2.push(c);
                } else {
                    let name = r.xml10_content();
                    let value = quick_xml::escape::resolve_predefined_entity(&name)
                        .ok_or_else(|| format!("XML 错误：未知实体 &{name};"))?;
                    top.2.push_str(value);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    match (stack.pop(), stack.is_empty()) {
        (Some((_, pairs, text)), true) if pairs.len() == 1 && text.trim().is_empty() => {
            Ok(Json::Object(pairs))
        }
        _ => Err("XML 错误：需要且只能有一个根元素".into()),
    }
}
