use super::{slots::*, Parameter, ProfileSnapshot};
use crate::engines::acpp;
use acpp_server::{Backend, Mode, ServerConfig, TranscribeRequest};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const MODEL: &str = "nemotron-labs-unified-asr-0.6b";
const LIVE: &str = "nemotron-labs-unified-asr-0.6b-live";
const REVISION: &str = "b4e9896606dea32ab54d35ad8751e54864fb1af2";
const WEIGHTS: &str = "nemotron-labs-unified-asr-0.6b/nemotron-labs-unified-asr-0.6b-Q8_0.gguf";
const SHA256: &str = "53af479a0b724cf53a4c60931bac1808f5cee6d3c0fe52bbd29a310ad8fd662c";
pub(super) const LANGUAGES: [&str; 25] = [
    "bg", "hr", "cs", "da", "nl", "en", "et", "fi", "fr", "de", "el", "hu", "it",
    "lv", "lt", "mt", "pl", "pt", "ro", "sk", "sl", "es", "sv", "ru", "uk",
];
const LOOKAHEAD: &str = "parakeet.lookahead_ms";
const PRESETS: [(u32, u32); 6] = [
    (80, 80), (80, 160), (80, 240), (160, 400), (560, 560), (1040, 1040),
];

pub(super) fn register() -> Vec<Registration> {
    vec![
        registration(Mode::Offline, Handler::Asr(|snapshot, stop| {
            if stop() { return Err("cancelled"); }
            Ok(Box::new(Offline(snapshot.clone())))
        })),
        registration(Mode::Streaming, Handler::Live(|snapshot, stop| {
            Ok(Box::new(LiveSession {
                settings: UnifiedSettings::new(snapshot, stop)?, language: None,
            }))
        })),
    ]
}

fn registration(mode: Mode, handler: Handler) -> Registration {
    Registration {
        route: Route { engine: "audio.cpp", family: "parakeet_tdt", model: MODEL, task: "asr", mode },
        unit: Unit::Model { id: MODEL, variant: "q8_0", files: &[("weights", WEIGHTS)] },
        protocol: MODEL, abi: "gguf", handler, verify,
    }
}

pub(super) fn streaming(row: &Value) -> bool {
    row["engine"] == "audio.cpp" && row["family"] == "parakeet_tdt" && row["model"] == MODEL
        && row["task"] == "asr" && row["mode"] == "streaming"
}

pub(super) fn rules() -> Value {
    json!({"session":{(LOOKAHEAD):{"type":"integer","enum":PRESETS.map(|(c,r)| c+r)}}, "request":{}})
}

fn weights(generation: &str) -> Check<PathBuf> {
    let job = crate::jobs::current_components().ok_or("probe_required")?;
    pinned_weights(&job, generation)
}

fn pinned_weights(job: &crate::app::component_sessions::JobSnapshot, generation: &str) -> Check<PathBuf> {
    let lease = job.acquire(MODEL).map_err(|_| "package_not_selected")?;
    lease.confirm(generation, true)
        .map_err(|_| "generation_changed")?;
    let path = lease.lookup(&format!("models/{WEIGHTS}")).map_err(|_| "invalid_layout")?;
    if !speech_setup::generation_intact(&path, SHA256).map_err(|_| "verification_failed")? {
        return Err("unsupported_release");
    }
    Ok(path)
}

fn verify(row: &Value) -> Check<()> {
    if row["release_id"] != REVISION || row.get("variant").is_some_and(|v| v != "q8_0")
        || row["runningReleaseId"] != REVISION
    {
        return Err("unsupported_release");
    }
    if row["restartRequired"] == true || row["plannedTargetId"] != row["runningTargetId"] {
        return Err("target_conflict");
    }
    if row["actual_device"].as_u64().and_then(|n| u32::try_from(n).ok()).is_none() {
        return Err("target_missing");
    }
    let mut selected = row["packages"].as_array().ok_or("packages_absent")?.iter()
        .filter(|pkg| pkg["selected"] == true);
    let pkg = selected.next().ok_or("package_not_selected")?;
    if selected.next().is_some() || pkg["installed"] != true || pkg["restartRequired"] == true
        || !row["packageReason"].is_null() || pkg["variant"] != "q8_0"
        || pkg["unitId"] != MODEL || pkg["targetId"] != row["plannedTargetId"]
        || ["route_id", "release_id", "generation", "revision", "protocol", "abi", "files"]
            .iter().any(|&key| pkg[key] != row[key])
    {
        return Err("package_conflict");
    }
    let [file] = row["files"].as_array().ok_or("invalid_layout")?.as_slice() else {
        return Err("invalid_layout");
    };
    if file["role"] != "weights" || file["bytes"] != 740361088 || file["missing"] != false
        || file.get("sha256").is_some_and(|sha| sha != SHA256)
    {
        return Err("unsupported_release");
    }
    // Catalogue reads are not inference jobs. Check the actual generation again
    // against the job (file) or the admitted microphone snapshot (stream).
    row["generation"].as_str().filter(|g| !g.is_empty()).ok_or("identity_unknown")?;
    Ok(())
}

