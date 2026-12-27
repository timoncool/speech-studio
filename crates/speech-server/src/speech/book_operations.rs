use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::sync::{Notify, RwLock};
use uuid::Uuid;

pub(crate) const CANCELLED: &str = "book-import-cancelled";
pub(crate) const IMPORT_HEADER: &str = "x-book-import-id";

#[derive(Clone, Copy)]
pub(crate) struct BookWindow(pub Uuid);

pub(crate) fn full_uuid(value: &str) -> Option<Uuid> {
    if value.len() != 36 {
        return None;
    }
    Uuid::parse_str(value).ok()
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Cancel {
    Accepted,
    Missing,
    Committing,
}

enum Phase {
    Parsing,
    Cancelled,
    Committing,
}

struct Active {
    owner: Option<Uuid>,
    phase: Phase,
    cancelled: Arc<Notify>,
}

#[derive(Clone, Default)]
pub(crate) struct BookOperations {
    active: Arc<Mutex<HashMap<Uuid, Active>>>,
    rebuilds: Arc<Mutex<HashMap<String, Arc<RwLock<u64>>>>>,
}

// Guards borrow the handle, so waiting for a lock also pins its registry entry.
pub(crate) struct RebuildBoundary {
    operations: BookOperations,
    key: String,
    lock: Option<Arc<RwLock<u64>>>,
}

impl std::ops::Deref for RebuildBoundary {
    type Target = RwLock<u64>;

    fn deref(&self) -> &Self::Target {
        self.lock.as_deref().expect("live rebuild boundary")
    }
}

impl Drop for RebuildBoundary {
    fn drop(&mut self) {
        let mut rebuilds = self.operations.rebuilds.lock().expect("book revisions lock");
        // Release our reference under the same mutex as lookup and other drops.
        drop(self.lock.take());
        let lock = &rebuilds[&self.key];
        if Arc::strong_count(lock) == 1 && lock.try_read().is_ok_and(|revision| *revision == 0) {
            rebuilds.remove(&self.key);
        }
    }
}

pub(crate) struct BookOperation {
    operations: BookOperations,
    id: Uuid,
    cancelled: Arc<Notify>,
}

impl BookOperations {
    // A window's normal undo may cross its own saves, but never a book
    // replacement. Keep only the revision boundary, not the window or operation.
    pub(crate) fn rebuild_boundary(&self, pid: &str) -> RebuildBoundary {
        let mut key = pid.to_owned();
        if cfg!(windows) {
            key.make_ascii_lowercase();
        }
        let lock = self.rebuilds.lock().expect("book revisions lock").entry(key.clone()).or_default().clone();
        RebuildBoundary { operations: self.clone(), key, lock: Some(lock) }
    }

    pub(crate) fn start(&self, id: Option<Uuid>) -> Option<BookOperation> {
        self.register(id.unwrap_or_else(Uuid::new_v4), None)
    }

    pub(crate) fn start_for(&self, id: Uuid, window: Uuid) -> Option<BookOperation> {
        self.register(id, Some(window))
    }

    fn register(&self, id: Uuid, owner: Option<Uuid>) -> Option<BookOperation> {
        let mut active = self.active.lock().expect("book operations lock");
        let Entry::Vacant(entry) = active.entry(id) else {
            return None;
        };
        let cancelled = Arc::new(Notify::new());
        entry.insert(Active { owner, phase: Phase::Parsing, cancelled: cancelled.clone() });
        Some(BookOperation { operations: self.clone(), id, cancelled })
    }

    pub(crate) fn cancel(&self, id: Uuid) -> Cancel {
        self.cancel_owned(id, None)
    }

    pub(crate) fn cancel_for(&self, id: Uuid, window: Uuid) -> Cancel {
        self.cancel_owned(id, Some(window))
    }

    fn cancel_owned(&self, id: Uuid, owner: Option<Uuid>) -> Cancel {
        let mut active = self.active.lock().expect("book operations lock");
        let Some(entry) = active.get_mut(&id).filter(|entry| entry.owner == owner) else {
            return Cancel::Missing;
        };
        if matches!(entry.phase, Phase::Committing) {
            return Cancel::Committing;
        }
        entry.phase = Phase::Cancelled;
        let cancelled = entry.cancelled.clone();
        drop(active);
        cancelled.notify_one();
        Cancel::Accepted
    }
}

impl BookOperation {
    pub(crate) async fn cancelled(&self) {
        self.cancelled.notified().await;
    }

    pub(crate) fn check(&self) -> Result<(), String> {
        let active = self.operations.active.lock().expect("book operations lock");
        match active[&self.id].phase {
            Phase::Cancelled => Err(CANCELLED.into()),
            Phase::Parsing | Phase::Committing => Ok(()),
        }
    }

    pub(crate) fn commit(&self) -> Result<(), String> {
        let mut active = self.operations.active.lock().expect("book operations lock");
        let phase = &mut active.get_mut(&self.id).expect("active book operation").phase;
        if matches!(phase, Phase::Cancelled) {
            return Err(CANCELLED.into());
        }
        *phase = Phase::Committing;
        Ok(())
    }
}

impl Drop for BookOperation {
    fn drop(&mut self) {
        // Only this non-cloneable handle can vacate the UUID, even after cancellation.
        self.operations.active.lock().expect("book operations lock").remove(&self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;
    use std::thread;

    #[test]
    fn only_active_or_published_rebuild_boundaries_survive() {
        let operations = BookOperations::default();
        for id in 0..100 {
            let boundary = operations.rebuild_boundary(&id.to_string());
            assert_eq!(*boundary.blocking_read(), 0);
            drop(boundary.blocking_write());
        }
        assert!(operations.rebuilds.lock().unwrap().is_empty());
        let first = operations.rebuild_boundary("project");
        let second = operations.rebuild_boundary("project");
        let reader = first.blocking_read();
        assert!(second.try_write().is_err());
        drop(reader);
        drop(first);
        let mut writer = second.blocking_write();
        assert!(operations.rebuild_boundary("project").try_read().is_err());
        *writer = 5;
        drop(writer);
        drop(second);
        assert_eq!(*operations.rebuild_boundary("project").blocking_read(), 5);
    }

    #[test]
    fn cancellation_blocks_commit_until_owner_drops() {
        let operations = BookOperations::default();
        let id = Uuid::new_v4();
        assert_eq!(operations.cancel(id), Cancel::Missing);
        let operation = operations.start(Some(id)).unwrap();
        let other = operations.start(None).unwrap();
        assert_ne!(id, other.id);
        assert!(operations.start(Some(id)).is_none());
        assert_eq!(operations.cancel(id), Cancel::Accepted);
        assert_eq!(operation.check().unwrap_err(), CANCELLED);
        assert_eq!(operation.commit().unwrap_err(), CANCELLED);
        assert!(operations.start(Some(id)).is_none());
        drop(operation);
        assert_eq!(operations.cancel(id), Cancel::Missing);
        operations.start(Some(id)).unwrap().check().unwrap();
        other.commit().unwrap();
    }

    #[tokio::test]
    async fn commit_blocks_cancellation_and_state_clones_share_only_their_registry() {
        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path().join("first"));
        let clone = state.clone();
        let second = crate::AppState::new(root.path().join("second"));
        let id = Uuid::new_v4();
        let operation = state.book_operations.start(Some(id)).unwrap();
        assert!(clone.book_operations.start(Some(id)).is_none());
        let independent = second.book_operations.start(Some(id)).unwrap();
        operation.commit().unwrap();
        assert_eq!(clone.book_operations.cancel(id), Cancel::Committing);
        operation.check().unwrap();
        assert_eq!(second.book_operations.cancel(id), Cancel::Accepted);
        assert_eq!(independent.check().unwrap_err(), CANCELLED);
        drop(operation);
        assert_eq!(state.book_operations.cancel(id), Cancel::Missing);
        clone.book_operations.start(Some(id)).unwrap().commit().unwrap();
    }

    #[test]
    fn concurrent_starts_have_one_owner() {
        let operations = BookOperations::default();
        let id = Uuid::new_v4();
        let barrier = Barrier::new(2);
        let start = || {
            barrier.wait();
            operations.start(Some(id))
        };
        let (first, second) = thread::scope(|scope| {
            let worker = scope.spawn(start);
            let local = start();
            (worker.join().unwrap(), local)
        });
        assert_ne!(first.is_some(), second.is_some());
        let owner = first.or(second).unwrap();
        assert_eq!(operations.cancel(id), Cancel::Accepted);
        assert_eq!(owner.check().unwrap_err(), CANCELLED);
    }

    #[test]
    fn concurrent_cancel_and_commit_have_one_winner() {
        let operations = BookOperations::default();
        let operation = operations.start(None).unwrap();
        let barrier = Barrier::new(2);
        thread::scope(|scope| {
            let worker = scope.spawn(|| {
                barrier.wait();
                operation.commit()
            });
            barrier.wait();
            let cancelled = operations.cancel(operation.id);
            let committed = worker.join().unwrap();
            match cancelled {
                Cancel::Accepted => assert_eq!(committed.unwrap_err(), CANCELLED),
                Cancel::Committing => committed.unwrap(),
                Cancel::Missing => panic!("owner is still active"),
            }
        });
    }

    #[test]
    fn parse_error_releases_uuid() {
        let operations = BookOperations::default();
        let id = Uuid::new_v4();
        let parse = || {
            let operation = operations.start(Some(id)).unwrap();
            super::super::book_import::parse_with_cancel("empty.txt", b"", &|| operation.check())?;
            operation.commit()
        };
        assert!(parse().is_err());
        assert_eq!(operations.cancel(id), Cancel::Missing);
        operations.start(Some(id)).unwrap().check().unwrap();
    }
}
