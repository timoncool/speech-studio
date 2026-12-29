use std::{
    collections::{BTreeMap, HashMap},
    fmt,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, MutexGuard},
};

use serde::de::{Deserializer, Error, MapAccess, Visitor};

use super::{is_pid, read_metadata_file, read_revision, remove, write_atomic, Files, MAX_REVISION};

const NAME: &str = ".deleted-revisions.json";
type Entries = BTreeMap<String, u64>;

struct Revisions;

impl<'de> Visitor<'de> for Revisions {
    type Value = Entries;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an object mapping project ids to revisions")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Entries, M::Error> {
        let mut entries = Entries::new();
        while let Some((pid, revision)) = map.next_entry::<String, u64>()? {
            if !is_pid(&pid) || revision > MAX_REVISION {
                return Err(M::Error::custom("invalid deleted project revision"));
            }
            if entries.insert(pid, revision).is_some() {
                return Err(M::Error::custom("duplicate project id"));
            }
        }
        Ok(entries)
    }
}

pub(super) struct Index {
    path: PathBuf,
    pid: String,
    access: Arc<Mutex<()>>,
}

impl Index {
    pub(super) fn open(root: &Path, pid: String) -> Self {
        static LOCKS: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = LazyLock::new(Mutex::default);
        let path = root.join(NAME);
        let access = LOCKS.lock().unwrap_or_else(|p| p.into_inner()).entry(path.clone()).or_default().clone();
        Self { path, pid, access }
    }

    fn read(&self) -> Result<Entries, String> {
        let Some(bytes) = read_metadata_file(&self.path)? else { return Ok(Entries::new()) };
        let invalid = |error: serde_json::Error| format!("{}: {error}", self.path.display());
        let mut input = serde_json::Deserializer::from_slice(&bytes);
        let entries = input.deserialize_map(Revisions).map_err(invalid)?;
        input.end().map_err(invalid)?;
        Ok(entries)
    }

    fn publish(&self, entries: &Entries) -> Result<(), String> {
        if entries.is_empty() {
            return remove(&self.path);
        }
        let bytes = serde_json::to_vec(entries).map_err(|error| format!("{}: {error}", self.path.display()))?;
        write_atomic(&self.path, &bytes)
    }
}

// A snapshot owns the workspace lock until consumed, never across a move or validation.
pub(super) struct Floor<'a> {
    _access: MutexGuard<'a, ()>,
    files: &'a Files,
    neighbors: Entries,
    indexed: Option<u64>,
    legacy: Option<u64>,
}

impl Files {
    pub(super) fn floor(&self) -> Result<Floor<'_>, String> {
        let access = self.index.access.lock().unwrap_or_else(|p| p.into_inner());
        let mut neighbors = self.index.read()?;
        let mut indexed = neighbors.remove(&self.index.pid);
        if cfg!(windows) {
            neighbors.retain(|pid, revision| {
                if pid.eq_ignore_ascii_case(&self.index.pid) {
                    indexed = indexed.max(Some(*revision));
                    return false;
                }
                true
            });
        }
        let legacy = read_revision(&self.deleted)?;
        Ok(Floor { _access: access, files: self, neighbors, indexed, legacy })
    }
}

