//! Head cache mirror ($XDG_CACHE_HOME/cboard/sync).
//! Port of `packages/code-context/src/cache.ts`.

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};

use crate::model::{RemoteEdge, RemoteNode};

/// Key-value store for the heads read at the previous sync (#145).
pub trait HeadStore: Send + Sync {
    fn get(&self, key: &str) -> Option<String>;
    fn set(&self, key: &str, value: &str) -> io::Result<()>;
}

/// One file per key under the user cache directory; a missing or unreadable file is a cache miss.
#[derive(Debug, Clone)]
pub struct FileHeadStore {
    dir: PathBuf,
}

impl FileHeadStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// `$XDG_CACHE_HOME || $LOCALAPPDATA || ~/.cache` + `cboard/sync` (empty values count as unset,
    /// as with JS `||`). The environment is injected so tests never read the real one.
    pub fn default_dir(env: &dyn Fn(&str) -> Option<String>) -> PathBuf {
        let set = |name: &str| env(name).filter(|v| !v.is_empty());
        let base = set("XDG_CACHE_HOME")
            .or_else(|| set("LOCALAPPDATA"))
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                let home = if cfg!(windows) {
                    set("USERPROFILE").or_else(|| set("HOME"))
                } else {
                    set("HOME").or_else(|| set("USERPROFILE"))
                };
                PathBuf::from(home.unwrap_or_else(|| ".".into())).join(".cache")
            });
        base.join("cboard").join("sync")
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn file(&self, key: &str) -> PathBuf {
        let digest = Sha256::digest(key.as_bytes());
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        self.dir.join(format!("{hex}.json"))
    }
}

#[cfg(unix)]
fn create_dir_private(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}
#[cfg(not(unix))]
fn create_dir_private(dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dir)
}

pub(crate) fn write_private(path: &Path, value: &str) -> io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(value.as_bytes())
}

impl HeadStore for FileHeadStore {
    fn get(&self, key: &str) -> Option<String> {
        std::fs::read_to_string(self.file(key)).ok()
    }

    fn set(&self, key: &str, value: &str) -> io::Result<()> {
        create_dir_private(&self.dir)?;
        let target = self.file(key);
        let tmp = PathBuf::from(format!("{}.{}.tmp", target.display(), uuid::Uuid::new_v4()));
        let written = write_private(&tmp, value).and_then(|()| std::fs::rename(&tmp, &target));
        if written.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        written
    }
}

/// A server row the cache can mirror.
pub trait Head {
    fn id(&self) -> &str;
    fn revision(&self) -> i64;
    fn lifecycle(&self) -> &str;
}

impl Head for RemoteNode {
    fn id(&self) -> &str {
        &self.id
    }
    fn revision(&self) -> i64 {
        self.revision
    }
    fn lifecycle(&self) -> &str {
        &self.lifecycle
    }
}

impl Head for RemoteEdge {
    fn id(&self) -> &str {
        &self.id
    }
    fn revision(&self) -> i64 {
        self.revision
    }
    fn lifecycle(&self) -> &str {
        &self.lifecycle
    }
}

/// A 400 is how a server without `since` support answers.
pub trait RejectsSince {
    fn rejects_since(&self) -> bool;
}

/// Insertion-ordered map with replace-in-place, like a JS `Map`.
#[derive(Debug, Clone)]
pub(crate) struct OrderedMap<V> {
    items: Vec<(String, V)>,
    index: HashMap<String, usize>,
}

impl<V> Default for OrderedMap<V> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            index: HashMap::new(),
        }
    }
}

impl<V> OrderedMap<V> {
    pub(crate) fn get(&self, key: &str) -> Option<&V> {
        self.index.get(key).map(|&i| &self.items[i].1)
    }
    pub(crate) fn get_mut(&mut self, key: &str) -> Option<&mut V> {
        match self.index.get(key) {
            Some(&i) => Some(&mut self.items[i].1),
            None => None,
        }
    }
    pub(crate) fn insert(&mut self, key: String, value: V) {
        match self.index.get(&key) {
            Some(&i) => self.items[i].1 = value,
            None => {
                self.index.insert(key.clone(), self.items.len());
                self.items.push((key, value));
            }
        }
    }
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&String, &V)> {
        self.items.iter().map(|(k, v)| (k, v))
    }
    pub(crate) fn values(&self) -> impl Iterator<Item = &V> {
        self.items.iter().map(|(_, v)| v)
    }
    pub(crate) fn into_values(self) -> impl Iterator<Item = V> {
        self.items.into_iter().map(|(_, v)| v)
    }
}

#[derive(Serialize)]
struct Cached<'a, T> {
    v: u8,
    revision: i64,
    rows: &'a [T],
}

