use super::*;
use std::collections::{HashMap, VecDeque};
use std::sync::Condvar;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueueSnapshot {
    pub revision: u64,
    pub items: Vec<DownloadJob>,
}

#[derive(Clone, Debug, Serialize)]
pub struct DownloadSnapshot {
    pub active: Option<DownloadJob>,
    pub queue: QueueSnapshot,
}

impl QueueSnapshot {
    pub(super) fn record(&mut self, active: Option<&DownloadJob>) {
        self.revision = self.revision.checked_add(1).expect("download queue revision exhausted");
        if let Some(job) = active {
            if let Some(previous) = self.items.iter_mut().find(|item| item.id == job.id && item.attempt == job.attempt) {
                *previous = job.clone();
            } else {
                self.items.push(job.clone());
            }
        }
        let mut position = 0;
        for item in &mut self.items {
            item.position = (item.status == DownloadStatus::Queued).then(|| {
                position += 1;
                position
            });
        }
    }
}

impl DownloadJob {
    pub(crate) fn dictionary(&self) -> bool {
        self.resume_target.as_deref().is_some_and(|s| s.starts_with("ipa:"))
    }

    pub(super) fn live(&self) -> bool {
        matches!(self.status, DownloadStatus::Queued | DownloadStatus::Downloading)
    }

    pub(super) fn running(&self, id: &str, attempt: u64) -> bool {
        self.id == id && self.attempt == attempt && self.status == DownloadStatus::Downloading
    }
}

impl PersistentState {
    pub(super) fn interrupt_waiters(&mut self) -> bool {
        let mut changed = false;
        for item in self.queue.items.iter_mut().filter(|j| j.status == DownloadStatus::Queued) {
            item.status = DownloadStatus::Interrupted;
            item.position = None;
            item.speed_bps = 0;
            item.waiting_s = 0;
            item.error_code = Some("interrupted".into());
            item.error = Some(t!("downloads-interrupted"));
            changed = true;
        }
        changed
    }

    pub(super) fn validate(&self) -> Result<(), String> {
        let mut attempts = HashMap::new();
        let mut position = 0;
        let invalid = "Inconsistent download queue";
        if self.queue.revision == u64::MAX || (!self.queue.items.is_empty() && self.queue.revision == 0)
            || self.active.as_ref().is_some_and(|j|
            j.id.is_empty() || j.attempt == 0 || j.position.is_some() || j.status == DownloadStatus::Queued
            || (!self.queue.items.is_empty() && !self.queue.items.contains(j))) {
            return Err(invalid.into());
        }
        for j in &self.queue.items {
            let expected = (j.status == DownloadStatus::Queued).then(|| {
                position += 1;
                position
            });
            if j.id.is_empty() || j.attempt == 0 || j.position != expected
                || (j.status == DownloadStatus::Queued && j.transfer_target.is_none())
                || attempts.insert(&j.id, j.attempt).is_some_and(|prev| prev >= j.attempt)
                || (j.status == DownloadStatus::Downloading && self.active.as_ref() != Some(j)) {
                return Err(invalid.into());
            }
        }
        Ok(())
    }

    fn latest(&self, id: &str, attempt: u64) -> Result<&DownloadJob, DlError> {
        let job = self.queue.items.iter().rev().find(|j| j.id == id)
            .or_else(|| self.active.as_ref().filter(|j| j.id == id))
            .ok_or_else(|| DlError::new("invalid_request", "Unknown download"))?;
        if job.attempt != attempt {
            return Err(busy());
        }
        Ok(job)
    }
}

pub(super) fn busy() -> DlError {
    DlError::new("busy", t!("downloads-busy"))
}

fn changed() -> DlError {
    DlError::new("requirement_changed", "Download target changed")
}

// Ticket ownership orders publishers without keeping the mutex across filesystem calls.
#[derive(Default)]
pub(super) struct Gate {
    tickets: Mutex<(u64, u64)>,
    ready: Condvar,
}

pub(super) struct Turn<'a>(&'a Gate);

impl Gate {
    pub(super) fn enter(&self) -> Turn<'_> {
        let mut tickets = lock(&self.tickets);
        let ticket = tickets.0;
        tickets.0 = ticket.wrapping_add(1);
        while ticket != tickets.1 {
            tickets = self.ready.wait(tickets).unwrap_or_else(|e| e.into_inner());
        }
        Turn(self)
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let mut tickets = lock(&self.0.tickets);
        tickets.1 = tickets.1.wrapping_add(1);
        self.0.ready.notify_all();
    }
}

