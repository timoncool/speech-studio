use super::lib;
use crate::engines::profiles::{slots::{self, ConversionInput, Recording, Vc}, ProfileSelection, ProfileSnapshot};
use crate::voices::snapshot::{self, VoiceSnapshot};
use crate::{jobs, AppState};
use serde::Deserialize;
use serde_json::{json, Value};
use std::ops::Range;

#[cfg(test)]
mod slot_tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    mode: String,
    source: String,
    source_revision: String,
    span: Option<Range<usize>>,
    target: String,
    target_revision: String,
    method: String,
    generation: String,
    seed_vc: Option<slots::SeedRequest>,
    meanvc2: Option<slots::MeanRequest>,
    rvc: Option<slots::RvcRequest>,
}

pub(in crate::voices) struct Binding {
    state: AppState,
    runtime: tokio::runtime::Handle,
    pub(super) source: VoiceSnapshot,
    target: Option<VoiceSnapshot>,
    input: Request,
    profile: ProfileSnapshot,
}

fn routes(state: &AppState, runtime: &tokio::runtime::Handle, packaged: bool) -> Result<Vec<Value>, String> {
    #[cfg(test)]
    if let Some((dir, row, _)) = slots::RVC_TRIAL.get() {
        if packaged && dir == &state.voices_dir { return Ok(vec![row.clone()]); }
    }
    #[cfg(test)]
    if let Some(row) = slot_tests::probe(&state.voices_dir) {
        return Ok(vec![row]);
    }
    #[cfg(test)]
    if slots::conversion_fixture::ROOT.get() == Some(&state.voices_dir) {
        return Ok(vec![slots::conversion_fixture::row()]);
    }
    if !slots::has_conversion() {
        return Err(if packaged { "missing_release" } else { "missing_contract" }.into());
    }
    let selection = crate::engines::models::public_selection(&state.models_root);
    let mut caps = runtime.block_on(crate::components::capabilities::snapshot(state, selection));
    if caps["schema"] != 1 || !caps["reason"].is_null() {
        return Err("unavailable".into());
    }
    caps["routes"].as_array_mut().map(std::mem::take).ok_or_else(|| "unavailable".into())
}

