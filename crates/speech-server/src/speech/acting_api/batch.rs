use super::*;
use crate::jobs::{CancelError, JobFn, JobMeta};
use crate::performance::{chapter_batch as chapter, compile::Keys, scenes, types::*};
use crate::speech::{api, jobs::acting, project::Block, SpeechProject};
use chapter::{Blocked, Decision, Line};
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, OnceLock};
use tokio::sync::{Mutex, Notify};

#[derive(Clone, PartialEq)]
pub(super) struct Witness {
    pub seed: u64,
    pub render: String,
    pub target: String,
}

pub(crate) struct Editor<'a> {
    state: &'a AppState,
    headers: &'a HeaderMap,
    pid: &'a str,
    book: &'a SpeechProject,
    revision: u64,
    fixed: Option<&'a Witness>,
    ready: RefCell<HashMap<String, (Witness, plans::Preview)>>,
}

impl Editor<'_> {
    pub(crate) fn permitted(&self, block: &Block, language: &LanguagePlan, text: &str)
        -> Result<BTreeSet<u32>, Status>
    {
        let paths = api::paths(self.state);
        let (dict, indices) = self.book.reading_dictionary(Some(&paths.repo_root)).map_err(|_| Status::Inapplicable)?;
        let allowed = self.book.reading_boundaries(language, text, Some((block, dict.as_ref(), &indices)), true)
            .map_err(|_| Status::Inapplicable)?;
        let end = u32::try_from(text.chars().count()).map_err(|_| Status::Invalid)?;
        Ok((0..=end).filter(|i| allowed(*i)).collect())
    }

    pub(crate) fn resolve(&self, binding: &BlockBinding, rows: &[scenes::Row], saved: Option<u64>)
        -> Result<chapter::Quote, Blocked>
    {
        if binding.sample.as_ref().is_some_and(|s| s.purpose == Purpose::Line) {
            return Err(Blocked::Incompatible);
        }
        let id = &binding.block_id;
        let block = self.book.blocks().find(|b| b.id == *id).ok_or(Blocked::Unavailable)?;
        let context = acting::context(self.book, block, rows).map_err(|_| Blocked::Incompatible)?;
        let seed = match saved.or_else(|| self.fixed.map(|w| w.seed)) {
            Some(n) => n,
            None => acting::batch_seed(self.book, block).map_err(|_| Blocked::Unavailable)?,
        };
        let candidate = Candidate {
            request_id: Uuid::new_v4().to_string(), expected_revision: self.revision,
            performance: CandidatePerformance {
                plan_id: Uuid::new_v4().to_string(), variant: "batch".into(), route: Route::TtsStyle,
                budget: 1, seed: Some(seed.to_string()),
            },
            match_previous: None, voice: None, rate: None, check: Some(true),
        };
        let confirmed = plans::Confirmations { language: true, reading: true, protected: false };
        let preview = plans::preview(self.state, self.headers, self.pid, id, &context.role.id, &candidate, &confirmed)
            .map_err(|_| Blocked::Unavailable)?;
        let (_, losses) = preview.diagnostics().ok_or(Blocked::Unconfirmed)?;
        let keys = preview.keys().ok_or(Blocked::Unavailable)?;
        let quote = chapter::Quote {
            keys: Keys { render_key: keys.render_key.clone(), target_key: keys.target_key.clone() },
            losses: losses.to_vec(), cost: candidate.performance.budget,
        };
        if saved.is_none() {
            let witness = Witness { seed, render: keys.render_key.clone(), target: keys.target_key.clone() };
            self.ready.borrow_mut().insert(id.clone(), (witness, preview));
        }
        Ok(quote)
    }

    pub(crate) fn verify(&self, entry: &TakePerformance) -> Result<chapter::Attestation, Blocked> {
        use crate::audio::media::acting_process as codec;
        use crate::speech::jobs;
        use Blocked::Unavailable;
        let block = self.book.blocks().find(|b| b.id == entry.block_id).ok_or(Unavailable)?;
        let take = block.takes.iter().find(|t| t.n == entry.take).ok_or(Unavailable)?;
        let qc = take.qc.as_ref().ok_or(Unavailable)?;
        if !self.book.resolved_takes().any(|(e, managed)| managed && e == entry)
            || !crate::speech::project::recording_file(&take.file) || take.key != entry.render_key
            || take.source != "managed" || take.cut.is_some() || !qc.text_checked || qc.timed.is_empty()
            || entry.qc != (if qc.passed { Qc::Passed } else { Qc::Failed })
        {
            return Err(Unavailable);
        }
        let dir = jobs::takes_dir(&api::paths(self.state), self.pid);
        if dir.canonicalize().map_err(|_| Unavailable)? != self.state.workspace.join(self.pid)
            .canonicalize().map_err(|_| Unavailable)?.join("takes") { return Err(Unavailable); }
        let path = dir.join(&take.file);
        let held = crate::voices::RenderInput::open(&path).map_err(|_| Unavailable)?;
        let meta = path.symlink_metadata().map_err(|_| Unavailable)?;
        if !meta.is_file() || meta.len() != take.bytes { return Err(Unavailable); }
        let digest = codec::content_digest(&path, || Ok(())).map_err(|_| Unavailable)?;
        let (rate, channels, bits, frames) = codec::streaminfo(&path).map_err(|_| Unavailable)?;
        if !take.file.ends_with(&format!("-{}.flac", digest.to_hex())) || rate != jobs::SR
            || channels != 1 || bits != 24 || frames != (take.duration * rate as f64).round() as u64
        {
            return Err(Unavailable);
        }
        let mut flac = std::fs::File::open(&path).map_err(|_| Unavailable)?;
        let mut hash = Sha256::new();
        let mut buffer = [0; 16384];
        loop {
            let n = std::io::Read::read(&mut flac, &mut buffer).map_err(|_| Unavailable)?;
            if n == 0 { break; }
            hash.update(&buffer[..n]);
        }
        held.verify(&path).map_err(|_| Unavailable)?;
        Ok(chapter::Attestation { flac, sha256: hash.finalize().into(), qc: entry.qc.clone() })
    }
}

