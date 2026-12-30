use super::*;
use crate::app::{check_requirements, Readiness, SynthesisPlan};
use crate::engines::models;
use crate::performance::{scenes::Row, types as pt};
use crate::speech::acting::language::Preview;
use crate::speech::preparation::reading_map::MappedReading;
use crate::speech::acting_api::capture::Access;
use crate::performance::compile;
use axum::http::HeaderMap;
use crate::jobs::{JobMeta, ProgressFn};

mod replay_dictionary;
pub(in crate::speech) mod delivery;
pub(in crate::speech) mod pair {
    include!("acting/pair.rs");
    include!("acting/private.rs");

    impl Attempt {
        pub(super) fn render_line(&self, book: &SpeechProject, block: &Block) -> Result<(Vec<f32>, Take), String> {
            let input = &self.inputs;
            let scope = Scope {
                ids: Some(vec![block.id.clone()]), force: true, seed: Some(input.seed),
                selection: Some(input.selection.clone()), ..Default::default()
            };
            with_dispatch(&input.paths, &input.snapshot.project_id, Some(&scope), || self.render(book, block))
        }

        pub(super) fn checked_line(
            &self, book: &SpeechProject, block: &Block, take: &mut Take, samples: &[f32],
            insertions: &[[u32; 2]],
        ) -> Result<TemporaryFlac, String> {
            let audio = self.check_with_insertions(book, block, take, samples, insertions)?;
            let qc = take.qc.as_ref().ok_or("line_mismatch")?;
            if !qc.passed || qc.wer != 0.0 || qc.words != qc.timed.len() || take.cut.is_some() {
                return Err("line_mismatch".into());
            }
            Ok(audio)
        }
    }
}
pub(in crate::speech) mod line;
pub(in crate::speech) mod target_rhythm;
mod attestation;
#[cfg(test)]
mod tests;
mod source;
#[cfg(test)]
mod source_tests;
#[cfg(test)]
mod plan_tests;

pub(in crate::speech) enum Product {
    Single(Value),
    Pair(pair::Record),
}

type Work = Box<dyn FnOnce(ProgressFn) -> Result<Product, String> + Send>;

pub(in crate::speech) struct Ticket {
    actor: String,
    job: Option<(JobMeta, Work)>,
}

impl Ticket {
    pub(in crate::speech) fn spend_private(&mut self) -> Result<(JobMeta, Work), String> {
        if self.actor != crate::app::current_actor() {
            return Err("acting_forbidden".into());
        }
        self.job.take().ok_or_else(|| "candidate already spent".into())
    }

    pub(in crate::speech) fn spend(&mut self) -> Result<(JobMeta, crate::jobs::JobFn), String> {
        let (meta, work) = self.spend_private()?;
        Ok((meta, Box::new(move |progress| match work(progress)? {
            Product::Single(value) => Ok(value),
            Product::Pair(_) => Err("private result required".into()),
        })))
    }
}

struct Attempt {
    session_line: Option<pt::PerformanceSample>,
    inputs: Inputs,
    plan: pt::PerformancePlan,
    keys: compile::Keys,
    rows: Vec<Row>,
    state: crate::AppState,
    headers: HeaderMap,
    access: Access,
    recognition: crate::app::recognition::CheckModel,
}