enum Converter {
    Reference(slots::Bound<'static, Vc>),
    Packaged(slots::Bound<'static, slots::PackagedVc>),
}

impl Converter {
    fn snapshot(&self) -> &ProfileSnapshot {
        match self {
            Self::Reference(bound) => bound.snapshot(),
            Self::Packaged(bound) => bound.snapshot(),
        }
    }
}

fn resolve(rows: &[Value], input: &Request, prior: Option<&ProfileSnapshot>)
    -> Result<Converter, String>
{
    let row = rows.iter().find(|r| r["route_id"] == input.method).ok_or("unavailable")?;
    if input.rvc.is_some() && row["model"] == "rvc_f16" && row["selection_reason"] == "missing_release" {
        return Err("missing_release".into());
    }
    if row["task"] != "vc" || row["mode"] != "offline" || row["profile_stage"] != "vc"
        || row["generation"] != input.generation || row["selectable"] == false
        || !row["selection_reason"].is_null()
    {
        return Err("unavailable".into());
    }
    let slug = row["profile_slug"].as_str().ok_or("missing_contract")?;
    if rows.iter().filter(|r| r["profile_stage"] == "vc" && r["profile_slug"] == slug).count() != 1 {
        return Err("unavailable".into());
    }
    if let Some(rvc) = &input.rvc {
        if slug != "rvc" || input.seed_vc.is_some() || input.meanvc2.is_some() { return Err("unavailable".into()); }
        let selection = ProfileSelection {
            route_id: input.method.clone(), session: Default::default(),
            request: rvc.fields(row, &input.target, &input.target_revision)?,
            resource: None, target_id: row["requestedTargetId"].as_str().map(str::to_owned),
        };
        return slots::resolve::<slots::PackagedVc>(slug, rows, &selection, prior)?
            .map(Converter::Packaged).ok_or_else(|| "missing_contract".into());
    }
    if slug == "rvc" { return Err("missing_contract".into()); }
    let request = match (slug, &input.seed_vc, &input.meanvc2) {
        ("meanvc2", None, Some(mean)) => mean.fields(row)?,
        ("seed_vc", Some(seed), None) => seed.fields(row)?,
        ("seed_vc" | "meanvc2", None, None) => return Err("missing_contract".into()),
        (_, None, None) => Default::default(),
        _ => return Err("unavailable".into()),
    };
    let selection = ProfileSelection {
        route_id: input.method.clone(), session: Default::default(), request,
        resource: None, target_id: row["requestedTargetId"].as_str()
            .or_else(|| row["plannedTargetId"].as_str()).map(str::to_owned),
    };
    slots::resolve::<Vc>(slug, rows, &selection, prior)
        .map_err(|reason| if reason == "missing_contract" { "missing_contract" } else { "unavailable" })?
        .map(Converter::Reference).ok_or_else(|| "missing_contract".into())
}

fn permitted(voice: &VoiceSnapshot) -> bool {
    let allowed = |card: &lib::VoiceCard| card.kind != "preset"
        && matches!(card.consent.as_str(), "own" | "permitted" | "public");
    allowed(&voice.card) && voice.parent.as_ref().is_none_or(|parent| allowed(&parent.card))
}

pub(in crate::voices) fn prepare(state: AppState, body: Value) -> Result<Binding, String> {
    if body.get("span").is_some_and(|span| span.as_object().is_none_or(|fields| fields.len() != 2))
        || body.get("seed_vc").is_some_and(|seed| !seed.is_object())
        || body.get("meanvc2").is_some_and(|mean| !mean.is_object())
        || body.get("rvc").is_some_and(|rvc| !rvc.is_object() || body.get("seed_vc").is_some() || body.get("meanvc2").is_some())
    {
        return Err(t!("voice-ref-invalid"));
    }
    let input: Request = serde_json::from_value(body).map_err(|_| t!("voice-ref-invalid"))?;
    if input.mode != "conversion" || (input.rvc.is_none() && input.source.eq_ignore_ascii_case(&input.target))
        || lib::check_name(&input.source)? != input.source || lib::check_name(&input.target)? != input.target
        || input.span.as_ref().is_some_and(Range::is_empty)
        || input.method.strip_prefix("r1-").is_none_or(|id| id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()))
        || input.generation.trim().is_empty()
    {
        return Err(t!("voice-ref-invalid"));
    }
    let capture = |name| snapshot::capture_in(&state.voices_dir, name, "current")
        .map_err(|error| if error == lib::CHANGED { error } else { t!("voice-ref-invalid") });
    let source = capture(&input.source)?;
    let target = if let Some(rvc) = &input.rvc {
        rvc.validate(&input.target, &input.target_revision)?;
        None
    } else {
        Some(capture(&input.target)?)
    };
    if source.revision != input.source_revision || target.as_ref().is_some_and(|t| t.revision != input.target_revision) {
        return Err(lib::CHANGED.into());
    }
    if !permitted(&source) || target.as_ref().is_some_and(|t| !permitted(t) || source.audio_revision == t.audio_revision) {
        return Err(t!("voice-ref-invalid"));
    }
    let runtime = tokio::runtime::Handle::current();
    let profile = resolve(&routes(&state, &runtime, input.rvc.is_some())?, &input, None)?.snapshot().clone();
    Ok(Binding { state, runtime, source, target, input, profile })
}

fn recording(voice: &VoiceSnapshot, span: Option<Range<usize>>) -> Result<Recording, String> {
    let frozen = voice.freeze_audio()?;
    let (samples, rate) = crate::audio::wavio::read_mono_f32(&frozen.path)?;
    frozen.verify()?;
    let cut = samples.get(span.unwrap_or(0..samples.len())).ok_or_else(|| t!("voice-ref-invalid"))?;
    if rate == 0 || cut.is_empty()
        || cut.iter().any(|x| !x.is_finite()) || cut.iter().all(|x| *x == 0.0)
    {
        return Err(t!("voice-ref-invalid"));
    }
    Ok(Recording { samples: cut.to_vec(), rate })
}

impl Binding {
    fn checked_route(&self) -> Result<(Converter, Vec<Value>), String> {
        let rows = routes(&self.state, &self.runtime, self.input.rvc.is_some())?;
        let bound = resolve(&rows, &self.input, Some(&self.profile))?;
        for voice in std::iter::once(&self.source).chain(&self.target) {
            if !snapshot::same_snapshot_in(&self.state.voices_dir, voice)? {
                return Err(lib::CHANGED.into());
            }
        }
        Ok((bound, rows))
    }

    pub(super) fn verify(&self) -> Result<(), String> {
        self.checked_route().map(|_| ())
    }

    pub(super) fn locks(&self) -> Result<Vec<std::fs::File>, String> {
        let dir = &self.state.voices_dir;
        let mut locks = vec![lib::namespace_access(dir)?];
        for voice in std::iter::once(&self.source).chain(&self.target) {
            locks.push(lib::read_lock(dir, &voice.name)?);
            if let Some(parent) = &voice.parent {
                locks.push(lib::read_lock(dir, &parent.name)?);
            }
        }
        self.verify()?;
        Ok(locks)
    }

