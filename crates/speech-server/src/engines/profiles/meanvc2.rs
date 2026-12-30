use super::slots::{Bound, Cancel, Check, Handler, Live, LiveFrame, LiveResult, Recording, Registration, Route, Session, Unit};
use super::{Fields, Parameter, ProfileSnapshot};
use acpp_server::Mode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}};

const MODELS: [&str; 2] = ["meanvc2_120ms_40ms_f32", "meanvc2_120ms_40ms_q4_k"];
pub(super) const MAX_SEED: u64 = 9_007_199_254_740_991;
const RATE: u32 = 16_000;
const CHUNK: usize = 2560;

pub(super) fn matches(row: &Value) -> bool {
    row["engine"] == "audio.cpp" && row["family"] == "meanvc2" && row["task"] == "vc"
        && MODELS.iter().any(|model| row["model"] == *model)
        && matches!(row["mode"].as_str(), Some("offline" | "streaming"))
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Request {
    #[serde(rename = "release_id")]
    release_id: String,
    target_id: Option<String>,
    planned_target_id: Option<String>,
    revision: Option<String>,
    seed: u64,
}

impl Request {
    pub(crate) fn fields(&self, row: &Value) -> Check<Fields> {
        if !matches(row) || row["profile_slug"] != "meanvc2" || row["profile_stage"] != "vc"
            || row["mode"] != "offline" || row["selectable"] != true || self.seed > MAX_SEED
            || self.release_id.trim().is_empty() || row["release_id"] != self.release_id
            || row["requestedTargetId"] != json!(self.target_id)
            || row["plannedTargetId"] != json!(self.planned_target_id)
            || row["revision"] != json!(self.revision) || !row["pendingTargetId"].is_null()
            || row["restartRequired"] == true || (row.get("targets").is_some()
                && (self.target_id.is_none() || self.planned_target_id.is_none()
                    || self.revision.as_deref().is_none_or(str::is_empty)))
        {
            return Err("unavailable");
        }
        Ok(Fields::from([("seed".into(), Parameter::Integer(self.seed))]))
    }
}

type Render = fn(Recording, Recording, u64, Cancel<'_>) -> Check<Recording>;

struct Preview {
    seed: u64,
    render: Render,
}

fn seed(snapshot: &ProfileSnapshot) -> Check<u64> {
    match snapshot.selection.request.get("seed") {
        None => Ok(42),
        Some(Parameter::Integer(n)) if *n <= MAX_SEED => Ok(*n),
        _ => Err("unavailable"),
    }
}

fn preview(snapshot: &ProfileSnapshot, render: Option<Render>) -> Check<Box<dyn Session<super::slots::Vc>>> {
    Ok(Box::new(Preview { seed: seed(snapshot)?, render: render.ok_or("missing_contract")? }))
}

impl Session<super::slots::Vc> for Preview {
    fn process(&mut self, input: super::slots::ConversionInput, cancelled: Cancel<'_>) -> Check<Recording> {
        if cancelled() { return Err("cancelled"); }
        if input.seed_vc.is_some()
            || [&input.source, &input.target].iter().any(|audio| audio.rate == 0
                || audio.samples.iter().all(|x| *x == 0.0) || audio.samples.iter().any(|x| !x.is_finite())) {
            return Err("unavailable");
        }
        let expected = (input.source.rate, input.source.samples.len());
        let result = (self.render)(input.source, input.target, self.seed, cancelled)?;
        if cancelled() { return Err("cancelled"); }
        if (result.rate, result.samples.len()) != expected || result.samples.iter().any(|x| !x.is_finite())
            || result.samples.iter().all(|x| *x == 0.0) {
            return Err("unavailable");
        }
        Ok(result)
    }
}

pub(super) fn register() -> Vec<Registration> {
    MODELS.into_iter().flat_map(|model| [
        (Mode::Offline, Handler::Vc(|snapshot, _| preview(snapshot, None))),
        (Mode::Streaming, Handler::Live(|_, _| Err("missing_contract"))),
    ].map(|(mode, handler)| Registration {
        route: Route { engine: "audio.cpp", family: "meanvc2", model, task: "vc", mode },
        unit: Unit::Unavailable, protocol: "", abi: "", verify: |_| Err("missing_release"), handler,
    })).collect()
}

struct State {
    session: Box<dyn Session<Live>>,
    rate: Option<u32>,
    phase: u32,
    sum: f64,
    pending: Vec<f32>,
    output: Vec<f32>,
    sent: usize,
}

// The stop flag must remain reachable while a synchronous native call holds the state lock.
pub(crate) struct Stream {
    failure: std::sync::OnceLock<&'static str>,
    stop: Arc<AtomicBool>,
    state: Mutex<Option<State>>,
    verify: Box<dyn Fn() -> Check<()> + Send + Sync>,
}

impl Stream {
    pub(crate) fn open(bound: Bound<'_, Live>, rows: &[Value], target: Recording,
        current: impl Fn(&ProfileSnapshot) -> Check<()> + Send + Sync + 'static,
        cancelled: Cancel<'_>) -> Result<Self, String>
    {
        let snapshot = bound.snapshot().clone();
        let row = rows.iter().find(|r| r["route_id"] == snapshot.selection.route_id).ok_or("unavailable")?;
        if !matches(row) || row["mode"] != "streaming" || row["profile_stage"] != "live"
            || row["profile_slug"] != "meanvc2" || !row["pendingTargetId"].is_null()
            || row["restartRequired"] == true || row["selectable"] != true
            || target.rate == 0 || target.samples.iter().all(|v| *v == 0.0)
            || target.samples.iter().any(|v| !v.is_finite()) {
            return Err("unavailable".into());
        }
        let seed = seed(&snapshot)?;
        let verify = move || current(&snapshot);
        verify()?;
        let stop = Arc::new(AtomicBool::new(false));
        let mut session = bound.open_checked(rows, cancelled)?;
        if cancelled() { return Err("cancelled".into()); }
        let opened = session.process(LiveFrame::OpenConversion { target, seed, stop: stop.clone() }, cancelled)?;
        if !matches!(opened, LiveResult::Done) { return Err("missing_contract".into()); }
        if cancelled() { return Err("cancelled".into()); }
        verify()?;
        Ok(Self { stop, failure: Default::default(), verify: Box::new(verify), state: Mutex::new(Some(State {
            session, rate: None, phase: 0, sum: 0.0, pending: Vec::with_capacity(CHUNK),
            output: Vec::new(), sent: 0,
        })) })
    }

    pub(crate) fn cancel(&self) {
        self.stop.store(true, Ordering::Release);
        if let Ok(mut state) = self.state.try_lock() { state.take(); }
    }

    pub(crate) fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    pub(crate) fn fail(&self, reason: &'static str) {
        self.failure.get_or_init(|| reason);
        self.cancel();
    }

    pub(crate) fn failure(&self) -> Option<&'static str> {
        self.failure.get().copied()
    }

    pub(crate) fn push(&self, samples: &[f32], rate: u32, emit: impl Fn(&[f32], u32)) -> Check<()> {
        let mut guard = self.state.lock().map_err(|_| "unavailable")?;
        let mut state = guard.take().ok_or("unavailable")?;
        if rate == 0 || *state.rate.get_or_insert(rate) != rate
            || samples.iter().any(|v| !v.is_finite()) {
            return Err("unavailable");
        }
        // Integer overlap on the two sample clocks carries fractions across arbitrary TTS callbacks.
        for &sample in samples {
            let mut remaining = RATE;
            while remaining > 0 {
                let used = remaining.min(rate - state.phase);
                state.sum += f64::from(sample) * f64::from(used);
                state.phase += used;
                remaining -= used;
                if state.phase == rate {
                    state.pending.push((state.sum / f64::from(rate)) as f32);
                    state.phase = 0;
                    state.sum = 0.0;
                    if state.pending.len() == CHUNK { self.process(&mut state, false, &emit)?; }
                }
            }
        }
        if self.stopped() || crate::jobs::cancelled() { return Err("cancelled"); }
        *guard = Some(state);
        Ok(())
    }

    pub(crate) fn finish(&self, emit: impl Fn(&[f32], u32)) -> Check<Recording> {
        let mut state = self.state.lock().map_err(|_| "unavailable")?.take().ok_or("unavailable")?;
        if state.phase != 0 { state.pending.push((state.sum / f64::from(state.phase)) as f32); }
        if !state.pending.is_empty() { self.process(&mut state, false, &emit)?; }
        if state.sent == 0 { return Err("unavailable"); }
        self.process(&mut state, true, &emit)?;
        Ok(Recording { samples: state.output, rate: RATE })
    }

    fn process(&self, state: &mut State, flush: bool, emit: &impl Fn(&[f32], u32)) -> Check<()> {
        let cancelled = || self.stopped() || crate::jobs::cancelled();
        if cancelled() { return Err("cancelled"); }
        (self.verify)()?;
        let frame = if flush {
            LiveFrame::Flush
        } else {
            state.sent += state.pending.len();
            LiveFrame::Convert { pcm16k: std::mem::take(&mut state.pending) }
        };
        let LiveResult::Converted(samples) = state.session.process(frame, &cancelled)? else {
            return Err("missing_contract");
        };
        (self.verify)()?;
        if cancelled() { return Err("cancelled"); }
        let total = state.output.len() + samples.len();
        if samples.iter().any(|v| !v.is_finite()) || total > state.sent || (flush && total != state.sent) {
            return Err("unavailable");
        }
        if !samples.is_empty() {
            emit(&samples, RATE);
            state.output.extend(samples);
        }
        Ok(())
    }
}

impl Drop for Stream {
    fn drop(&mut self) { self.cancel(); }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::{profiles::{self, ProfileSelection, slots::{self, TestRegistry, Vc}}, tts_host};
    use std::sync::atomic::AtomicUsize;

    fn row(streaming: bool) -> Value {
        let mut row = json!({
            "engine":"audio.cpp","family":"meanvc2","model":MODELS[0],"task":"vc",
            "mode":if streaming { "streaming" } else { "offline" },
            "profile_stage":if streaming { "live" } else { "vc" },"profile_slug":"meanvc2",
            "release_id":"isolated","generation":"one","planned_backend":"cpu","backend":"cpu",
            "installed":true,"available":true,"running":true,"usable":true,"selectable":true,
            "request_params":["seed"],"files":["fixture"],"protocol":"test","abi":"test"
        });
        row["route_id"] = profiles::route_id(&row).into();
        row
    }

    fn selection(row: &Value) -> ProfileSelection {
        serde_json::from_value(json!({"route_id":row["route_id"]})).unwrap()
    }

    static BUSY: AtomicBool = AtomicBool::new(false);
    static VC_STOP: AtomicBool = AtomicBool::new(false);

    #[derive(Default)]
    struct Delayed {
        gain: f32,
        tail: Option<f32>,
        stop: Option<Arc<AtomicBool>>,
    }

    impl Session<Live> for Delayed {
        fn process(&mut self, frame: LiveFrame, cancelled: Cancel<'_>) -> Check<LiveResult> {
            match frame {
                LiveFrame::OpenConversion { target, seed, stop } => {
                    assert_eq!(seed, 42);
                    assert_eq!(target.rate, RATE);
                    assert!(self.stop.replace(stop).is_none());
                    self.gain = target.samples[0];
                    Ok(LiveResult::Done)
                }
                LiveFrame::Convert { pcm16k } => {
                    assert!((1..=CHUNK).contains(&pcm16k.len()));
                    if self.gain < 0.0 {
                        BUSY.store(true, Ordering::Release);
                        let start = std::time::Instant::now();
                        while !cancelled() {
                            assert!(start.elapsed().as_secs() < 4);
                            std::thread::yield_now();
                        }
                        VC_STOP.store(self.stop.as_ref().unwrap().load(Ordering::Acquire), Ordering::Release);
                        return Ok(LiveResult::Converted(vec![0.1]));
                    }
                    let mut samples = self.tail.take().into_iter().collect::<Vec<_>>();
                    samples.extend(pcm16k.iter().map(|s| s * self.gain));
                    self.tail = samples.pop();
                    Ok(LiveResult::Converted(samples))
                }
                LiveFrame::Flush => Ok(LiveResult::Converted(vec![self.tail.take().unwrap()])),
                _ => Err("unsupported_stage"),
            }
        }
    }

    fn registry() -> TestRegistry {
        let mut registrations = register();
        registrations.truncate(2);
        for registration in &mut registrations {
            registration.unit = Unit::Model { id: MODELS[0], variant: "f32", files: &[("fixture","fixture")] };
            registration.protocol = "test";
            registration.abi = "test";
            registration.verify = |row| {
                if row["release_id"] != "isolated" || row["files"] != json!(["fixture"]) {
                    return Err("missing_release");
                }
                Ok(())
            };
            registration.handler = if registration.route.mode == Mode::Streaming {
                Handler::Live(|_, _| Ok(Box::<Delayed>::default()))
            } else {
                Handler::Vc(|snapshot, _| preview(snapshot, Some(|mut audio, reference, seed, _| {
                    assert_eq!(seed, 19);
                    audio.samples[0] = reference.samples[0];
                    Ok(audio)
                })))
            };
        }
        TestRegistry::new("meanvc2", registrations).unwrap()
    }

    fn audio(value: f32) -> Recording {
        Recording { samples: vec![value; 8], rate: RATE }
    }

    fn stream(gain: f32, verify: impl Fn(&ProfileSnapshot) -> Check<()> + Send + Sync + 'static) -> Stream {
        let rows = [row(true)];
        let registry = registry();
        let bound = registry.bind::<Live>(&rows, &selection(&rows[0])).unwrap().unwrap();
        Stream::open(bound, &rows, audio(gain), verify, &|| false).unwrap()
    }

    #[test]
    fn real_registry_refuses_unpublished_variants_and_wrong_stage() {
        for model in MODELS {
            for streaming in [false, true] {
                let mut rows = [row(streaming)];
                rows[0]["model"] = model.into();
                profiles::describe(&mut rows);
                assert_eq!(rows[0]["selection_reason"], "missing_release");
                assert_eq!(rows[0]["selectable"], false);
                assert_eq!(rows[0].get("profile_params"), Some(&Value::Null));
                if streaming {
                    assert_eq!(rows[0].get("live_stage"), Some(&Value::Null));
                    assert_eq!(rows[0]["live_reason"], "missing_release");
                }
                let selected = selection(&rows[0]);
                assert_eq!(profiles::resolve(&rows, &selected, None).unwrap_err(), "missing_release");
                assert!(slots::resolve::<slots::Tts>("meanvc2", &rows, &selected, None).unwrap().is_none());
            }
        }
        let mut foreign = row(true);
        foreign["model"] = "meanvc2_cstr".into();
        assert!(!matches(&foreign));
    }

    #[test]
    fn offline_payload_rejects_foreign_release_target_and_stale_binding() {
        let input: Request = serde_json::from_value(json!({"release_id":"isolated","seed":19})).unwrap();
        assert!(serde_json::from_value::<Request>(json!({"release_id":"isolated","seed":0,"path":"a"})).is_err());
        let mut rows = [row(false)];
        let mut selected = selection(&rows[0]);
        selected.request = input.fields(&rows[0]).unwrap();
        let registry = registry();
        let bind = |rows: &[Value]| registry.bind::<Vc>(rows, &selected).unwrap().unwrap();
        let payload = || slots::ConversionInput { source: audio(0.1), target: audio(0.5), seed_vc: None };
        let result = bind(&rows).run(&rows, payload(), &|| false).unwrap();
        assert_eq!(&result.samples[..2], &[0.5, 0.1]);
        let bound = bind(&rows);
        rows[0]["generation"] = "next".into();
        assert_eq!(bound.run(&rows, payload(), &|| false).err(), Some("generation_changed"));
        for key in ["release_id","plannedTargetId","profile_stage","pendingTargetId"] {
            let mut changed = row(false);
            changed[key] = "foreign".into();
            assert!(input.fields(&changed).is_err());
        }
        rows[0]["files"] = json!([]);
        assert!(registry.bind::<Vc>(&rows, &selected).is_err());
    }

    #[tokio::test]
    async fn unpublished_method_cannot_queue_through_http_or_mcp() {
        use crate::voices;
        use axum::{body::Body, extract::State, Json};
        use tower::ServiceExt;
        if !crate::mcp::isolated_test("engines::profiles::meanvc2::tests::unpublished_method_cannot_queue_through_http_or_mcp") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut state = crate::AppState::new(root.path());
        state.models_root = root.path().join("models");
        state.voices_dir = root.path().join("voices");
        let dir = &state.voices_dir;
        std::fs::create_dir_all(dir).unwrap();
        for (name, value) in [("One", 0.25), ("Two", 0.5)] {
            crate::audio::wavio::write_mono_f32(&dir.join(format!("{name}.wav")), &[value; 32000], RATE).unwrap();
            voices::write_card(dir, name, &voices::VoiceCard { consent:"own".into(), ..Default::default() }).unwrap();
        }
        let listing = voices::http::listing(dir);
        let revision = |name: &str| listing["voices"].as_array().unwrap().iter()
            .find(|entry| entry["name"] == name).unwrap()["revision"].clone();
        let mut args = json!({"mode":"conversion","source":"One","source_revision":revision("One"),
            "target":"Two","target_revision":revision("Two"),"method":row(false)["route_id"],
            "generation":"one","meanvc2":{"release_id":"isolated","seed":42}});
        let response = crate::app::RequestContext::new("window:isolated".into(), None)
            .run(voices::http::transfer(State(state.clone()), Json(args.clone()))).await;
        assert_eq!(response.status(), axum::http::StatusCode::CONFLICT);
        let bytes = axum::body::to_bytes(response.into_body(), 65536).await.unwrap();
        let result: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(result["reason_code"], "missing_contract");
        assert_eq!(result.get("method"), Some(&Value::Null));
        args.as_object_mut().unwrap().remove("meanvc2");
        let request = axum::http::Request::post("/mcp?profile=full")
            .header("host","localhost").header("content-type","application/json")
            .body(Body::from(json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":"voice_transfer","arguments":args}}).to_string())).unwrap();
        let reply = crate::build_router(state.clone()).oneshot(request).await.unwrap();
        let bytes = axum::body::to_bytes(reply.into_body(), 65536).await.unwrap();
        let result: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(result["result"]["isError"], true, "{result}");
        assert!(state.jobs.list(None).await.is_empty());
    }

    #[test]
    fn short_callbacks_keep_clock_and_flush_exactly_once_per_voice() {
        for gain in [0.25, 0.5] {
            let vc = stream(gain, |_| Ok(()));
            let emitted = Mutex::new(Vec::new());
            let emit = |samples: &[f32], rate| {
                assert_eq!(rate, RATE);
                emitted.lock().unwrap().extend_from_slice(samples);
            };
            for chunk in vec![0.5; 3841].chunks(17) { vc.push(chunk, 24000, emit).unwrap(); }
            assert_eq!(emitted.lock().unwrap().len(), CHUNK - 1);
            let result = vc.finish(emit).unwrap();
            assert_eq!(result.samples, vec![0.5 * gain; CHUNK + 1]);
            assert_eq!(*emitted.lock().unwrap(), result.samples);
            assert!(vc.finish(emit).is_err());
            assert!(vc.push(&[0.1], RATE, emit).is_err());
            assert_eq!(emitted.lock().unwrap().len(), CHUNK + 1);
        }
    }

    #[test]
    fn invalid_rate_change_discards_unflushed_input() {
        let vc = stream(0.5, |_| Ok(()));
        vc.push(&[0.2; 1279], 8000, |_, _| panic!("early output")).unwrap();
        assert_eq!(vc.push(&[0.4], RATE, |_, _| panic!("mixed clocks")), Err("unavailable"));
        assert!(vc.finish(|_, _| panic!("late output")).is_err());
    }

    #[test]
    fn changed_target_during_processing_drops_late_pcm_without_replay() {
        let calls = AtomicUsize::new(0);
        let vc = stream(0.5, move |_| {
            if calls.fetch_add(1, Ordering::Relaxed) >= 5 { Err("generation_changed") } else { Ok(()) }
        });
        let emitted = AtomicUsize::new(0);
        let emit = |samples: &[f32], _| { emitted.fetch_add(samples.len(), Ordering::Relaxed); };
        assert_eq!(vc.push(&[0.5; CHUNK * 2], RATE, emit), Err("generation_changed"));
        assert!(vc.finish(emit).is_err());
        assert_eq!(emitted.load(Ordering::Relaxed), CHUNK - 1);
    }

    #[test]
    fn cancellation_interrupts_blocked_conversion_and_tts_without_late_audio() {
        let vc = stream(-0.5, |_| Ok(()));
        let phrase = Arc::new(crate::speech::stream::Phrase::converted("isolated", "mean-stop", vc));
        let stopped = AtomicBool::new(false);
        let result = tts_host::test_conversion_stop(phrase.clone(), || BUSY.load(Ordering::Acquire),
            || stopped.store(true, Ordering::Release));
        assert_eq!(result.unwrap_err(), crate::jobs::CANCELLED);
        assert!(stopped.load(Ordering::Acquire));
        assert!(VC_STOP.load(Ordering::Acquire));
        assert_eq!(phrase.mark().from, 0);
    }
}
