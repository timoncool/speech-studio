use super::{slots::*, Parameter, ProfileSnapshot};
use acpp_server::Mode;
use dub_tcpp::{
    asr_options::{AsrOptions, BufferedContext, Transcript as NativeTranscript},
    metadata::{self, DeviceInfo, DeviceKey, EngineRef, ModelProbe, Timing},
    Build, TcppAsr, TcppStream,
};
use serde_json::{json, Value};
use std::{path::PathBuf, sync::Arc};

const MODEL: &str = "nemotron-labs-unified-asr-0.6b";
const REVISION: &str = "b4e9896606dea32ab54d35ad8751e54864fb1af2";
const WEIGHTS: &str = "nemotron-labs-unified-asr-0.6b/nemotron-labs-unified-asr-0.6b-Q8_0.gguf";
const SHA256: &str = "53af479a0b724cf53a4c60931bac1808f5cee6d3c0fe52bbd29a310ad8fd662c";
const LANGUAGES: [&str; 25] = [
    "bg", "hr", "cs", "da", "nl", "en", "et", "fi", "fr", "de", "el", "hu", "it",
    "lv", "lt", "mt", "pl", "pt", "ro", "sk", "sl", "es", "sv", "ru", "uk",
];
const LOOKAHEAD: &str = "parakeet.lookahead_ms";
const PRESETS: [(u32, u32); 6] = [
    (80, 80), (80, 160), (80, 240), (160, 400), (560, 560), (1040, 1040),
];

pub(super) fn register() -> Vec<Registration> {
    vec![
        registration(Mode::Offline, Handler::Asr(|snapshot, cancelled| {
            Ok(Box::new(load(snapshot, cancelled)?))
        })),
        registration(Mode::Streaming, Handler::Live(|snapshot, cancelled| {
            let context = context(snapshot)?;
            let release = Release::open(&snapshot.binding[4], &snapshot.binding[3],
                &snapshot.actual_device, cancelled)?;
            Ok(Box::new(Buffered::new(context, move |options: &AsrOptions| {
                let stream = TcppStream::new_selected(&release.engine(), &release.weights,
                    Some(&release.device), options).map_err(|_| "stream_open_failed")?;
                release.check_device(stream.actual_device(), stream.actual_backend())?;
                Ok(stream)
            })))
        })),
    ]
}

fn registration(mode: Mode, handler: Handler) -> Registration {
    Registration {
        route: Route { engine: "transcribe.cpp", family: "parakeet", model: MODEL, task: "asr", mode },
        unit: Unit::Model { id: MODEL, variant: "q8_0", files: &[("weights", WEIGHTS)] },
        protocol: MODEL, abi: "gguf", handler, verify,
    }
}

pub(super) fn streaming(row: &Value) -> bool {
    row["engine"] == "transcribe.cpp" && row["family"] == "parakeet" && row["model"] == MODEL
        && row["task"] == "asr" && row["mode"] == "streaming"
}

pub(super) fn rules() -> Value {
    json!({"session":{(LOOKAHEAD):{"type":"integer","enum":PRESETS.map(|(c,r)| c+r)}}, "request":{}})
}

fn context(snapshot: &ProfileSnapshot) -> Check<BufferedContext> {
    let (chunk_ms, right_ms) = match snapshot.selection.session.get(LOOKAHEAD) {
        None => PRESETS[5],
        Some(Parameter::Integer(ms)) => PRESETS.into_iter()
            .find(|&(c, r)| u64::from(c + r) == *ms).ok_or("invalid_parameter")?,
        _ => return Err("invalid_parameter"),
    };
    Ok(BufferedContext { left_ms: 5600, chunk_ms, right_ms })
}

