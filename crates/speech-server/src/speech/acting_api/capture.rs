use super::{credentials, lease::Ticket, snapshot, Owner};
use crate::performance::types::{digest, Purpose, TextRevision};
use crate::{speech, AppState};
use axum::http::HeaderMap;
use uuid::Uuid;

pub(crate) struct Access {
    owner: Owner,
    nonce: Uuid,
    revision: u64,
    block: String,
    role: Option<String>,
}

impl Access {
    pub(crate) fn bind(
        state: &AppState, headers: &HeaderMap, pid: String, revision: u64,
        block: String, role: Option<String>,
    ) -> Result<Self, String> {
        let (owner, nonce) = credentials(headers, pid).map_err(|_| "acting_forbidden")?;
        let access = Self { owner, nonce: nonce.ok_or("acting_forbidden")?, revision, block, role };
        access.verify(state, headers)?;
        Ok(access)
    }

    pub(crate) fn verify(&self, state: &AppState, headers: &HeaderMap) -> Result<(), String> {
        let (owner, nonce) = credentials(headers, self.owner.pid.clone()).map_err(|_| "acting_forbidden")?;
        if owner != self.owner || nonce != Some(self.nonce) || !state.acting.current().m1 {
            return Err("acting_forbidden".into());
        }
        state.acting_leases.verify(&owner, self.nonce).map_err(|_| "acting_forbidden".into())
    }

    pub(crate) fn check_target(
        &self, state: &AppState, headers: &HeaderMap, purpose: Purpose, reading: Option<&TextRevision>,
    ) -> Result<(), String> {
        self.verify(state, headers)?;
        let (_, body) = snapshot(state, &self.owner.pid, Some(self.revision))
            .map_err(|response| match response.status() {
                axum::http::StatusCode::CONFLICT => crate::app::PROJECT_CHANGED,
                _ => "acting_forbidden",
            })?;
        let role = serde_json::json!(self.role);
        if !body["blocks"].as_array().is_some_and(|blocks| blocks.iter()
            .any(|b| b["id"] == self.block && b["role_id"] == role))
        {
            return Err("acting_forbidden".into());
        }
        match (purpose, reading) {
            (Purpose::Style, None) => (),
            (Purpose::Line, Some(selected)) => {
                let book = speech::load(&state.workspace, &self.owner.pid)?;
                let line = book.blocks().find(|b| b.id == self.block).ok_or("acting_forbidden")?;
                let text = digest(&line.text);
                let binding = book.performance.iter().flat_map(|doc| doc.bindings.iter().flatten())
                    .find(|b| b.block_id == self.block).and_then(|b| b.reading.as_ref());
                let current = match binding {
                    Some(r) => r.approved && r.selected == *selected
                        && r.original.id == line.id && r.original.digest == text,
                    None => selected.id == line.id && selected.digest == text && selected.rev > 0,
                };
                if !current {
                    return Err("invalid reading".into());
                }
            }
            _ => return Err("invalid capture purpose".into()),
        }
        if crate::app::project_revision_at(&state.workspace.join(&self.owner.pid))
            .map_err(|_| "acting_unavailable")? != self.revision
        {
            return Err(crate::app::PROJECT_CHANGED.into());
        }
        self.verify(state, headers)
    }

    pub(crate) fn begin(
        &self, state: &AppState, id: Uuid, content: &[u8],
    ) -> Result<impl std::future::Future<Output = ()> + Send + 'static + use<>, String> {
        let mut ticket = Ticket::begin(state, self.owner.clone(), self.nonce, self.revision,
            "capture", id, content)?.ok_or("request_conflict")?;
        Ok(async move { ticket.revoked().await })
    }
}

#[cfg(test)]
pub(crate) fn open_test(state: &AppState, headers: &mut HeaderMap) {
    headers.remove(super::NONCE);
    let (owner, _) = credentials(headers, "book".into()).unwrap();
    let nonce = state.acting_leases.open(owner, None).unwrap();
    headers.insert(super::NONCE, nonce.to_string().parse().unwrap());
}