#[derive(Clone, PartialEq)]
struct Binding {
    backend: Backend,
    device: u32,
    generation: String,
}

impl Binding {
    fn new(snapshot: &ProfileSnapshot, mode: Mode) -> Check<Self> {
        let binding = &snapshot.binding;
        if binding[0] != REVISION || binding[1] != MODEL || binding[2] != "gguf" {
            return Err("unsupported_release");
        }
        let backend = [Backend::Cpu, Backend::Cuda, Backend::Vulkan, Backend::Metal].into_iter()
            .find(|&backend| super::route_id(&json!({
                "engine":"audio.cpp","family":"parakeet_tdt","model":MODEL,"task":"asr",
                "mode":mode,"planned_backend":acpp::backend_key(backend)
            })) == snapshot.selection.route_id).ok_or("route_changed")?;
        let device = snapshot.actual_device.as_u64().and_then(|n| u32::try_from(n).ok())
            .ok_or("target_missing")?;
        let generation = binding[3].as_str().filter(|s| !s.is_empty()).ok_or("identity_unknown")?;
        Ok(Self { backend, device, generation: generation.into() })
    }

    fn check<'a>(&self, config: &'a ServerConfig, mode: Mode, path: &Path) -> Check<&'a acpp_server::ModelEntry> {
        if config.backend != self.backend { return Err("backend_conflict"); }
        if config.device != self.device { return Err("target_conflict"); }
        let id = if mode == Mode::Streaming { LIVE } else { MODEL };
        let mut entries = config.models.iter().filter(|entry| entry.id == id);
        let entry = entries.next().ok_or("unsupported_model")?;
        if entries.next().is_some() || entry.family != "parakeet_tdt" || entry.task != "asr"
            || entry.mode != mode || entry.path != path || !entry.default_request_options.is_empty()
            || !entry.session_options.get("parakeet_tdt.require_unified").is_some_and(|v| v == true || v == "true")
            || entry.requires_ultra()
        {
            return Err("generation_changed");
        }
        Ok(entry)
    }
}

#[derive(Clone, PartialEq)]
pub(crate) struct UnifiedSettings {
    pub(crate) left_ms: u32,
    pub(crate) chunk_ms: u32,
    pub(crate) right_ms: u32,
    binding: Binding,
}

impl UnifiedSettings {
    pub(crate) fn new(snapshot: &ProfileSnapshot, stop: Cancel<'_>) -> Check<Self> {
        if stop() { return Err("cancelled"); }
        snapshot.selection.check_fields(&rules())?;
        let (chunk_ms, right_ms) = match snapshot.selection.session.get(LOOKAHEAD) {
            None => PRESETS[5],
            Some(Parameter::Integer(ms)) => PRESETS.into_iter()
                .find(|&(c, r)| u64::from(c + r) == *ms).ok_or("invalid_parameter")?,
            _ => return Err("invalid_parameter"),
        };
        Ok(Self { left_ms: 5600, chunk_ms, right_ms, binding: Binding::new(snapshot, Mode::Streaming)? })
    }

    fn check(&self, config: &ServerConfig, path: &Path) -> Check<()> {
        let entry = self.binding.check(config, Mode::Streaming, path)?;
        for (key, ms) in [
            ("parakeet_tdt.left_context_sec", self.left_ms),
            ("parakeet_tdt.audio_chunk_duration_sec", self.chunk_ms),
            ("parakeet_tdt.right_context_sec", self.right_ms),
        ] {
            let value = entry.session_options.get(key).ok_or("invalid_parameter")?;
            let seconds = match value {
                Value::String(s) => s.parse::<f64>().ok(),
                _ => value.as_f64(),
            };
            if seconds != Some(f64::from(ms) / 1000.0) { return Err("invalid_parameter"); }
        }
        Ok(())
    }
}

