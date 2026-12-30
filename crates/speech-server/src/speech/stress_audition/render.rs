use super::*;
use crate::jobs::{self as queue, JobMeta, JobQueue};
use crate::audio::media::acting_process::{temporary_flac, TemporaryFlac};
use std::io::Write;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Token {
    preview_token: String,
}

#[derive(Default, PartialEq, Eq, Clone, Copy)]
enum Phase {
    #[default]
    Fresh,
    Queued,
    Running,
    Cancelling,
    Cancelled,
    Stale,
    Failed,
    Ready,
    Adopting,
    Adopted,
}

#[derive(Default)]
pub(super) struct Attempt {
    phase: Phase,
    id: Option<String>,
    candidate: Option<Arc<Candidate>>,
    reason: Option<&'static str>,
    adopted: Option<u32>,
    submitted: Option<tokio::sync::watch::Sender<()>>,
}

impl Attempt {
    pub(super) fn fresh(&self) -> bool { self.phase == Phase::Fresh }

    pub(super) fn busy(&self) -> bool {
        matches!(self.phase, Phase::Queued | Phase::Running | Phase::Cancelling | Phase::Adopting)
    }

    fn reply(&self) -> Value {
        let status = match self.phase {
            Phase::Fresh => "preview",
            Phase::Queued => "queued",
            Phase::Running => "running",
            Phase::Cancelling => "cancelling",
            Phase::Cancelled => "cancelled",
            Phase::Stale => "stale",
            Phase::Failed => "failed",
            Phase::Ready => "ready",
            Phase::Adopting => "adopting",
            Phase::Adopted => "adopted",
        };
        let mut reply = json!({"status":status,"job_id":self.id,"reason":self.reason,"take":self.adopted});
        if let Some(candidate) = &self.candidate {
            reply["candidate"] = json!({"engine_text":candidate.engine_text,
                "voice":candidate.take.voice,"seed":candidate.take.seed,"model":candidate.take.engine,
                "params":candidate.params,"language":candidate.take.spoken_lang,"origin":candidate.take.origin,
                "duration":candidate.take.duration,"digest":candidate.digest.to_hex().to_string(),
                "qc":candidate.take.qc});
        }
        reply
    }
}

struct Candidate {
    engine_text: String,
    take: project::Take,
    params: tts_host::Params,
    audio: Vec<u8>,
    digest: blake3::Hash,
}

struct Input {
    paths: jobs::SpeechPaths,
    pid: String,
    bid: String,
    revision: u64,
    token: Uuid,
    snapshot: Value,
    expires: Instant,
    plans: Plans,
}

pub(super) trait Host: Send + Sync {
    fn build(&self, paths: &jobs::SpeechPaths, book: &project::SpeechProject, block: &project::Block) -> Result<Value, String>;
    fn synth(&self, paths: &jobs::SpeechPaths, pid: &str, book: &project::SpeechProject, block: &project::Block,
        request: &tts_host::Request, guard: &dyn Fn() -> Result<(), String>) -> Result<tts_host::Synth, String>;
    fn encode(&self, samples: &[f32], guard: &dyn Fn() -> Result<(), String>) -> Result<TemporaryFlac, String> {
        temporary_flac(samples, jobs::SR, guard).map_err(|e| e.to_string())
    }
}

pub(super) struct Native;

impl Host for Native {
    fn build(&self, paths: &jobs::SpeechPaths, book: &project::SpeechProject, block: &project::Block) -> Result<Value, String> {
        if mandarin::eligible(book, block) { return mandarin::build(paths); }
        jobs::stress_build(paths, book, block)
    }

    fn synth(&self, paths: &jobs::SpeechPaths, pid: &str, book: &project::SpeechProject, block: &project::Block,
        request: &tts_host::Request, guard: &dyn Fn() -> Result<(), String>) -> Result<tts_host::Synth, String> {
        if mandarin::eligible(book, block) {
            guard()?;
            let engine = tts_host::drama_with_mode(&paths.models_root, crate::engines::drama_abi::Mode {
                ru_ipa_compat: None, zh_pinyin: true,
            })?;
            guard()?;
            return tts_host::synth_for(&engine, request, tts_host::Operation::Block { phrase: 1, joined: false });
        }
        jobs::stress_synth(paths, pid, book, block, request, guard)
    }
}