pub(super) struct Plan {
    pub chapter: String,
    pub rows: Vec<Line>,
    pub witnesses: HashMap<String, Witness>,
}

pub(super) fn preview(
    state: &AppState, headers: &HeaderMap, pid: &str, revision: u64, chapter: String,
    ids: &[String], resume: Option<&str>,
) -> Result<Plan, Response> {
    snapshot(state, pid, Some(revision))?;
    let book = acting::read_book(&api::paths(state), pid, revision).map_err(|_| changed())?;
    let editor = Editor { state, headers, pid, book: &book, revision, fixed: None, ready: RefCell::default() };
    let rows = chapter::editor_plan(&book, revision, &chapter, ids, resume, &editor).map_err(|_| changed())?;
    let witnesses = editor.ready.into_inner().into_iter().map(|(id, (w, _))| (id, w)).collect();
    Ok(Plan { chapter, rows, witnesses })
}

#[derive(Clone)]
pub(super) struct Step {
    pub block: String,
    pub losses: Vec<String>,
    pub witness: Witness,
}

pub(super) fn prepare(
    state: &AppState, headers: &HeaderMap, pid: &str, chapter: &str, step: Step, revision: u64,
) -> Result<(JobMeta, JobFn), &'static str> {
    let paths = api::paths(state);
    let book = acting::read_book(&paths, pid, revision).map_err(|_| "project_changed")?;
    let editor = Editor {
        state, headers, pid, book: &book, revision, fixed: Some(&step.witness), ready: RefCell::default(),
    };
    let rows = chapter::editor_plan(&book, revision, chapter, std::slice::from_ref(&step.block), None, &editor)
        .map_err(|_| "review_changed")?;
    if !matches!(rows.as_slice(), [Line { decision: Decision::Ready { losses, .. }, .. }] if losses == &step.losses) {
        return Err("candidate_unavailable");
    }
    let (witness, preview) = editor.ready.into_inner().remove(&step.block).ok_or("candidate_unavailable")?;
    if witness != step.witness { return Err("recipe_changed"); }
    let (recipe, mut ticket) = preview.render(state, headers, &step.losses).map_err(|_| "candidate_unavailable")?;
    let (meta, work) = ticket.spend().map_err(|_| "access_lost")?;
    Ok((meta, Box::new(move |progress| {
        let answer = work(progress)?;
        render::Published::capture(&paths, recipe, &answer)?;
        Ok(json!(revision.checked_add(1).ok_or("revision overflow")?))
    })))
}

pub(super) struct Progress {
    pub revision: u64,
    pub next: Option<String>,
    pub reason: Option<&'static str>,
    pub cancel_requested: bool,
    active: Option<String>,
    settled: Arc<Notify>,
}

pub(super) type Run = Arc<Mutex<Progress>>;

impl Progress {
    pub fn begin(revision: u64, first: &str) -> Run {
        Arc::new(Mutex::new(Self {
            revision, next: Some(first.into()), reason: None, cancel_requested: false, active: None,
            settled: Arc::default(),
        }))
    }

    pub fn pending_publication(&self) -> Option<Arc<Notify>> {
        self.active.as_ref().map(|_| self.settled.clone())
    }