impl Inputs {
    pub(in crate::speech) fn ticket(
        self, state: crate::AppState, headers: HeaderMap, access: Access,
        plan: pt::PerformancePlan, rows: Vec<Row>, keys: compile::Keys, accepted_losses: &[String],
    ) -> Result<Ticket, String> {
        let paths = crate::speech::api::paths(&state);
        let snapshot = &self.snapshot;
        let paired = pair::mode(&self.candidate)?;
        if access.target() != (snapshot.project_id.as_str(), snapshot.block_id.as_str())
            || plan.losses != accepted_losses
            || plan.route != pt::Route::TtsStyle || plan.conversion.is_some()
            || paired && (self.candidate.rate.is_none() == plan.commands.is_empty())
            || delivery::Applied::decode(&plan).is_err()
        {
            return Err("unconfirmed or unsupported candidate".into());
        }
        access.check_block(&state, &headers, None)?;
        self.check_plan(&paths, &plan, &rows).map_err(|e| format!("{e:?}"))?;
        let actual = compile::keys(&plan, &self.render_base, Some(&compile::Applied {
            artifacts: self.artifacts.iter().map(|(k,v)| (k.as_str(), v.as_str())).collect(),
            audio: BTreeMap::new(), seed: Some(self.seed),
            fit_multiplier: self.candidate.rate.filter(|r| *r != 1.0),
        })).map_err(|e| format!("{e:?}"))?;
        if keys != actual { return Err("stale candidate keys".into()); }
        let recognition = crate::app::recognition::CheckModel::selected(&paths.repo_root, &paths.models_root)?;
        recognition.supports(&snapshot.language_plan.speech_lang.effective, true)?;
        let meta = JobMeta::probe(Some(&snapshot.project_id));
        let attempt = Attempt { session_line: None, inputs: self, state, headers, access, plan, rows, keys, recognition };
        attempt.current()?;
        Ok(Ticket {
            actor: crate::app::current_actor(),
            job: Some((meta, Box::new(move |_| {
                if paired { Ok(Product::Pair(attempt.run_pair())) }
                else { attempt.run().map(Product::Single) }
            }))),
        })
    }
}

impl Attempt {
    fn guard(&self) -> Result<(), String> {
        crate::jobs::check_cancelled()?;
        self.access.verify(&self.state, &self.headers)?;
        let paths = &self.inputs.paths;
        if crate::app::project_revision_at(&paths.workspace.join(&self.inputs.snapshot.project_id))?
            != self.inputs.snapshot.revision
        {
            return Err(crate::app::PROJECT_CHANGED.into());
        }
        Ok(())
    }

    fn current(&self) -> Result<SpeechProject, String> {
        self.guard()?;
        self.access.check_block(&self.state, &self.headers, None)?;
        let paths = &self.inputs.paths;
        let snapshot = &self.inputs.snapshot;
        let book = read_book(paths, &snapshot.project_id, snapshot.revision)?;
        self.inputs.verify_book(paths, &book, &self.rows)?;
        self.recognition.verify(&paths.repo_root, &paths.models_root, true)?;
        let doc = book.performance.as_ref().ok_or("missing performance")?;
        if doc.plans.iter().flatten().any(|p| p.id == self.plan.id) {
            return Err("candidate plan already recorded".into());
        }
        let block = book.blocks().find(|b| b.id == snapshot.block_id).ok_or("missing block")?;
        if !crate::engines::vad::installed(&paths.models_root) {
            return Err("missing candidate VAD".into());
        }
        if book.settings.qc.similarity && book.voice_of(block).is_some_and(|v| preset_of(&self.inputs.engine, Some(&v)).is_none())
            && !dub_faces::wespeaker_path(&paths.models_root).is_file()
        {
            return Err("missing speaker model".into());
        }
        let context = context(&book, block, &self.rows)?;
        self.plan.check_current_binding(context.binding).map_err(|e| format!("{e:?}"))?;
        if let Some(sample) = &self.session_line {
            let id = uuid::Uuid::parse_str(&sample.id).map_err(|_| "line_mismatch")?;
            self.state.acting_leases.captures.with_confirmed(&self.state, &self.headers, &self.access, id, |live| {
                if live != sample || live.storage != pt::Storage::Session || !live.consent
                    || live.purpose != pt::Purpose::Line || self.plan.route != pt::Route::TtsLine
                {
                    return Err("line_mismatch".into());
                }
                self.plan.check(Some(live)).map_err(|_| "line_mismatch".to_owned())
            })?;
            self.guard()?;
            return Ok(book);
        }
        let sample = self.plan.sample.as_ref().map(|reference| {
            doc.samples.iter().flatten().find(|s| s.id == reference.id && s.purpose == reference.purpose
                && s.consent && match self.plan.route {
                    pt::Route::TtsLine => s.storage == pt::Storage::Project && s.purpose == pt::Purpose::Line
                        && context.binding.sample.as_ref() == Some(reference),
                    _ => context.style == Some(&format!("{}@{}", s.id, s.rev)),
                })
                .ok_or("missing performance sample")
        }).transpose()?;
        self.plan.check(sample).map_err(|e| format!("{e:?}"))?;
        if let Some(sample) = sample.filter(|s| s.storage == pt::Storage::Project) {
            crate::speech::acting::raw_take::Reader {
                state: &self.state, headers: &self.headers, access: &self.access,
                cancelled: &crate::jobs::cancelled,
            }.private(sample)?;
        }
        self.guard()?;
        Ok(book)
    }
}