impl Input {
    fn update<T>(&self, action: impl FnOnce(&mut Attempt) -> T) -> Result<T, String> {
        let mut plans = self.plans.0.lock().map_err(|_| "plans_unavailable")?;
        let plan = plans.iter_mut().find(|p| p.token == self.token).ok_or("stale_preview")?;
        Ok(action(&mut plan.attempt))
    }

    fn guard(&self) -> Result<(), String> {
        queue::check_cancelled()?;
        if Instant::now() >= self.expires { return Err("stale_preview".into()); }
        if self.update(|a| a.phase == Phase::Cancelling)? { return Err(queue::CANCELLED.into()); }
        Ok(())
    }

    fn checked(&self, recovery: &storage::Recovery) -> Result<project::SpeechProject, String> {
        self.guard()?;
        let paths = &self.paths;
        let workspace = &paths.workspace;
        let pid = &self.pid;
        let bid = &self.bid;
        let dir = workspace.join(pid);
        if app::project_revision_at(&dir)? != self.revision || archive::card(workspace, pid).is_some() {
            return Err("stale_preview".into());
        }
        ipa_annotations::check_identity(workspace, pid)?;
        let book = storage::load_snapshot(workspace, pid, recovery)?;
        let (_, writable) = ipa_annotations::target(&book, bid)?;
        let block = book.blocks().find(|b| b.id == *bid).ok_or("missing_block")?;
        let take = serde_json::from_value(self.snapshot["take"].clone()).map_err(|_| "missing_source")?;
        if self.snapshot["method"] == mandarin::METHOD {
            if !writable || !mandarin::eligible(&book, block) || book.settings.drama_ipa_mode.is_some()
                || (self.snapshot["seed"] == 0 && !explicit_zero_seed(paths, pid, bid, take, recovery)?)
            {
                return Err("stale_preview".into());
            }
            let selection = serde_json::from_value(self.snapshot["selection"].clone()).map_err(|_| "invalid_occurrence")?;
            let (prepared, current) = source(paths, pid, &book, block, take, &[])?;
            let build = self.plans.1.build(paths, &book, block)?;
            if mandarin::plan(current, &prepared, selection, self.revision, build)? != self.snapshot
                || app::project_revision_at(&dir)? != self.revision
            {
                return Err("stale_preview".into());
            }
            self.guard()?;
            return Ok(book);
        }
        let selection: words::Selection = serde_json::from_value(self.snapshot["selection"].clone()).map_err(|_| "invalid_occurrence")?;
        if !writable || selection.ipa.is_some()
            || ipa_annotations::current(pid, &book, bid)?.iter().any(|note|
                selection.start < note.source.to as usize && selection.end > note.source.from as usize)
            || (self.snapshot["seed"] == 0 && !explicit_zero_seed(paths, pid, bid, take, recovery)?)
        {
            return Err("stale_preview".into());
        }
        let list = words::scan(&block.text);
        let (prepared, mut current) = source(paths, pid, &book, block, take, &list)?;
        let index = words::selected(&list, &selection)?;
        let lexical = words::mark(&block.text, &prepared, index, selection.vowel)?;
        current["engine_text"] = json!(single_phrase(&lexical)?);
        current["lexical"] = json!(lexical);
        current["selection"] = json!(selection);
        current["rev"] = json!(self.revision);
        current["method"] = json!("supertonic");
        current["build"] = self.plans.1.build(paths, &book, block)?;
        if current != self.snapshot || app::project_revision_at(&dir)? != self.revision {
            return Err("stale_preview".into());
        }
        self.guard()?;
        Ok(book)
    }

    fn current(&self) -> Result<project::SpeechProject, String> {
        storage::with_snapshot_lock(&self.paths.workspace, &self.pid, false, |recovery| self.checked(recovery))
            .map_err(|_| "stale_preview".into())
    }