fn verify(row: &Value) -> Check<()> {
    if row["release_id"] != REVISION || row["variant"] != "q8_0"
        || (!row["runningReleaseId"].is_null() && row["runningReleaseId"] != REVISION)
    {
        return Err("unsupported_release");
    }
    if row["restartRequired"] == true || row["plannedTargetId"] != row["runningTargetId"] {
        return Err("target_conflict");
    }
    if let Some(packages) = row.get("packages") {
        let mut selected = packages.as_array().ok_or("packages_absent")?.iter()
            .filter(|pkg| pkg["selected"] == true);
        let pkg = selected.next().ok_or("package_not_selected")?;
        if selected.next().is_some() || pkg["installed"] != true || pkg["restartRequired"] == true
            || pkg["unitId"] != MODEL || pkg["targetId"] != row["plannedTargetId"]
            || ["route_id", "release_id", "variant", "generation", "revision", "protocol", "abi"]
                .iter().any(|&key| pkg[key] != row[key])
        {
            return Err("package_conflict");
        }
    }
    let release = Release::open(&row["files"], &row["generation"], &row["actual_device"],
        &crate::jobs::cancelled)?;
    if row["backend"] != release.backend { return Err("backend_conflict"); }
    Ok(())
}

fn metadata_check(probe: &ModelProbe) -> Check<()> {
    if probe.arch != "parakeet" || probe.variant != MODEL || probe.roles & metadata::ASR == 0
        || probe.sample_rate != Some(16_000) || probe.max_timestamp != Some(Timing::Token)
        || probe.max_audio_ms.is_some()
    {
        return Err("unsupported_model");
    }
    if !probe.streaming || !probe.buffered_stream { return Err("unsupported_mode"); }
    if !LANGUAGES.iter().all(|&lang| probe.languages.iter().any(|l| l == lang)) {
        return Err("unsupported_language");
    }
    Ok(())
}

struct Release {
    _lease: Arc<crate::app::component_sessions::Lease>,
    weights: PathBuf,
    engine_dir: PathBuf,
    build: Build,
    source: String,
    backend: &'static str,
    device: DeviceKey,
}

impl Release {
    fn engine(&self) -> EngineRef<'_> {
        EngineRef { engine_dir: &self.engine_dir, build: self.build, expected_sha: &self.source }
    }

    fn check_device(&self, actual: Option<&DeviceInfo>, backend: &str) -> Check<()> {
        if actual.map(|d| &d.key) != Some(&self.device) { return Err("target_conflict"); }
        if backend != self.backend { return Err("backend_conflict"); }
        Ok(())
    }

    fn open(files: &Value, generation: &Value, actual: &Value, cancelled: Cancel<'_>) -> Check<Self> {
        if cancelled() { return Err("cancelled"); }
        let files = files.as_array().ok_or("invalid_layout")?;
        let member = |role: &str| {
            let mut found = files.iter().filter(|f| f["role"] == role);
            let file = found.next().ok_or("missing_release")?;
            if found.next().is_some() { return Err("invalid_layout"); }
            Ok(file)
        };
        let weights = member("weights")?;
        if weights["sha256"] != SHA256 || weights["bytes"] != 740361088 {
            return Err("unsupported_release");
        }
        let library = member("library")?;
        let (build, backend) = [(Build::Cpu, "cpu"), (Build::Cuda, "cuda"), (Build::Vulkan, "vulkan")]
            .into_iter().find(|(build, _)| library["unitId"] == build.dir()).ok_or("unsupported_abi")?;
        let source = library["source_sha"].as_str().ok_or("missing_release")?;
        let device = DeviceKey {
            kind: actual["kind"].as_str().ok_or("target_missing")?.into(),
            uuid: actual["uuid"].as_str().map(str::to_owned),
            id: actual["id"].as_str().map(str::to_owned),
        };
        if device.kind.trim().is_empty() || [device.uuid.as_ref(), device.id.as_ref()].into_iter()
            .flatten().any(|s| s.trim().is_empty())
        {
            return Err("target_missing");
        }
        let snapshot = crate::jobs::current_components().ok_or("probe_required")?;
        let lease = snapshot.acquire(MODEL).map_err(|_| "package_not_selected")?;
        lease.confirm(generation.as_str().ok_or("identity_unknown")?, true)
            .map_err(|_| "generation_changed")?;
        let weights = lease.lookup(&format!("models/{WEIGHTS}")).map_err(|_| "invalid_layout")?;
        let dll = lease.lookup(&format!("models/{}/{}", build.dir(), dub_tcpp::LIBRARY))
            .map_err(|_| "invalid_layout")?;
        let engine_dir = dll.parent().ok_or("invalid_layout")?.to_owned();
        let release = dub_tcpp::probe_release(&engine_dir, build, source).map_err(|_| "unverified_release")?;
        if release.source_sha != source || release.build != build || !release.device || !release.metadata_only
            || source.get(..12) != Some(release.commit.as_str())
        {
            return Err("unsupported_abi");
        }
        let selected = Self { _lease: lease, weights, engine_dir, build, source: source.into(), backend, device };
        let engine = selected.engine();
        let devices = metadata::devices(&engine).map_err(|_| "device_unavailable")?;
        if devices.iter().filter(|d| d.key == selected.device).count() != 1 {
            return Err("device_unavailable");
        }
        if cancelled() { return Err("cancelled"); }
        let probe = metadata::probe_model(&engine, &selected.weights).map_err(|_| "probe_failed")?;
        metadata_check(&probe)?;
        if cancelled() { return Err("cancelled"); }
        Ok(selected)
    }
}