fn hash(value: &impl serde::Serialize) -> Result<String, String> {
    serde_json::to_string(value).map(|s| pt::digest(&s)).map_err(|e| e.to_string())
}

pub(in crate::speech) fn read_book(paths: &SpeechPaths, pid: &str, expected: u64) -> Result<SpeechProject, String> {
    use crate::speech::storage;
    storage::with_snapshot_lock(&paths.workspace, pid, false, |snapshot| {
        if crate::app::project_revision_at(&paths.workspace.join(pid))? != expected {
            return Err("stale project".into());
        }
        storage::load_snapshot(&paths.workspace, pid, snapshot)
    })
}

pub(in crate::speech) fn batch_seed(book: &SpeechProject, block: &Block) -> Result<u64, String> {
    seed(block, &book.checked_params(block)?, last_attempt(block, 1)?, None)
}

fn seed(block: &Block, params: &tts_host::Params, turn: u32, requested: Option<&str>) -> Result<u64, String> {
    if let Some(crate::engines::profiles::Parameter::Integer(value)) =
        params.model_profile.as_ref().and_then(|p| p.request.get("seed"))
    {
        if requested.is_some_and(|s| s != value.to_string()) { return Err("profile seed conflict".into()); }
        return Ok(*value);
    }
    let n = match requested {
        Some(value) => value.parse::<u64>().map_err(|e| e.to_string())?,
        None if params.seed_mode == "random" => seed_for(&block.id, turn) % tts_host::SEED_RANGE,
        None => take_params(params.clone(), turn).seed,
    };
    if n >= tts_host::SEED_RANGE || requested.is_some_and(|s| s != n.to_string()) {
        return Err("invalid seed".into());
    }
    Ok(n)
}

pub(in crate::speech) fn artifacts(paths: &SpeechPaths, engine: &str, preset: bool) -> Result<BTreeMap<String, String>, String> {
    use crate::engines::qwen_tts;
    let root = &paths.models_root;
    let mut files = Vec::new();
    match engine {
        models::DRAMA_TTS => {
            if !models::drama_installed(root) { return Err("missing drama weights".into()); }
            files.push(models::drama_dll(root));
            let dir = root.join(engine);
            for name in ["codec.safetensors", "drama.json", "globals.safetensors", "tokenizer.json", "tower.safetensors"] {
                files.push(dir.join(name));
            }
            files.extend((0..40).map(|i| dir.join(format!("layer{i:02}.safetensors"))));
        }
        crate::engines::supertonic::ENGINE => {
            let dir = crate::engines::supertonic::dir(root);
            for file in ["duration_predictor.onnx", "text_encoder.onnx", "vector_estimator.onnx",
                "vocoder.onnx", "tts.json", "unicode_indexer.json"]
            {
                files.push(dir.join("onnx").join(file));
            }
            files.extend(crate::engines::supertonic::VOICES.iter()
                .map(|voice| dir.join("voice_styles").join(format!("{voice}.json"))));
        }
        "higgs" => files.push(crate::engines::acpp::higgs_gguf(root)),
        crate::engines::audio8::ENGINE => files.push(crate::engines::audio8::resolved(&paths.repo_root, root)?),
        qwen_tts::ENGINE | qwen_tts::ENGINE_STRESS => {
            let quant = models::qwen_quant(root);
            files.push(qwen_tts::talker(root, &quant, !preset).ok_or("missing qwen talker")?);
            files.push(qwen_tts::dir(root).join(qwen_tts::CODEC));
            if engine == qwen_tts::ENGINE_STRESS {
                files.push(qwen_tts::dir(root).join(qwen_tts::STRESS_LORA));
            }
        }
        _ => {}
    }
    let mut versions = BTreeMap::new();
    for path in files {
        let digest = crate::setup::sha256_file(&path, &|| false).map_err(|e| e.to_string())?
            .ok_or("missing weight digest")?;
        let name = path.file_name().and_then(|s| s.to_str()).ok_or("invalid weight")?;
        versions.insert(name.to_owned(), digest);
    }
    Ok(versions)
}