struct Work {
    id: String,
    attempt: u64,
    prepared: Arc<Prepared>,
}

#[derive(Default)]
pub(super) struct Dispatch {
    jobs: VecDeque<Work>,
    executing: bool,
}

pub struct MutationGuard {
    _removal: Option<crate::app::component_sessions::Removal>,
    inner: Arc<Inner>,
    scope: Arc<Option<Vec<String>>>,
    _writer: Option<tokio::sync::OwnedRwLockReadGuard<()>>,
}

impl Drop for MutationGuard {
    fn drop(&mut self) {
        lock(&self.inner.mutations).retain(|scope| !Arc::ptr_eq(scope, &self.scope));
    }
}

fn overlaps(scope: Option<&[String]>, ids: &[String]) -> bool {
    scope.is_none_or(|list| list.iter().any(|id| ids.contains(id)))
}

impl Downloads {
    pub(in crate::app) fn import_at_startup(&self) {
        // Import and setup both take the non-blocking transaction writer. Let a
        // download requested during discovery wait in the normal FIFO instead.
        let _turn = self.inner.starting.enter();
        if !lock(&self.inner.pending).jobs.is_empty() || !lock(&self.inner.mutations).is_empty() {
            return;
        }
        let root = self.inner.repo_root.clone();
        let _permit = match crate::model_storage::writer(&root) {
            Ok(permit) => permit,
            Err(e) => {
                tracing::warn!("startup import: {e}");
                return;
            }
        };
        for (id, app) in setup::import_from_neighbors(&root, &crate::app::hub::neighbors(), false) {
            tracing::info!("model {id} taken from {app}, not downloaded");
        }
    }

    pub(super) fn readable(&self) -> Result<(), DlError> {
        if let Some(error) = lock(&self.inner.load_error).as_ref() {
            return Err(DlError::new("io", format!("Download state: {error}")));
        }
        Ok(())
    }

    pub(super) fn publish(&self, state: PersistentState) -> Result<(), DlError> {
        self.readable()?;
        persist(&self.inner.state_path, &state)?;
        *lock(&self.inner.state) = state;
        *lock(&self.inner.last_persist) = Instant::now();
        Ok(())
    }

    pub(super) fn publish_terminal(&self, state: PersistentState) {
        if let Err(error) = self.publish(state.clone()) {
            tracing::error!("Download state: {error}");
            *lock(&self.inner.load_error) = Some(error.detail);
            *lock(&self.inner.state) = state;
        }
    }

    pub fn begin_mutation(&self, ids: Option<&[String]>) -> Result<MutationGuard, DlError> {
        let _turn = self.inner.starting.enter();
        self.readable()?;
        let writer = crate::model_storage::writer(&self.inner.repo_root)?;
        let mut mutations = lock(&self.inner.mutations);
        if mutations.iter().any(|other| ids.is_none_or(|list| overlaps(other.as_deref(), list)))
            || lock(&self.inner.pending).jobs.iter().any(|work| overlaps(ids, work.prepared.transfer.ids())) {
            return Err(busy());
        }
        let scope = Arc::new(ids.map(<[String]>::to_vec));
        let removal = ids.map(|ids| crate::model_storage::sessions(&self.inner.repo_root).removal(ids)).transpose()?;
        mutations.push(scope.clone());
        // A whole-root move acquires the exclusive storage permit itself.
        Ok(MutationGuard { inner: self.inner.clone(), scope, _writer: ids.map(|_| writer), _removal: removal })
    }

    pub fn control(&self, id: &str, attempt: u64, action: &str) -> Result<DownloadJob, DlError> {
        self.control_for(id, attempt, action, None)
    }

    pub(crate) fn control_for(&self, id: &str, attempt: u64, action: &str, window: Option<uuid::Uuid>) -> Result<DownloadJob, DlError> {
        self.control_checked(id, attempt, action, false, window)
    }

    pub(crate) fn author_stop(&self, id: &str, attempt: u64, action: &str) -> Result<DownloadJob, DlError> {
        if !matches!(action, "pause" | "cancel") { return Err(busy()); }
        self.control_checked(id, attempt, action, true, None)
    }