    fn run(&self) -> Result<Value, String> {
        self.guard()?;
        self.update(|a| if a.phase == Phase::Queued { a.phase = Phase::Running })?;
        let book = self.current()?;
        let block = book.blocks().find(|b| b.id == self.bid).ok_or("stale_preview")?;
        let params: tts_host::Params = serde_json::from_value(self.snapshot["params"].clone()).map_err(|_| "invalid_source")?;
        let wire = self.snapshot["engine_text"].as_str().ok_or("missing_contract")?;
        let voice = self.snapshot["voice"].as_str().ok_or("missing_contract")?;
        let zh = self.snapshot["method"] == mandarin::METHOD;
        let lang = if zh { "zh" } else { "ru" };
        let reference;
        let piece;
        let (ref_wav, ref_text) = if zh {
            let dir = &self.paths.voices_dir;
            let generation = crate::voices::VoiceGeneration::read(dir, voice)?.ok_or("stale_preview")?;
            let expected = &self.snapshot["reference"];
            if expected["generation"] != generation.signature() { return Err("stale_preview".into()); }
            reference = generation.render(dir, voice, expected["limit"].as_f64().ok_or("missing_contract")?,
                block.active.ok_or("missing_source")?)?;
            piece = reference.piece();
            if expected["revision"] != reference.piece_revision() || expected["text"] != json!(piece.1) {
                return Err("stale_preview".into());
            }
            reference.verify(voice)?;
            (Some(piece.0.as_path()), piece.1.as_deref())
        } else { (None, None) };
        let request = tts_host::Request {
            text: wire, lang, preset: (!zh).then_some(voice), instruct: None, ref_wav, ref_text,
            params: &params, recommended: &params, fresh_seed: params.seed, live: None, pace: tts_host::pace_of(params.speed),
        };
        let mut result = self.plans.1.synth(&self.paths, &self.pid, &book, block, &request, &|| self.current().map(drop))?;
        self.guard()?;
        let samples = jobs::stress_pcm(&mut result, params.seed)?;
        let duration = samples.len() as f64 / jobs::SR as f64;
        let (fit_lead, fit_over) = jobs::kept_fit(&book, block, duration);
        let encoded = self.plans.1.encode(&samples, &|| self.guard()).map_err(|_| "encoding_failed")?;
        self.guard()?;
        let mut take = project::Take {
            text: block.text.clone(), spoken_text: Some(if zh { block.text.clone() } else { wire.into() }), spoken_lang: Some(lang.into()),
            source: "stress".into(), voice: voice.into(), direction: block.direction.clone(),
            engine: self.snapshot["model"].as_str().ok_or("missing_contract")?.into(),
            key: self.snapshot["key"].as_str().ok_or("missing_contract")?.into(),
            seed: result.seed, temperature: result.temperature, synth_secs: result.seconds,
            top_k: params.top_k, top_p: params.top_p, max_tokens: params.max_tokens,
            created: project::now(), duration, fit_lead, fit_over,
            fit_stretch: 1.0, native_speed: 1.0,
            origin: Some(project::TakeOrigin::Rendered {
                app_version: env!("CARGO_PKG_VERSION").into(), engine: book.engine_of(block).into(),
                model: self.snapshot["model"].as_str().ok_or("missing_contract")?.into(),
                weights: project::WeightOrigin::Unknown, manifest_revisions: Vec::new(),
                voice: if zh {
                    let source = block.takes.iter().find(|t| Some(t.n) == block.active).ok_or("missing_source")?;
                    let Some(project::TakeOrigin::Rendered { voice, .. }) = &source.origin else { return Err("missing_contract".into()) };
                    voice.clone()
                } else {
                    project::VoiceOrigin::Preset { id: format!("blake3:{}", blake3::hash(voice.as_bytes()).to_hex()) }
                }, language: Some(lang.into()),
                direction_digest: None, engine_speed: Some(params.speed), rates: vec![1.0],
                rate_chars: vec![wire.chars().count()], fit_stretch: 1.0,
            }),
            ..Default::default()
        };
        take.qc = Some(jobs::stress_qc(&book, block, &take, encoded.decoded.clone())?);
        encoded.verify_decoded(|| Ok(())).map_err(|_| "invalid_candidate")?;
        let audio = std::fs::read(encoded.path()).map_err(|_| "encoding_failed")?;
        encoded.verify_encoded(|| Ok(())).map_err(|_| "invalid_candidate")?;
        take.bytes = audio.len() as u64;
        let digest = blake3::hash(&audio);
        let candidate = Arc::new(Candidate { engine_text: wire.into(), take, params, audio, digest });
        storage::with_snapshot_lock(&self.paths.workspace, &self.pid, false, |recovery| {
            self.checked(recovery).map_err(|_| "stale_preview")?;
            self.update(|attempt| {
                if attempt.phase != Phase::Running || Instant::now() >= self.expires {
                    return Err("stale_preview".to_string());
                }
                queue::current().ok_or("missing_contract")?.commit_preview(|| {
                    attempt.candidate = Some(candidate);
                    attempt.phase = Phase::Ready;
                })
            })?
        })?;
        Ok(Value::Null)
    }