    pub async fn cancel(&mut self, state: &AppState) {
        if self.reason.is_some() || self.cancel_requested { return; }
        self.cancel_requested = true;
        if let Some(id) = &self.active {
            match state.jobs.cancel(id).await {
                Ok(_) | Err(CancelError::Finished) => (),
                Err(CancelError::NotFound) => tracing::warn!("batch child no longer in queue history"),
            }
        }
    }
}

pub(super) async fn coordinate(
    state: AppState, owner: Owner, nonce: Uuid, run: Run, steps: Vec<Step>,
    build: impl Fn(Step, u64) -> Result<(JobMeta, JobFn), &'static str> + Send + Sync + 'static,
) {
    let build = Arc::new(build);
    let result = async {
        for (index, step) in steps.iter().enumerate() {
            let revision = {
                let progress = run.lock().await;
                if progress.cancel_requested { return Err("cancelled"); }
                progress.revision
            };
            let expected = revision.checked_add(1).ok_or("revision_overflow")?;
            let guard = || {
                if !state.acting.current().m1 || state.acting.current().m2
                    || state.acting_leases.verify(&owner, nonce).is_err()
                    || crate::speech::say::archive::card(&state.workspace, &owner.pid).is_some()
                {
                    return Err("access_lost");
                }
                if app::project_revision_at(&state.workspace.join(&owner.pid)).ok() != Some(revision) {
                    return Err("project_changed");
                }
                Ok(())
            };
            guard()?;
            let prepare = build.clone();
            let step = step.clone();
            let prepared = tokio::task::spawn_blocking(app::carry(move || prepare(step, revision))).await
                .map_err(|_| "preparation_failed")?;
            let receipt = Arc::new(OnceLock::new());
            let committed = receipt.clone();
            let private_jobs = state.acting_leases.auditions.private_jobs();
            let (id, result) = {
                let mut progress = run.lock().await;
                if progress.cancel_requested { return Err("cancelled"); }
                guard()?;
                let (meta, work) = prepared?;
                let mut private = private_jobs.lock().await;
                let child = state.jobs.enqueue_awaitable(meta, Box::new(move |report| {
                    let answer = work(report).map_err(|_| "batch_candidate_failed".to_owned())?;
                    let revision = answer.as_u64().ok_or("invalid_publication")?;
                    committed.set(revision).map_err(|_| "duplicate_publication")?;
                    Ok(Value::Null)
                })).await.map_err(|_| "queue_conflict")?;
                private.insert(child.0.clone());
                progress.active = Some(child.0.clone());
                child
            };
            let answer = result.await;
            private_jobs.lock().await.remove(&id);
            let mut progress = run.lock().await;
            progress.active = None;
            progress.settled.notify_waiters();
            match answer {
                Ok(Ok(_)) if receipt.get() == Some(&expected) => {
                    progress.revision = expected;
                    progress.next = steps.get(index + 1).map(|s| s.block.clone());
                }
                Ok(Ok(_)) => return Err("invalid_publication"),
                Ok(Err(error)) if error == crate::jobs::CANCELLED => return Err("cancelled"),
                _ if app::project_revision_at(&state.workspace.join(&owner.pid)).ok() != Some(revision) => {
                    return Err("project_changed");
                }
                _ => return Err("candidate_failed"),
            }
            if app::project_revision_at(&state.workspace.join(&owner.pid)).ok() != Some(expected) {
                return Err("project_changed");
            }
            if progress.cancel_requested { return Err("cancelled"); }
        }
        Ok(())
    }.await;
    run.lock().await.reason = Some(match result { Ok(()) => "completed", Err(reason) => reason });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::speech::{self, storage};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    fn steps() -> Vec<Step> {
        ["first", "second"].into_iter().map(|id| Step {
            block: id.into(), losses: vec![],
            witness: Witness { seed: 1, render: id.into(), target: "target".into() },
        }).collect()
    }

    #[tokio::test]
    async fn protected_rows_need_no_synthetic_reading_or_model() {
        if !crate::mcp::isolated_test("speech::acting_api::batch::tests::protected_rows_need_no_synthetic_reading_or_model") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let mut book = speech::from_text("book", "Hidden.", "A");
        let chapter = &mut book.chapters[0];
        let mut approved = chapter.blocks[0].clone();
        chapter.blocks[0].hidden = true;
        approved.id = "approved".into();
        approved.review = "approved".into();
        let ids = [approved.id.clone(), chapter.blocks[0].id.clone()];
        book.performance = Some(serde_json::from_value(json!({
            "schema":1,"characters":[{"id":"reader","speaker":approved.speaker,"traits":[],
                "moods":{},"locks":[],"overrides":{},"calibrations":[]}]
        })).unwrap());
        chapter.blocks.push(approved);
        let headers = HeaderMap::new();
        let editor = Editor {
            state: &state, headers: &headers, pid: "book", book: &book,
            revision: 1, fixed: None, ready: RefCell::default(),
        };
        let plan = |resume| chapter::editor_plan(&book, 1, &book.chapters[0].id, &ids, resume, &editor);
        let rows = plan(None).unwrap();
        assert_eq!(rows[0].decision, Decision::Blocked { reason: Blocked::Hidden });
        assert_eq!(rows[1].decision, Decision::Blocked { reason: Blocked::Approved });
        assert!(plan(Some(&ids[1])).is_err());
        assert_eq!(plan(Some(&ids[0])).unwrap().len(), 1);
        assert!(editor.ready.borrow().is_empty());
    }

    #[tokio::test]
    async fn serial_children_stop_on_foreign_revision_missing_model_and_cancellation() {
        if !crate::mcp::isolated_test("speech::acting_api::batch::tests::serial_children_stop_on_foreign_revision_missing_model_and_cancellation") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::write(workspace.join("acting.json"), br#"{"m1":true,"m2":false}"#).unwrap();
        let state = AppState::new(root.path());
        for mode in ["normal", "external", "missing", "between", "commit", "wrongreceipt"] {
            let pid = mode.to_owned();
            let book = speech::from_text("book", "First. Second.", "A");
            speech::save(&workspace, &pid, &book).unwrap();
            let owner = Owner { pid: pid.clone(), window: "author".into(), editor: "one".into() };
            let nonce = state.acting_leases.open(owner.clone(), None).unwrap();
            let run = Progress::begin(1, "first");
            let count = Arc::new(AtomicUsize::new(0));
            let started = count.clone();
            let (notify, mut waiting) = tokio::sync::mpsc::unbounded_channel();
            let (release, gate) = std::sync::mpsc::channel();
            let gate = Arc::new(std::sync::Mutex::new(gate));
            let dir = workspace.clone();
            let project = pid.clone();
            let build = move |step: Step, rev| -> Result<(JobMeta, JobFn), &'static str> {
                if step.block == "second" {
                    assert_eq!(rev, 2);
                    if mode == "missing" { return Err("candidate_unavailable"); }
                    if mode == "between" {
                        notify.send(()).unwrap();
                        gate.lock().unwrap().recv_timeout(Duration::from_secs(5)).unwrap();
                    }
                }
                let pid = project.clone();
                let dir = dir.clone();
                let notify = notify.clone();
                let gate = gate.clone();
                let started = started.clone();
                let meta = JobMeta::probe(Some(&pid));
                Ok((meta, Box::new(move |_| {
                    assert_eq!(started.fetch_add(1, Ordering::SeqCst) as u64 + 1, rev);
                    let save = || storage::with_writer(&dir, &pid, rev, |book| {
                        storage::save_samples(&dir, &pid, book, &[])
                    });
                    if mode == "external" {
                        save()?;
                        return Err("foreign publication".into());
                    }
                    let mut saved = Err("not committed".to_owned());
                    crate::jobs::current().unwrap().commit_preview(|| saved = save())?;
                    saved?;
                    if mode == "commit" {
                        notify.send(()).unwrap();
                        gate.lock().unwrap().recv_timeout(Duration::from_secs(5)).unwrap();
                    }
                    Ok(json!(if mode == "wrongreceipt" { rev + 2 } else { rev + 1 }))
                })))
            };
            let task = tokio::spawn(coordinate(state.clone(), owner, nonce, run.clone(), steps(), build));
            if matches!(mode, "between" | "commit") {
                tokio::time::timeout(Duration::from_secs(5), waiting.recv()).await.unwrap().unwrap();
                assert_eq!(state.jobs.list(Some(&pid)).await.len(), 1);
                run.lock().await.cancel(&state).await;
                release.send(()).unwrap();
            }
            task.await.unwrap();
            let progress = run.lock().await;
            let (reason, revision) = match mode {
                "normal" => ("completed", 3),
                "external" => ("project_changed", 1),
                "missing" => ("candidate_unavailable", 2),
                "wrongreceipt" => ("invalid_publication", 1),
                _ => ("cancelled", 2),
            };
            assert_eq!(progress.reason, Some(reason), "{mode}");
            assert_eq!(progress.revision, revision);
            assert_eq!(progress.next.is_none(), mode == "normal");
            assert_eq!(count.load(Ordering::SeqCst), if mode == "normal" { 2 } else { 1 });
            assert_eq!(app::project_revision_at(&workspace.join(&pid)).unwrap(), if mode == "normal" { 3 } else { 2 });
        }
    }
}