fn neighbors(book: &SpeechProject, block: &Block, rows: &[Row]) -> Result<String, String> {
    let chapter = book.chapters.iter().find(|c| c.blocks.iter().any(|b| b.id == block.id))
        .ok_or("missing chapter")?;
    let index = chapter.blocks.iter().position(|b| b.id == block.id).ok_or("missing block")?;
    let before = chapter.blocks[..index].iter().rev().find(|b| !b.hidden);
    let after = chapter.blocks[index + 1..].iter().find(|b| !b.hidden);
    let mut context = Vec::new();
    for line in [before, Some(block), after].into_iter().flatten() {
        let row = rows.iter().find(|r| r.block == line.id);
        context.push((line, row.map(|r| (&r.role, &r.scene, &r.mood, &r.style, &r.reading, &r.language,
            r.conflict, &r.tempo, &r.locks, &r.focus))));
    }
    hash(&(&chapter.id, index, context))
}

pub(in crate::speech) struct Context<'a> {
    pub role: &'a pt::CharacterProfile,
    scene: Option<&'a String>,
    pub mood: Option<&'a String>,
    pub style: Option<&'a String>,
    language: &'a pt::LanguagePlan,
    reading: &'a pt::Reading,
    pub binding: &'a pt::BlockBinding,
}

pub(in crate::speech) fn context<'a>(book: &'a SpeechProject, block: &Block, rows: &'a [Row]) -> Result<Context<'a>, String> {
    let doc = book.performance.as_ref().ok_or("missing performance")?;
    let role = doc.characters.iter().flatten().find(|r| r.speaker == block.speaker).ok_or("missing role")?;
    let binding = doc.bindings.iter().flatten().find(|b| b.block_id == block.id).ok_or("missing binding")?;
    let language = binding.language_plan.as_ref().ok_or("missing language")?;
    language.check_block_language(&book.settings.lang, role.speech_lang.as_deref(), &block.lang)?;
    let reading = binding.reading.as_ref().ok_or("missing reading")?;
    let chapter = book.chapters.iter().find(|c| c.blocks.iter().any(|b| b.id == block.id)).ok_or("missing chapter")?;
    let index = |id: &str| chapter.blocks.iter().position(|b| b.id == id);
    let at = index(&block.id).ok_or("missing block")?;
    let scene = doc.scenes.iter().flatten().find(|s| s.chapter == chapter.id
        && index(&s.first_block).is_some_and(|first| first <= at)
        && index(&s.last_block).is_some_and(|last| last >= at)).map(|s| &s.id);
    let mut matches = rows.iter().filter(|r| r.block == block.id);
    let row = matches.next();
    if matches.next().is_some() || row.map(|r| &r.scene) != scene
        || row.is_some_and(|r| r.conflict || r.chapter != chapter.id || r.role != role.id
            || &r.language != language || &r.reading != reading)
    {
        return Err("stale scene".into());
    }
    let mood = row.and_then(|r| r.mood.as_ref());
    let style = match binding.mode {
        pt::Mode::Off => None,
        _ => binding.style_rev.as_ref().or_else(|| mood.and_then(|id| role.moods.get(id)))
            .or(role.default_style_rev.as_ref()),
    };
    Ok(Context { role, scene, mood, style, language, reading, binding })
}