fn options(language: &str, buffered: Option<BufferedContext>) -> Check<AsrOptions> {
    if !LANGUAGES.contains(&language) { return Err("unsupported_language"); }
    Ok(AsrOptions { language: Some(language.into()), vocabulary: Vec::new(), buffered })
}

fn transcript(result: NativeTranscript, samples: usize) -> Check<Transcript> {
    let detected_language = result.detected_language.filter(|s| !s.trim().is_empty());
    if detected_language.as_deref().is_some_and(|s| !LANGUAGES.contains(&s)) {
        return Err("invalid_language");
    }
    let mut words = Vec::new();
    if matches!(result.timing, Timing::Word | Timing::Token) {
        for w in result.words {
            if !(w.start >= 0.0 && w.end >= w.start && w.end.is_finite())
                || words.last().is_some_and(|last: &dub_asr::Word| last.start > w.start)
            {
                return Err("invalid_timing");
            }
            words.push(dub_asr::Word { word: w.word, start: w.start, end: w.end });
        }
    }
    let mut segments = Vec::new();
    if !result.text.trim().is_empty() {
        segments.push(dub_asr::Segment {
            start: words.first().map_or(0.0, |w| w.start),
            end: words.last().map_or(samples as f64 / 16_000.0, |w| w.end),
            text: result.text, words,
        });
    }
    Ok(Transcript { segments, detected_language })
}

trait Decoder: Send {
    fn single(&mut self, pcm: &[f32], options: &AsrOptions) -> Result<NativeTranscript, String>;
    fn many(&mut self, pieces: &[&[f32]], options: &AsrOptions)
        -> Result<Vec<Result<NativeTranscript, String>>, String>;
}

impl Decoder for TcppAsr {
    fn single(&mut self, pcm: &[f32], options: &AsrOptions) -> Result<NativeTranscript, String> {
        self.transcribe(pcm, options)
    }

    fn many(&mut self, pieces: &[&[f32]], options: &AsrOptions)
        -> Result<Vec<Result<NativeTranscript, String>>, String>
    {
        self.transcribe_batch(pieces, options)
    }
}

struct Offline<D, L> {
    engine: D,
    _release: L,
}

fn load(snapshot: &ProfileSnapshot, cancelled: Cancel<'_>) -> Check<Offline<TcppAsr, Release>> {
    let release = Release::open(&snapshot.binding[4], &snapshot.binding[3],
        &snapshot.actual_device, cancelled)?;
    let engine = TcppAsr::load_selected(&release.engine(), &release.weights, Some(&release.device))
        .map_err(|_| "model_load_failed")?;
    release.check_device(engine.actual_device(), engine.actual_backend())?;
    Ok(Offline { engine, _release: release })
}

pub(super) fn batch<'a>(routes: &'a [Value], bound: &Bound<'_, Asr>, pieces: &[&[f32]],
    language: &str, cancelled: Cancel<'_>) -> Result<Vec<Result<Transcript, String>>, &'a str>
{
    let checked = super::slots::resolve::<Asr>("tcpp_unified", routes, bound.selection(),
        Some(bound.snapshot()))?.ok_or("missing_contract")?;
    load(checked.snapshot(), cancelled)?.batch(pieces, language, cancelled)
}

