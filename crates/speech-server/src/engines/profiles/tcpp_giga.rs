use super::{slots::{self, Asr, Cancel, Check, Recognition, Session}, ProfileSnapshot};
use crate::engines::{acpp, recognition};
use dub_tcpp::{asr_options::{AsrOptions, Transcript}, metadata::{self, EngineRef, ModelProbe, Timing}, Build};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::Path;

// A compatibility constraint, not a release proof. Dub must admit this exact build.
const SOURCE: &str = "739b7c9c9c8d18ab208f29a9bc7bb637b612b77a";

struct Variant {
    id: &'static str,
    variant: &'static str,
    release: &'static str,
    quant: &'static str,
}

const V4: Variant = Variant {
    id: acpp::GIGAAM, variant: "gigaam-v4-e2e-rnnt",
    release: "442d9ac7b0e71f6db48ad8021600a51bf48509c8", quant: "q6_k",
};
const MULTILINGUAL: Variant = Variant {
    id: acpp::GIGAAM_MULTILINGUAL, variant: "gigaam-multilingual-v2-e2e-rnnt",
    release: "900498822f139362454a97a487a9e9778ca57b01", quant: "q4_k_m",
};

impl Variant {
    fn model(&self) -> &'static recognition::Model {
        recognition::model(self.id).expect("pinned GigaAM model")
    }

    fn registration(&self) -> slots::Registration {
        slots::Registration {
            route: slots::Route { engine: "transcribe.cpp", family: "gigaam", model: self.id,
                task: "asr", mode: acpp_server::Mode::Offline },
            unit: slots::Unit::Builtin(self.model().component),
            protocol: self.id, abi: "gguf", verify, handler: slots::Handler::Asr(plan),
        }
    }

    fn check_probe(&self, probe: &ModelProbe) -> Check<()> {
        if probe.arch != "gigaam" || probe.variant != self.variant || probe.roles != 1 {
            return Err("unsupported_variant");
        }
        if probe.sample_rate != Some(16_000) || probe.streaming || probe.auto_language
            || probe.buffered_stream || probe.vocabulary || probe.nemotron3_diar
            || !matches!(probe.max_timestamp, Some(Timing::None | Timing::Token))
        {
            return Err("unsupported_mode");
        }
        let languages = self.model().languages;
        if languages.len() != probe.languages.len()
            || !languages.iter().all(|code| probe.languages.iter().any(|tag| tag == *code))
        {
            return Err("invalid_language");
        }
        Ok(())
    }
}

pub(super) fn register() -> Vec<slots::Registration> {
    // SLOT-CORE permits only one ASR registration per slug.
    vec![V4.registration()]
}

fn variant(row: &Value) -> Check<&'static Variant> {
    match row["model"].as_str() {
        Some(acpp::GIGAAM) => Ok(&V4),
        Some(acpp::GIGAAM_MULTILINGUAL) => Ok(&MULTILINGUAL),
        _ => Err("unsupported_model"),
    }
}

fn verify(row: &Value) -> Check<()> {
    let model = variant(row)?;
    if row["release_id"] != model.release || row["variant"] != model.quant {
        return Err("unsupported_variant");
    }
    if row["planned_backend"] != "cpu" || !row["targets"].is_null()
        || !row["requestedTargetId"].is_null() || !row["plannedTargetId"].is_null()
        || !row["runningTargetId"].is_null()
        || (!row["requested_backend"].is_null() && row["requested_backend"] != "cpu")
    {
        return Err("unverified_route");
    }
    let session = FileSession {
        model, generation: row["generation"].as_str().ok_or("identity_unknown")?.to_owned(),
    };
    let snapshot = crate::jobs::current_components().ok_or("probe_required")?;
    let dir = engine_dir(&snapshot)?;
    let engine = EngineRef { engine_dir: &dir, build: Build::Cpu, expected_sha: SOURCE };
    session.probe(&snapshot, &engine, &crate::jobs::cancelled).map(|_| ())
}