    pub(in crate::voices) fn generate(self, progress: &dyn Fn(Value)) -> Result<Value, String> {
        jobs::check_cancelled()?;
        progress(json!({"stage":"voice_transfer","msg":t!("voice-transfer-preparing"),"pct":5}));
        let source = recording(&self.source, self.input.span.clone())?;
        let target = self.target.as_ref().map(|voice| recording(voice, None)).transpose()?;
        let original = source.samples.clone();
        let rate = source.rate;
        let reference = target.as_ref().filter(|t| t.samples.len() == original.len()).map(|t| t.samples.clone());
        progress(json!({"stage":"voice_transfer","msg":t!("voice-transfer-generating"),"pct":25}));
        jobs::check_cancelled()?;
        let (bound, rows) = self.checked_route()?;
        let seed_vc = self.input.seed_vc.as_ref().map(|seed| seed.options.clone());
        let output = match (bound, target, &self.input.rvc) {
            (Converter::Reference(bound), Some(target), None) =>
                bound.run(&rows, ConversionInput { source, target, seed_vc }, &jobs::cancelled),
            (Converter::Packaged(bound), None, Some(request)) =>
                bound.run(&rows, (source, request.clone()), &jobs::cancelled),
            _ => return Err("missing_contract".into()),
        };
        jobs::check_cancelled()?;
        let output = output?;
        if output.rate != rate || output.samples.len() != original.len()
            || output.samples == original || reference.as_ref() == Some(&output.samples)
        {
            return Err(t!("voice-ref-invalid"));
        }
        let mut recipe = json!({
            "mode":"conversion", "method":self.input.method, "generation":self.input.generation,
            "reference_id":uuid::Uuid::new_v4().simple().to_string(),
            "source":self.input.source, "source_revision":self.input.source_revision,
            "span":self.input.span, "target":self.input.target, "target_revision":self.input.target_revision
        });
        if let Some(seed) = &self.input.seed_vc {
            self.verify()?;
            recipe["seed_vc"] = json!(seed);
        }
        if let Some(mean) = &self.input.meanvc2 {
            self.verify()?;
            recipe["meanvc2"] = json!(mean);
        }
        if let Some(rvc) = &self.input.rvc {
            self.verify()?;
            recipe["rvc"] = json!(rvc);
        }
        let dir = self.state.voices_dir.clone();
        let lang = self.source.card.lang.clone();
        // Neither speaker's consent nor transcript is a declaration about the new recording.
        super::finish_bound(&dir, lib::VoiceCard::default(), &lang, "", output, progress,
            Some(recipe), None, Some(self), || Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voices::{VoicePaths, transfer::compare};
    use slots::conversion_fixture as fixture;

    pub(super) fn isolated(root: &std::path::Path) -> AppState {
        let mut state = AppState::new(root);
        state.voices_dir = root.join("voices");
        state.models_root = root.join("models");
        state
    }

    pub(super) fn input(state: &AppState) -> Value {
        let dir = &state.voices_dir;
        std::fs::create_dir_all(dir).unwrap();
        for (name, sample) in [("Source", 0.5), ("Target", 0.25)] {
            crate::audio::wavio::write_mono_f32(&dir.join(format!("{name}.wav")), &[sample; 48000], 24000).unwrap();
            lib::write_card(dir, name, &lib::VoiceCard { consent:"permitted".into(), ..Default::default() }).unwrap();
        }
        json!({"mode":"conversion","source":"Source","target":"Target",
            "source_revision":lib::voice_revision(dir,"Source").unwrap(),
            "target_revision":lib::voice_revision(dir,"Target").unwrap(),
            "method":fixture::row()["route_id"],"generation":"g1","span":{"start":12000,"end":36000}})
    }

    #[tokio::test]
    async fn missing_handler_never_queues_or_reads_text() {
        let root = tempfile::tempdir().unwrap();
        let state = isolated(root.path());
        let body = input(&state);
        assert_eq!(prepare(state.clone(), body.clone()).err().unwrap(), "missing_contract");
        for (key, value) in [("source_revision",json!("old")),("target",json!("../B")),
            ("span",json!({"start":10,"end":10})),("text",json!("private"))] {
            let mut invalid = body.clone();
            invalid[key] = value;
            assert!(prepare(state.clone(), invalid).is_err());
        }
        assert!(state.jobs.list(None).await.is_empty());
        assert!(!super::super::preview_root(&state.voices_dir).exists());
    }

    #[test]
    fn incompatible_stage_and_revoked_generation_are_not_routes() {
        let mut row = fixture::row();
        let input: Request = serde_json::from_value(json!({"mode":"conversion","source":"A",
            "source_revision":"a","target":"B","target_revision":"b","generation":"g1",
            "method":row["route_id"]})).unwrap();
        let bound = resolve(&[row.clone()], &input, None).unwrap();
        row["release_id"] = "changed".into();
        assert!(resolve(&[row.clone()], &input, Some(bound.snapshot())).is_err());
        row["profile_stage"] = "tts".into();
        assert!(resolve(&[row], &input, None).is_err());
    }

    #[tokio::test]
    async fn seed_request_cannot_reuse_a_different_converter_or_changed_reference() {
        let root = tempfile::tempdir().unwrap();
        let state = isolated(root.path());
        let mut body = input(&state);
        body["seed_vc"] = json!({"release_id":"base","options":{"route":"v2_vc","seed":42,
            "num_inference_steps":30,"intelligibility_guidance_scale":0.7,"similarity_guidance_scale":0.7}});
        let parsed = serde_json::from_value::<Request>(body.clone()).unwrap();
        assert_eq!(resolve(&[fixture::row()], &parsed, None).err().as_deref(), Some("unavailable"));
        let target = state.voices_dir.join("Target.wav");
        crate::audio::wavio::write_mono_f32(&target, &[0.3; 48000], 24000).unwrap();
        assert_eq!(prepare(state.clone(), body).err().as_deref(), Some(lib::CHANGED));
        crate::audio::wavio::write_mono_f32(&target, &[], 24000).unwrap();
        assert!(snapshot::capture_in(&state.voices_dir, "Target", "current")
            .and_then(|voice| recording(&voice, None)).is_err());
    }

    #[tokio::test]
    async fn cancellation_then_consent_revocation_leave_no_copy() {
        let root = tempfile::tempdir().unwrap();
        let state = isolated(root.path());
        let body = input(&state);
        fixture::ROOT.set(state.voices_dir.clone()).unwrap();
        let paths = VoicePaths { repo_root:state.repo_root.clone(), models_root:state.models_root.clone(),
            voices_dir:state.voices_dir.clone() };
        let binding = prepare(state.clone(),body.clone()).unwrap();
        let (send, ready) = tokio::sync::oneshot::channel();
        let (resume, wait) = std::sync::mpsc::channel();
        let meta = jobs::JobMeta::new(jobs::JobKind::VoiceTransfer, Some("voice:transfer"));
        let id = state.jobs.enqueue(meta, Box::new(move |_| {
            let send = std::cell::RefCell::new(Some(send));
            binding.generate(&|event| {
                if event["pct"] == 25 {
                    send.borrow_mut().take().unwrap().send(()).unwrap();
                    wait.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
                }
            })
        })).await.unwrap();
        ready.await.unwrap();
        state.jobs.cancel(&id).await.unwrap();
        resume.send(()).unwrap();
        assert_eq!(state.jobs.wait(&id, 5).await.unwrap()["status"],"cancelled");
        assert!(!super::super::preview_root(&state.voices_dir).exists());

        tokio::task::spawn_blocking(move || {
            let result = prepare(state.clone(),body.clone()).unwrap().generate(&|_| {}).unwrap();
            assert_eq!(result["rate"],24000);
            assert_eq!(result["duration_s"],1.0);
            let id = result["id"].as_str().unwrap();
            let owner = crate::app::current_actor();
            let file = paths.voices_dir.join(".work/listen.wav");
            compare::sample(&paths,&owner,id,&file).unwrap();
            compare::sampled(&paths,&owner,id).unwrap();
            let dir = &paths.voices_dir;
            let source = snapshot::capture(&paths,"Source","current").unwrap();
            let bytes = std::fs::read(&file).unwrap();
            let failed = lib::save_transfer(dir,"Copy",&lib::VoiceCard::default(),"",&bytes,false,
                &source,|| Ok(()),|| {
                    assert!(dir.join("Copy.wav").is_file());
                    Err(lib::CHANGED.into())
                });
            assert_eq!(failed.unwrap_err(),lib::CHANGED);
            assert!(!dir.join("Copy.wav").exists() && !dir.join("Copy.json").exists());
            assert!(snapshot::same_snapshot(&paths,&source).unwrap());
            lib::patch_card(&paths.voices_dir,"Target",body["target_revision"].as_str().unwrap(),
                &json!({"consent":""})).unwrap();
            assert!(compare::sample(&paths,&owner,id,&file).is_err());
            let key = result["recipe"]["reference_id"].as_str().unwrap();
            assert!(compare::keep_selected(&paths,&owner,id,"Copy",None,Some((key,"g1"))).is_err());
            assert!(!paths.voices_dir.join("Copy.wav").exists());
        }).await.unwrap();
    }
}
