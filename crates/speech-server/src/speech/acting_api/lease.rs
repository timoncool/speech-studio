use super::{denied, Owner};
use crate::speech::storage;
use crate::{app, jobs, AppState};
use axum::response::Response;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;
use uuid::Uuid;

pub(super) const TTL: Duration = Duration::from_secs(600);

struct Session {
    discovery: Option<(u64, bool, bool)>,
    owner: Owner,
    expires: Instant,
    active: Option<watch::Sender<()>>,
}

#[derive(Clone, Hash, PartialEq, Eq)]
struct Key {
    pid: String,
    operation: &'static str,
    request_id: Uuid,
}

struct Entry {
    nonce: Uuid,
    revision: u64,
    digest: [u8; 32],
    committed: bool,
}

#[derive(Default)]
struct Registry {
    packages: HashMap<Key, PackageReply>,
    sessions: HashMap<Uuid, Session>,
    requests: HashMap<Key, Entry>,
    #[cfg(test)]
    clock: Option<Instant>,
}

impl Registry {
    fn now(&self) -> Instant {
        #[cfg(test)]
        return self.clock.unwrap_or_else(Instant::now);
        #[cfg(not(test))]
        Instant::now()
    }

    fn active(&self, owner: &Owner, nonce: Uuid) -> Option<&Session> {
        self.sessions.get(&nonce).filter(|session| {
            session.owner == *owner && session.active.is_some() && self.now() < session.expires
        })
    }
}

#[derive(Clone, Default)]
pub(crate) struct Leases(Arc<Mutex<Registry>>);

impl Leases {
    pub(super) fn discovery(&self, nonce: Uuid, rev: u64, batch: bool, private: bool) -> Result<(), Response> {
        let mut registry = self.0.lock().map_err(|_| denied())?;
        let now = registry.now();
        let session = registry.sessions.get_mut(&nonce)
            .filter(|session| session.active.is_some() && now < session.expires).ok_or_else(denied)?;
        if session.discovery.is_some_and(|(current, _, _)| current > rev) {
            return Err(super::changed());
        }
        session.discovery = Some((rev, batch, private));
        Ok(())
    }

    pub(super) fn with_editor<T>(&self, owner: &Owner, nonce: Uuid, revision: u64,
        run: impl FnOnce(bool, bool) -> Result<T, String>) -> Result<T, String> {
        let registry = self.0.lock().map_err(|_| "acting_unavailable")?;
        let (_, batch, private) = registry.active(owner, nonce).and_then(|session| session.discovery)
            .filter(|(rev, _, _)| *rev == revision).ok_or("expired")?;
        run(batch, private)
    }

    pub(super) fn verify_replay(
        &self, owner: &Owner, nonce: Uuid, operation: &'static str, request_id: Uuid,
    ) -> Result<(), String> {
        let registry = self.0.lock().map_err(|_| "acting_unavailable")?;
        registry.active(owner, nonce).ok_or("acting_forbidden")?;
        let key = Key { pid: owner.pid.clone(), operation, request_id };
        registry.requests.get(&key).filter(|entry| entry.nonce == nonce && entry.committed)
            .map(|_| ()).ok_or_else(|| "request_conflict".into())
    }

    #[cfg(test)]
    pub(crate) fn set_time(&self, now: Instant) {
        self.0.lock().unwrap().clock = Some(now);
    }

    pub(super) fn verify(&self, owner: &Owner, nonce: Uuid) -> Result<(), Response> {
        let registry = self.0.lock().map_err(|_| denied())?;
        registry.active(owner, nonce).map(|_| ()).ok_or_else(denied)
    }

    pub(super) fn open(&self, owner: Owner, nonce: Option<Uuid>) -> Result<Uuid, Response> {
        if let Some(id) = nonce {
            self.verify(&owner, id)?;
            return Ok(id);
        }
        let mut registry = self.0.lock().map_err(|_| denied())?;
        let now = registry.now();
        registry.sessions.retain(|_, session| session.expires > now);
        let Registry { packages, sessions, .. } = &mut *registry;
        packages.retain(|_, reply| sessions.contains_key(&reply.nonce));
        for session in registry.sessions.values_mut().filter(|session| session.owner == owner) {
            session.active = None;
        }
        let nonce = Uuid::new_v4();
        registry.sessions.insert(nonce, Session {
            owner, expires: now + TTL, active: Some(watch::channel(()).0), discovery: None,
        });
        Ok(nonce)
    }

