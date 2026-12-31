use super::{jobs::range_asr::Source, storage, ListenPaths, ListenProject};
use crate::engines::{acpp, models::{self, AsrChoice}, profiles::{self, ProfileSelection}};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use crate::engines::{profiles::slots::{self, Interval, Score}, recognition};

#[cfg(test)]
mod slot_tests;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Timing { None, Segment, Word, Token }

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profiles {
    pub asr: Option<ProfileSelection>,
    pub vad: Option<ProfileSelection>,
    pub align: Option<ProfileSelection>,
    pub diar: Option<ProfileSelection>,
}

impl Profiles {
    pub fn validate(&self) -> Result<(), String> {
        for (task, selection) in [("asr", &self.asr), ("diar", &self.diar), ("align", &self.align), ("vad", &self.vad)] {
            if let Some(selection) = selection {
                checked(selection, task)?;
            }
        }
        Ok(())
    }
}

fn checked(selection: &ProfileSelection, task: &str) -> Result<&'static Value, String> {
    let row = selection.checked(None).map_err(|reason| format!("{task}: unsupported ({reason})"))?;
    if row["task"] != task || row["mode"] != json!(acpp_server::Mode::Offline)
        || (!matches!(task, "asr" | "diar") && slots::listening(row).is_none())
    {
        return Err(format!("{task}: unsupported"));
    }
    Ok(row)
}

fn package<'a>(caps: &'a Value, profile: &ProfileSelection) -> Result<&'a Value, String> {
    if caps.get("schema").is_some_and(|schema| schema != 1) {
        return Err("unknown_schema".into());
    }
    let routes = caps["routes"].as_array().ok_or("routes_missing")?;
    let row = routes.iter().find(|r| r["route_id"] == profile.route_id).ok_or("route_missing")?;
    let mut packages = row["packages"].as_array().ok_or("packages_absent")?.iter()
        .filter(|p| p["selected"] == true && p["installed"] == true);
    let selected = packages.next().ok_or_else(|| row["packageReason"].as_str().unwrap_or("package_not_selected"))?;
    if packages.next().is_some() || selected["restartRequired"] == true {
        return Err("package_conflict".into());
    }
    profiles::resolve(routes, profile, None)?;
    Ok(selected)
}

fn member(row: &Value) -> Result<(&'static str, String), String> {
    if let Some((_, slots::Unit::Model { id, files, .. })) = slots::listening(row) {
        let (_, path) = files.first().ok_or("invalid_layout")?;
        return Ok((id, format!("models/{path}")));
    }
    match row["model"].as_str().ok_or("model_missing")? {
        acpp::DIAR => Ok(("sortformer", format!("models/{}/{}", dub_asr::DIAR_MODEL_DIR, dub_asr::DIAR_MODEL_FILE))),
        acpp::CRISPERWHISPER => Ok(("crisperwhisper-turbo", format!("models/{}/model.safetensors", acpp::CRISPERWHISPER_DIR))),
        id => recognition::recognition_member(id),
    }
}

pub(super) fn slotted(profile: &ProfileSelection, task: &str) -> Result<bool, String> {
    Ok(slots::listening(checked(profile, task)?).is_some())
}

fn probe(p: &ListenPaths, profile: &mut ProfileSelection, task: &str,
    snapshot: &crate::app::component_sessions::JobSnapshot) -> Result<Vec<Value>, String> {
    crate::jobs::check_cancelled()?;
    let row = checked(profile, task)?;
    let (_, unit) = slots::listening(row).ok_or("unsupported_stage")?;
    #[cfg(speech_profile = "tinyasr")]
    if unit == slots::Unit::TinyAsrPack {
        let unit = row["model"].as_str().ok_or("model_missing")?;
        let current = crate::model_storage::sessions(&p.repo_root).pin().map_err(|e| e.to_string())?;
        let now = current.acquire(unit).map_err(|e| e.to_string())?;
        let lease = snapshot.acquire(unit).map_err(|e| e.to_string())?;
        if now.generation() != lease.generation() { return Err("generation_changed".into()); }
        let mode = models::server_choice(&p.models_root, "asr_backend");
        let build = crate::engines::acpp::build_for(mode).map_err(|_| "backend_conflict")?;
        let mut routes = crate::components::capabilities::tinyasr_pack_routes(Some(snapshot),unit,true,mode,Ok(build));
        profiles::describe(&mut routes);
        profiles::resolve(&routes, profile, None)?;
        return Ok(Vec::from(routes));
    }
    // recognition() probes the audio.cpp catalogue only, never a namesake on another engine.
    if row["engine"] != "audio.cpp" { return Err("probe_required".into()); }
    if unit == slots::Unit::Unpackaged { return Err("packages_absent".into()); }
    let (id, member) = member(row)?;
    if matches!(unit, slots::Unit::Builtin(expected) if expected != id) {
        return Err("unsupported_unit".into());
    }
    let sessions = crate::model_storage::sessions(&p.repo_root);
    let current = sessions.pin().map_err(|e| e.to_string())?;
    let lease = snapshot.acquire(id).map_err(|e| e.to_string())?;
    let path = lease.lookup(&member).map_err(|e| e.to_string())?;
    let root = path.ancestors().nth(Path::new(&member).components().count() - 1).ok_or("invalid_layout")?;
    let caps = crate::components::capabilities::recognition(&p.repo_root, &p.models_root,
        row["model"].as_str().ok_or("model_missing")?, root)?;
    let routes = caps["routes"].as_array().ok_or("routes_missing")?;
    let actual = routes.iter().find(|r| r["route_id"] == profile.route_id).ok_or("route_missing")?;
    if task == "paired" && profile.target_id.is_none() {
        profile.target_id = actual["requestedTargetId"].as_str()
            .or_else(|| actual["plannedTargetId"].as_str()).map(str::to_owned);
    }
    let pkg = package(&caps, profile)?;
    if pkg["unitId"] != id || pkg["generation"] != lease.generation()
        || current.acquire(id).map_err(|e| e.to_string())?.generation() != lease.generation()
    {
        return Err("generation_changed".into());
    }
    if matches!(unit, slots::Unit::Model { variant, .. } if pkg["variant"] != variant) {
        return Err("unsupported_variant".into());
    }
    if actual["generation"] != pkg["generation"] || actual["release_id"] != pkg["release_id"]
        || pkg["route_id"] != profile.route_id || pkg["targetId"] != actual["plannedTargetId"]
        || pkg["revision"] != actual["revision"] || pkg["abi"] != actual["abi"] || pkg["protocol"] != actual["protocol"]
    {
        return Err("generation_changed".into());
    }
    Ok(routes.clone())
}