    fn control_checked(&self, id: &str, attempt: u64, action: &str, author: bool, window: Option<uuid::Uuid>) -> Result<DownloadJob, DlError> {
        self.readable()?;
        if id.is_empty() || attempt == 0 || !matches!(action, "resume" | "retry" | "cancel" | "pause") {
            return Err(DlError::new("invalid_request", "Invalid download control"));
        }
        if matches!(action, "resume" | "retry") {
            let state = lock(&self.inner.state);
            let job = state.latest(id, attempt)?.clone();
            if job.dictionary() { return Err(DlError::new("window_required", "dictionary_consent_required")); }
            if job.live() {
                if action != "resume" || !state.paused_subscription(&job, window) { return Err(busy()); }
            } else if !matches!((action, job.status),
                ("resume", DownloadStatus::Paused | DownloadStatus::Interrupted) | ("retry", DownloadStatus::Failed)) {
                return Err(busy());
            }
            drop(state);
            let generation = job.resume_target.clone().filter(|s| s.starts_with("generation:"));
            let requested = Some((id, attempt, job.live()));
            return self.enqueue_for(job.ids, job.requirement, job.resume_target, requested, generation, window, |run| {
                std::thread::Builder::new().name("setup-download".into()).spawn(run).map(|_| ())
            });
        }
        let _permit = crate::model_storage::writer(&self.inner.repo_root)?;
        let _turn = self.inner.starting.enter();
        let _publish = self.inner.publishing.enter();
        let mut state = lock(&self.inner.state).clone();
        let mut job = state.latest(id, attempt)?.clone();
        if job.dictionary() != author { return Err(DlError::new("window_required", "dictionary_consent_required")); }
        let active = job.running(id, attempt);
        if !active && !(job.status == DownloadStatus::Queued && action == "cancel") {
            return Err(busy());
        }
        if state.detach(&job, window, action)? {
            state.queue.record(None);
            self.publish(state)?;
            return Ok(job);
        }
        job.status = if action == "pause" { DownloadStatus::Paused } else { DownloadStatus::Cancelled };
        let draining = active && job.dictionary();
        if draining {
            job.status = DownloadStatus::Downloading;
            job.phase = if action == "pause" { "pausing" } else { "cancelling" }.into();
        }
        job.position = None;
        job.updated_at = now_s();
        job.speed_bps = 0;
        job.waiting_s = 0;
        if active {
            state.active = Some(job.clone());
        }
        state.queue.record(Some(&job));
        let flag = lock(&self.inner.pause).clone();
        if active {
            flag.compare_exchange(RUNNING, STOPPING, Ordering::SeqCst, Ordering::SeqCst).map_err(|_| busy())?;
        }
        let saved = self.publish(state);
        if active {
            flag.store(if saved.is_ok() { PAUSED } else { RUNNING }, Ordering::SeqCst);
        }
        saved?;
        if draining { return Ok(job); }
        let mut dispatch = lock(&self.inner.pending);
        if !active || (!dispatch.executing && dispatch.jobs.len() == 1) {
            let index = dispatch.jobs.iter().position(|w| w.id == id && w.attempt == attempt);
            let removed = index.and_then(|i| dispatch.jobs.remove(i));
            drop(dispatch);
            drop(removed);
        }
        Ok(job)
    }

    pub(super) fn prepare(&self, ids: &[String], requirement: Option<&String>) -> Result<Prepared, DlError> {
        let data = &self.inner.repo_root;
        let models = &self.inner.models_root;
        match requirement {
            Some(key) => Prepared::from_modes(data, models, (self.catalog)(), std::slice::from_ref(key)),
            None => Prepared::full(data, models, ids, true),
        }
    }

    // The installer's addressed plan deduplicates physical targets and charges
    // staging, cache and extraction to their actual volumes in one budget.
    pub(super) fn check_queue_space(&self, candidate: &Prepared) -> Result<(), DlError> {
        let pending: Vec<_> = lock(&self.inner.pending).jobs.iter()
            .filter(|w| !std::ptr::eq(w.prepared.as_ref(), candidate))
            .map(|work| work.prepared.clone()).collect();
        if pending.is_empty() {
            return candidate.transfer.check_space();
        }
        let mut addresses = Vec::new();
        let mut catalog: Vec<setup::Component> = Vec::new();
        for prepared in pending.iter().map(Arc::as_ref).chain(std::iter::once(candidate)) {
            let plan = &prepared.transfer;
            for component in plan.components().iter().filter(|c| plan.ids().iter().any(|id| id == c.id)) {
                if !catalog.iter().any(|c| c.id == component.id) {
                    catalog.push(component.clone());
                }
                for pin in component.files.iter().filter(|f| plan.pins().iter().any(|p| p.dest_rel == f.dest_rel)) {
                    let current = catalog.iter().find(|c| c.id == component.id)
                        .and_then(|c| c.files.iter().find(|f| f.dest_rel == pin.dest_rel)).ok_or_else(changed)?;
                    if (current.sha256, current.size, current.url, current.extract)
                        != (pin.sha256, pin.size, pin.url, pin.extract) {
                        return Err(changed());
                    }
                    let address = (component.id, pin.dest_rel);
                    if !addresses.contains(&address) {
                        addresses.push(address);
                    }
                }
            }
        }
        setup::TransferPlan::addressed(&self.inner.repo_root, &self.inner.models_root,
            catalog, &addresses)?.check_space()
    }