pub(in crate::speech) struct Inputs {
    pub render_base: String,
    pub snapshot: pt::JobSnapshot,
    pub engine: String,
    pub adapter_version: String,
    pub voice_id: String,
    pub voice_kind: pt::VoiceKind,
    pub policy: Option<pt::ReferencePolicy>,
    pub seed: u64,
    pub artifacts: BTreeMap<String, String>,
    reference: source::Reference,
    paths: SpeechPaths,
    document: String,
    candidate: pt::Candidate,
    model: JobSnapshot,
    selection: std::sync::Arc<QueuedSelection>,
    modes: Vec<SynthesisPlan>,
    limit: f64,
    mapped: MappedReading,
    identity: String,
}

impl Inputs {
    pub fn piece(&self) -> Option<&source::Piece> { self.reference.piece.as_ref() }

    pub fn mapped(&self) -> &MappedReading { &self.mapped }

    pub fn capture(
        paths: &SpeechPaths, pid: &str, id: &str, candidate: &pt::Candidate,
        preview: Preview, rows: &[Row],
    ) -> Result<Self, String> {
        let revision = candidate.expected_revision;
        let book = read_book(paths, pid, revision)?;
        Self::capture_book(paths, pid, id, candidate, preview, rows, &book)
    }

    pub(in crate::speech) fn preview(
        paths: &SpeechPaths, pid: &str, id: &str, candidate: &pt::Candidate,
        preview: Preview, rows: &[Row], book: &SpeechProject,
    ) -> Result<Self, String> {
        let block = book.blocks().find(|b| b.id == id).ok_or("missing block")?;
        // SOURCE materializes every non-preset piece in a private temporary directory.
        if render_preset(book, block).is_none() || block.match_previous.is_some() || candidate.match_previous.is_some() {
            return Err("reference requires file preparation".into());
        }
        Self::capture_book(paths, pid, id, candidate, preview, rows, book)
    }

