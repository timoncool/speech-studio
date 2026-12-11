use std::collections::{hash_map::Entry, HashMap};
use std::sync::{Arc, Mutex};

use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Reading,
    Cancelled,
    Committing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cancel {
    Accepted,
    Missing,
    Committing,
}

#[derive(Clone, Default)]
pub(crate) struct BookOperations(Arc<Mutex<HashMap<Uuid, Phase>>>);

impl BookOperations {
    pub(crate) fn start(&self, id: Option<Uuid>) -> Option<BookOperation> {
        if let Some(id) = id {
            let mut operations = self.0.lock().expect("book imports");
            let Entry::Vacant(slot) = operations.entry(id) else { return None };
            slot.insert(Phase::Reading);
        }
        Some(BookOperation { operations: self.clone(), id })
    }

    pub(crate) fn cancel(&self, id: Uuid) -> Cancel {
        match self.0.lock().expect("book imports").get_mut(&id) {
            Some(Phase::Committing) => Cancel::Committing,
            Some(phase) => {
                *phase = Phase::Cancelled;
                Cancel::Accepted
            }
            None => Cancel::Missing,
        }
    }
}

pub(crate) struct BookOperation {
    operations: BookOperations,
    id: Option<Uuid>,
}

impl BookOperation {
    pub(crate) fn check(&self) -> Result<(), String> {
        let Some(id) = self.id else { return Ok(()) };
        if self.operations.0.lock().expect("book imports").get(&id) == Some(&Phase::Cancelled) {
            return Err(t!("book-import-cancelled"));
        }
        Ok(())
    }

    pub(crate) fn commit(&self) -> Result<(), String> {
        let Some(id) = self.id else { return Ok(()) };
        let mut operations = self.operations.0.lock().expect("book imports");
        let phase = operations.get_mut(&id).expect("active book import");
        if *phase == Phase::Cancelled {
            return Err(t!("book-import-cancelled"));
        }
        *phase = Phase::Committing;
        Ok(())
    }
}

impl Drop for BookOperation {
    fn drop(&mut self) {
        if let Some(id) = self.id {
            self.operations.0.lock().expect("book imports").remove(&id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_and_commit_are_exclusive() {
        let operations = BookOperations::default();
        let id = Uuid::new_v4();
        {
            let active = operations.start(Some(id)).unwrap();
            assert!(operations.start(Some(id)).is_none());
            assert_eq!(operations.cancel(id), Cancel::Accepted);
            assert!(active.check().is_err());
            assert!(active.commit().is_err());
        }
        assert_eq!(operations.cancel(id), Cancel::Missing);
        let active = operations.start(Some(id)).unwrap();
        active.commit().unwrap();
        assert_eq!(operations.cancel(id), Cancel::Committing);
    }
}