    #[cfg(test)]
    pub(crate) fn enqueue_generation_held(&self, plan: &crate::app::component_sessions::Plan, prior: Option<&DownloadJob>)
        -> Result<(DownloadJob, Box<dyn FnOnce() + Send>), DlError>
    {
        let mut held = None;
        let job = self.enqueue(prior.map(|j| j.ids.clone()).unwrap_or_default(), None,
            prior.and_then(|j| j.resume_target.clone()), prior.map(|j| (j.id.as_str(), j.attempt)),
            Some(plan.token()?), |run| {
            held = Some(run);
            Ok(())
        })?;
        Ok((job, held.expect("expected an idle queue")))
    }

    pub(super) fn enqueue(
        &self,
        ids: Vec<String>,
        requirement: Option<String>,
        confirmed: Option<String>,
        requested: Option<(&str, u64)>,
        generation: Option<String>,
        spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
    ) -> Result<DownloadJob, DlError> {
        self.enqueue_for(ids, requirement, confirmed, requested.map(|(id, attempt)| (id, attempt, false)), generation, None, spawn)
    }

    pub(super) fn enqueue_for(
        &self,
        ids: Vec<String>,
        requirement: Option<String>,
        confirmed: Option<String>,
        requested: Option<(&str, u64, bool)>,
        generation: Option<String>,
        window: Option<uuid::Uuid>,
        spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
    ) -> Result<DownloadJob, DlError> {
        let _turn = self.inner.starting.enter();
        self.readable()?;
        let permit = Arc::new(crate::model_storage::writer(&self.inner.repo_root)?);
        let prepared = if let Some(token) = generation {
            if token.starts_with("ipa:") {
                self.dictionary_plan(&token)?
            } else {
                let plan = crate::app::component_sessions::Plan::resume(&self.inner.repo_root, &token)?;
                Prepared::generation(&self.inner.repo_root, &self.inner.models_root, plan.transfer()?, token)
            }
        } else {
            self.prepare(&ids, requirement.as_ref())?
        };
        let ids = prepared.transfer.ids().to_vec();
        if lock(&self.inner.mutations).iter().any(|scope| overlaps(scope.as_deref(), &ids)) {
            return Err(busy());
        }
        let resume_target = prepared.resume_target();
        if confirmed.is_some() && confirmed != resume_target {
            return Err(changed());
        }
        let idle = lock(&self.inner.pending).jobs.is_empty();
        if idle {
            prepared.transfer.reserve()?;
        }
        let target = transfer_target(&self.inner.repo_root, &self.inner.models_root, &prepared)?;
        let state = lock(&self.inner.state).clone();
        let same = |j: &DownloadJob| j.requirement == requirement && (requirement.is_some() || j.ids == ids)
            && j.resume_target.as_ref().filter(|s| s.starts_with("generation:") || s.starts_with("ipa:")) == prepared.generation.as_ref();
        let previous = match requested {
            Some((id, attempt, live)) => {
                let job = state.latest(id, attempt)?;
                if job.live() != live { return Err(busy()); }
                Some(job)
            }
            None => state.queue.items.iter().rev().find(|j| same(j))
                .map(|j| state.active.as_ref().filter(|a| a.id == j.id && a.attempt == j.attempt).unwrap_or(j)),
        };
        let mut id = uuid::Uuid::new_v4().simple().to_string();
        let mut attempt = 1;
        if let Some(old) = previous.filter(|j| !matches!(j.status, DownloadStatus::Completed | DownloadStatus::Cancelled)) {
            if !same(old) || old.ids != ids || old.resume_target != resume_target
                || old.transfer_target.as_ref().is_some_and(|pin| pin != &target
                    && target.split_once(':').is_none_or(|(digest, _)| digest != pin.as_str())) {
                return Err(changed());
            }
            if old.live() {
                let _publish = self.inner.publishing.enter();
                let mut next = lock(&self.inner.state).clone();
                let current = next.latest(&old.id, old.attempt)?.clone();
                if next.join(&current, window, requested.is_some())? {
                    next.queue.record(None);
                    self.publish(next)?;
                }
                return Ok(current);
            }
            id = old.id.clone();
            attempt = old.attempt.checked_add(1).ok_or_else(busy)?;
        } else if requested.is_some() {
            return Err(busy());
        }
        self.check_queue_space(&prepared)?;
        prepared.check_admission()?;
        let _publish = self.inner.publishing.enter();
        let mut next = lock(&self.inner.state).clone();
        let now = now_s();
        let job = DownloadJob {
            id: id.clone(), attempt, ids, requirement, resume_target, transfer_target: Some(target),
            position: (!idle).then(|| 1 + next.queue.items.iter().filter(|j| j.status == DownloadStatus::Queued).count() as u64),
            status: if idle { DownloadStatus::Downloading } else { DownloadStatus::Queued },
            phase: String::new(), downloaded: 0, total: 0, speed_bps: 0, waiting_s: 0,
            parts: Vec::new(), error_code: None, error: None, started_at: now, updated_at: now,
        };
        if idle {
            next.active = Some(job.clone());
        }
        next.queue.record(Some(&job));
        next.join(&job, window, false)?;
        self.publish(next)?;
        lock(&self.inner.pending).jobs.push_back(Work {
            id: id.clone(), attempt, prepared: Arc::new(prepared),
        });
        if !idle {
            return Ok(job);
        }
        *lock(&self.inner.pause) = Arc::new(AtomicU8::new(RUNNING));
        drop(_publish);
        let me = self.clone();
        let running = permit.clone();
        if let Err(error) = spawn(Box::new(move || {
            let _permit = running;
            me.drain(id, attempt);
        })) {
            let failed = lock(&self.inner.pending).jobs.pop_front();
            drop(failed);
            let _publish = self.inner.publishing.enter();
            let mut state = lock(&self.inner.state).clone();
            let detail = t!("downloads-thread-failed", error = error.to_string());
            self.finish(&mut state, &job.id, attempt, Err(DlError::new("io", detail.clone())), false);
            self.publish_terminal(state);
            return Err(DlError::new("io", detail));
        }
        Ok(job)
    }