    fn adopt(&self, candidate: &Candidate) -> Result<u32, String> {
        let workspace = &self.paths.workspace;
        let pid = &self.pid;
        storage::with_write_snapshot(workspace, pid, |recovery| {
            app::with_exact_project_revision(self.revision, || {
                let mut book = self.checked(recovery).map_err(|_| "stale_preview")?;
                let block = book.block_mut(&self.bid).ok_or("missing_block")?;
                if block.pinned.is_some() { return Err("protected_block".into()); }
                if blake3::hash(&candidate.audio) != candidate.digest { return Err("invalid_candidate".into()); }
                let mut take = candidate.take.clone();
                let n = block.takes.iter().map(|t| t.n).max().ok_or("missing_source")?
                    .checked_add(1).ok_or("take_overflow")?;
                take.n = n;
                take.file = format!("{}-{n}.flac", block.id);
                let dir = jobs::takes_dir(&self.paths, pid);
                let path = dir.join(&take.file);
                if block.review == "approved" {
                    block.approved_take = project::approved_number(block);
                    if block.approved_take.is_none() { return Err("protected_block".into()); }
                }
                let receipt = if self.snapshot["method"] == mandarin::METHOD {
                    Some(pinyin_receipt::Receipt::new(&self.snapshot, &take, candidate.digest)?)
                } else { None };
                block.takes.push(take);
                block.active = Some(n);
                super::super::validate(&book)?;
                let mut staged = tempfile::NamedTempFile::new_in(&dir).map_err(|e| e.to_string())?;
                staged.write_all(&candidate.audio).map_err(|e| e.to_string())?;
                staged.as_file().sync_all().map_err(|e| e.to_string())?;
                let staged = staged.into_temp_path();
                if std::fs::read(&staged).map_err(|e| e.to_string())? != candidate.audio {
                    return Err("invalid_candidate".into());
                }
                self.guard()?;
                staged.persist_noclobber(&path).map_err(|e| e.to_string())?;
                let saved = match receipt {
                    Some(receipt) => storage::save_receipt(workspace, pid, &book, recovery, receipt),
                    None => storage::save_snapshot(workspace, pid, &book, recovery, storage::Media::None),
                };
                if let Err(error) = saved {
                    if std::fs::read(&path).map_err(|e| e.to_string())? == candidate.audio {
                        std::fs::remove_file(&path).map_err(|e| format!("{error}: {e}"))?;
                    }
                    return Err(error);
                }
                Ok(n)
            })
        })
    }