fn engine_dir(snapshot: &crate::app::component_sessions::JobSnapshot) -> Check<std::path::PathBuf> {
    let engine = snapshot.acquire(Build::Cpu.dir()).map_err(|_| "missing_release")?;
    if let Some(ggml) = dub_tcpp::OWN_GGML {
        engine.lookup(&format!("models/{}/{ggml}", Build::Cpu.dir())).map_err(|_| "invalid_layout")?;
    }
    let library = engine.lookup(&format!("models/{}/{}", Build::Cpu.dir(), dub_tcpp::LIBRARY))
        .map_err(|_| "invalid_layout")?;
    let dir = library.parent().ok_or("invalid_layout")?;
    let release = dub_tcpp::probe_release(dir, Build::Cpu, SOURCE).map_err(|_| "unverified_release")?;
    engine.confirm(engine.generation(), false).map_err(|_| "generation_changed")?;
    if !release.device || !release.metadata_only || release.source_sha != SOURCE
        || release.commit != SOURCE[..12] || release.build != Build::Cpu
    {
        return Err("unsupported_abi");
    }
    Ok(dir.to_owned())
}

struct FileSession {
    model: &'static Variant,
    generation: String,
}

fn plan(profile: &ProfileSnapshot, cancelled: Cancel<'_>) -> Check<Box<dyn Session<Asr>>> {
    if cancelled() { return Err("cancelled"); }
    let selection = &profile.selection;
    if !selection.request.is_empty() || !selection.session.is_empty() || selection.target_id.is_some() {
        return Err("unsupported_mode");
    }
    let model = variant(selection.checked(None)?)?;
    Ok(Box::new(FileSession {
        model, generation: profile.binding[3].as_str().ok_or("identity_unknown")?.to_owned(),
    }))
}

fn check_weights(path: &Path, model: &recognition::Model, cancelled: Cancel<'_>) -> Check<()> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).map_err(|_| "model_missing")?;
    if file.metadata().map_err(|_| "invalid_layout")?.len() != model.download.size {
        return Err("size_mismatch");
    }
    let mut digest = Sha256::new();
    let mut buffer = [0; 65536];
    loop {
        if cancelled() { return Err("cancelled"); }
        let count = file.read(&mut buffer).map_err(|_| "read_failed")?;
        if count == 0 { break; }
        digest.update(&buffer[..count]);
    }
    let hash: String = digest.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
    if hash != model.download.sha256 { return Err("hash_mismatch"); }
    Ok(())
}

