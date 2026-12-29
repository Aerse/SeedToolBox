//! Finding things in the collection tree.

use crate::api::model::{Data, Folder, KeyValue, Request};

/// A saved request with the folders above it, outermost first.
pub fn find<'a>(data: &'a Data, id: &str) -> Option<(Vec<&'a Folder>, &'a Request)> {
    if id.is_empty() {
        return None;
    }
    data.collections
        .iter()
        .flat_map(|c| c.walk())
        .find(|(_, r)| r.id == id)
}

pub fn request_mut<'a>(folders: &'a mut [Folder], id: &str) -> Option<&'a mut Request> {
    for folder in folders {
        if let Some(i) = folder.requests.iter().position(|r| r.id == id) {
            return Some(&mut folder.requests[i]);
        }
        if let Some(found) = request_mut(&mut folder.folders, id) {
            return Some(found);
        }
    }
    None
}

pub fn folder<'a>(folders: &'a [Folder], id: &str) -> Option<&'a Folder> {
    folders.iter().find_map(|f| {
        if f.id == id {
            Some(f)
        } else {
            folder(&f.folders, id)
        }
    })
}

pub fn folder_mut<'a>(folders: &'a mut [Folder], id: &str) -> Option<&'a mut Folder> {
    for f in folders {
        if f.id == id {
            return Some(f);
        }
        if let Some(found) = folder_mut(&mut f.folders, id) {
            return Some(found);
        }
    }
    None
}

/// The variables of the active environment.
pub fn environment(data: &Data) -> Option<(&str, &[KeyValue])> {
    data.environments
        .iter()
        .find(|e| e.id == data.active_environment)
        .map(|e| (e.name.as_str(), e.variables.as_slice()))
}

/// The samples shown the first time.
pub fn add_samples(data: &mut Data) {
    use crate::api::model::{Environment, new_id};

    if !data.collections.is_empty() || !data.environments.is_empty() {
        return;
    }
    let environment = Environment {
        name: "示例环境".into(),
        variables: vec![KeyValue::new("baseUrl", "https://httpbin.org")],
        ..Environment::default()
    };
    data.active_environment = environment.id.clone();
    data.environments.push(environment);
    let mut get = Request {
        name: "GET 示例".into(),
        url: "{{baseUrl}}/get?hello=world".into(),
        params: vec![KeyValue::new("hello", "world")],
        ..Request::default()
    };
    get.test_script = "pm.test(\"状态码是 200\", () => pm.response.to.have.status(200));".into();
    let mut post = Request {
        id: new_id(),
        name: "POST JSON".into(),
        method: "POST".into(),
        url: "{{baseUrl}}/post".into(),
        ..Request::default()
    };
    post.body.mode = "raw".into();
    post.body.raw = "{\n  \"name\": \"seed\",\n  \"time\": \"{{$isoTimestamp}}\"\n}".into();
    let mut collection = Folder::collection("示例集合");
    collection.requests = vec![get, post];
    data.collections.push(collection);
}