fn execute<T: slots::Task>(
    p: &ListenPaths, selection: &ProfileSelection, input: T::Input,
    run: impl FnOnce(slots::Bound<'static, T>, &[Value], T::Input) -> Result<T::Output, String>,
) -> Result<T::Output, String> {
    let task = T::NAME;
    let (slug, _) = slots::listening(checked(selection, task)?).ok_or("unsupported_stage")?;
    let components = match crate::jobs::current_components() {
        Some(job) => job,
        None if task == "paired" => crate::model_storage::sessions(&p.repo_root).pin().map_err(|e| e.to_string())?,
        None => return Err("missing job snapshot".into()),
    };
    let mut selection = selection.clone();
    let routes = probe(p, &mut selection, task, &components)?;
    let bound = slots::resolve::<T>(slug, &routes, &selection, None)?.ok_or("unsupported_stage")?;
    let snapshot = bound.snapshot().clone();
    let fresh = probe(p, &mut selection, task, &components)?;
    let result = run(bound, &fresh, input)?;
    let after = probe(p, &mut selection, task, &components)?;
    slots::resolve::<T>(slug, &after, &selection, Some(&snapshot))?.ok_or("unsupported_stage")?;
    crate::jobs::check_cancelled()?;
    Ok(result)
}

fn process<T: slots::Task>(p: &ListenPaths, selection: &ProfileSelection, input: T::Input)
    -> Result<T::Output, String>
{
    execute::<T>(p, selection, input, |bound, rows, input| {
        Ok(bound.run(rows, input, &crate::jobs::cancelled)?)
    })
}

pub(super) fn recognise(p: &ListenPaths, selection: &ProfileSelection, wav: &Path, language: &str, prompt: Option<String>)
    -> Result<slots::Transcript, String>
{
    let input = recognition_input(selection, wav, language, prompt)?;
    #[cfg(test)]
    let dispatch = TEST_RECOGNITION_DISPATCH.with(|dispatch| dispatch.get()).unwrap_or(execute_recognition);
    #[cfg(not(test))]
    let dispatch = execute_recognition;
    dispatch(p, selection, input)
}

fn execute_recognition(p: &ListenPaths, selection: &ProfileSelection, input: slots::Recognition)
    -> Result<slots::Transcript, String>
{
    execute::<slots::Asr>(p, selection, input, recognition::recognise)
}

#[cfg(test)]
thread_local! {
    static TEST_RECOGNITION_DISPATCH: std::cell::Cell<Option<fn(&ListenPaths, &ProfileSelection, slots::Recognition) -> Result<slots::Transcript, String>>> =
        std::cell::Cell::new(None);
}

fn recognition_input(selection: &ProfileSelection, wav: &Path, language: &str, prompt: Option<String>)
    -> Result<slots::Recognition, String>
{
    let row = checked(selection, "asr")?;
    #[cfg(speech_profile = "tinyasr")]
    let prompt = if matches!(slots::listening(row), Some((_, slots::Unit::TinyAsrPack))) { None } else { prompt };
    #[cfg(not(speech_profile = "tinyasr"))]
    let _ = row;
    Ok(slots::Recognition { wav: wav.into(), language: language.into(), prompt })
}

pub(super) fn turns(p: &ListenPaths, selection: &ProfileSelection, wav: &Path, speakers: u8)
    -> Result<Vec<dub_asr::Turn>, String>
{
    let turns = process::<slots::Diar>(p, selection, (wav.into(), speakers))?;
    if turns.iter().any(|t| !(t.start >= 0.0 && t.start < t.end && t.end.is_finite())) {
        return Err("invalid_interval".into());
    }
    Ok(turns)
}

pub(super) fn align(p: &ListenPaths, settings: &super::project::Settings, wav: &Path, lines: &mut [super::project::Line])
    -> Result<(), String>
{
    let Some(selection) = settings.profiles.as_ref().and_then(|s| s.align.as_ref()) else { return Ok(()) };
    let text = lines.iter().map(|l| l.text.clone()).collect();
    let aligned = process::<slots::Align>(p, selection, (wav.into(), settings.lang.clone(), text))?;
    let duration = crate::audio::media::duration(wav)?;
    if aligned.len() != lines.len() { return Err("invalid_alignment".into()); }
    for (line, words) in lines.iter_mut().zip(aligned) {
        if words.is_empty() || words.iter().any(|w| w.word.trim().is_empty()
            || !(0.0 <= w.start && w.start < w.end && w.end <= duration))
            || words.windows(2).any(|w| w[0].end > w[1].start)
            || !words.iter().flat_map(|w| w.word.chars()).filter(|c| !c.is_whitespace())
                .eq(line.text.chars().filter(|c| !c.is_whitespace()))
        {
            return Err("invalid_alignment".into());
        }
        line.start = words[0].start;
        line.end = words[words.len()-1].end;
        line.words = words.into_iter().map(|w| super::project::Word {
            text: w.word, start: w.start, end: w.end, cut: false,
        }).collect();
        line.approx = false;
        line.timing = Some(Timing::Word);
    }
    Ok(())
}

fn bind(p: &ListenPaths, profile: &ProfileSelection, task: &str, unit: &str, member: &str) -> Result<PathBuf, String> {
    let row = checked(profile, task)?;
    let device = models::server_choice(&p.models_root, if task == "asr" { "asr_backend" } else { "diar_backend" });
    if row["planned_backend"] != acpp::backend_key(acpp::build_for(device)?.backend()) {
        return Err("backend_conflict".into());
    }
    let snapshot = crate::jobs::current_components().ok_or("missing job snapshot")?;
    let lease = snapshot.acquire(unit).map_err(|e| format!("{unit}: {e}"))?;
    let path = lease.lookup(member).map_err(|e| e.to_string())?;
    let root = path.parent().and_then(Path::parent).ok_or("missing models root")?;
    let caps = crate::components::capabilities::recognition(&p.repo_root, &p.models_root,
        row["model"].as_str().ok_or("model_missing")?, root)?;
    let package = package(&caps, profile)?;
    if package["unitId"] != unit || package["generation"] != lease.generation() {
        return Err("generation_changed".into());
    }
    if task == "diar" {
        lease.confirm(lease.generation(), false).map_err(|e| e.to_string())?;
    }
    Ok(path)
}

pub(super) fn asr(p: &ListenPaths, profile: &ProfileSelection, lang: &str) -> Result<(AsrChoice, &'static str), String> {
    let row = checked(profile, "asr")?;
    let spec = AsrChoice::for_profile(&p.repo_root, &p.models_root, profile, lang)?;
    let (tag, unit, member) = match &spec {
        AsrChoice::TinyAsr(_) => return Err("slotted_profile_required".into()),
        AsrChoice::CrisperWhisper { .. } => ("whisper", "crisperwhisper-turbo",
            format!("models/{}/model.safetensors", acpp::CRISPERWHISPER_DIR)),
        AsrChoice::Server { model, .. } => {
            let tag = match row["family"].as_str() {
                Some("parakeet_tdt") => "parakeet",
                Some("nemotron_asr") => "nemotron",
                Some("gigaam_asr") => "gigaam",
                _ => return Err("unsupported_model".into()),
            };
            (tag, model.component, format!("models/{}/{}", model.dir, model.file))
        }
    };
    bind(p, profile, "asr", unit, &member)?;
    Ok((spec, tag))
}

pub(super) fn diar(p: &ListenPaths, profile: &ProfileSelection) -> Result<ListenPaths, String> {
    let member = format!("models/{}/{}", dub_asr::DIAR_MODEL_DIR, dub_asr::DIAR_MODEL_FILE);
    let sortformer_onnx = bind(p, profile, "diar", "sortformer", &member)?;
    let models_root = sortformer_onnx.parent().and_then(Path::parent).ok_or("missing models root")?.to_owned();
    if acpp::diar_onnx(&models_root) != sortformer_onnx {
        return Err("generation_changed".into());
    }
    Ok(ListenPaths { models_root, sortformer_onnx, ..p.clone() })
}

pub(super) fn verify(workspace: &Path, pid: &str, rev: u64, generation: u64, source: &Source) -> Result<(), String> {
    let (project, current) = storage::snapshot(workspace, pid)?;
    if current != rev || generation != project.recognition_generation || Source::read(workspace, pid, &project)? != *source {
        return Err(format!("{}: {}", crate::app::PROJECT_CHANGED, t!("listen-recognition-changed")));
    }
    crate::jobs::check_cancelled()
}

pub(super) fn range_binding(p: &ListenPaths, settings: &super::project::Settings) -> Result<Value, String> {
    let stage = |key| models::stage_binding(&p.models_root, key).map_err(|e| e.to_string());
    let devices = [stage("asr_backend")?, stage("langid_backend")?];
    if let Some(profile) = settings.profiles.as_ref().and_then(|profiles| profiles.asr.as_ref()) {
        return Ok(json!([devices, profile]));
    }
    let mut selection = models::try_load_selection(&p.models_root).map_err(|e| e.to_string())?;
    if !settings.engine.is_empty() {
        selection["asr_engine"] = json!(settings.engine);
    }
    if crate::app::recognition::tinyasr_requested(&selection, &settings.engine) {
        let choice = crate::app::recognition::choice_of(&p.repo_root, &p.models_root, &settings.lang, "Listening", "tinyasr")?;
        let AsrChoice::TinyAsr(native) = choice else { return Err("selection_changed".into()) };
        let current = crate::model_storage::sessions(&p.repo_root).pin().map_err(|e| e.to_string())?;
        let active = current.acquire(native.unit()).map_err(|e| e.to_string())?;
        if active.generation() != native.generation() { return Err("generation_changed".into()); }
        return Ok(json!(["tinyasr", native.unit(), native.language(), native.generation(), native.backend()]));
    }
    let choice = models::resolve_asr_choice(&p.repo_root, &p.models_root, &selection);
    let (unit, model_id) = match choice {
        AsrChoice::TinyAsr(_) => return Err("selection_changed".into()),
        AsrChoice::Server { model, .. } => (model.component, model.id),
        AsrChoice::CrisperWhisper { .. } => ("crisperwhisper-turbo", acpp::CRISPERWHISPER),
    };
    let pinned = acpp::audio_snapshot(&p.repo_root)?;
    let current = crate::model_storage::sessions(&p.repo_root).pin().map_err(|e| e.to_string())?;
    let generation = |snapshot| acpp::selected(snapshot, unit).map(|lease| lease.map(|l| l.generation().to_owned()));
    let expected = generation(&pinned)?;
    if generation(&current)? != expected {
        return Err("generation_changed".into());
    }
    Ok(json!([devices, selection["asr_engine"], model_id, unit, expected]))
}

pub(super) fn verify_packages(p: &ListenPaths, project: &ListenProject, extra: Option<&ProfileSelection>) -> Result<(), String> {
    let Some(selections) = &project.settings.profiles else { return Ok(()) };
    for selection in [selections.asr.as_ref(), selections.align.as_ref(), extra].into_iter().flatten() {
        let row = selection.checked(None)?;
        let unit = if matches!(slots::listening(row), Some((_, slots::Unit::TinyAsrPack))) {
            row["model"].as_str().ok_or("model_missing")?
        } else { member(row)?.0 };
        let snapshot = crate::jobs::current_components().ok_or("missing job snapshot")?;
        let pinned = snapshot.acquire(unit).map_err(|e| e.to_string())?;
        let current = crate::model_storage::sessions(&p.repo_root).pin().map_err(|e| e.to_string())?;
        let selected = current.acquire(unit).map_err(|e| e.to_string())?;
        if selected.generation() != pinned.generation() {
            return Err("generation_changed".into());
        }
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Operation {
    VadPreview { rev: u64, recognition_generation: u64, route_id: String },
    TranscribeRanges { rev: u64, recognition_generation: u64, route_id: String, source_version: String,
        rate: u32, frames: usize, segments: Vec<Interval> },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Pair {
    speaker: String,
    reference_voice: String,
    route_id: String,
    rev: u64,
    recognition_generation: u64,
}

#[derive(Clone, Default)]
pub(super) struct Handlers {
    profile: Option<ProfileSelection>,
    #[cfg(test)]
    vad: Option<fn(&[f32], u32) -> Result<Vec<Interval>, String>>,
    #[cfg(test)]
    pair: Option<fn(&ListenProject, &Path, &str, &Path) -> Result<Score, String>>,
    #[cfg(test)]
    pub(super) compare_all: Option<fn(&ListenProject) -> Result<Value, String>>,
    #[cfg(test)]
    pub(super) asr: Option<fn(&[f32], u32) -> Result<Vec<super::project::Line>, String>>,
}

#[cfg(test)]
tokio::task_local! {
    pub(super) static BACKEND: Handlers;
}

pub(super) fn handlers(task: &str, route: &str) -> Result<Handlers, String> {
    #[cfg(test)]
    if route == format!("test-{task}") {
        return BACKEND.try_with(Clone::clone).map_err(|_| "unsupported".into());
    }
    let profile = ProfileSelection { route_id: route.into(), request: Default::default(),
        session: Default::default(), resource: None, target_id: None };
    if !slotted(&profile, task)? { return Err(format!("{task}: unsupported_stage")); }
    Ok(Handlers { profile: Some(profile), ..Default::default() })
}

fn confirmed(p: &ListenPaths, pid: &str, rev: u64, generation: u64) -> Result<(ListenProject, Source), String> {
    let (project, current) = storage::snapshot(&p.workspace, pid)?;
    if rev != current || generation != project.recognition_generation {
        return Err(format!("{}: stale recognition", crate::app::PROJECT_CHANGED));
    }
    let source = Source::read(&p.workspace, pid, &project)?;
    Ok((project, source))
}

impl Pair {
    pub(super) fn compare(self, p: &ListenPaths, pid: &str, voices: &Path) -> Result<Value, String> {
        let (project, source) = confirmed(p, pid, self.rev, self.recognition_generation)?;
        if !project.speakers.contains_key(&self.speaker) || self.speaker.trim().is_empty()
            || self.reference_voice.trim().is_empty() || self.reference_voice.contains(['/', '\\', ':'])
            || self.reference_voice.contains("..") || self.reference_voice == "."
        {
            return Err("Invalid speaker or reference_voice".into());
        }
        let backend = handlers("paired", &self.route_id)?;
        let reference = || -> Result<String, String> {
            let generation = crate::voices::VoiceGeneration::read(voices, &self.reference_voice)?
                .ok_or("Unknown reference_voice")?;
            if !matches!(generation.card().consent.as_str(), "own" | "permitted" | "public") {
                return Err("consent_required".into());
            }
            Ok(generation.signature())
        };
        let signature = backend.profile.as_ref().map(|_| reference()).transpose()?;
        let voice = crate::voices::lookup_audio(voices, &self.reference_voice)?.ok_or("Unknown reference_voice")?;
        let score: Score = if let Some(selection) = backend.profile {
            let input = super::speakers::comparison(&p.workspace, pid, &self.speaker, &self.reference_voice, &voice)?;
            verify(&p.workspace, pid, self.rev, self.recognition_generation, &source)?;
            process::<slots::Paired>(p, &selection, input)?
        } else {
            #[cfg(test)]
            { backend.pair.ok_or("paired: unsupported")?(&project, &source.path, &self.speaker, &voice)? }
            #[cfg(not(test))]
            return Err("paired: unsupported".into());
        };
        drop(voice);
        if let Some(before) = signature {
            if reference()? != before { return Err("generation_changed".into()); }
        }
        if !score.score.is_finite() || !score.threshold.is_finite() || score.calibration.trim().is_empty() {
            return Err("invalid_score".into());
        }
        verify(&p.workspace, pid, self.rev, self.recognition_generation, &source)?;
        Ok(json!({"speaker":self.speaker, "reference_voice":self.reference_voice, "route_id":self.route_id,
            "score":score.score,"threshold":score.threshold,"calibration":score.calibration}))
    }
}

fn validate(segments: &[Interval], frames: usize) -> Result<(), String> {
    let mut previous = 0;
    for segment in segments {
        if segment.start_sample < previous || segment.start_sample >= segment.end_sample || segment.end_sample > frames {
            return Err("Invalid or overlapping sample interval".into());
        }
        previous = segment.end_sample;
    }
    Ok(())
}

pub(super) struct Prepared {
    operation: Operation,
    project: ListenProject,
    source: Source,
    backend: Handlers,
    version: String,
    rev: u64,
    generation: u64,
}

fn preview_version(source: &Source, pid: &str, rev: u64, generation: u64, profile: &ProfileSelection,
    snapshot: &crate::app::component_sessions::JobSnapshot) -> Result<String, String>
{
    let (unit, _) = member(checked(profile, "vad")?)?;
    let lease = snapshot.acquire(unit).map_err(|e| e.to_string())?;
    let identity = json!([profile, unit, lease.generation()]);
    source.version(pid, rev, generation, &identity.to_string())
}

impl Operation {
    pub(super) fn prepare(self, p: &ListenPaths, pid: &str) -> Result<Prepared, String> {
        let (rev, generation, route) = match &self {
            Self::VadPreview { rev, recognition_generation, route_id }
            | Self::TranscribeRanges { rev, recognition_generation, route_id, .. } => (*rev, *recognition_generation, route_id),
        };
        let (project, source) = confirmed(p, pid, rev, generation)?;
        let mut backend = handlers("vad", route)?;
        let saved = project.settings.profiles.as_ref().and_then(|s| s.vad.as_ref());
        if saved.is_some_and(|profile| &profile.route_id != route) {
            return Err("route_changed".into());
        }
        let version = if backend.profile.is_some() {
            let selection = saved.ok_or("route_missing")?;
            backend.profile = Some(selection.clone());
            let snapshot = crate::model_storage::sessions(&p.repo_root).pin().map_err(|e| e.to_string())?;
            preview_version(&source, pid, rev, generation, selection, &snapshot)?
        } else {
            source.version(pid, rev, generation, route)?
        };
        if let Self::TranscribeRanges { source_version, frames, rate, segments, .. } = &self {
            if source_version != &version {
                return Err(format!("{}: stale source", crate::app::PROJECT_CHANGED));
            }
            if *rate == 0 || segments.is_empty() {
                return Err("Expected nonempty intervals and a positive rate".into());
            }
            validate(segments, *frames)?;
        }
        #[cfg(test)]
        if backend.profile.is_none() && backend.vad.is_none() {
            return Err("vad: unsupported".into());
        }
        Ok(Prepared { operation: self, project, source, backend, version, rev, generation })
    }
}

impl Prepared {
    pub(super) fn run(mut self, p: &ListenPaths, pid: &str) -> Result<Value, String> {
        let verify_source = || verify(&p.workspace, pid, self.rev, self.generation, &self.source);
        verify_source()?;
        if let Some(profile) = &self.backend.profile {
            let snapshot = crate::jobs::current_components().ok_or("missing job snapshot")?;
            if preview_version(&self.source, pid, self.rev, self.generation, profile, &snapshot)? != self.version {
                return Err("generation_changed".into());
            }
            if matches!(&self.operation, Operation::TranscribeRanges { .. }) {
                let mut selection = profile.clone();
                let routes = probe(p, &mut selection, "vad", &snapshot)?;
                let (slug, _) = slots::listening(checked(&selection, "vad")?).ok_or("unsupported_stage")?;
                slots::resolve::<slots::Vad>(slug, &routes, &selection, None)?.ok_or("unsupported_stage")?;
            }
        }
        let (samples, rate) = crate::audio::wavio::read_mono_f32(&self.source.path)?;
        let frames = samples.len();
        match self.operation {
            Operation::VadPreview { route_id, .. } => {
                let segments = if let Some(profile) = self.backend.profile {
                    process::<slots::Vad>(p, &profile, (samples, rate))?
                } else {
                    #[cfg(test)]
                    { self.backend.vad.ok_or("vad: unsupported")?(&samples, rate)? }
                    #[cfg(not(test))]
                    return Err("vad: unsupported".into());
                };
                validate(&segments, frames)?;
                verify_source()?;
                Ok(json!({"project_id":pid,"rev":self.rev,"recognition_generation":self.generation,
                    "route_id":route_id,"source_version":self.version,"rate":rate,"frames":frames,"segments":segments}))
            }
            Operation::TranscribeRanges { segments, rate: expected, frames: count, .. } => {
                if rate != expected || frames != count {
                    return Err(format!("{}: source dimensions changed", crate::app::PROJECT_CHANGED));
                }
                let mut lines = Vec::new();
                let binding = range_binding(p, &self.project.settings)?;
                for segment in segments {
                    verify_source()?;
                    let piece = &samples[segment.start_sample..segment.end_sample];
                    let offset = segment.start_sample as f64 / rate as f64;
                    let length = piece.len() as f64 / rate as f64;
                    let heard = self.backend.recognise(p, &self.project, piece, rate)?;
                    if range_binding(p, &self.project.settings)? != binding {
                        return Err("route_changed".into());
                    }
                    for mut line in heard {
                        if !self.project.speakers.contains_key(&line.speaker) {
                            if line.speaker != "0" || !self.project.speakers.is_empty() {
                                return Err("unknown_speaker".into());
                            }
                            self.project.speakers.insert("0".into(), t!("listen-speaker-n", n = 1i64));
                        }
                        let shift = |a: &mut f64, b: &mut f64| -> Result<(), String> {
                            if !(0.0 <= *a && *a <= *b && *b <= length + 1.0 / 16000.0) {
                                return Err("ASR outside selected interval".into());
                            }
                            *a = (*a).min(length) + offset;
                            *b = (*b).min(length) + offset;
                            Ok(())
                        };
                        if line.timing != Some(Timing::None) || line.start != 0.0 || line.end != 0.0 {
                            shift(&mut line.start, &mut line.end)?;
                        }
                        for word in &mut line.words {
                            shift(&mut word.start, &mut word.end)?;
                        }
                        line.id = format!("l{}", lines.len());
                        lines.push(line);
                    }
                }
                let n = lines.len();
                self.project.lines = lines;
                self.project.made = Some(super::project::Made { by: self.project.settings.profiles.as_ref()
                    .and_then(|x| x.asr.as_ref()).map(|x| x.route_id.clone()).unwrap_or_else(|| self.project.settings.engine.clone()),
                    at: crate::platform::time::unix_seconds(), lang: self.project.settings.lang.clone(),
                    profiles: self.project.settings.profiles.clone(), ..Default::default() });
                verify_packages(p, &self.project, self.backend.profile.as_ref())?;
                verify_source()?;
                storage::commit_recognition(&p.workspace, pid, self.rev, self.project)?;
                Ok(json!({"pid":pid,"lines":n,"recognition_generation":self.generation+1}))
            }
        }
    }
}

impl Handlers {
    fn recognise(&self, p: &ListenPaths, project: &ListenProject, samples: &[f32], rate: u32)
        -> Result<Vec<super::project::Line>, String>
    {
        #[cfg(test)]
        if let Some(run) = self.asr {
            return run(samples, rate);
        }
        super::jobs::recognise_interval(p, project, samples, rate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listening::{api, project::Line, TEST_LISTEN_API};
    use axum::{body::{Body, to_bytes}, http::Request, routing::{post, get}, Router};
    use tower::ServiceExt;

    const PID: &str = "recording1";

    pub(super) fn fixture() -> (tempfile::TempDir, crate::AppState, Router, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let mut project = ListenProject::new("Test", "source.wav", "local");
        project.settings.engine = "parakeet".into();
        project.speakers.insert("0".into(), "Lee".into());
        project.duration = 1.0;
        storage::save(&state.workspace, PID, &project).unwrap();
        let path = storage::project_dir(&state.workspace, PID).join("source.wav");
        let mut samples = vec![0.0; 8000];
        samples[5000..7000].fill(0.5);
        crate::audio::wavio::write_mono_f32(&path, &samples, 8000).unwrap();
        std::fs::create_dir_all(&state.voices_dir).unwrap();
        std::fs::copy(&path, state.voices_dir.join("Lee.wav")).unwrap();
        let router = Router::new()
            .route("/listen/{pid}/transcribe", post(api::transcribe))
            .route("/listen/{pid}/speakers/match", post(api::speakers_match))
            .route("/listen/{pid}", get(api::get))
            .with_state(state.clone());
        (root, state, router, path)
    }

    pub(super) async fn rpc(router: &Router, name: &str, mut args: Value, error: bool) -> Value {
        args["pid"] = PID.into();
        let message = json!({"jsonrpc":"2.0","id":17,"method":"tools/call","params":{"name":name,"arguments":args}});
        let request = Request::post("/mcp").header("host","127.0.0.1").header("content-type","application/json")
            .body(Body::from(message.to_string())).unwrap();
        let mcp = Router::new().route("/mcp", post(crate::mcp::handle_http));
        let response = TEST_LISTEN_API.scope(router.clone(), mcp.oneshot(request)).await.unwrap();
        let reply: Value = serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
        assert_eq!(reply["id"], 17, "{reply}");
        assert_eq!(reply["result"]["isError"], error, "{reply}");
        if error {
            assert!(!reply["result"]["content"][0]["text"].as_str().unwrap().is_empty());
        }
        reply["result"]["structuredContent"].clone()
    }

    pub(super) async fn done(state: &crate::AppState, answer: Value) -> Value {
        let job = state.jobs.wait(answer["job_id"].as_str().expect("job id"), 10).await.unwrap();
        assert_eq!(job["status"], "done", "{job}");
        job["result"].clone()
    }

    #[tokio::test]
    async fn mcp_preview_edit_second_range_and_read_absolute_times() {
        let (_root, state, router, path) = fixture();
        let original = std::fs::read(&path).unwrap();
        let backend = Handlers {
            vad: Some(|samples, rate| {
                assert_eq!((samples.len(), rate), (8000, 8000));
                Ok(vec![Interval { start_sample: 0, end_sample: 1000 }, Interval { start_sample: 4000, end_sample: 7000 }])
            }),
            asr: Some(|samples, rate| {
                assert_eq!((samples.len(), rate), (2000, 8000));
                assert!(samples.iter().all(|x| (*x - 0.5).abs() < 0.001));
                Ok(vec![Line { text:"piece".into(), end:0.25, speaker:"0".into(), timing:Some(Timing::Segment),
                    approx:true, ..Default::default() }])
            }),
            ..Default::default()
        };
        BACKEND.scope(backend, async {
            let mut args = json!({"operation":"vad_preview","rev":1,"recognition_generation":0,"route_id":"test-vad"});
            let preview = done(&state, rpc(&router, "listen_transcribe", args.clone(), false).await).await;
            assert_eq!(preview["segments"][1]["start_sample"], 4000);
            assert_eq!(storage::snapshot(&state.workspace, PID).unwrap().1, 1);
            for field in ["source_version","frames","rate"] {
                args[field] = preview[field].clone();
            }
            args["operation"] = "transcribe_ranges".into();
            args["segments"] = json!([{"start_sample":5000,"end_sample":7000}]);
            for (field, value) in [("rev",json!(0)), ("recognition_generation",json!(1)),
                ("source_version",json!("stale")), ("route_id",json!("other")), ("extra",json!(true)),
                ("operation",json!("vad_preview")), ("segments",json!([])),
                ("segments",json!([{"start_sample":1.5,"end_sample":2}])),
                ("segments",json!([{"start_sample":2,"end_sample":2}])),
                ("segments",json!([{"start_sample":2,"end_sample":4},{"start_sample":3,"end_sample":6}]))] {
                let mut bad = args.clone();
                bad[field] = value;
                rpc(&router,"listen_transcribe",bad,true).await;
            }
            assert_eq!(storage::snapshot(&state.workspace, PID).unwrap().1, 1);
            let result = done(&state, rpc(&router,"listen_transcribe",args,false).await).await;
            assert_eq!(result["lines"], 1);
            let response = router.clone().oneshot(Request::get(format!("/listen/{PID}")).body(Body::empty()).unwrap()).await.unwrap();
            let project: Value = serde_json::from_slice(&to_bytes(response.into_body(),65536).await.unwrap()).unwrap();
            assert_eq!(project["recognition_generation"],1);
            assert_eq!(project["lines"][0]["start"],0.625);
            assert_eq!(project["lines"][0]["end"],0.875);
            assert_eq!(project["lines"][0]["words"],json!([]));
            assert_eq!(project["speakers"]["0"],"Lee");
            assert_eq!(std::fs::read(path).unwrap(),original);
        }).await;
    }

    #[tokio::test]
    async fn empty_preview_conflict_and_vanished_source_leave_transcript_alone() {
        let (_root, state, router, path) = fixture();
        let before = storage::snapshot(&state.workspace, PID).unwrap();
        let mut args = json!({"operation":"vad_preview","rev":1,"recognition_generation":0,"route_id":"test-vad"});
        let backend = Handlers { vad:Some(|_,_| Ok(Vec::new())), ..Default::default() };
        BACKEND.scope(backend, async {
            let result = done(&state, rpc(&router,"listen_transcribe",args.clone(),false).await).await;
            assert_eq!(result["segments"],json!([]));
            args["rev"] = 0.into();
            let request = Request::post(format!("/listen/{PID}/transcribe")).body(Body::from(args.to_string())).unwrap();
            assert_eq!(router.clone().oneshot(request).await.unwrap().status(),409);
            args["rev"] = 1.into();
            let op: Operation = serde_json::from_value(args).unwrap();
            let paths = api::paths(&state);
            let prepared = op.prepare(&paths, PID).unwrap();
            std::fs::rename(&path, path.with_extension("moved")).unwrap();
            assert!(prepared.run(&paths, PID).is_err());
            assert_eq!(storage::snapshot(&state.workspace, PID).unwrap(),before);
        }).await;
    }

    #[tokio::test]
    async fn cancellation_before_publication_discards_late_recognition() {
        use crate::jobs::{JobKind, JobMeta};
        let (_root, state, _, _) = fixture();
        let paths = api::paths(&state);
        let before = storage::snapshot(&state.workspace,PID).unwrap();
        let (start, ready) = tokio::sync::oneshot::channel();
        let (resume, paused) = std::sync::mpsc::channel();
        let id = state.jobs.enqueue(JobMeta::new(JobKind::Analyze,Some(PID)), Box::new(move |_| {
            let (project, rev) = storage::snapshot(&paths.workspace,PID)?;
            let source = Source::read(&paths.workspace,PID,&project)?;
            start.send(()).unwrap();
            paused.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            let lines = vec![Line { id:"l0".into(), text:"late".into(), ..Default::default() }];
            let result = crate::listening::jobs::publish(&paths,PID,project,rev,&source,lines,&|_| {});
            assert_eq!(result.as_ref().unwrap_err(),crate::jobs::CANCELLED);
            result
        })).await.unwrap();
        ready.await.unwrap();
        state.jobs.cancel(&id).await.unwrap();
        resume.send(()).unwrap();
        let job = state.jobs.wait(&id,10).await.unwrap();
        assert_eq!(job["status"],"cancelled");
        assert!(job.get("result").is_none());
        assert_eq!(storage::snapshot(&state.workspace,PID).unwrap(),before);
    }

    #[tokio::test]
    async fn mcp_pair_and_legacy_calls_are_distinct() {
        let (_root, state, router, _) = fixture();
        let backend = Handlers {
            pair: Some(|_, _, speaker, reference| {
                assert_eq!(speaker, "0");
                assert!(reference.ends_with("Lee.wav"));
                Ok(Score { score:0.8, threshold:0.6, calibration:"fixture".into() })
            }),
            compare_all: Some(|project| Ok(json!({"speakers":[{"name":project.speakers["0"],"best":null}],"threshold":0.6}))),
            asr: Some(|samples, _| {
                assert_eq!(samples.len(),8000);
                Ok(vec![Line { id:"l0".into(), text:"whole".into(), end:1.0, ..Default::default() }])
            }),
            ..Default::default()
        };
        BACKEND.scope(backend, async {
            let legacy = rpc(&router,"listen_speakers_match",json!({}),false).await;
            assert_eq!(legacy["speakers"][0]["name"],"Lee");
            let pair = json!({"speaker":"0","reference_voice":"Lee","route_id":"test-paired","rev":1,"recognition_generation":0});
            for (field, value) in [("rev",json!(2)),("reference_voice",json!("../Lee")),("reference_voice",json!("Absent")),
                ("speaker",json!("other")),("route_id",json!("forbidden")),("operation",json!("vad_preview"))] {
                let mut bad = pair.clone();
                bad[field] = value;
                rpc(&router,"listen_speakers_match",bad,true).await;
            }
            let answer = rpc(&router,"listen_speakers_match",pair,false).await;
            assert_eq!(answer["reference_voice"],"Lee");
            assert_eq!(answer["score"],0.8);
            assert_eq!(storage::snapshot(&state.workspace, PID).unwrap().1,1);
            let result = done(&state,rpc(&router,"listen_transcribe",json!({}),false).await).await;
            assert_eq!(result["pid"],PID);
            assert_eq!(storage::load(&state.workspace,PID).unwrap().lines[0].text,"whole");
        }).await;
    }

    #[test]
    fn incompatible_language_and_absent_package_do_not_install_or_substitute() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let paths = ListenPaths { repo_root:root.into(), workspace:root.join("projects"),
            models_root:root.join("models"), sortformer_onnx:root.join("unused") };
        std::fs::create_dir(&paths.models_root).unwrap();
        let selection = json!({"asr_backend":"cpu","asr_engine":"parakeet"}).to_string();
        std::fs::write(paths.models_root.join("active.json"),&selection).unwrap();
        let mut row = crate::components::capabilities::route("audio.cpp","gigaam_asr",acpp::GIGAAM,"asr",acpp_server::Mode::Offline,false);
        row["planned_backend"] = acpp::backend_key(acpp_server::Backend::Cpu).into();
        let route = profiles::route_id(&row);
        let mut profile: ProfileSelection = serde_json::from_value(json!({"route_id":route,"request":{"return_timestamps":false}})).unwrap();
        checked(&profile,"asr").unwrap();
        let error = asr(&paths,&profile,"de").err().unwrap();
        assert!(error.contains("de"),"{error}");
        assert!(asr(&paths,&profile,"ru").is_err());
        profile.request.insert("unknown".into(),profiles::Parameter::Flag(true));
        assert!(checked(&profile,"asr").is_err());
        assert_eq!(std::fs::read_dir(&paths.models_root).unwrap().count(),1);
        assert_eq!(std::fs::read_to_string(paths.models_root.join("active.json")).unwrap(),selection);
    }

    #[test]
    fn checked_offline_routes_and_legacy_settings() {
        let mut project = ListenProject::new("Test","source.wav","local");
        project.settings = serde_json::from_value(json!({"engine":"nemotron","lang":"en"})).unwrap();
        assert!(project.settings.profiles.is_none());
        assert_eq!(project.settings.lang,"en");
        let mut row = crate::components::capabilities::route("audio.cpp","nemotron_asr",acpp::NEMOTRON,"asr",acpp_server::Mode::Offline,false);
        row["planned_backend"] = acpp::backend_key(acpp_server::Backend::Cpu).into();
        row["route_id"] = profiles::route_id(&row).into();
        let profile: ProfileSelection = serde_json::from_value(json!({"route_id":row["route_id"]})).unwrap();
        assert!(checked(&profile,"diar").is_err());
        assert!(checked(&profile,"asr").is_ok());
        assert_eq!(package(&json!({"routes":[row]}),&profile).unwrap_err(),"packages_absent");
        project.settings.profiles = Some(Profiles { asr:Some(profile), ..Default::default() });
        project.validate().unwrap();
        let restored: ListenProject = serde_json::from_value(json!(project)).unwrap();
        assert_eq!(restored.settings,project.settings);
        assert_eq!(restored.settings.engine,"nemotron");
    }

    #[tokio::test]
    async fn watch_and_preview_keep_the_same_selection_and_skip_completed_audio() {
        use crate::listening::watch;
        let (root, state, _, source) = fixture();
        let paths = api::paths(&state);
        let deps = watch::Dependencies { paths, jobs:state.jobs.clone() };
        let input = root.path().join("input.wav");
        std::fs::copy(source, &input).unwrap();
        let mut project = storage::load(&state.workspace, PID).unwrap();
        project.key = crate::listening::file_key(&input,"listen").unwrap();
        storage::save(&state.workspace,PID,&project).unwrap();
        let mut row = crate::components::capabilities::route("audio.cpp","nemotron_asr",acpp::NEMOTRON,"asr",acpp_server::Mode::Offline,false);
        row["planned_backend"] = acpp::backend_key(acpp_server::Backend::Cpu).into();
        let route = profiles::route_id(&row);
        let config = watch::WatchConfig {
            folder:root.path().display().to_string(), formats:vec!["txt".into()], lang:"en".into(),
            profiles:Some(serde_json::from_value(json!({"asr":{"route_id":route}})).unwrap()),
            ..Default::default()
        };
        let run = |paths: ListenPaths, pid: String| -> crate::jobs::JobFn {
            let expected = config.profiles.clone();
            Box::new(move |_| {
                let (mut project, rev) = storage::snapshot(&paths.workspace,&pid)?;
                assert_eq!(project.settings.profiles, expected);
                let request: super::super::jobs::range_asr::Request = serde_json::from_value(json!({
                    "mode":"range_preview","rev":rev,"recognition_generation":0,"start":0.0,"end":1.0
                })).unwrap();
                let preview = request.prepare(&paths.workspace,&pid,project.clone(),rev)?;
                assert_eq!(preview.settings.profiles,expected);
                project.lines.push(Line { id:"l0".into(), speaker:"0".into(), text:"done".into(), end:1.0, ..Default::default() });
                storage::commit_recognition(&paths.workspace,&pid,rev,project)?;
                Ok(json!({"pid":pid}))
            })
        };
        let (pid, _) = watch::one(&deps,&config,&input,&run).await.unwrap();
        assert_eq!(pid,PID);
        let before = storage::snapshot(&state.workspace,PID).unwrap();
        watch::one(&deps,&config,&input,&|_,_| panic!("repeated ASR")).await.unwrap();
        assert_eq!(storage::snapshot(&state.workspace,PID).unwrap(),before);
    }
}