    async fn submit(self: Arc<Self>, jobs: JobQueue, work: queue::JobFn) -> Result<Value, String> {
        let input = self.clone();
        let checked = tokio::task::spawn_blocking(move || input.current().map(drop)).await;
        if !matches!(checked, Ok(Ok(()))) || self.guard().is_err() {
            return self.update(|a| {
                a.phase = if a.phase == Phase::Cancelling { Phase::Cancelled } else { Phase::Stale };
                a.submitted = None;
                a.reply()
            });
        }
        let (id, result) = match jobs.enqueue_awaitable(JobMeta::audition(&self.pid, self.token), work).await {
            Ok(pair) => pair,
            Err(error) => {
                let reason = match error {
                    queue::EnqueueError::Conflict { .. } => "audition_busy",
                    queue::EnqueueError::Store(_) => "queue_unavailable",
                };
                self.update(|a| {
                    a.phase = if a.phase == Phase::Cancelling { Phase::Cancelled } else { Phase::Failed };
                    a.reason = Some(reason);
                    a.submitted = None;
                })?;
                return Err(reason.into());
            }
        };
        let (cancel, reply) = self.update(|a| {
            a.id = Some(id.clone());
            a.submitted = None;
            (a.phase == Phase::Cancelling, a.reply())
        })?;
        tokio::spawn(async move {
            if cancel { cancel_job(&jobs, &id, self.token).await; }
            tokio::pin!(result);
            let outcome = tokio::select! {
                finished = &mut result => finished,
                _ = tokio::time::sleep_until(self.expires.into()) => {
                    cancel_job(&jobs, &id, self.token).await;
                    result.await
                }
            };
            if let Err(error) = self.update(|a| {
                if !matches!(a.phase, Phase::Running | Phase::Queued | Phase::Cancelling) { return; }
                if a.phase == Phase::Cancelling {
                    a.phase = Phase::Cancelled;
                } else if Instant::now() >= self.expires || matches!(&outcome, Ok(Err(e)) if e == "stale_preview") {
                    a.phase = Phase::Stale;
                } else if matches!(&outcome, Ok(Err(e)) if e == queue::CANCELLED) {
                    a.phase = Phase::Cancelled;
                } else {
                    a.phase = Phase::Failed;
                    a.reason = Some(match &outcome {
                        Ok(Err(e)) if e == "encoding_failed" => "encoding_failed",
                        Ok(Err(e)) if e == "invalid_candidate" => "invalid_candidate",
                        _ => "unavailable",
                    });
                }
            }) {
                tracing::error!("stress completion: {error}");
            }
        });
        Ok(reply)
    }
}

async fn cancel_job(jobs: &JobQueue, id: &str, token: Uuid) {
    if let Err(error) = jobs.cancel_audition(id, token).await {
        tracing::debug!(?error, "stress job no longer cancellable");
    }
}

pub(crate) async fn stress_action(
    State(state): State<AppState>, Path((pid, bid)): Path<(String, String)>,
    Extension(Expected(rev)): Extension<Expected>, Extension(plans): Extension<Plans>,
    route: axum::extract::MatchedPath, headers: HeaderMap, body: Body,
) -> Response {
    let window = app::current_actor();
    if window != "window:main" || app::agent::by_agent(&headers) {
        return refuse(StatusCode::FORBIDDEN, "acting_window_only", "window");
    }
    let Some(revision) = rev else {
        return refuse(StatusCode::BAD_REQUEST, "invalid_revision", "revision");
    };
    let bytes = match body {
        Ok(bytes) => bytes,
        Err(error) => return refuse(error.status(), "bad_request", "body"),
    };
    let Ok(Token { preview_token: token }) = serde_json::from_slice(&bytes) else {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", "body");
    };
    let operation = route.as_str().rsplit('/').next().expect("matched route");
    let Ok(token) = Uuid::parse_str(&token) else {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", "token");
    };
    match action(api::paths(&state), state.jobs.clone(), plans, &window, pid, bid, revision, token, operation).await {
        Ok(response) => response,
        Err(reason) => refuse(StatusCode::CONFLICT, reason, "audition"),
    }
}