impl Floor<'_> {
    pub(super) fn revision(&self) -> Option<u64> {
        self.indexed.max(self.legacy)
    }

    pub(super) fn protect(mut self, revision: u64) -> Result<u64, String> {
        let floor = revision.max(self.revision().unwrap_or(0));
        if self.indexed != Some(floor) {
            let index = &self.files.index;
            self.neighbors.insert(index.pid.clone(), floor);
            index.publish(&self.neighbors)?;
        }
        Ok(floor)
    }

    pub(super) fn rollback(self, protected: u64) -> Result<(), String> {
        if self.legacy.is_some() {
            return Err(format!("{}: unexpected deletion marker", self.files.deleted.display()));
        }
        self.release(protected)
    }

    pub(super) fn release(self, protected: u64) -> Result<(), String> {
        if self.indexed != Some(protected) || self.revision() != Some(protected) {
            return Err(format!("{}: deletion floor changed", self.files.index.path.display()));
        }
        // If publishing the removal fails, the index still protects the full legacy floor.
        if self.legacy.is_some() {
            remove(&self.files.deleted)?;
        }
        self.files.index.publish(&self.neighbors)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::revisions::{context::RequestContext, forget, revision_at, save_with_revision, MARKER, PROJECT_CHANGED};
    use crate::AppState;
    use serde_json::{json, Value};
    use std::{fs, sync::mpsc, thread, time::Duration};

    fn book(dir: &Path) {
        fs::create_dir(dir).unwrap();
        let data = crate::speech::from_text("Private title", "Private text.", "Anna");
        write_atomic(&dir.join("project.json"), &serde_json::to_vec(&data).unwrap()).unwrap();
    }

    fn index(root: &Path) -> Value {
        serde_json::from_slice(&fs::read(root.join(NAME)).unwrap()).unwrap()
    }

    async fn assert_return_requires_restore(dir: &Path) {
        forget(dir);
        assert!(revision_at(dir).unwrap_err().starts_with(PROJECT_CHANGED));
        let put = || async {
            let stale = RequestContext::new("window:old".into(), Some(1)).document(1, true);
            let outcome = stale.outcome();
            let error = stale.run(async { save_with_revision(dir, || panic!("stale PUT")) }).await.unwrap_err();
            assert!(error.starts_with(PROJECT_CHANGED));
            assert!(outcome.conflicted());
            assert_eq!(outcome.saved_revision(), None);
        };
        put().await;
        let restore = || AppState::restore_with_revision_checked(dir, || panic!("already returned"));
        restore().unwrap();
        let restored = revision_at(dir).unwrap();
        assert!(restored > 1);
        put().await;
        forget(dir);
        assert!(restore().unwrap_err().is_already_exists());
        assert_eq!(revision_at(dir).unwrap(), restored);
        assert!(!dir.parent().unwrap().join(NAME).exists());
    }

    #[tokio::test]
    async fn immediate_put_back_keeps_delete_floor() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("returned");
        let item = root.path().join("bin");
        book(&dir);
        save_with_revision(&dir, || Ok(())).unwrap();
        let result = AppState::delete_with_revision(&dir, || {
            fs::rename(&dir, &item).unwrap();
            fs::rename(&item, &dir).unwrap();
            Ok(())
        });
        assert_return_requires_restore(&dir).await;
        assert!(result.unwrap_err().contains("project was not deleted"));
    }

    #[tokio::test]
    async fn failed_delete_with_replacement_keeps_floor() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("replaced");
        let item = root.path().join("bin");
        book(&dir);
        save_with_revision(&dir, || Ok(())).unwrap();
        let result = AppState::delete_with_revision(&dir, || {
            fs::rename(&dir, &item).unwrap();
            fs::create_dir(&dir).unwrap();
            for name in ["project.json", MARKER] {
                fs::copy(item.join(name), dir.join(name)).unwrap();
            }
            Err("failed after move".into())
        });
        assert_eq!(result.unwrap_err(), "failed after move");
        assert_return_requires_restore(&dir).await;
    }

    #[test]
    fn concurrent_moves_keep_only_both_floors_and_release_only_their_own() {
        let root = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let a = root.path().join("first");
        let b = root.path().join("second");
        let first = bin.path().join("first");
        let second = bin.path().join("second");
        book(&a);
        book(&b);
        save_with_revision(&b, || Ok(())).unwrap();
        assert!(!root.path().join(NAME).exists());
        let (send_a, receive_a) = mpsc::channel();
        let (send_b, receive_b) = mpsc::channel();
        thread::scope(|scope| {
            for (dir, item, send, receive) in [(&a, &first, send_a, receive_b), (&b, &second, send_b, receive_a)] {
                scope.spawn(move || {
                    AppState::delete_with_revision(dir, || {
                        send.send(()).unwrap();
                        receive.recv_timeout(Duration::from_secs(5)).unwrap();
                        fs::rename(dir, item).map_err(|error| error.to_string())
                    }).unwrap();
                });
            }
        });
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
        assert_eq!(index(root.path()), json!({"first":0,"second":1}));
        forget(&a);
        forget(&b);
        assert!(revision_at(&a).unwrap_err().starts_with(PROJECT_CHANGED));
        assert!(AppState::restore_with_revision(&a, || Err("bin emptied".into())).is_err());
        assert_eq!(index(root.path()), json!({"first":0,"second":1}));
        AppState::restore_with_revision(&b, || fs::rename(second, &b).map_err(|e| e.to_string())).unwrap();
        assert_eq!(index(root.path()), json!({"first":0}));
        assert_eq!(revision_at(&b).unwrap(), 2);
        assert!(AppState::delete_with_revision(&b, || Err("denied".into())).is_err());
        assert_eq!(index(root.path()), json!({"first":0}));
        assert_eq!(revision_at(&b).unwrap(), 2);
        AppState::restore_with_revision(&a, || fs::rename(first, &a).map_err(|e| e.to_string())).unwrap();
        assert_eq!(revision_at(&a).unwrap(), 1);
        assert!(!root.path().join(NAME).exists());
    }

    #[test]
    fn same_id_is_workspace_local_and_case_aliases_keep_the_highest_floor_on_windows() {
        let left = tempfile::tempdir().unwrap();
        let right = tempfile::tempdir().unwrap();
        let a = left.path().join("Book");
        let b = right.path().join("Book");
        book(&a);
        book(&b);
        let original = br#"{"Book":4,"book":12,"Other":0}"#;
        write_atomic(&left.path().join(NAME), original).unwrap();
        assert!(revision_at(&a).unwrap_err().starts_with(PROJECT_CHANGED));
        assert_eq!(fs::read(left.path().join(NAME)).unwrap(), original);
        save_with_revision(&b, || Ok(())).unwrap();
        assert_eq!(revision_at(&b).unwrap(), 1);
        assert!(!right.path().join(NAME).exists());
        AppState::restore_with_revision(&a, || panic!("already returned")).unwrap();
        if cfg!(windows) {
            assert_eq!(revision_at(&left.path().join("BOOK")).unwrap(), 13);
            assert_eq!(index(left.path()), json!({"Other":0}));
        } else {
            assert_eq!(revision_at(&a).unwrap(), 5);
            assert_eq!(index(left.path()), json!({"book":12,"Other":0}));
        }
    }

    #[tokio::test]
    async fn mixed_floors_survive_incomplete_returns_and_reject_stale_puts_after_restart() {
        for (old, indexed) in [(15, 8), (8, 15)] {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path().join("mixed");
            let legacy = root.path().join(".mixed.deleted");
            let path = root.path().join(NAME);
            let old_bytes = old.to_string();
            write_atomic(&legacy, old_bytes.as_bytes()).unwrap();
            write_atomic(&path, json!({"mixed":indexed}).to_string().as_bytes()).unwrap();
            write_atomic(&root.path().join(".mixed.rev"), b"9").unwrap();
            let interrupted = AppState::restore_with_revision_checked(&dir, || {
                assert_eq!(index(root.path()), json!({"mixed":15}));
                assert_eq!(fs::read_to_string(&legacy).unwrap(), old_bytes);
                fs::create_dir(&dir).unwrap();
                Err("project already exists".into())
            }).unwrap_err();
            assert!(!interrupted.is_already_exists());
            assert_eq!(interrupted.to_string(), "project already exists");
            forget(&dir);
            let retry = || AppState::restore_with_revision_checked(&dir, || panic!("second move"));
            assert!(!retry().unwrap_err().is_already_exists());
            let document = dir.join("project.json");
            let data = serde_json::to_vec(&crate::speech::from_text("Book", "Page.", "Anna")).unwrap();
            write_atomic(&document, &data).unwrap();
            write_atomic(&dir.join(MARKER), b"7").unwrap();
            assert!(revision_at(&dir).unwrap_err().starts_with(PROJECT_CHANGED));
            assert!(save_with_revision(&dir, || panic!("pending")).is_err());
            assert_eq!(fs::read_to_string(&legacy).unwrap(), old_bytes);
            assert_eq!(index(root.path()), json!({"mixed":15}));
            retry().unwrap();
            forget(&dir);
            assert!(retry().unwrap_err().is_already_exists());
            assert_eq!(revision_at(&dir).unwrap(), 16);
            assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
            let stale = RequestContext::new("window:a".into(), Some(15)).document(15, true);
            let outcome = stale.outcome();
            let error = stale.run(async { save_with_revision(&dir, || panic!("stale PUT")) }).await.unwrap_err();
            assert!(error.starts_with(PROJECT_CHANGED));
            assert!(outcome.conflicted());
            assert_eq!(outcome.saved_revision(), None);
            assert_eq!(fs::read(document).unwrap(), data);
            assert_eq!(fs::read(dir.join(MARKER)).unwrap(), b"16");
        }
    }

    #[test]
    fn invalid_index_or_legacy_stops_every_operation_without_replacing_metadata() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("closed");
        book(&dir);
        let path = root.path().join(NAME);
        let legacy = root.path().join(".closed.deleted");
        let closed = || {
            assert!(revision_at(&dir).is_err());
            assert!(save_with_revision(&dir, || panic!("save")).is_err());
            assert!(AppState::delete_with_revision(&dir, || panic!("delete")).is_err());
            let failure = AppState::restore_with_revision_checked(&dir, || panic!("restore")).unwrap_err();
            assert!(!failure.is_already_exists());
            assert!(!dir.join(MARKER).exists());
        };
        for invalid in [
            "", "{", "null", "[]", "{}{}", r#"{"":1}"#, r#"{"../other":1}"#, r#"{"other":null}"#,
            r#"{"other":"1"}"#, r#"{"other":true}"#, r#"{"other":{}}"#, r#"{"other":-1}"#,
            r#"{"other":1.0}"#, r#"{"other":9007199254740992}"#, r#"{"x":1,"\u0078":2}"#,
        ] {
            write_atomic(&path, invalid.as_bytes()).unwrap();
            closed();
            assert_eq!(fs::read_to_string(&path).unwrap(), invalid);
        }
        write_atomic(&path, br#"{"closed":4}"#).unwrap();
        write_atomic(&legacy, b"invalid").unwrap();
        closed();
        assert_eq!(index(root.path()), json!({"closed":4}));
        assert_eq!(fs::read(&legacy).unwrap(), b"invalid");
        remove(&legacy).unwrap();
        remove(&path).unwrap();
        let other = root.path().join("other");
        write_atomic(&other, b"{}").unwrap();
        fs::hard_link(&other, &path).unwrap();
        closed();
        assert_eq!(fs::read(&other).unwrap(), b"{}");
        remove(&path).unwrap();
        fs::create_dir(&path).unwrap();
        closed();
        assert!(path.is_dir());
        #[cfg(unix)]
        {
            fs::remove_dir(&path).unwrap();
            std::os::unix::fs::symlink(root.path().join("absent"), &path).unwrap();
            closed();
            assert!(path.is_symlink());
        }
    }

    #[test]
    fn failed_return_of_an_externally_moved_project_preserves_the_last_seen_revision() {
        let root = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let dir = root.path().join("moved");
        let item = bin.path().join("moved");
        book(&dir);
        save_with_revision(&dir, || Ok(())).unwrap();
        fs::rename(&dir, &item).unwrap();
        remove(&item.join(MARKER)).unwrap();
        let failed = AppState::restore_with_revision(&dir, || Err("unavailable".into()));
        assert_eq!(failed.unwrap_err(), "unavailable");
        forget(&dir);
        assert_eq!(index(root.path()), json!({"moved":1}));
        assert!(revision_at(&dir).unwrap_err().starts_with(PROJECT_CHANGED));
        AppState::restore_with_revision(&dir, || fs::rename(item, &dir).map_err(|e| e.to_string())).unwrap();
        assert_eq!(revision_at(&dir).unwrap(), 2);
        assert!(!root.path().join(NAME).exists());
    }

    #[test]
    fn exhausted_index_stays_closed_and_missing_restore_rolls_back_only_its_reservation() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(NAME);
        let dir = root.path().join("absent");
        let failed = AppState::restore_with_revision(&dir, || Err("not in bin".into()));
        assert_eq!(failed.unwrap_err(), "not in bin");
        assert!(!path.exists());
        write_atomic(&path, br#"{"absent":9007199254740991}"#).unwrap();
        let error = AppState::restore_with_revision(&dir, || panic!("exhausted")).unwrap_err();
        assert!(error.contains("exhausted"));
        assert!(revision_at(&dir).unwrap_err().starts_with(PROJECT_CHANGED));
        assert_eq!(index(root.path()), json!({"absent":MAX_REVISION}));
    }

    #[cfg(windows)]
    #[test]
    fn locked_index_blocks_publication_and_keeps_a_published_marker_closed_for_retry() {
        use std::os::windows::fs::OpenOptionsExt;

        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("locked");
        let path = root.path().join(NAME);
        let legacy = root.path().join(".locked.deleted");
        book(&dir);
        let lock = || fs::OpenOptions::new().read(true).share_mode(1).open(&path).unwrap();
        write_atomic(&path, br#"{"other":3}"#).unwrap();
        let held = lock();
        assert!(AppState::delete_with_revision(&dir, || panic!("no protection")).is_err());
        assert_eq!(revision_at(&dir).unwrap(), 0);
        write_atomic(&legacy, b"6").unwrap();
        let retry = || AppState::restore_with_revision(&dir, || panic!("already returned"));
        assert!(retry().is_err());
        assert!(!dir.join(MARKER).exists());
        assert_eq!(fs::read(&legacy).unwrap(), b"6");
        assert_eq!(index(root.path()), json!({"other":3}));
        drop(held);
        write_atomic(&path, br#"{"other":3,"locked":6}"#).unwrap();
        let held = lock();
        assert!(retry().is_err());
        assert_eq!(fs::read(dir.join(MARKER)).unwrap(), b"7");
        assert_eq!(index(root.path()), json!({"other":3,"locked":6}));
        drop(held);
        forget(&dir);
        assert!(revision_at(&dir).unwrap_err().starts_with(PROJECT_CHANGED));
        retry().unwrap();
        assert_eq!(revision_at(&dir).unwrap(), 8);
        assert_eq!(index(root.path()), json!({"other":3}));
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 2);
    }
}
