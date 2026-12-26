use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use uuid::Uuid;

pub(crate) const CANCELLED: &str = "book-import-cancelled";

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

#[derive(Clone, Default)]
pub(crate) struct BookOperations {
    active: Arc<Mutex<HashMap<Uuid, Phase>>>,
}

pub(crate) struct BookOperation {
    operations: BookOperations,
    id: Uuid,
}

impl BookOperations {
    pub(crate) fn start(&self, id: Option<Uuid>) -> Option<BookOperation> {
        let id = id.unwrap_or_else(Uuid::new_v4);
        let mut active = self.active.lock().expect("book operations lock");
        let Entry::Vacant(entry) = active.entry(id) else {
            return None;
        };
        entry.insert(Phase::Parsing);
        Some(BookOperation { operations: self.clone(), id })
    }

    pub(crate) fn cancel(&self, id: Uuid) -> Cancel {
        let mut active = self.active.lock().expect("book operations lock");
        match active.get_mut(&id) {
            None => Cancel::Missing,
            Some(Phase::Committing) => Cancel::Committing,
            Some(phase) => {
                *phase = Phase::Cancelled;
                Cancel::Accepted
            }
        }
    }
}

impl BookOperation {
    pub(crate) fn check(&self) -> Result<(), String> {
        let active = self.operations.active.lock().expect("book operations lock");
        match active[&self.id] {
            Phase::Cancelled => Err(CANCELLED.into()),
            Phase::Parsing | Phase::Committing => Ok(()),
        }
    }

    pub(crate) fn commit(&self) -> Result<(), String> {
        let mut active = self.operations.active.lock().expect("book operations lock");
        let phase = active.get_mut(&self.id).expect("active book operation");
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