impl FileSession {
    fn probe(&self, snapshot: &crate::app::component_sessions::JobSnapshot, engine: &EngineRef<'_>,
        cancelled: Cancel<'_>) -> Check<(std::path::PathBuf, ModelProbe)>
    {
        let (unit, member) = recognition::recognition_member(self.model.id).map_err(|_| "unsupported_model")?;
        let weights = snapshot.acquire(unit).map_err(|_| "package_not_selected")?;
        if weights.generation() != self.generation { return Err("generation_changed"); }
        let path = weights.lookup(&member).map_err(|_| "invalid_layout")?;
        check_weights(&path, self.model.model(), cancelled)?;
        let probe = metadata::probe_model(engine, &path).map_err(|_| "probe_failed")?;
        self.model.check_probe(&probe)?;
        Ok((path, probe))
    }

    fn recognize(&self, pcm: &[f32], options: &AsrOptions, cancelled: Cancel<'_>) -> Check<Transcript> {
        let snapshot = crate::jobs::current_components().ok_or("probe_required")?;
        let dir = engine_dir(&snapshot)?;
        let engine = EngineRef { engine_dir: &dir, build: Build::Cpu, expected_sha: SOURCE };
        let (path, probe) = self.probe(&snapshot, &engine, cancelled)?;
        if probe.max_audio_ms.is_some_and(|ms| pcm.len() as u64 > ms.saturating_mul(16)) {
            return Err("audio_too_long");
        }
        let devices = metadata::devices(&engine).map_err(|_| "device_unavailable")?;
        let mut cpus = devices.iter().filter(|device| device.key.kind == "cpu");
        let cpu = cpus.next().ok_or("device_unavailable")?;
        if cpus.next().is_some() { return Err("target_conflict"); }
        if cancelled() { return Err("cancelled"); }
        let mut asr = dub_tcpp::TcppAsr::load_selected(&engine, &path, Some(&cpu.key))
            .map_err(|_| "model_load_failed")?;
        if !asr.actual_backend().eq_ignore_ascii_case("cpu")
            || asr.actual_device().is_none_or(|actual| actual.key != cpu.key)
        {
            return Err("device_changed");
        }
        if cancelled() { return Err("cancelled"); }
        asr.transcribe(pcm, options).map_err(|_| "recognition_failed")
    }

    fn run(&self, input: Recognition, cancelled: Cancel<'_>,
        recognize: impl FnOnce(&[f32], &AsrOptions) -> Check<Transcript>) -> Check<slots::Transcript>
    {
        if cancelled() { return Err("cancelled"); }
        if input.prompt.is_some() { return Err("unsupported_mode"); }
        if !self.model.model().languages.contains(&input.language.as_str()) {
            return Err("invalid_language");
        }
        let (pcm, rate) = crate::audio::wavio::read_mono_f32(&input.wav).map_err(|_| "invalid_audio")?;
        if rate != 16_000 || pcm.is_empty() || pcm.iter().any(|sample| !sample.is_finite()) {
            return Err("invalid_audio");
        }
        if cancelled() { return Err("cancelled"); }
        let options = AsrOptions { language: Some(input.language), vocabulary: Vec::new(), buffered: None };
        let result = recognize(&pcm, &options)?;
        if cancelled() { return Err("cancelled"); }
        if result.detected_language.is_some() && result.detected_language != options.language {
            return Err("invalid_language");
        }
        if result.text.trim().is_empty() { return Err("empty_speech"); }
        Ok(slots::Transcript {
            detected_language: result.detected_language,
            segments: vec![dub_asr::Segment {
                start: 0.0, end: 0.0, text: result.text, words: Vec::new(),
            }],
        })
    }
}

impl Session<Asr> for FileSession {
    fn process(&mut self, input: Recognition, cancelled: Cancel<'_>) -> Check<slots::Transcript> {
        self.run(input, cancelled, |pcm, options| self.recognize(pcm, options, cancelled))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{route_id, ProfileSelection};
    use serde_json::json;

    #[test]
    fn resolver_rejects_foreign_or_cold_routes_and_keeps_live_separate() {
        let mut row = json!({
            "engine":"transcribe.cpp","family":"gigaam","model":V4.id,"task":"asr","mode":"offline",
            "planned_backend":"cpu","backend":"cpu","installed":true,"available":true,
            "running":true,"usable":true,"protocol":V4.id,"abi":"gguf","generation":"g1",
            "release_id":V4.release,"variant":V4.quant,"files":[V4.model().file]
        });
        row["route_id"] = route_id(&row).into();
        let selection: ProfileSelection = serde_json::from_value(json!({"route_id":row["route_id"]})).unwrap();
        assert_eq!(selection.checked(None).unwrap()["model"], V4.id);
        let resolve = |row: &Value| slots::resolve::<Asr>("tcpp_giga", std::slice::from_ref(row),
            &selection, None).err().map(str::to_owned);
        assert_eq!(resolve(&row).as_deref(), Some("probe_required"));
        for (field, value, reason) in [
            ("release_id", json!(MULTILINGUAL.release), "unsupported_variant"),
            ("variant", json!("q8_0"), "unsupported_variant"),
            ("abi", json!("legacy"), "unsupported_abi"),
            ("installed", json!(false), "unavailable"),
            ("task", json!("live"), "route_changed"),
            ("targets", json!([]), "target_missing"),
        ] {
            let mut other = row.clone();
            other[field] = value;
            assert_eq!(resolve(&other).as_deref(), Some(reason));
        }
        row["engine"] = json!("audio.cpp");
        row["mode"] = json!("streaming");
        row["family"] = json!("gigaam_asr");
        assert!(slots::listening(&row).is_none());
    }

    #[test]
    fn a_source_revision_alone_never_authorizes_a_library() {
        let temp = tempfile::tempdir().unwrap();
        let error = dub_tcpp::probe_release(temp.path(), Build::Cpu, SOURCE).unwrap_err();
        assert!(error.contains("unverified_release"), "{error}");
    }

    #[test]
    fn neither_variant_accepts_a_switched_generation_before_open() {
        for model in [&V4, &MULTILINGUAL] {
            let mut registration = model.registration();
            registration.verify = |_| Ok(());
            let registry = slots::TestRegistry::new("tcpp_giga", vec![registration]).unwrap();
            let mut row = json!({
                "engine":"transcribe.cpp","family":"gigaam","model":model.id,"task":"asr","mode":"offline",
                "planned_backend":"cpu","backend":"cpu","installed":true,"available":true,
                "running":true,"usable":true,"protocol":model.id,"abi":"gguf","generation":"g1",
                "release_id":model.release,"variant":model.quant,"files":[model.model().file]
            });
            row["route_id"] = route_id(&row).into();
            let selection = serde_json::from_value(json!({"route_id":row["route_id"]})).unwrap();
            let bound = registry.bind::<Asr>(std::slice::from_ref(&row), &selection).unwrap().unwrap();
            assert_eq!(bound.open_checked(std::slice::from_ref(&row), &|| true).err(), Some("cancelled"));
            row["generation"] = json!("g2");
            assert_eq!(bound.open_checked(&[row], &|| false).err(), Some("generation_changed"));
        }
    }

    #[test]
    fn metadata_requires_the_exact_variant_and_language_set() {
        for model in [&V4, &MULTILINGUAL] {
            let mut probe = ModelProbe {
                arch: "gigaam".into(), variant: model.variant.into(), roles: 1, sample_rate: Some(16000),
                languages: model.model().languages.iter().rev().map(|s| s.to_string()).collect(),
                auto_language: false, streaming: false, max_audio_ms: None,
                max_timestamp: Some(Timing::Token), vocabulary: false, buffered_stream: false, nemotron3_diar: false,
            };
            model.check_probe(&probe).unwrap();
            probe.streaming = true;
            assert_eq!(model.check_probe(&probe), Err("unsupported_mode"));
            probe.streaming = false;
            probe.languages[0] = "ru-RU".into();
            assert_eq!(model.check_probe(&probe), Err("invalid_language"));
            probe.roles = 2;
            assert_eq!(model.check_probe(&probe), Err("unsupported_variant"));
        }
    }

    #[test]
    fn single_file_request_cancel_and_retry_do_not_invent_word_times() {
        let temp = tempfile::tempdir().unwrap();
        let wav = temp.path().join("file.wav");
        crate::audio::wavio::write_mono_f32(&wav, &[0.25; 1600], 16000).unwrap();
        let input = |lang: &str| Recognition { wav: wav.clone(), language: lang.into(), prompt: None };
        for (model, language) in [(&V4, "en"), (&MULTILINGUAL, "kk")] {
            assert_eq!(check_weights(&wav, model.model(), &|| false), Err("size_mismatch"));
            let session = FileSession { model, generation: "test".into() };
            for lang in ["", "auto", "ru-RU", "zh"] {
                assert_eq!(session.run(input(lang), &|| false, |_, _| panic!()).err(), Some("invalid_language"));
            }
            let answer = |text: &str| Ok(Transcript {
                text: text.into(), detected_language: None, timing: Timing::Token, words: vec![],
            });
            let stopped = std::cell::Cell::new(false);
            let stale = session.run(input(language), &|| stopped.get(), |_, _| {
                stopped.set(true);
                answer("late")
            });
            assert_eq!(stale.err(), Some("cancelled"));
            assert_eq!(session.run(input(language), &|| false, |_, _| answer(" ")).err(), Some("empty_speech"));
            let result = session.run(input(language), &|| false, |pcm, options| {
                assert_eq!(pcm.len(), 1600);
                assert_eq!(options.language.as_deref(), Some(language));
                assert!(options.vocabulary.is_empty() && options.buffered.is_none());
                answer("speech")
            }).unwrap();
            assert!(result.detected_language.is_none());
            assert_eq!(result.segments[0].text, "speech");
            assert!(result.segments[0].words.is_empty());
        }
    }
}
