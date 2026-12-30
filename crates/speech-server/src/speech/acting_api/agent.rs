use super::{app, AppState, Owner, Uuid, Value, json};
use crate::speech::{storage, SpeechProject};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

tokio::task_local! {
    pub(crate) static CLIENT: (Option<PathBuf>, Option<Uuid>);
}

#[derive(Deserialize, Serialize, Clone, PartialEq)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
enum Target {
    Style { bid: String },
    Role { bid: String },
    PairedStyle { bid: String },
    Reading { bid: String },
    Scenes { chapter: String },
    Cue { chapter: String, bid: String },
    Batch { chapter: String, selected_ids: Vec<String> },
    Line { bid: String, language: Language },
    LinePrivate { bid: String, language: Language },
    Blind { bid: String, take: u32 },
    RestoredHistory { bid: String, take: u32 },
    Evidence { bid: String, take: u32 },
    Prosody { bid: String },
}

#[derive(Deserialize, Serialize, Clone, PartialEq)]
enum Language {
    #[serde(rename = "ru@1")]
    Russian,
    #[serde(rename = "zh@1")]
    Chinese,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Caps {},
    BlockCaps { bid: String },
    Preview { target: Target },
    Submit { request_id: String, target: Target },
    Status { proposal_id: String },
    Cancel { proposal_id: String },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct EditorRequest {
    pub(super) expected_revision: u64,
    window: u64,
    proposal: Decision,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Decision {
    Bind { style_blocks: Vec<String>, reading_blocks: Vec<String>, prosody_blocks: Vec<String>, batch: bool },
    Deliver { proposal_id: String },
    Open { proposal_id: String },
    Reject { proposal_id: String },
}

struct Editor {
    state: AppState,
    owner: Owner,
    nonce: Uuid,
    revision: u64,
    styles: HashSet<String>,
    readings: HashSet<String>,
    prosody: HashSet<String>,
    batch: bool,
}

#[derive(PartialEq, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Phase { Submitted, Delivered, Opened, Rejected, Cancelled, Expired }

struct Proposal {
    client: Uuid,
    pid: String,
    revision: u64,
    nonce: Uuid,
    window: u64,
    id: Uuid,
    target: Target,
    phase: Phase,
}

impl Proposal {
    fn pending(&self) -> bool {
        matches!(self.phase, Phase::Submitted | Phase::Delivered)
    }

    fn receipt(&self) -> Value {
        json!({"proposal_id":self.id.to_string(),"status":self.phase})
    }
}

#[derive(Default)]
struct Bridge {
    focused: Option<u64>,
    windows: HashSet<u64>,
    editors: HashMap<u64, Editor>,
    requests: HashMap<(PathBuf, Uuid), Proposal>,
}

fn bridge() -> &'static Mutex<Bridge> {
    static BRIDGE: OnceLock<Mutex<Bridge>> = OnceLock::new();
    BRIDGE.get_or_init(Default::default)
}

pub(crate) fn bridge_focus(windows: &[u64]) -> Vec<(u64, Uuid)> {
    let mut bridge = bridge().lock().expect("performance bridge");
    let window = windows.last().copied();
    bridge.windows = windows.iter().copied().collect();
    bridge.editors.retain(|id, _| windows.contains(id));
    let mut withdrawn = Vec::new();
    if bridge.focused != window {
        bridge.focused = window;
        for proposal in bridge.requests.values_mut().filter(|p| p.pending()) {
            proposal.phase = Phase::Expired;
            if windows.contains(&proposal.window) {
                withdrawn.push((proposal.window, proposal.id));
            }
        }
    }
    withdrawn
}

fn uuid(raw: &str) -> Result<Uuid, String> {
    Uuid::parse_str(raw).ok().filter(|id| id.to_string() == raw
        && id.get_version_num() == 4 && id.get_variant() == uuid::Variant::RFC4122)
        .ok_or_else(|| "invalid_uuid".into())
}

fn saved<T>(state: &AppState, owner: &Owner, nonce: Uuid, revision: u64,
    run: impl FnOnce(&SpeechProject, bool, bool) -> Result<T, String>) -> Result<T, String>
{
    let pid = &owner.pid;
    // Use the logical snapshot without recovery or cleanup. Publication takes these locks in the same order.
    storage::with_snapshot_lock(&state.workspace, pid, false, |snapshot| {
        let dir = state.workspace.join(pid);
        if app::project_revision_at(&dir)? != revision {
            return Ok(Err(app::PROJECT_CHANGED.into()));
        }
        let book = storage::load_snapshot(&state.workspace, pid, snapshot)?;
        book.validate_performance_pid(pid)?;
        let modes = state.acting.current();
        if !modes.m1 || modes.m2 || crate::speech::say::archive::card(&state.workspace, pid).is_some() {
            return Ok(Err("unavailable".into()));
        }
        if app::project_revision_at(&dir)? != revision {
            return Ok(Err(app::PROJECT_CHANGED.into()));
        }
        Ok(state.acting_leases.with_editor(owner, nonce, revision, |batch, private| run(&book, batch, private)))
    }).map_err(|_| "unavailable")?
}

impl Editor {
    fn check(&self, target: &Target, book: &crate::speech::SpeechProject, batch: bool, private: bool)
        -> Result<(), String>
    {
        let block = |bid: &str| book.blocks().find(|b| b.id == bid && !b.hidden && !b.text.trim().is_empty())
            .ok_or("invalid_target");
        let chapter = |id: &str| book.chapters.iter().find(|c| c.id == id).ok_or("invalid_target");
        match target {
            Target::Style { bid } | Target::Role { bid } => {
                block(bid)?;
                if self.styles.contains(bid) { return Ok(()); }
                return Err("unavailable".into());
            }
            Target::Scenes { chapter: id } => { chapter(id)?; }
            Target::Cue { chapter: id, bid } => {
                block(bid)?;
                if !chapter(id)?.blocks.iter().any(|b| b.id == *bid) { return Err("invalid_target".into()); }
            }
            Target::Batch { chapter: id, selected_ids } => {
                let rows = &chapter(id)?.blocks;
                let mut unique = HashSet::new();
                if !(1..=32).contains(&selected_ids.len()) || selected_ids.iter().any(|bid|
                    !unique.insert(bid) || block(bid).is_err() || !rows.iter().any(|b| b.id == *bid))
                { return Err("invalid_target".into()); }
                if !batch || !self.batch { return Err("unavailable".into()); }
                return Ok(());
            }
            Target::Blind { bid, take } | Target::Evidence { bid, take } | Target::RestoredHistory { bid, take } => {
                if *take == 0 || !block(bid)?.takes.iter().any(|t| t.n == *take) {
                    return Err("invalid_target".into());
                }
            }
            Target::LinePrivate { bid, .. } => {
                block(bid)?;
                if !private { return Err("unavailable".into()); }
            }
            Target::Reading { bid } => {
                block(bid)?;
                return self.readings.contains(bid).then_some(()).ok_or_else(|| "unavailable".into());
            }
            Target::Prosody { bid } => {
                block(bid)?;
                return self.prosody.contains(bid).then_some(()).ok_or_else(|| "unavailable".into());
            }
            Target::Line { bid, .. } | Target::PairedStyle { bid } => { block(bid)?; }
        }
        Err("missing_contract".into())
    }