    fn capture_book(
        paths: &SpeechPaths, pid: &str, id: &str, candidate: &pt::Candidate,
        preview: Preview, rows: &[Row], book: &SpeechProject,
    ) -> Result<Self, String> {
        let revision = candidate.expected_revision;
        let block = book.blocks().find(|b| b.id == id && !b.hidden).ok_or("missing block")?;
        let context = context(&book, block, rows)?;
        let binding = context.binding;
        let language = context.language;
        let reading = &preview.reading;
        let mapped = &preview.mapped;
        if binding.reading.as_ref() != Some(reading) || !reading.approved
            || reading.original.id != id || reading.original.digest != pt::digest(&block.text)
            || reading.selected.digest != pt::digest(&mapped.source)
            || reading.prepared_digest != pt::digest(&mapped.engine_text)
        {
            return Err("stale reading or role".into());
        }
        let engine = book.engine_of(block);
        let manifest = crate::engines::get(engine).ok_or("unknown engine")?;
        if crate::engines::is_cloud(engine) { return Err("local performance required".into()); }
        let preset = render_preset(&book, block);
        let voice_id = preset.clone().or_else(|| book.voice_of(block)).ok_or("missing voice")?;
        if candidate.voice.as_ref().is_some_and(|v| v != &voice_id)
            || candidate.match_previous.is_some() && (candidate.voice.is_some() || candidate.rate.is_some())
            || candidate.rate.is_some_and(|rate| !(0.7..=1.3).contains(&rate))
        {
            return Err("incompatible candidate".into());
        }
        let voice_kind = if preset.is_some() { pt::VoiceKind::Preset } else { pt::VoiceKind::Clone };
        let params = book.checked_params(block)?;
        let turn = last_attempt(block, 1)?;
        // Reassembling a preview must not draw another seed for this intent.
        let draw = (candidate.performance.variant == "pair" && params.seed_mode == "random"
            && params.model_profile.as_ref().is_none_or(|profile| !profile.request.contains_key("seed")))
            .then(|| {
                let digest = blake3::hash(candidate.request_id.as_bytes());
                let bytes = digest.as_bytes()[..8].try_into().expect("eight seed bytes");
                (u64::from_le_bytes(bytes) % tts_host::SEED_RANGE).to_string()
            });
        let seed = seed(block, &params, turn, candidate.performance.seed.as_deref().or(draw.as_deref()))?;
        let blocks = [(0, block)];
        let selection = QueuedSelection::capture_scope(paths, &book, &blocks, &[])?;
        if let Some((_, error)) = engines_not_ready(paths, &book, &blocks, Some(&selection)) {
            return Err(error);
        }
        if let Some(error) = incompatible_preset(&book, &blocks) { return Err(error); }
        let modes = check_requirements(&paths.repo_root, &paths.models_root,
            &mode_keys(paths, &book, &blocks), Readiness::Ready).map_err(|(_, e)| e)?;
        let captured = JobSnapshot::capture(paths, &book, block, &mut VoxInputs::default());
        selection.check_attempt(paths, &book, block, &captured)?;
        let model = captured?.ok_or("missing engine snapshot")?;
        let adapter_version = model.tag();
        let mut versions = if let Some(profile) = &params.model_profile {
            let JobSnapshot::Host(host) = &model else { return Err("unsupported profile".into()) };
            BTreeMap::from([("profile".into(), host.prepare_profile(&paths.repo_root, profile)?)])
        } else {
            artifacts(paths, engine, preset.is_some())?
        };
        for mode in &modes { versions.insert(mode.key.clone(), hash(mode)?); }
        versions.insert(engine.into(), adapter_version.clone());
        let dictionary_hash = replay_dictionary::capture(paths, &book, block, mapped, reading, language)?;
        let requested = binding.reference_mode.unwrap_or(pt::Requested::Auto);
        let limit = reference_limit_for(paths, engine);
        if !limit.is_finite() || limit <= 0.0 { return Err("invalid reference limit".into()); }
        let mut reference = source::Reference::capture(paths, pid, &book, block, &voice_id,
            candidate.match_previous.as_ref(), rows, turn, limit, &adapter_version)?;
        let text = reference.piece.as_ref().and_then(|p| p.text.as_deref());
        if (manifest.ref_text_required || params.model_profile.is_some()) && voice_kind == pt::VoiceKind::Clone
            && text.is_none_or(|s| s.trim().is_empty())
        {
            return Err("missing required transcript".into());
        }
        let policy = reference.policy(engine, voice_kind, binding.reference_mode, language)?;
        let active = block.takes.iter().find(|t| Some(t.n) == block.active);
        let selected = pt::SelectionSnapshot {
            active: block.active, approved: block.approved_take, pinned: block.pinned,
            review: (!block.review.is_empty()).then(|| block.review.clone()),
            trim_hash: hash(&active.map(|t| t.cut))?, qc_hash: hash(&active.map(|t| &t.qc))?,
            cue_hash: hash(&(block.start, block.end, book.settings.timeline, block.cut_previous))?,
        };
        let document = hash(&book)?;
        let settings_hash = hash(&(&document, &params, &versions, &adapter_version, turn, seed,
            limit.to_bits(), &candidate.performance, candidate.rate, manifest.max_chars,
            &reference.transition, reference.piece.as_ref().map(|p| (&p.audio, &p.text))))?;
        let identity = block_identity(paths, &book, block)?;
        let original_key = identity.selected().to_owned();
        let neighbors_hash = neighbors(&book, block, rows)?;
        let proposed_key = hash(&(&original_key, &settings_hash, &neighbors_hash, &dictionary_hash,
            &mapped.map.version, &reference.fingerprint, &policy))?;
        let snapshot = pt::JobSnapshot {
            project_id: pid.into(), revision, block_id: id.into(), reading: reading.clone(),
            language_plan: language.clone(), dictionary_hash, settings_hash,
            voice_fingerprint: reference.fingerprint.clone(),
            references: reference.piece.iter().map(|p| p.audio.hash.clone()).collect(),
            selected, neighbors_hash, transition: reference.transition.clone(), reference_mode: requested,
            map_version: mapped.map.version.clone(), original_key, proposed_key,
        };
        let render_base = identity.into_render();
        let identity = hash(&(&render_base, &snapshot, engine, &adapter_version, &voice_id,
            voice_kind, &policy, seed, &versions))?;
        let result = Self {
            render_base, identity, snapshot, engine: engine.into(), adapter_version, voice_id, voice_kind, policy, seed,
            artifacts: versions, reference, paths: paths.clone(), document, candidate: candidate.clone(),
            model, selection: std::sync::Arc::new(selection), modes, limit, mapped: preview.mapped,
        };
        result.verify(paths, candidate, rows)?;
        Ok(result)
    }