impl<D: Decoder, L: Send> Session<Asr> for Offline<D, L> {
    fn process(&mut self, input: Recognition, cancelled: Cancel<'_>) -> Check<Transcript> {
        if cancelled() { return Err("cancelled"); }
        if input.prompt.is_some() { return Err("unsupported_prompt"); }
        let options = options(&input.language, None)?;
        let (pcm, rate) = crate::audio::wavio::read_mono_f32(&input.wav).map_err(|_| "invalid_audio")?;
        if rate != 16_000 || pcm.is_empty() || pcm.iter().any(|x| !x.is_finite()) {
            return Err("invalid_audio");
        }
        if cancelled() { return Err("cancelled"); }
        let result = self.engine.single(&pcm, &options).map_err(|_| "transcription_failed")?;
        if cancelled() { return Err("cancelled"); }
        transcript(result, pcm.len())
    }
}

impl<D: Decoder, L> Offline<D, L> {
    fn batch(&mut self, pieces: &[&[f32]], language: &str, cancelled: Cancel<'_>)
        -> Check<Vec<Result<Transcript, String>>>
    {
        if cancelled() { return Err("cancelled"); }
        let options = options(language, None)?;
        if pieces.is_empty() || pieces.iter().any(|p| p.is_empty() || p.iter().any(|x| !x.is_finite())) {
            return Err("invalid_audio");
        }
        let results = self.engine.many(pieces, &options).map_err(|_| "batch_failed")?;
        if cancelled() { return Err("cancelled"); }
        batch_results(pieces, results)
    }
}

fn batch_results(pieces: &[&[f32]], results: Vec<Result<NativeTranscript, String>>)
    -> Check<Vec<Result<Transcript, String>>>
{
    if results.len() != pieces.len() { return Err("invalid_batch"); }
    Ok(results.into_iter().zip(pieces).map(|(result, pcm)| {
        result.and_then(|out| transcript(out, pcm.len()).map_err(String::from))
    }).collect())
}

trait Stream: Send {
    fn update(&mut self, frame: Option<&[f32]>) -> Result<String, String>;
}

impl Stream for TcppStream {
    fn update(&mut self, frame: Option<&[f32]>) -> Result<String, String> {
        match frame { Some(pcm) => self.feed(pcm), None => self.finish() }
    }
}

struct Buffered<S, F> {
    stream: Option<S>,
    language: Option<String>,
    context: BufferedContext,
    open: F,
}

impl<S: Stream, F: Fn(&AsrOptions) -> Check<S> + Send> Buffered<S, F> {
    fn new(context: BufferedContext, open: F) -> Self {
        Self { stream: None, language: None, context, open }
    }
}

impl<S: Stream, F: Fn(&AsrOptions) -> Check<S> + Send> Session<Live> for Buffered<S, F> {
    fn process(&mut self, input: LiveFrame, cancelled: Cancel<'_>) -> Check<LiveResult> {
        if matches!(input, LiveFrame::Reset) {
            self.stream = None;
            self.language = None;
            return Ok(LiveResult::Done);
        }
        let mut stream = self.stream.take();
        if cancelled() { return Err("cancelled"); }
        let frame = match input {
            LiveFrame::Recognize { pcm16k, lang } => {
                if pcm16k.is_empty() || pcm16k.iter().any(|x| !x.is_finite()) { return Err("invalid_frame"); }
                if self.language.as_ref().is_some_and(|old| old != &lang) { return Err("language_changed"); }
                if stream.is_none() {
                    stream = Some((self.open)(&options(&lang, Some(self.context))?)?);
                    self.language = Some(lang);
                }
                Some(pcm16k)
            }
            LiveFrame::Flush if stream.is_none() => return Ok(LiveResult::Text(String::new(), Vec::new())),
            LiveFrame::Flush => None,
            _ => return Err("unsupported_stage"),
        };
        if cancelled() { return Err("cancelled"); }
        let text = stream.as_mut().ok_or("stream_closed")?.update(frame.as_deref())
            .map_err(|_| "stream_failed")?;
        if cancelled() { return Err("cancelled"); }
        // Dub resets the phrase on finish, retaining the loaded model and its language prompt.
        self.stream = stream;
        Ok(LiveResult::Text(text, Vec::new()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::profiles::{self, ProfileSelection};

    fn route(mode: Mode) -> (Value, ProfileSelection) {
        let mut row = json!({
            "engine":"transcribe.cpp","family":"parakeet","task":"asr","model":MODEL,"mode":mode,
            "release_id":REVISION,"variant":"q8_0","generation":"g1","abi":"gguf","protocol":MODEL,
            "installed":true,"available":true,"usable":true,"running":true,
            "backend":"cpu","planned_backend":"cpu","actual_device":{"kind":"cpu","id":"0"},
            "files":[{"role":"weights","sha256":SHA256,"bytes":740361088},
                     {"role":"library","unitId":"transcribe-engine-cpu","source_sha":"a".repeat(40)}]
        });
        row["route_id"] = profiles::route_id(&row).into();
        let selection = serde_json::from_value(json!({"route_id":row["route_id"]})).unwrap();
        (row, selection)
    }

    #[test]
    fn registered_routes_reject_missing_probe_foreign_identity_and_wrong_stage() {
        for mode in [Mode::Offline, Mode::Streaming] {
            let (row, selection) = route(mode);
            let mut rows = [row];
            profiles::describe(&mut rows);
            assert_eq!(rows[0]["selectable"], false);
            assert_eq!(rows[0]["selection_reason"], "probe_required");
            assert!(rows[0]["profile_slug"].is_null());
            for (key, value, expected) in [
                ("release_id", json!("other"), "unsupported_release"),
                ("abi", json!("legacy"), "unsupported_abi"),
                ("installed", json!(false), "unavailable"),
                ("runningTargetId", json!("another"), "target_conflict"),
                ("files", json!([{"role":"library"}]), "missing_release"),
                ("files", json!([{"role":"weights","sha256":SHA256,"bytes":740361088},
                                 {"role":"library","unitId":"legacy"}]), "unsupported_abi"),
                ("packages", json!([]), "package_not_selected"),
                ("packages", json!([{"selected":true,"installed":true,"unitId":"nemotron"}]), "package_conflict"),
                ("actual_device", Value::Null, "target_missing"),
            ] {
                let mut changed = rows.clone();
                changed[0][key] = value;
                assert_eq!(profiles::resolve(&changed, &selection, None).unwrap_err(), expected);
            }
            rows[0]["model"] = "nemotron".into();
            assert!(profiles::resolve(&rows, &selection, None).is_err());
        }
        let (live, selection) = route(Mode::Streaming);
        assert!(profiles::slots::resolve::<Asr>("tcpp_unified", &[live], &selection, None).is_err());
    }

    #[test]
    fn catalogue_snapshot_is_not_a_runtime_release() {
        let dir = tempfile::tempdir().unwrap();
        let result = dub_tcpp::probe_release(dir.path(), Build::Cpu,
            "490110a70fa9d30a5aa7106a6c20ba3daeab674a");
        assert!(matches!(result, Err(reason) if reason.contains("unverified_release")));
    }

    #[test]
    fn model_must_confirm_buffering_token_timing_and_all_languages() {
        let mut probe = ModelProbe {
            arch: "parakeet".into(), variant: MODEL.into(), roles: metadata::ASR,
            sample_rate: Some(16000), languages: LANGUAGES.map(String::from).to_vec(),
            auto_language: false, streaming: true, max_audio_ms: None,
            max_timestamp: Some(Timing::Token), vocabulary: false, buffered_stream: true,
            nemotron3_diar: false,
        };
        metadata_check(&probe).unwrap();
        probe.buffered_stream = false;
        assert_eq!(metadata_check(&probe), Err("unsupported_mode"));
        probe.buffered_stream = true;
        probe.languages.pop();
        assert_eq!(metadata_check(&probe), Err("unsupported_language"));
        probe.max_timestamp = Some(Timing::Word);
        assert_eq!(metadata_check(&probe), Err("unsupported_model"));
        for lang in LANGUAGES { assert_eq!(options(lang, None).unwrap().language.as_deref(), Some(lang)); }
        for lang in ["", "auto", "zh", "en-US"] { assert!(options(lang, None).is_err()); }
    }

    fn native(text: &str) -> NativeTranscript {
        NativeTranscript {
            text: text.into(), detected_language: None, timing: Timing::Token,
            words: vec![dub_tcpp::Word { word: text.into(), start: 0.01, end: 0.04 }],
        }
    }

    struct TestDecoder;

    impl Decoder for TestDecoder {
        fn single(&mut self, pcm: &[f32], options: &AsrOptions) -> Result<NativeTranscript, String> {
            assert_eq!(pcm.len(), 1600);
            assert_eq!(options.language.as_deref(), Some("fr"));
            assert!(options.buffered.is_none() && options.vocabulary.is_empty());
            Ok(native("Bonjour !"))
        }

        fn many(&mut self, pieces: &[&[f32]], options: &AsrOptions)
            -> Result<Vec<Result<NativeTranscript, String>>, String>
        {
            assert_eq!(options.language.as_deref(), Some("uk"));
            assert!(options.buffered.is_none());
            assert_eq!(pieces.iter().map(|pcm| pcm.len()).collect::<Vec<_>>(), [800, 1200, 960]);
            Ok(vec![Ok(native("A.")), Err("bad item".into()), Ok(native("B?"))])
        }
    }

    #[test]
    fn offline_slot_reads_audio_and_rechecks_snapshot_before_decoding() {
        let (row, selection) = route(Mode::Offline);
        let mut registrations = register();
        registrations[0].verify = |_| Ok(());
        registrations[0].handler = Handler::Asr(|_, _| Ok(Box::new(Offline { engine: TestDecoder, _release: () })));
        let registry = TestRegistry::new("tcpp_unified", registrations).unwrap();
        let mut rows = [row];
        let bind = |rows: &[Value]| registry.bind::<Asr>(rows, &selection).unwrap().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("short.wav");
        crate::audio::wavio::write_mono_f32(&wav, &[0.2; 1600], 16000).unwrap();
        let input = || Recognition { wav: wav.clone(), language: "fr".into(), prompt: None };
        let out = bind(&rows).run(&rows, input(), &|| false).unwrap();
        assert_eq!(out.segments[0].text, "Bonjour !");
        assert_eq!(out.segments[0].words[0].end, 0.04);
        assert_eq!(out.detected_language, None);
        assert!(matches!(bind(&rows).run(&rows, input(), &|| true), Err("cancelled")));
        let old = bind(&rows);
        rows[0]["generation"] = "g2".into();
        assert!(matches!(old.run(&rows, input(), &|| false), Err("generation_changed")));
    }

    #[test]
    fn native_batch_keeps_item_errors_and_text_without_word_times() {
        let mut decoder = Offline { engine: TestDecoder, _release: () };
        let pieces: &[&[f32]] = &[&[0.1; 800], &[0.2; 1200], &[0.3; 960]];
        let results = decoder.batch(pieces, "uk", &|| false).unwrap();
        assert_eq!(results[0].as_ref().unwrap().segments[0].text, "A.");
        assert_eq!(results[1].as_ref().err().unwrap(), "bad item");
        assert_eq!(results[2].as_ref().unwrap().segments[0].text, "B?");
        assert!(batch_results(pieces, vec![]).is_err());
        let mut result = native("Text.");
        result.timing = Timing::None;
        result.detected_language = Some(String::new());
        let output = transcript(result, 1600).unwrap();
        assert_eq!(output.detected_language, None);
        assert_eq!(output.segments[0].text, "Text.");
        assert!(output.segments[0].words.is_empty());
    }

    struct Counter(usize);

    impl Stream for Counter {
        fn update(&mut self, frame: Option<&[f32]>) -> Result<String, String> {
            if let Some(pcm) = frame {
                self.0 += pcm.len();
                return Ok(self.0.to_string());
            }
            let samples = std::mem::take(&mut self.0);
            if samples == 0 { return Ok(String::new()); }
            Ok(samples.to_string())
        }
    }

    fn frame(n: usize, lang: &str) -> LiveFrame {
        LiveFrame::Recognize { pcm16k: vec![0.1; n], lang: lang.into() }
    }

    #[test]
    fn eng_routes_unified_reloads_all_six_delays_before_open() {
        let (row, _) = route(Mode::Streaming);
        let mut registrations = register();
        registrations[1].verify = |_| Ok(());
        registrations[1].handler = Handler::Live(|snapshot, _| {
            let preset = context(snapshot)?;
            Ok(Box::new(Buffered::new(preset, |options: &AsrOptions| {
                let context = options.buffered.as_ref().ok_or("missing_context")?;
                assert_eq!(options.language.as_deref(), Some("ru"));
                Ok(Counter((context.chunk_ms + context.right_ms) as usize))
            })))
        });
        let registry = TestRegistry::new("tcpp_unified", registrations).unwrap();
        let routes = std::slice::from_ref(&row);
        for (chunk, right) in PRESETS {
            let saved: ProfileSelection = serde_json::from_value(json!({
                "route_id":row["route_id"], "session":{(LOOKAHEAD):chunk+right}
            })).unwrap();
            let restored = serde_json::from_value(json!(saved)).unwrap();
            let bound = registry.bind::<Live>(routes, &restored).unwrap().unwrap();
            let preset = context(bound.snapshot()).unwrap();
            assert_eq!((preset.chunk_ms, preset.right_ms), (chunk, right));
            assert!(options("xx", Some(preset)).is_err());
            let mut session = bound.open_checked(routes, &|| false).unwrap();
            assert!(matches!(session.process(frame(1, "ru"), &|| false),
                Ok(LiveResult::Text(text, _)) if text == (chunk + right + 1).to_string()));
        }
    }

    #[test]
    fn six_contexts_hold_language_across_partial_chunks_and_flush_once() {
        let (_, selection) = route(Mode::Streaming);
        let mut snapshot = ProfileSnapshot { selection, binding: Value::Null, actual_device: Value::Null };
        assert_eq!(context(&snapshot).unwrap().chunk_ms, 1040);
        for (ms, chunk, right) in [(160,80,80),(240,80,160),(320,80,240),(560,160,400),
            (1120,560,560),(2080,1040,1040)]
        {
            snapshot.selection.session.insert(LOOKAHEAD.into(), Parameter::Integer(ms));
            snapshot.selection.check_fields(&rules()).unwrap();
            let opens = std::sync::atomic::AtomicUsize::new(0);
            let mut session = Buffered::new(context(&snapshot).unwrap(), |opts: &AsrOptions| {
                opens.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                assert_eq!(opts.language.as_deref(), Some("ru"));
                assert_eq!(opts.buffered, Some(BufferedContext { left_ms: 5600, chunk_ms: chunk, right_ms: right }));
                Ok(Counter(0))
            });
            let n = chunk as usize * 16;
            assert!(session.process(frame(1, "auto"), &|| false).is_err());
            session.process(frame(n - 1, "ru"), &|| false).unwrap();
            session.process(frame(2, "ru"), &|| false).unwrap();
            for expected in [(n + 1).to_string(), String::new()] {
                assert!(matches!(session.process(LiveFrame::Flush, &|| false),
                    Ok(LiveResult::Text(s, spans)) if s == expected && spans.is_empty()));
            }
            assert!(matches!(session.process(frame(3, "ru"), &|| false), Ok(LiveResult::Text(s, _)) if s == "3"));
            assert_eq!(opens.load(std::sync::atomic::Ordering::Relaxed), 1);
            assert!(matches!(session.process(frame(1, "en"), &|| false), Err("language_changed")));
            session.process(frame(2, "ru"), &|| false).unwrap();
            assert!(matches!(session.process(frame(2, "ru"), &|| true), Err("cancelled")));
            assert!(session.stream.is_none());
            session.process(LiveFrame::Reset, &|| true).unwrap();
            assert!(matches!(session.process(frame(1, "ru"), &|| false), Ok(LiveResult::Text(s, _)) if s == "1"));
        }
        snapshot.selection.session.insert(LOOKAHEAD.into(), Parameter::Integer(161));
        assert!(context(&snapshot).is_err());
        assert!(snapshot.selection.check_fields(&rules()).is_err());
    }
}