    fn caps(&self, batch: bool, private: bool, bid: Option<&str>) -> Value {
        let supports = |ids: &HashSet<String>| bid.map_or(!ids.is_empty(), |id| ids.contains(id));
        let mut modes = json!({});
        for mode in ["style","role","paired_style","reading","scenes","cue","batch","line",
            "line_private","blind","restored_history","evidence","prosody"] {
            modes[mode] = match mode {
                "style" | "role" if supports(&self.styles) => json!({"available":true}),
                "reading" if supports(&self.readings) => json!({"available":true}),
                "prosody" if supports(&self.prosody) => json!({"available":true}),
                "batch" if batch && self.batch => json!({"available":true}),
                "style" | "role" | "reading" | "prosody" | "batch" => unavailable("unavailable"),
                "line_private" if !private => unavailable("unavailable"),
                _ => unavailable("missing_contract"),
            };
        }
        json!({"available":true,"modes":modes})
    }
}

fn unavailable(reason: &str) -> Value {
    json!({"available":null,"reason":reason})
}

pub(super) fn editor(state: &AppState, owner: Owner, nonce: Uuid, command: EditorRequest) -> Result<Value, String> {
    let mut bridge = bridge().lock().map_err(|_| "unavailable")?;
    bridge.decide(state, owner, nonce, command)
}

impl Bridge {
    fn decide(&mut self, state: &AppState, owner: Owner, nonce: Uuid, command: EditorRequest) -> Result<Value, String> {
        let EditorRequest { window, expected_revision: revision, proposal } = command;
        if !self.windows.contains(&window) { return Err("expired".into()); }
        saved(state, &owner, nonce, revision, |book, batch, private| {
            if let Decision::Bind { style_blocks, reading_blocks, prosody_blocks, batch: driver } = proposal {
                if self.editors.iter().any(|(id, editor)| *id != window && editor.nonce == nonce) {
                    return Err("wrong_window".into());
                }
                let styles: HashSet<_> = style_blocks.into_iter().collect();
                let roles: HashSet<_> = book.performance.iter().flat_map(|doc| doc.characters.iter().flatten())
                    .map(|role| &role.speaker).collect();
                let blocks: HashMap<_, _> = book.blocks().filter(|b| !b.hidden && !b.text.trim().is_empty())
                    .map(|b| (b.id.as_str(), b)).collect();
                if styles.iter().any(|id| !blocks.get(id.as_str()).is_some_and(|b| roles.contains(&b.speaker)))
                    || reading_blocks.iter().any(|id| !blocks.contains_key(id.as_str()))
                    || prosody_blocks.iter().any(|id| !styles.contains(id))
                    || driver && !batch { return Err("invalid_target".into()); }
                for row in self.requests.values_mut().filter(|p| p.pending() && p.window == window) {
                    row.phase = Phase::Expired;
                }
                self.editors.insert(window, Editor {
                    state: state.clone(), owner: owner.clone(), nonce, revision, styles,
                    readings: reading_blocks.into_iter().collect(), prosody: prosody_blocks.into_iter().collect(),
                    batch: driver,
                });
                return Ok(json!({"bound":true,"rev":revision}));
            }
            let editor = self.editors.get(&window).filter(|e| self.focused == Some(window)
                && e.owner == owner && e.nonce == nonce && e.revision == revision).ok_or("expired")?;
            let (id, from, to) = match proposal {
                Decision::Deliver { proposal_id } => (proposal_id, Phase::Submitted, Phase::Delivered),
                Decision::Open { proposal_id } => (proposal_id, Phase::Delivered, Phase::Opened),
                Decision::Reject { proposal_id } => (proposal_id, Phase::Delivered, Phase::Rejected),
                Decision::Bind { .. } => unreachable!(),
            };
            let id = uuid(&id)?;
            let row = self.requests.values_mut().find(|p| p.id == id && p.nonce == nonce && p.window == window
                && p.revision == revision && p.pid == owner.pid && p.phase == from).ok_or("expired")?;
            editor.check(&row.target, book, batch, private)?;
            row.phase = to;
            Ok(json!({"status":to,"target":row.target,"rev":revision}))
        })
    }