    pub(super) fn close(&self, owner: &Owner, nonce: Uuid) -> Result<(), Response> {
        let mut registry = self.0.lock().map_err(|_| denied())?;
        let now = registry.now();
        let session = registry.sessions.get_mut(&nonce)
            .filter(|session| session.owner == *owner && now < session.expires).ok_or_else(denied)?;
        session.active = None;
        Ok(())
    }
}

pub(super) struct Ticket {
    owner: Owner,
    nonce: Uuid,
    key: Key,
    revision: u64,
    revoked: watch::Receiver<()>,
    expires: Instant,
}

struct PackageReply {
    nonce: Uuid,
    body: serde_json::Value,
    snapshot: Option<[u8; 32]>,
}

pub(in crate::speech) struct PackageTicket(Ticket);

impl PackageTicket {
    pub(in crate::speech) fn begin(
        state: &AppState, headers: &axum::http::HeaderMap, pid: String, revision: u64,
        id: Uuid, content: &[u8],
    ) -> Result<Result<Self, serde_json::Value>, &'static str> {
        let (owner, nonce) = super::credentials(headers, pid).map_err(|_| "acting_forbidden")?;
        let nonce = nonce.ok_or("acting_forbidden")?;
        {
            let registry = state.acting_leases.0.lock().map_err(|_| "acting_unavailable")?;
            if registry.sessions.get(&nonce).is_some_and(|session| session.owner == owner)
                && registry.active(&owner, nonce).is_none()
            {
                return Err("expired");
            }
        }
        let key = Key { pid: owner.pid.clone(), operation: "personal_package", request_id: id };
        match Ticket::begin(state, owner.clone(), nonce, revision, key.operation, id, content)? {
            Some(ticket) => Ok(Ok(Self(ticket))),
            None => {
                let registry = state.acting_leases.0.lock().map_err(|_| "acting_unavailable")?;
                registry.active(&owner, nonce).ok_or("expired")?;
                let reply = registry.packages.get(&key).filter(|r| r.nonce == nonce).ok_or("request_conflict")?;
                Ok(Err(reply.body.clone()))
            }
        }
    }

    pub(in crate::speech) fn verify(&self, state: &AppState) -> Result<(), String> {
        if !state.acting.current().m1 || app::current_actor() != format!("window:{}", self.0.owner.window) {
            return Err("acting_forbidden".into());
        }
        state.acting_leases.verify(&self.0.owner, self.0.nonce).map_err(|_| "expired".into())
    }

    pub(in crate::speech) fn expires_at(&self) -> u64 {
        crate::speech::project::now() + self.0.expires.saturating_duration_since(Instant::now()).as_secs()
    }

    pub(in crate::speech) fn consume(
        &self, state: &AppState, preview: Uuid, snapshot: [u8; 32],
    ) -> Result<(), String> {
        let mut registry = state.acting_leases.0.lock().map_err(|_| "acting_unavailable")?;
        registry.active(&self.0.owner, self.0.nonce).ok_or("expired")?;
        let preview = preview.to_string();
        let reply = registry.packages.values_mut().find(|r| r.body["preview_id"] == preview)
            .ok_or("expired")?;
        if reply.nonce != self.0.nonce { return Err("acting_forbidden".into()); }
        if reply.snapshot.ok_or("expired")? != snapshot { return Err("request_conflict".into()); }
        reply.snapshot = None;
        Ok(())
    }

    pub(in crate::speech) fn publish(
        &self, state: &AppState, body: serde_json::Value, snapshot: Option<[u8; 32]>,
        publish: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        self.0.commit_locked(state, publish).map_err(|e| {
            if e == "acting_forbidden" { "expired".to_owned() } else { e }
        })?;
        let mut registry = state.acting_leases.0.lock().map_err(|_| "acting_unavailable")?;
        registry.packages.insert(self.0.key.clone(), PackageReply { nonce: self.0.nonce, body, snapshot });
        Ok(())
    }
}

impl Ticket {
    pub(super) async fn revoked(&mut self) {
        tokio::select! {
            _ = self.revoked.changed() => (),
            _ = tokio::time::sleep_until(self.expires.into()) => (),
        }
    }