    fn drain(&self, mut id: String, mut attempt: u64) {
        let mut reserved = true;
        loop {
            let prepared = {
                let _turn = self.inner.starting.enter();
                let mut dispatch = lock(&self.inner.pending);
                let Some(work) = dispatch.jobs.front().filter(|w| w.id == id && w.attempt == attempt) else {
                    return;
                };
                let prepared = work.prepared.clone();
                dispatch.executing = true;
                prepared
            };
            let result = self.active().filter(|j| j.running(&id, attempt)).map(|job| {
                let flag = lock(&self.inner.pause).clone();
                self.run(&job, &prepared, flag, reserved)
            });
            drop(prepared);
            let _turn = self.inner.starting.enter();
            let finished = lock(&self.inner.pending).jobs.pop_front();
            drop(finished);
            let _publish = self.inner.publishing.enter();
            let mut state = lock(&self.inner.state).clone();
            if let Some((result, model)) = result {
                self.finish(&mut state, &id, attempt, result, model);
            }
            let mut dispatch = lock(&self.inner.pending);
            dispatch.executing = false;
            let Some(next) = dispatch.jobs.front() else {
                drop(dispatch);
                self.publish_terminal(state);
                return;
            };
            id = next.id.clone();
            attempt = next.attempt;
            drop(dispatch);
            let mut promoted = state.latest(&id, attempt).expect("accepted download").clone();
            promoted.status = DownloadStatus::Downloading;
            promoted.position = None;
            promoted.updated_at = now_s();
            state.active = Some(promoted);
            state.queue.record(state.active.as_ref());
            *lock(&self.inner.pause) = Arc::new(AtomicU8::new(RUNNING));
            if let Err(error) = self.publish(state.clone()) {
                self.finish(&mut state, &id, attempt, Err(error), false);
                state.interrupt_waiters();
                state.subscriptions.clear();
                self.publish_terminal(state);
                let remaining = std::mem::take(&mut lock(&self.inner.pending).jobs);
                drop(remaining);
                return;
            }
            reserved = false;
        }
    }
}