    pub fn verify(&self, paths: &SpeechPaths, candidate: &pt::Candidate, rows: &[Row]) -> Result<(), String> {
        let snapshot = &self.snapshot;
        if paths.workspace != self.paths.workspace || paths.repo_root != self.paths.repo_root
            || paths.models_root != self.paths.models_root || paths.voices_dir != self.paths.voices_dir
            || candidate != &self.candidate
        {
            return Err("stale plan inputs".into());
        }
        let pid = &snapshot.project_id;
        let book = read_book(paths, pid, snapshot.revision)?;
        self.verify_book(paths, &book, rows)
    }

    fn verify_book(&self, paths: &SpeechPaths, book: &SpeechProject, rows: &[Row]) -> Result<(), String> {
        let snapshot = &self.snapshot;
        if self.identity != hash(&(&self.render_base, snapshot, &self.engine, &self.adapter_version,
            &self.voice_id, self.voice_kind, &self.policy, self.seed, &self.artifacts))?
        {
            return Err("modified candidate inputs".into());
        }
        let pid = &snapshot.project_id;
        let block = book.blocks().find(|b| b.id == snapshot.block_id).ok_or("missing block")?;
        if hash(&book)? != self.document || neighbors(&book, block, rows)? != snapshot.neighbors_hash
            || replay_dictionary::capture(paths, &book, block, &self.mapped, &snapshot.reading,
                &snapshot.language_plan)? != snapshot.dictionary_hash
        {
            return Err("stale performance".into());
        }
        let blocks = [(0, block)];
        self.selection.verify(paths, &book, &blocks)?;
        self.model.verify(&self.engine, render_preset(&book, block), &self.adapter_version)?;
        let params = book.checked_params(block)?;
        // Random draws belong to the plan, not to each verification.
        let fixed = self.seed.to_string();
        let requested = self.candidate.performance.seed.as_deref()
            .or_else(|| (params.seed_mode == "random").then_some(fixed.as_str()));
        if seed(block, &params, last_attempt(block, 1)?, requested)? != self.seed {
            return Err("stale seed".into());
        }
        if let Some(profile) = &params.model_profile {
            let JobSnapshot::Host(host) = &self.model else { return Err("unsupported profile".into()) };
            if self.artifacts.get("profile") != Some(&host.prepare_profile(&paths.repo_root, profile)?) {
                return Err("stale profile".into());
            }
        }
        let current = check_requirements(&paths.repo_root, &paths.models_root,
            &mode_keys(paths, &book, &blocks), Readiness::Ready).map_err(|(_, e)| e)?;
        if reference_limit_for(paths, &self.engine) != self.limit
            || current.len() != self.modes.len() || current.iter().zip(&self.modes).any(|(a,b)| !a.same_installation(b))
            || book.params_of(block).model_profile.is_none() && artifacts(paths, &self.engine, self.voice_kind == pt::VoiceKind::Preset)?
                .iter().any(|(key, value)| self.artifacts.get(key) != Some(value))
        {
            return Err("stale weights".into());
        }
        self.reference.verify(paths)?;
        if crate::app::project_revision_at(&paths.workspace.join(pid)).map_err(|e| e.to_string())? != snapshot.revision {
            return Err("stale revision".into());
        }
        Ok(())
    }

    pub fn check_plan(&self, paths: &SpeechPaths, plan: &pt::PerformancePlan, rows: &[Row]) -> Result<(), pt::Status> {
        self.candidate.check(plan)?;
        plan.snapshot.check(&self.snapshot)?;
        if plan.engine != self.engine || plan.adapter_version != self.adapter_version
            || plan.voice_id != self.voice_id || plan.voice_kind != self.voice_kind
            || plan.reference_policy != self.policy || plan.range_map != self.mapped.map
        {
            return Err(pt::Status::Stale);
        }
        self.verify(paths, &self.candidate, rows).map_err(|_| pt::Status::Stale)
    }
}