fn language(lang: &str) -> Check<Option<&str>> {
    match lang {
        "" | "auto" => Ok(None),
        code if LANGUAGES.contains(&code) => Ok(Some(code)),
        _ => Err("unsupported_language"),
    }
}

struct LiveSession {
    settings: UnifiedSettings,
    language: Option<String>,
}

impl LiveSession {
    fn check_language<'a>(&self, model: &str, lang: &'a str) -> Check<&'a str> {
        if model != LIVE { return Err("unsupported_model"); }
        let code = language(lang)?.unwrap_or("auto");
        if self.language.as_deref().is_some_and(|old| old != code) {
            return Err("language_changed");
        }
        Ok(code)
    }
}

impl Session<Live> for LiveSession {
    fn process(&mut self, frame: LiveFrame, stop: Cancel<'_>) -> Check<LiveResult> {
        match frame {
            LiveFrame::Reset => {
                self.language = None;
                Ok(LiveResult::Done)
            }
            LiveFrame::Flush => Ok(LiveResult::Done),
            LiveFrame::OpenAsr { server, model, lang, job } => {
                if stop() { return Err("cancelled"); }
                let code = self.check_language(model, &lang)?;
                let path = pinned_weights(&job, &self.settings.binding.generation)?;
                self.settings.check(server.config(), &path)?;
                if stop() { return Err("cancelled"); }
                let request = server.live_asr(model, code, None).map_err(|e| acpp::localize(&e));
                if stop() { return Err("cancelled"); }
                if request.is_ok() { self.language = Some(code.into()); }
                Ok(LiveResult::Opened(request))
            }
            _ => Err("unsupported_stage"),
        }
    }
}

struct Offline(ProfileSnapshot);

fn transcribe(wav: &Path, lang: Option<&str>, stop: Cancel<'_>,
    decode: impl FnOnce(&TranscribeRequest) -> Check<acpp_server::Transcript>) -> Check<Transcript>
{
    if stop() { return Err("cancelled"); }
    let (pcm, rate) = crate::audio::wavio::read_mono_f32(wav).map_err(|_| "invalid_audio")?;
    if rate != 16_000 || pcm.is_empty() || pcm.iter().any(|x| !x.is_finite()) {
        return Err("invalid_audio");
    }
    let samples = pcm.len();
    drop(pcm);
    if stop() { return Err("cancelled"); }
    let result = decode(&TranscribeRequest {
        model: MODEL.into(), wav: wav.into(), prompt: None, language: lang.map(str::to_owned),
        options: Default::default(), within: None,
    });
    if stop() { return Err("cancelled"); }
    transcript(result?, samples, lang)
}

fn transcript(result: acpp_server::Transcript, samples: usize, hint: Option<&str>) -> Check<Transcript> {
    let detected_language = result.language.filter(|s| !s.trim().is_empty() && s != "auto");
    if detected_language.as_deref().is_some_and(|s| !LANGUAGES.contains(&s)) {
        return Err("invalid_language");
    }
    let mut words = Vec::new();
    for w in result.words {
        if !(w.start >= 0.0 && w.end >= w.start && w.end <= samples as f64 / 16_000.0)
            || words.last().is_some_and(|last: &dub_asr::Word| last.start > w.start)
        {
            return Err("invalid_timing");
        }
        words.push(dub_asr::Word { word: w.text, start: w.start, end: w.end });
    }
    let mut segments = Vec::new();
    if !result.text.trim().is_empty() {
        segments.push(dub_asr::Segment {
            start: words.first().map_or(0.0, |w| w.start),
            end: words.last().map_or(samples as f64 / 16_000.0, |w| w.end),
            text: result.text, words,
        });
    }
    Ok(Transcript { segments, detected_language: detected_language.filter(|_| hint.is_none()) })
}

impl Session<Asr> for Offline {
    fn process(&mut self, input: Recognition, stop: Cancel<'_>) -> Check<Transcript> {
        if stop() { return Err("cancelled"); }
        if input.prompt.is_some() { return Err("unsupported_prompt"); }
        let lang = language(&input.language)?;
        let binding = Binding::new(&self.0, Mode::Offline)?;
        let path = weights(&binding.generation)?;
        super::with_asr_server(&self.0, MODEL, stop, |server| {
            binding.check(server.config(), Mode::Offline, &path)?;
            transcribe(&input.wav, lang, stop, |request| {
                server.transcribe_details(request).map_err(|_| "transcription_failed")
            })
        })
    }
}