pub(super) async fn action(
    paths: jobs::SpeechPaths, queue: JobQueue, plans: Plans, window: &str,
    pid: String, bid: String, revision: u64, token: Uuid, operation: &str,
) -> Result<Response, &'static str> {
    let mut cancel = None;
    let mut adopt = None;
    let mut inspect = false;
    let mut pending = None;
    let input = {
        let mut entries = plans.0.lock().map_err(|_| "plans_unavailable")?;
        let busy = entries.iter().any(|p| p.token != token && p.snapshot["pid"] == pid && p.attempt.busy());
        let plan = entries.iter_mut().find(|p| p.token == token && p.window == window
            && p.snapshot["workspace"] == json!(paths.workspace) && p.snapshot["root"] == json!(paths.repo_root)
            && p.snapshot["models"] == json!(paths.models_root) && p.snapshot["rev"] == revision
            && p.snapshot["pid"] == pid && p.snapshot["bid"] == bid && p.expires > Instant::now())
            .ok_or("stale_preview")?;
        let a = &mut plan.attempt;
        match operation {
            "render" if a.fresh() => {
                if busy { return Err("audition_busy"); }
                if plan.snapshot["build"].is_null() {
                    return Ok((StatusCode::UNPROCESSABLE_ENTITY,
                        Json(json!({"job_id":null,"reason":"missing_release"}))).into_response());
                }
                a.phase = Phase::Queued;
                a.submitted = Some(tokio::sync::watch::channel(()).0);
            }
            "render" | "status" if a.submitted.is_some() => {
                pending = a.submitted.as_ref().map(|tx| tx.subscribe());
            }
            "render" | "status" | "audio" if a.phase == Phase::Ready => inspect = true,
            "render" | "status" => return Ok(Json(a.reply()).into_response()),
            "cancel" => {
                match a.phase {
                    Phase::Fresh | Phase::Ready => {
                        a.phase = Phase::Cancelled;
                        a.candidate = None;
                    }
                    Phase::Queued | Phase::Running | Phase::Cancelling => {
                        a.phase = Phase::Cancelling;
                        cancel = a.id.clone();
                    }
                    Phase::Adopting => return Err("audition_busy"),
                    _ => {}
                }
                if cancel.is_none() { return Ok(Json(a.reply()).into_response()); }
            }
            "adopt" if a.phase == Phase::Adopted => return Ok(Json(a.reply()).into_response()),
            "adopt" if a.phase == Phase::Ready => {
                if busy { return Err("audition_busy"); }
                adopt = Some(a.candidate.clone().ok_or("not_ready")?);
                a.phase = Phase::Adopting;
            }
            _ => return Err("not_ready"),
        }
        Arc::new(Input { paths, pid, bid, revision, token, snapshot: plan.snapshot.clone(),
            expires: plan.expires, plans: plans.clone() })
    };
    if let Some(mut pending) = pending {
        // The submitter drops its sender under the same lock that records the queue id.
        if pending.changed().await.is_ok() { return Err("queue_unavailable"); }
        return input.update(|a| Json(a.reply()).into_response()).map_err(|_| "plans_unavailable");
    }
    if inspect {
        let wants_audio = operation == "audio";
        return tokio::task::spawn_blocking(app::carry(move || {
            let current = input.current();
            input.update(|a| {
                if current.is_err() && a.phase == Phase::Ready {
                    a.phase = Phase::Stale;
                    a.candidate = None;
                }
                if !wants_audio { return Ok(Json(a.reply()).into_response()); }
                if a.phase != Phase::Ready { return Err("not_ready"); }
                let audio = &a.candidate.as_ref().ok_or("not_ready")?.audio;
                Ok(([("content-type", "audio/flac"), ("cache-control", "private, no-store")], audio.clone()).into_response())
            }).map_err(|_| "plans_unavailable")?
        })).await.map_err(|_| "plans_unavailable")?;
    }
    if let Some(id) = cancel {
        cancel_job(&queue, &id, token).await;
        return input.update(|a| Json(a.reply()).into_response()).map_err(|_| "plans_unavailable");
    }
    if let Some(candidate) = adopt {
        return tokio::task::spawn_blocking(app::carry(move || {
            let saved = input.adopt(&candidate);
            input.update(|a| match saved {
                Ok(n) => {
                    a.phase = Phase::Adopted;
                    a.adopted = Some(n);
                    a.candidate = None;
                    Ok(Json(a.reply()).into_response())
                }
                Err(error) if error == "stale_preview" => {
                    a.phase = Phase::Stale;
                    a.candidate = None;
                    Err("stale_preview")
                }
                Err(error) => {
                    tracing::warn!("stress adoption failed: {error}");
                    a.phase = Phase::Ready;
                    Err("save_failed")
                }
            }).map_err(|_| "plans_unavailable")?
        })).await.map_err(|_| "save_failed")?;
    }
    // Submission outlives the HTTP waiter; only the owner token can recover the candidate.
    let worker = input.clone();
    let work = app::carry_job(move |_| worker.run().map_err(|e| match e.as_str() {
        "stale_preview" | "encoding_failed" | "invalid_candidate" | queue::CANCELLED => e,
        _ if e.starts_with(queue::ENGINE_STUCK) => queue::ENGINE_STUCK.into(),
        _ => "unavailable".into(),
    }));
    match tokio::spawn(input.submit(queue, Box::new(work))).await {
        Ok(Ok(reply)) => Ok(Json(reply).into_response()),
        Ok(Err(e)) if e == "audition_busy" => Err("audition_busy"),
        _ => Err("queue_unavailable"),
    }
}
