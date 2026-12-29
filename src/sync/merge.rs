//! Merging a local list with the server's: the newer copy of an item wins, and items deleted on
//! one side since the last sync (known then, missing now) are deleted on the other.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::{DateTime, Duration, Local, NaiveDateTime};
use serde::{Deserialize, Serialize};

pub trait Item: Clone {
    fn id(&self) -> &str;
    fn time(&self) -> NaiveDateTime;
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "PascalCase", default)]
pub struct ListDoc<T> {
    pub items: Vec<T>,
    /// id → when it was deleted.
    pub deleted: BTreeMap<String, String>,
}

impl<T> Default for ListDoc<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            deleted: BTreeMap::new(),
        }
    }
}

pub struct Changes<T> {
    pub add: Vec<T>,
    /// The server's copy of items that are newer there.
    pub update: Vec<T>,
    pub remove: Vec<String>,
}

impl<T> Changes<T> {
    pub fn is_empty(&self) -> bool {
        self.add.is_empty() && self.update.is_empty() && self.remove.is_empty()
    }
}

/// Local time of a stored stamp, with or without an offset; the minimum if unreadable.
pub fn parse_time(text: &str) -> NaiveDateTime {
    DateTime::parse_from_rfc3339(text)
        .map(|t| t.with_timezone(&Local).naive_local())
        .or_else(|_| text.parse::<NaiveDateTime>())
        .unwrap_or(NaiveDateTime::MIN)
}

pub fn now() -> String {
    Local::now().to_rfc3339()
}

pub fn merge<T: Item>(
    local: &[T],
    remote: &ListDoc<T>,
    known: &BTreeSet<String>,
) -> (Changes<T>, BTreeMap<String, String>) {
    let mut deleted = remote.deleted.clone();
    let mine: HashMap<&str, &T> = local.iter().map(|i| (i.id(), i)).collect();
    for gone in known.iter().filter(|k| !mine.contains_key(k.as_str())) {
        deleted.insert(gone.clone(), now());
    }
    let gone = |deleted: &BTreeMap<String, String>, item: &T| {
        deleted
            .get(item.id())
            .is_some_and(|at| parse_time(at) >= item.time())
    };
    let mut changes = Changes {
        add: Vec::new(),
        update: Vec::new(),
        remove: Vec::new(),
    };
    for item in &remote.items {
        if gone(&deleted, item) {
            continue;
        }
        match mine.get(item.id()) {
            None => changes.add.push(item.clone()),
            Some(m) if item.time() > m.time() => changes.update.push(item.clone()),
            Some(_) => {}
        }
    }
    changes.remove = local
        .iter()
        .filter(|i| gone(&deleted, i))
        .map(|i| i.id().to_string())
        .collect();
    // Keep deletions long enough for computers that sync rarely.
    let oldest = Local::now().naive_local() - Duration::days(90);
    deleted.retain(|_, at| parse_time(at) >= oldest);
    (changes, deleted)
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use chrono::NaiveDateTime;

    #[derive(Clone)]
    struct T(&'static str, &'static str);

    impl super::Item for T {
        fn id(&self) -> &str {
            self.0
        }
        fn time(&self) -> NaiveDateTime {
            super::parse_time(self.1)
        }
    }

    #[test]
    fn newer_wins_and_deletions_travel() {
        let old = "2026-01-01T00:00:00";
        let new = "2026-02-01T00:00:00";
        let local = [T("same", old), T("stale", old), T("removed_there", old)];
        let remote = super::ListDoc {
            items: vec![
                T("same", old),
                T("stale", new),
                T("added", old),
                T("removed_here", old),
            ],
            deleted: BTreeMap::from([("removed_there".to_string(), super::now())]),
        };
        let known = BTreeSet::from(["removed_here".to_string(), "same".to_string()]);
        let (changes, deleted) = super::merge(&local, &remote, &known);
        let ids = |v: &[T]| v.iter().map(|t| t.0).collect::<Vec<_>>();
        assert_eq!(ids(&changes.add), ["added"]);
        assert_eq!(ids(&changes.update), ["stale"]);
        assert_eq!(changes.remove, ["removed_there"]);
        assert!(deleted.contains_key("removed_here"));
    }
}