pub(super) fn batch<'a>(routes: &'a [Value], bound: &Bound<'_, Asr>, files: &[PathBuf],
    lang: &str, stop: Cancel<'_>) -> Result<Vec<Result<Transcript, String>>, &'a str>
{
    if stop() { return Err("cancelled"); }
    if files.is_empty() { return Err("invalid_audio"); }
    let lang = language(lang)?;
    let checked = super::slots::resolve::<Asr>("tcpp_unified", routes, bound.selection(),
        Some(bound.snapshot()))?.ok_or("missing_contract")?;
    let profile = checked.snapshot();
    let binding = Binding::new(profile, Mode::Offline)?;
    let path = weights(&binding.generation)?;
    super::with_asr_server(profile, MODEL, stop, |server| {
        binding.check(server.config(), Mode::Offline, &path)?;
        run_batch(files, stop, |file| transcribe(file, lang, stop, |request| {
            server.transcribe_details(request).map_err(|_| "transcription_failed")
        }))
    })
}

fn run_batch(files: &[PathBuf], stop: Cancel<'_>, mut decode: impl FnMut(&Path) -> Check<Transcript>)
    -> Check<Vec<Result<Transcript, String>>>
{
    let mut results = Vec::with_capacity(files.len());
    for file in files {
        if stop() { return Err("cancelled"); }
        let result = decode(file);
        if stop() || matches!(result, Err("cancelled")) { return Err("cancelled"); }
        results.push(result.map_err(String::from));
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::profiles::{self, ProfileSelection};

    fn route(mode: Mode) -> (Value, ProfileSelection) {
        let mut row = json!({
            "engine":"audio.cpp","family":"parakeet_tdt","task":"asr","model":MODEL,"mode":mode,
            "release_id":REVISION,"runningReleaseId":REVISION,"variant":"q8_0","generation":"g1",
            "abi":"gguf","protocol":MODEL,"installed":true,"available":true,"usable":true,"running":true,
            "backend":"cpu","planned_backend":"cpu","actual_device":0,
            "files":[{"role":"weights","sha256":SHA256,"bytes":740361088,"missing":false}]
        });
        row["route_id"] = profiles::route_id(&row).into();
        let mut pkg = row.clone();
        pkg["selected"] = true.into();
        pkg["unitId"] = MODEL.into();
        row["packages"] = json!([pkg]);
        let selection = serde_json::from_value(json!({"route_id":row["route_id"]})).unwrap();
        (row, selection)
    }

    #[test]
    fn eng_routes_unified_requires_verified_package_release_and_target() {
        for mode in [Mode::Offline, Mode::Streaming] {
            let (row, selection) = route(mode);
            let mut rows = [row];
            profiles::describe(&mut rows);
            assert_eq!(rows[0]["selectable"], true);
            assert_eq!(rows[0]["profile_slug"], "tcpp_unified");
            let mut cold = rows.clone();
            cold[0]["running"] = false.into();
            cold[0]["usable"] = false.into();
            assert_eq!(profiles::resolve(&cold, &selection, None).unwrap_err(), "probe_required");
            for (key, value, expected) in [
                ("release_id", json!("other"), "unsupported_release"),
                ("runningReleaseId", json!("other"), "unsupported_release"),
                ("abi", json!("legacy"), "unsupported_abi"),
                ("protocol", json!("legacy"), "unsupported_protocol"),
                ("installed", json!(false), "unavailable"),
                ("runningTargetId", json!("another"), "target_conflict"),
                ("files", json!([{"role":"library"}]), "package_conflict"),
                ("packages", json!([]), "package_not_selected"),
                ("packages", json!([{"selected":true,"installed":true,"unitId":"nemotron"}]), "package_conflict"),
                ("actual_device", Value::Null, "target_missing"),
                ("backend", json!("cuda"), "backend_conflict"),
                ("generation", json!("g2"), "package_conflict"),
            ] {
                let mut changed = rows.clone();
                changed[0][key] = value;
                assert_eq!(profiles::resolve(&changed, &selection, None).unwrap_err(), expected);
            }
            for (key, value) in [("role", json!("library")), ("bytes", json!(1)), ("sha256", json!("bad"))] {
                let mut changed = rows.clone();
                changed[0]["files"][0][key] = value.clone();
                changed[0]["packages"][0]["files"][0][key] = value;
                assert_eq!(profiles::resolve(&changed, &selection, None).unwrap_err(), "unsupported_release");
            }
            rows[0]["model"] = "nemotron".into();
            assert!(profiles::resolve(&rows, &selection, None).is_err());
        }
        let (live, selection) = route(Mode::Streaming);
        assert!(profiles::slots::resolve::<Asr>("tcpp_unified", &[live], &selection, None).is_err());
    }

    fn registry() -> TestRegistry {
        let registrations = register();
        TestRegistry::new("tcpp_unified", registrations).unwrap()
    }

    fn config(chunk: u32, right: u32) -> ServerConfig {
        let mut entry = acpp_server::ModelEntry::parakeet_tdt(LIVE, Path::new(WEIGHTS));
        entry.mode = Mode::Streaming;
        entry.session_options.clear();
        for (key, value) in [
            ("parakeet_tdt.require_unified", json!("true")),
            ("parakeet_tdt.left_context_sec", json!("5.6")),
            ("parakeet_tdt.audio_chunk_duration_sec", json!((chunk as f64 / 1000.0).to_string())),
            ("parakeet_tdt.right_context_sec", json!(right as f64 / 1000.0)),
        ] {
            entry.session_options.insert(key.into(), value);
        }
        ServerConfig {
            exe: PathBuf::new(), data_dir: PathBuf::new(), backend: Backend::Cpu, device: 0,
            threads: 1, models: vec![entry], log: false,
        }
    }

    #[test]
    fn eng_routes_unified_reloads_all_six_delays_before_open() {
        let (row, mut selection) = route(Mode::Streaming);
        let registry = registry();
        let routes = &[row];
        for (ms, chunk, right) in [(160,80,80),(240,80,160),(320,80,240),(560,160,400),
            (1120,560,560),(2080,1040,1040)]
        {
            selection.session.insert(LOOKAHEAD.into(), Parameter::Integer(ms));
            let restored = serde_json::from_value(json!(selection)).unwrap();
            let bound = registry.bind::<Live>(routes, &restored).unwrap().unwrap();
            let settings = UnifiedSettings::new(bound.snapshot(), &|| false).unwrap();
            assert_eq!((settings.left_ms, settings.chunk_ms, settings.right_ms), (5600, chunk, right));
            let valid = config(chunk, right);
            let check = |config: &ServerConfig| settings.check(config, Path::new(WEIGHTS));
            check(&valid).unwrap();
            for key in ["parakeet_tdt.require_unified", "parakeet_tdt.audio_chunk_duration_sec",
                "parakeet_tdt.left_context_sec", "parakeet_tdt.right_context_sec"]
            {
                let mut wrong = valid.clone();
                wrong.models[0].session_options.insert(key.into(), json!(false));
                assert!(check(&wrong).is_err());
            }
            let mut wrong = valid.clone();
            wrong.device = 1;
            assert_eq!(check(&wrong), Err("target_conflict"));
            wrong.backend = Backend::Cuda;
            assert_eq!(check(&wrong), Err("backend_conflict"));
            let mut wrong = valid.clone();
            wrong.models[0].id = MODEL.into();
            assert_eq!(check(&wrong), Err("unsupported_model"));
            assert!(settings.check(&valid, Path::new("foreign")).is_err());
            let mut session = bound.open_checked(routes, &|| false).unwrap();
            assert!(matches!(session.process(LiveFrame::Recognize { pcm16k: vec![0.1], lang: "ru".into() },
                &|| false), Err("unsupported_stage")));
            assert!(matches!(session.process(LiveFrame::Flush, &|| false), Ok(LiveResult::Done)));
            assert!(matches!(session.process(LiveFrame::Reset, &|| true), Ok(LiveResult::Done)));
        }
        for invalid in [0, 161, 2081, u64::MAX] {
            selection.session.insert(LOOKAHEAD.into(), Parameter::Integer(invalid));
            assert!(matches!(registry.bind::<Live>(routes, &selection), Err("invalid_parameter")));
        }
    }

    #[test]
    fn eng_routes_unified_language_is_fixed_until_reset() {
        let (row, selection) = route(Mode::Streaming);
        let registry = registry();
        let bound = registry.bind::<Live>(&[row], &selection).unwrap().unwrap();
        assert!(matches!(UnifiedSettings::new(bound.snapshot(), &|| true), Err("cancelled")));
        let settings = UnifiedSettings::new(bound.snapshot(), &|| false).unwrap();
        assert_eq!((settings.chunk_ms, settings.right_ms), (1040, 1040));
        let mut session = LiveSession { settings, language: None };
        assert_eq!(session.check_language(MODEL, "en"), Err("unsupported_model"));
        for code in LANGUAGES {
            assert_eq!(language(code), Ok(Some(code)));
            assert_eq!(session.check_language(LIVE, code), Ok(code));
        }
        for code in ["", "auto"] {
            assert_eq!(language(code), Ok(None));
            assert_eq!(session.check_language(LIVE, code), Ok("auto"));
        }
        for code in ["zh", "en-US", "AUTO"] {
            assert_eq!(session.check_language(LIVE, code), Err("unsupported_language"));
        }
        session.language = Some("ru".into());
        session.process(LiveFrame::Flush, &|| false).unwrap();
        assert_eq!(session.check_language(LIVE, "en"), Err("language_changed"));
        session.process(LiveFrame::Reset, &|| true).unwrap();
        assert_eq!(session.check_language(LIVE, "en"), Ok("en"));
    }

    fn native(text: &str) -> acpp_server::Transcript {
        acpp_server::Transcript {
            text: text.into(), language: Some("fr".into()), segments: vec![], native_vad: None,
            words: vec![acpp_server::TranscriptWord {
                text: text.into(), start: 0.01, end: 0.04, confidence: 0.9,
            }],
        }
    }

    #[test]
    fn eng_routes_unified_batch_keeps_order_errors_times_and_cancellation() {
        let dir = tempfile::tempdir().unwrap();
        let files = ["a.wav", "bad.wav", "b.wav"].map(|name| dir.path().join(name));
        for path in [&files[0], &files[2]] {
            crate::audio::wavio::write_mono_f32(path, &[0.2; 1600], 16000).unwrap();
        }
        let results = run_batch(&files, &|| false, |path| transcribe(path, Some("fr"), &|| false, |request| {
            assert_eq!(request.model, MODEL);
            assert_eq!(request.language.as_deref(), Some("fr"));
            assert!(request.prompt.is_none() && request.options.is_empty());
            Ok(native(if request.wav == files[0] { "Bonjour !" } else { "B?" }))
        })).unwrap();
        assert_eq!(results.len(), 3);
        let first = results[0].as_ref().unwrap();
        assert_eq!(first.segments[0].text, "Bonjour !");
        assert_eq!(first.segments[0].words[0].end, 0.04);
        assert_eq!(first.detected_language, None);
        assert_eq!(results[1].as_ref().err().unwrap(), "invalid_audio");
        assert_eq!(results[2].as_ref().unwrap().segments[0].text, "B?");
        let stopped = std::cell::Cell::new(false);
        assert!(matches!(run_batch(&files, &|| stopped.get(), |_| {
            stopped.set(true);
            transcript(native("A"), 1600, None)
        }), Err("cancelled")));
        let mut result = native("Text.");
        result.words.clear();
        let output = transcript(result, 1600, None).unwrap();
        assert_eq!(output.detected_language.as_deref(), Some("fr"));
        assert_eq!(output.segments[0].text, "Text.");
        assert!(output.segments[0].words.is_empty());
        let mut invalid = native("bad");
        invalid.words[0].end = f64::NAN;
        assert!(matches!(transcript(invalid, 1600, None), Err("invalid_timing")));
    }

    #[test]
    fn eng_routes_unified_offline_rechecks_before_dispatch() {
        let (row, selection) = route(Mode::Offline);
        let registry = registry();
        let mut rows = [row];
        let bind = |rows: &[Value]| registry.bind::<Asr>(rows, &selection).unwrap().unwrap();
        let input = || Recognition { wav: PathBuf::new(), language: "zh".into(), prompt: None };
        assert!(matches!(bind(&rows).run(&rows, input(), &|| true), Err("cancelled")));
        assert!(matches!(bind(&rows).run(&rows, input(), &|| false), Err("unsupported_language")));
        assert!(matches!(UnifiedSettings::new(bind(&rows).snapshot(), &|| false), Err("route_changed")));
        let old = bind(&rows);
        rows[0]["generation"] = "g2".into();
        assert!(matches!(old.run(&rows, input(), &|| false), Err("generation_changed")));
    }
}