fn is_integer(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => n.as_i64().or_else(|| {
            let f = n.as_f64()?;
            (f.is_finite() && f.fract() == 0.0 && f.abs() < 9e15).then_some(f as i64)
        }),
        _ => None,
    }
}

/// A doubtful entry (not JSON, wrong version, a malformed row) is a miss.
fn parse<T: DeserializeOwned>(raw: Option<String>) -> Option<(i64, Vec<T>)> {
    let value: Value = serde_json::from_str(&raw?).ok()?;
    let object = value.as_object()?;
    if object.get("v").and_then(Value::as_f64) != Some(1.0) {
        return None;
    }
    let revision = is_integer(object.get("revision")?).filter(|r| *r >= 0)?;
    let rows = object.get("rows")?.as_array()?;
    for row in rows {
        let row = row.as_object()?;
        row.get("id")?.as_str()?;
        is_integer(row.get("revision")?)?;
        row.get("lifecycle")?.as_str()?;
    }
    let rows = serde_json::from_value(Value::Array(rows.clone())).ok()?;
    Some((revision, rows))
}

#[derive(Debug, Clone, PartialEq)]
pub struct HeadRead<T> {
    pub rows: Vec<T>,
    /// True only for a delta read that brought back no revived row.
    pub steady: bool,
}

pub struct Fetched<T> {
    pub rows: Vec<T>,
    pub revision: i64,
}