    // Only the first submission gets a ticket. A replay must read the current document.
    pub(super) fn begin(
        state: &AppState, owner: Owner, nonce: Uuid, revision: u64,
        operation: &'static str, request_id: Uuid, content: &[u8],
    ) -> Result<Option<Self>, &'static str> {
        if app::current_actor() != format!("window:{}", owner.window) || !state.acting.current().m1 {
            return Err("acting_forbidden");
        }
        let mut registry = state.acting_leases.0.lock().map_err(|_| "acting_unavailable")?;
        let session = registry.active(&owner, nonce).ok_or("acting_forbidden")?;
        let key = Key { pid: owner.pid.clone(), operation, request_id };
        let digest = Sha256::digest(content).into();
        if let Some(entry) = registry.requests.get(&key) {
            if entry.nonce != nonce {
                return Err("acting_forbidden");
            }
            if entry.digest != digest || entry.revision != revision {
                return Err("request_conflict");
            }
            return Ok(None);
        }
        let ticket = Self {
            owner, nonce, key: key.clone(), revision, expires: session.expires,
            revoked: session.active.as_ref().ok_or("acting_forbidden")?.subscribe(),
        };
        registry.requests.insert(key, Entry { nonce, revision, digest, committed: false });
        Ok(Some(ticket))
    }

    pub(super) async fn enqueue(
        self, state: &AppState, kind: jobs::JobKind,
        work: impl FnOnce(Self, jobs::ProgressFn) -> Result<serde_json::Value, String> + Send + 'static,
    ) -> Result<String, jobs::EnqueueError> {
        let meta = jobs::JobMeta::new(kind, Some(&self.owner.pid));
        let key = self.key.clone();
        let leases = state.acting_leases.clone();
        let queue = state.jobs.clone();
        let mut revoked = self.revoked.clone();
        let expires = self.expires;
        let owner = self.owner.clone();
        let nonce = self.nonce;
        // Even an idle queue can start its worker before enqueue returns the cancellation ID.
        let (waiting, mut worker) = tokio::sync::oneshot::channel();
        let (start, ready) = tokio::sync::oneshot::channel();
        let job = queue.enqueue(meta, Box::new(move |progress| {
            waiting.send(()).map_err(|_| jobs::CANCELLED.to_string())?;
            ready.blocking_recv().map_err(|_| jobs::CANCELLED.to_string())?;
            jobs::check_cancelled()?;
            work(self, progress)
        })).await.map_err(|error| {
            leases.0.lock().expect("acting registry").requests.remove(&key);
            error
        })?;
        let id = job.clone();
        // Subscribe before submission: a close can win even before enqueue returns an ID.
        tokio::spawn(async move {
            let expiry = tokio::time::sleep_until(expires.into());
            tokio::pin!(expiry);
            tokio::select! {
                _ = revoked.changed() => (),
                _ = &mut expiry => (),
                result = &mut worker => {
                    if result.is_err() {
                        return;
                    }
                    if leases.verify(&owner, nonce).is_ok() {
                        if start.send(()).is_err() {
                            return;
                        }
                        tokio::select! {
                            _ = revoked.changed() => (),
                            _ = &mut expiry => (),
                        }
                    }
                }
            }
            let committed = leases.0.lock().is_ok_and(|registry| {
                registry.requests.get(&key).is_some_and(|entry| entry.committed)
            });
            if !committed {
                match queue.cancel(&id).await {
                    Ok(_) | Err(jobs::CancelError::Finished | jobs::CancelError::NotFound) => (),
                }
            }
        });
        Ok(job)
    }

    pub(super) fn commit(&self, state: &AppState, project: &crate::speech::SpeechProject) -> Result<(), String> {
        storage::with_write_snapshot(&state.workspace, &self.owner.pid, |snapshot| {
            self.commit_locked(state, || {
                storage::save_snapshot(&state.workspace, &self.owner.pid, project, snapshot, storage::Media::None)
            })
        })
    }

    pub(super) fn commit_locked(&self, state: &AppState, publish: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        let mut registry = state.acting_leases.0.lock().map_err(|_| "acting_unavailable")?;
        if !state.acting.current().m1 || app::current_actor() != format!("window:{}", self.owner.window)
            || registry.active(&self.owner, self.nonce).is_none()
            || crate::speech::say::archive::card(&state.workspace, &self.owner.pid).is_some()
        {
            return Err("acting_forbidden".into());
        }
        let entry = registry.requests.get_mut(&self.key)
            .filter(|entry| entry.nonce == self.nonce && !entry.committed).ok_or("request_conflict")?;
        // Private publications need the same check even when they never call save_with_revision.
        let observed = app::project_revision_at(&state.workspace.join(&self.owner.pid))?;
        app::with_exact_project_revision(self.revision, || {
            app::with_exact_project_revision(observed, || {
                // Close and publication share the lease lock; queue cancellation uses its own publication lock.
                if let Some(control) = jobs::current() {
                    let mut result = Err("acting_unavailable".into());
                    control.commit_preview(|| result = publish())?;
                    result
                } else {
                    publish()
                }
            })
        })?;
        entry.committed = true;
        Ok(())
    }
}