    fn call(&mut self, root: PathBuf, client: Option<Uuid>, pid: String, revision: impl Into<Option<u64>>, action: Action,
        notify: impl FnOnce(u64, Uuid, bool) -> bool) -> Result<Value, String>
    {
        let revision = revision.into();
        let focused = self.focused;
        let current = focused.and_then(|w| self.editors.get(&w))
            .filter(|e| e.state.repo_root == root && e.owner.pid == pid);
        if let Action::Status { ref proposal_id } | Action::Cancel { ref proposal_id } = action {
            let id = uuid(proposal_id)?;
            let row = self.requests.iter_mut().find(|((path, _), p)| path == &root && p.id == id
                && Some(p.client) == client && p.pid == pid && revision.is_none_or(|rev| p.revision == rev))
                .map(|(_, row)| row).ok_or("not_found")?;
            let revision = row.revision;
            if row.pending() && !current.is_some_and(|e| e.revision == revision && e.nonce == row.nonce && focused == Some(row.window)
                && saved(&e.state, &e.owner, e.nonce, revision, |_, _, _| Ok(())).is_ok()) {
                row.phase = Phase::Expired;
            }
            if matches!(action, Action::Cancel { .. }) && row.phase != Phase::Cancelled {
                if !row.pending() { return Err("not_pending".into()); }
                row.phase = Phase::Cancelled;
                if !notify(row.window, id, true) { return Err("withdrawn_window_unavailable".into()); }
            }
            return Ok(row.receipt());
        }
        let revision = revision.ok_or("invalid_revision")?;
        let current = current.filter(|editor| editor.revision == revision);
        let key = if let Action::Submit { request_id, target } = &action {
            let key = (root, uuid(request_id)?);
            let client = client.ok_or("client_required")?;
            if let Some(row) = self.requests.get(&key) {
                if row.client != client || row.pid != pid || row.revision != revision || row.target != *target {
                    return Err("request_conflict".into());
                }
                return self.call(key.0, Some(client), pid, revision,
                    Action::Status { proposal_id: row.id.to_string() }, notify);
            }
            Some(key)
        } else { None };
        let Some(editor) = current else {
            return if matches!(action, Action::Caps {} | Action::BlockCaps { .. }) { Ok(unavailable("missing_contract")) }
                else { Err("unavailable".into()) };
        };
        saved(&editor.state, &editor.owner, editor.nonce, revision, |book, batch, private| {
            let target = match action {
                Action::Caps {} => return Ok(editor.caps(batch, private, None)),
                Action::BlockCaps { bid } => {
                    if !book.blocks().any(|b| b.id == bid && !b.hidden && !b.text.trim().is_empty()) {
                        return Err("invalid_target".into());
                    }
                    return Ok(editor.caps(batch, private, Some(&bid)));
                }
                Action::Preview { target } | Action::Submit { target, .. } => target,
                _ => unreachable!(),
            };
            editor.check(&target, book, batch, private)?;
            let Some(key) = key else { return Ok(json!({"available":true,"preview":target})); };
            let window = focused.ok_or("unavailable")?;
            let id = Uuid::new_v4();
            let row = Proposal { client: client.ok_or("client_required")?, pid, revision, window,
                nonce: editor.nonce, id, target, phase: Phase::Submitted };
            if !notify(window, id, false) { return Err("unavailable".into()); }
            let receipt = row.receipt();
            self.requests.insert(key, row);
            Ok(receipt)
        })
    }
}

pub(crate) async fn agent_tool(command: &str, mut args: Value,
    notify: impl FnOnce(u64, Uuid, bool) -> bool + Send + 'static) -> Result<(Value, bool), String>
{
    let (root, client) = CLIENT.try_with(Clone::clone).map_err(|_| "unavailable")?;
    let root = root.ok_or("unavailable")?;
    let fields = args.as_object_mut().ok_or("invalid_request")?;
    let current = command == "project_performance_status";
    let pid = match fields.remove("pid") {
        None if current => None,
        Some(Value::String(pid)) if crate::platform::workspace::is_pid(&pid) => Some(pid),
        _ => return Err("invalid_pid".into()),
    };
    let revision = match command {
        "project_performance_capabilities" | "project_performance_preview" | "project_performance_request" =>
            Some(fields.remove("expected_revision").and_then(|r| r.as_u64())
                .filter(|r| *r <= 9007199254740991).ok_or("invalid_revision")?),
        _ => None,
    };
    let operation = match command {
        "project_performance_status" => "caps",
        "project_performance_capabilities" if fields.contains_key("bid") => "block_caps",
        "project_performance_capabilities" => "caps",
        "project_performance_preview" => "preview",
        "project_performance_request" => "submit",
        "project_performance_request_status" => "status",
        "project_performance_request_cancel" => "cancel",
        _ => return Err("invalid_request".into()),
    };
    if fields.insert("action".into(), json!(operation)).is_some() {
        return Err("invalid_request".into());
    }
    let action: Action = serde_json::from_value(args).map_err(|_| "invalid_request")?;
    tokio::task::spawn_blocking(move || {
        let mut bridge = bridge().lock().map_err(|_| "unavailable")?;
        if current {
            let Some(editor) = bridge.focused.and_then(|id| bridge.editors.get(&id))
                .filter(|e| e.state.repo_root == root && pid.as_ref().is_none_or(|p| p == &e.owner.pid))
            else { return Ok((unavailable("unavailable"), false)); };
            return saved(&editor.state, &editor.owner, editor.nonce, editor.revision, |_, _, _| {
                Ok((json!({"available":true,"revision":editor.revision}), false))
            });
        }
        let pid = pid.ok_or("invalid_pid")?;
        // Idempotent replays return the original receipt without notifying the window.
        let mut changed = false;
        let result = bridge.call(root, client, pid, revision, action, |window, id, withdrawn| {
            changed = true;
            notify(window, id, withdrawn)
        })?;
        Ok((result, changed))
    }).await.map_err(|_| "unavailable")?
}

#[cfg(test)]
#[path = "agent_tests.rs"]
mod tests;