/// Active heads for `key`. The stored copy is a mirror refreshed from the server by revision: only
/// rows written after the stored revision are fetched and merged (higher row revision wins).
/// Anything doubtful - no or invalid entry, a server that rejects `since`, a server revision
/// behind the stored one, or `fresh` - reads everything again.
pub async fn read_heads<T, E, F, Fut>(
    store: Option<&dyn HeadStore>,
    key: &str,
    mut fetch: F,
    fresh: bool,
) -> Result<HeadRead<T>, E>
where
    T: Head + Serialize + DeserializeOwned + Clone,
    E: RejectsSince,
    F: FnMut(Option<i64>) -> Fut,
    Fut: Future<Output = Result<Fetched<T>, E>>,
{
    let cached = if fresh {
        None
    } else {
        parse::<T>(store.and_then(|s| s.get(key)))
    };
    let mut result: Option<Fetched<T>> = None;
    let mut merged: OrderedMap<T> = OrderedMap::default();
    if let Some((revision, rows)) = cached {
        match fetch(Some(revision)).await {
            Ok(delta) => {
                if delta.revision >= revision {
                    result = Some(delta);
                    for row in rows {
                        merged.insert(row.id().to_string(), row);
                    }
                }
            }
            Err(error) if error.rejects_since() => {}
            Err(error) => return Err(error),
        }
    }
    let mut steady = result.is_some();
    let result = match result {
        Some(result) => result,
        None => fetch(None).await?,
    };
    let revision = result.revision;
    for row in result.rows {
        let old = merged.get(row.id());
        if old.is_some_and(|o| row.revision() < o.revision()) {
            continue;
        }
        // Active, unknown and past revision 1: revived (or never cached), so dependent reads may lag.
        if row.lifecycle() == "active" && old.is_none() && row.revision() > 1 {
            steady = false;
        }
        merged.insert(row.id().to_string(), row);
    }
    let rows: Vec<T> = merged
        .into_values()
        .filter(|r| r.lifecycle() == "active")
        .collect();
    if let Some(store) = store {
        let entry = Cached {
            v: 1,
            revision,
            rows: &rows,
        };
        if let Ok(text) = serde_json::to_string(&entry) {
            // An unwritable cache only costs a full read next time.
            let _ = store.set(key, &text);
        }
    }
    Ok(HeadRead { rows, steady })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    use std::sync::Mutex;

    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    struct Row {
        id: String,
        revision: i64,
        lifecycle: String,
        title: String,
    }
    impl Head for Row {
        fn id(&self) -> &str {
            &self.id
        }
        fn revision(&self) -> i64 {
            self.revision
        }
        fn lifecycle(&self) -> &str {
            &self.lifecycle
        }
    }
    #[derive(Debug, PartialEq)]
    struct Err400(u16);
    impl RejectsSince for Err400 {
        fn rejects_since(&self) -> bool {
            self.0 == 400
        }
    }

    fn row(id: &str, revision: i64, lifecycle: &str, title: &str) -> Row {
        Row {
            id: id.into(),
            revision,
            lifecycle: lifecycle.into(),
            title: title.into(),
        }
    }
    fn a(id: &str, revision: i64) -> Row {
        row(id, revision, "active", id)
    }
    #[derive(Default)]
    struct Memory(Mutex<Vec<(String, String)>>);
    impl HeadStore for Memory {
        fn get(&self, key: &str) -> Option<String> {
            self.0
                .lock()
                .unwrap()
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.clone())
        }
        fn set(&self, key: &str, value: &str) -> io::Result<()> {
            let mut data = self.0.lock().unwrap();
            data.retain(|(k, _)| k != key);
            data.push((key.into(), value.into()));
            Ok(())
        }
    }
    impl Memory {
        fn stored(&self) -> Value {
            serde_json::from_str(&self.0.lock().unwrap()[0].1).unwrap()
        }
    }
    fn full(rows: Vec<Row>, revision: i64) -> Result<Fetched<Row>, Err400> {
        Ok(Fetched { rows, revision })
    }
    async fn ids(store: &Memory, fetch: Vec<Row>, revision: i64) -> Vec<(String, i64)> {
        let read = read_heads(
            Some(store),
            "k",
            |_| {
                let rows = fetch.clone();
                async move { full(rows, revision) }
            },
            false,
        )
        .await
        .unwrap();
        let mut out: Vec<_> = read
            .rows
            .iter()
            .map(|r| (r.id.clone(), r.revision))
            .collect();
        out.sort();
        out
    }

    #[tokio::test]
    async fn reads_in_full_without_a_store() {
        let mut since = Vec::new();
        let read = read_heads(
            None,
            "k",
            |s| {
                since.push(s);
                async { full(vec![a("a", 1)], 5) }
            },
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            read,
            HeadRead {
                rows: vec![a("a", 1)],
                steady: false
            }
        );
        assert_eq!(since, vec![None]);
    }

    #[tokio::test]
    async fn steady_for_edits_and_new_rows_but_not_for_a_revived_row() {
        let store = Memory::default();
        ids(&store, vec![a("a", 1)], 5).await;
        let delta = read_heads(
            Some(&store as &dyn HeadStore),
            "k",
            |_| async {
                full(
                    vec![a("a", 2), a("n", 1), row("gone", 3, "superseded", "g")],
                    6,
                )
            },
            false,
        )
        .await
        .unwrap();
        assert!(delta.steady);
        let revived = read_heads(
            Some(&store as &dyn HeadStore),
            "k",
            |_| async { full(vec![a("back", 3)], 7) },
            false,
        )
        .await
        .unwrap();
        assert!(!revived.steady);
        let mut got: Vec<_> = revived.rows.iter().map(|r| r.id.as_str()).collect();
        got.sort();
        assert_eq!(got, ["a", "back", "n"]);
    }

    #[tokio::test]
    async fn fresh_reads_in_full_and_saves_a_delta_afterwards() {
        let store = Memory::default();
        ids(&store, vec![a("a", 1), a("b", 1)], 5).await;
        assert_eq!(store.stored()["v"], 1);
        assert_eq!(store.stored()["revision"], 5);
        let mut calls = Vec::new();
        let read = read_heads(
            Some(&store as &dyn HeadStore),
            "k",
            |s| {
                calls.push(s);
                async { full(vec![row("b", 2, "active", "b2"), a("c", 1)], 7) }
            },
            false,
        )
        .await
        .unwrap();
        assert_eq!(calls, vec![Some(5)]);
        let mut got: Vec<_> = read
            .rows
            .iter()
            .map(|r| (r.id.as_str(), r.revision))
            .collect();
        got.sort();
        assert_eq!(got, [("a", 1), ("b", 2), ("c", 1)]);
        assert_eq!(read.rows.iter().find(|r| r.id == "b").unwrap().title, "b2");
        assert_eq!(store.stored()["revision"], 7);
        let mut calls = Vec::new();
        read_heads(
            Some(&store as &dyn HeadStore),
            "k",
            |s| {
                calls.push(s);
                async { full(vec![], 8) }
            },
            true,
        )
        .await
        .unwrap();
        assert_eq!(calls, vec![None]);
        assert_eq!(store.stored()["rows"], serde_json::json!([]));
    }

    #[tokio::test]
    async fn keeps_the_higher_revision_and_drops_inactive_rows() {
        let store = Memory::default();
        ids(&store, vec![a("a", 3), a("b", 1), a("c", 1)], 5).await;
        let got = ids(
            &store,
            vec![
                row("a", 2, "active", "stale"),
                row("b", 2, "superseded", "b"),
                row("d", 1, "withdrawn", "d"),
            ],
            6,
        )
        .await;
        assert_eq!(got, [("a".to_string(), 3), ("c".to_string(), 1)]);
    }

    #[tokio::test]
    async fn doubtful_entries_fall_back_to_a_full_read() {
        for bad in [
            "{nope".to_string(),
            r#"{"v":2,"revision":1,"rows":[]}"#.into(),
            r#"{"v":1,"revision":"x","rows":{}}"#.into(),
            r#"{"v":1,"revision":-1,"rows":[]}"#.into(),
            r#"{"v":1,"revision":1,"rows":[null]}"#.into(),
            r#"{"v":1,"revision":1,"rows":[{"revision":1}]}"#.into(),
            r#"{"v":1,"revision":1,"rows":[{"id":"a","revision":1,"lifecycle":"active"}]}"#.into(),
        ] {
            let store = Memory::default();
            store.set("k", &bad).unwrap();
            let mut calls = Vec::new();
            let read = read_heads(
                Some(&store as &dyn HeadStore),
                "k",
                |s| {
                    calls.push(s);
                    async { full(vec![a("a", 1)], 2) }
                },
                false,
            )
            .await
            .unwrap();
            assert_eq!(calls, vec![None], "{bad}");
            assert_eq!(read.rows, vec![a("a", 1)]);
            assert_eq!(store.stored()["revision"], 2);
        }
    }

    #[tokio::test]
    async fn falls_back_when_since_is_rejected_or_the_revision_went_backwards() {
        let store = Memory::default();
        ids(&store, vec![a("a", 1)], 5).await;
        let mut calls = Vec::new();
        let read = read_heads(
            Some(&store as &dyn HeadStore),
            "k",
            |s| {
                calls.push(s);
                async move {
                    if s.is_some() {
                        Err(Err400(400))
                    } else {
                        full(vec![a("z", 1)], 6)
                    }
                }
            },
            false,
        )
        .await
        .unwrap();
        assert_eq!(calls, vec![Some(5), None]);
        assert_eq!(read.rows, vec![a("z", 1)]);

        let store = Memory::default();
        ids(&store, vec![a("old", 1)], 50).await;
        let mut calls = Vec::new();
        let read = read_heads(
            Some(&store as &dyn HeadStore),
            "k",
            |s| {
                calls.push(s);
                async { full(vec![a("new", 1)], 3) }
            },
            false,
        )
        .await
        .unwrap();
        assert_eq!(calls, vec![Some(50), None]);
        assert_eq!(read.rows, vec![a("new", 1)]);
        assert_eq!(store.stored()["revision"], 3);
    }

    #[tokio::test]
    async fn other_errors_are_not_swallowed() {
        let store = Memory::default();
        ids(&store, vec![], 5).await;
        let r = read_heads(
            Some(&store as &dyn HeadStore),
            "k",
            |_| async { Err::<Fetched<Row>, _>(Err400(500)) },
            false,
        )
        .await;
        assert_eq!(r.unwrap_err(), Err400(500));
    }

    #[test]
    fn file_store_round_trips_under_a_hashed_name() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("nested");
        let store = FileHeadStore::new(&nested);
        assert_eq!(store.get("nodes|http://x|p|ns"), None);
        store.set("nodes|http://x|p|ns", r#"{"v":1}"#).unwrap();
        assert_eq!(
            store.get("nodes|http://x|p|ns").as_deref(),
            Some(r#"{"v":1}"#)
        );
        assert_eq!(
            FileHeadStore::new(&nested)
                .get("nodes|http://x|p|ns")
                .as_deref(),
            Some(r#"{"v":1}"#)
        );
        let files: Vec<_> = std::fs::read_dir(&nested)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(files.len(), 1);
        let name = files[0].strip_suffix(".json").unwrap();
        assert!(
            name.len() == 64
                && name
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(nested.join(&files[0]))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        store.set("nodes|http://x|p|ns", "second").unwrap();
        assert_eq!(store.get("nodes|http://x|p|ns").as_deref(), Some("second"));
        assert_eq!(std::fs::read_dir(&nested).unwrap().count(), 1);
    }

    #[test]
    fn default_dir_follows_the_js_environment_order() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| v.to_string())
            }
        };
        let tail = Path::new("cboard").join("sync");
        assert_eq!(
            FileHeadStore::default_dir(&env(&[("XDG_CACHE_HOME", "/x"), ("LOCALAPPDATA", "/l")])),
            Path::new("/x").join(&tail)
        );
        assert_eq!(
            FileHeadStore::default_dir(&env(&[("XDG_CACHE_HOME", ""), ("LOCALAPPDATA", "/l")])),
            Path::new("/l").join(&tail)
        );
        assert_eq!(
            FileHeadStore::default_dir(&env(&[("HOME", "/h"), ("USERPROFILE", "/h")])),
            Path::new("/h").join(".cache").join(&tail)
        );
    }
}
