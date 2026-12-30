use super::slots::{Cancel, Check, Handler, PackagedVc, Recording, Registration, Route, Session, Unit};
use super::{Choice, Fields};
use acpp_server::Mode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const MODEL: &str = "rvc_f16";

pub(super) fn matches(row: &Value) -> bool {
    row["engine"] == "audio.cpp" && row["family"] == "rvc" && row["model"] == MODEL
        && row["task"] == "vc" && row["mode"] == "offline"
}

pub(super) fn candidate() -> Value {
    let mut row = crate::components::capabilities::route("audio.cpp", "rvc", MODEL, "vc", Mode::Offline, false);
    row["reason"] = "missing_release".into();
    row["release_id"] = Value::Null;
    row["targets"] = json!([]);
    row
}

pub(super) fn rules(has: impl Fn(&str, &str) -> bool) -> Value {
    let mut rules = json!({"session":{}, "request":{}});
    for (key, rule) in [
        ("voice_id", json!({"type":"string","enum":["default","manthos","chocola","fraise"]})),
        ("pitch_extractor", json!({"type":"string","enum":["rmvpe"]})),
        ("semitone_shift", json!({"type":"integer","minimum":-24,"maximum":24})),
        ("unvoiced_protection", json!({"type":"number","minimum":0,"maximum":1})),
        ("retrieval_blend", json!({"type":"number","minimum":0,"maximum":1})),
    ] {
        if has("request_params", key) { rules["request"][key] = rule; }
    }
    rules
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Options {
    voice_id: Choice,
    pitch_extractor: Choice,
    semitone_shift: i32,
    unvoiced_protection: f64,
    retrieval_blend: f64,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Request {
    #[serde(rename = "release_id")]
    release_id: String,
    target_id: Option<String>,
    planned_target_id: Option<String>,
    revision: Option<String>,
    options: Options,
}

impl Request {
    pub(crate) fn validate(&self, target: &str, revision: &str) -> Check<Fields> {
        if self.release_id.trim().is_empty() || self.release_id != revision
            || self.release_id.contains(['/', '\\', ':', '\0'])
            || json!(self.options.voice_id) != target
        {
            return Err("unavailable");
        }
        let fields = serde_json::from_value(json!(self.options)).map_err(|_| "invalid_parameter")?;
        super::validate(&fields, &rules(|_, _| true)["request"], "invalid_parameter")?;
        Ok(fields)
    }

    pub(crate) fn fields(&self, row: &Value, target: &str, revision: &str) -> Check<Fields> {
        let fields = self.validate(target, revision)?;
        if !matches(row) || row["profile_slug"] != "rvc" || row["profile_stage"] != "vc"
            || row["selectable"] != true || row["release_id"] != self.release_id
            || row["requestedTargetId"] != json!(self.target_id)
            || row["plannedTargetId"] != json!(self.planned_target_id)
            || row["revision"] != json!(self.revision)
            || !row["pendingTargetId"].is_null() || row["restartRequired"] == true
            || (row.get("targets").is_some() && (self.target_id.is_none() || self.planned_target_id.is_none()
                || self.revision.as_deref().is_none_or(str::is_empty)))
        {
            return Err("unavailable");
        }
        if fields.keys().any(|key| row["request_params"].as_array().is_none_or(|a| !a.contains(&json!(key)))) {
            return Err("missing_contract");
        }
        Ok(fields)
    }
}

// Only the trusted loader may supply decoded IVF vectors and their independent receipt.
struct Index {
    release: String,
    voice: Choice,
    version: u8,
    dimension: usize,
    rows: usize,
    vectors: Vec<f32>,
    digest: [u8; 32],
    permitted: bool,
}

struct Converter {
    request: Fields,
    receipt: Option<Receipt>,
}

struct Receipt {
    release: String,
    voice: Choice,
    version: u8,
    voice_allowed: bool,
    hubert_allowed: bool,
    rmvpe_allowed: bool,
    index: Option<Index>,
    convert: fn(Recording, &Options, Option<&Index>, Cancel<'_>) -> Check<Recording>,
}

impl Session<PackagedVc> for Converter {
    fn process(&mut self, (source, request): (Recording, Request), cancelled: Cancel<'_>) -> Check<Recording> {
        if cancelled() { return Err("cancelled"); }
        let receipt = self.receipt.as_ref().ok_or("missing_release")?;
        let options = &request.options;
        let (version, dimension) = match receipt.voice {
            Choice::Chocola | Choice::Fraise => (1, 256),
            Choice::Default | Choice::Manthos => (2, 768),
            _ => return Err("unavailable"),
        };
        let voice = json!(receipt.voice);
        if !receipt.voice_allowed || !receipt.hubert_allowed || !receipt.rmvpe_allowed || receipt.version != version
            || request.validate(voice.as_str().ok_or("unavailable")?, &receipt.release)? != self.request
            || source.rate == 0 || source.samples.iter().all(|s| *s == 0.0)
            || source.samples.iter().any(|s| !s.is_finite())
        {
            return Err("unavailable");
        }
        let index = if options.retrieval_blend == 0.0 {
            None
        } else {
            let index = receipt.index.as_ref().ok_or("missing_release")?;
            if !index.permitted || index.release != receipt.release
                || index.voice != receipt.voice || index.version != version
                || index.dimension != dimension || index.rows == 0
                || index.rows.checked_mul(dimension) != Some(index.vectors.len())
            {
                return Err("unavailable");
            }
            let mut hash = blake3::Hasher::new();
            for chunk in index.vectors.chunks(4096) {
                if cancelled() { return Err("cancelled"); }
                for value in chunk {
                    if !value.is_finite() { return Err("unavailable"); }
                    hash.update(&value.to_le_bytes());
                }
            }
            if hash.finalize().as_bytes() != &index.digest { return Err("unavailable"); }
            Some(index)
        };
        (receipt.convert)(source, options, index, cancelled)
    }
}

pub(super) fn register() -> Vec<Registration> {
    vec![Registration {
        route: Route { engine: "audio.cpp", family: "rvc", model: MODEL, task: "vc", mode: Mode::Offline },
        unit: Unit::Unavailable, protocol: "", abi: "",
        verify: |_| Err("missing_release"),
        handler: Handler::PackagedVc(|profile, _| Ok(Box::new(Converter {
            request: profile.selection.request.clone(), receipt: None,
        }))),
    }]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::profiles::{self, slots, ProfileSelection};

    fn request(voice: &str, blend: f64) -> Request {
        serde_json::from_value(json!({"release_id":"isolated","options":{
            "voice_id":voice,"pitch_extractor":"rmvpe","semitone_shift":-2,
            "retrieval_blend":blend,"unvoiced_protection":0.33
        }})).unwrap()
    }

    fn row() -> Value {
        let mut row = json!({
            "engine":"audio.cpp","family":"rvc","model":MODEL,"task":"vc","mode":"offline",
            "profile_slug":"rvc","profile_stage":"vc","release_id":"isolated","generation":"g1",
            "planned_backend":"cpu","backend":"cpu","installed":true,"available":true,"running":true,
            "usable":true,"selectable":true,"files":["fixture"],"protocol":"test","abi":"test",
            "request_params":["voice_id","pitch_extractor","semitone_shift","retrieval_blend","unvoiced_protection"]
        });
        row["route_id"] = profiles::route_id(&row).into();
        row
    }

    fn selection(row: &Value, request: &Request) -> ProfileSelection {
        ProfileSelection {
            route_id: profiles::route_id(row), session: Fields::new(), resource: None,
            target_id: request.target_id.clone(),
            request: request.fields(row, json!(request.options.voice_id).as_str().unwrap(), "isolated").unwrap(),
        }
    }

    fn receipt(voice: Choice, version: u8, dimension: usize) -> Receipt {
        Receipt {
            release: "isolated".into(), voice: voice.clone(), version,
            voice_allowed: true, hubert_allowed: true, rmvpe_allowed: true,
            index: Some(Index {
                release: "isolated".into(), voice, version, dimension, rows: 1, permitted: true,
                vectors: vec![0.0; dimension], digest: *blake3::hash(&vec![0; dimension * 4]).as_bytes(),
            }),
            convert: |mut audio, options, index, _| {
                assert_eq!(options.semitone_shift, -2);
                assert_eq!(options.unvoiced_protection, 0.33);
                assert_eq!(options.pitch_extractor, Choice::Rmvpe);
                assert_eq!(index.is_some(), options.retrieval_blend > 0.0);
                audio.samples[0] = -0.5;
                Ok(audio)
            },
        }
    }

    fn registry() -> slots::TestRegistry {
        let mut registrations = register();
        let registration = &mut registrations[0];
        registration.unit = Unit::Model { id: MODEL, variant: "f16", files: &[("fixture","fixture")] };
        registration.protocol = "test";
        registration.abi = "test";
        registration.verify = |row| {
            if row["release_id"] == "isolated" && row["profile_stage"] == "vc" { Ok(()) }
            else { Err("unavailable") }
        };
        registration.handler = Handler::PackagedVc(|profile, _| {
            let request = profile.selection.request.clone();
            let receipt = match json!(request)["voice_id"].as_str() {
                Some("chocola") => receipt(Choice::Chocola, 1, 256),
                Some("default") => receipt(Choice::Default, 2, 768),
                _ => return Err("unavailable"),
            };
            Ok(Box::new(Converter { request, receipt: Some(receipt) }))
        });
        slots::TestRegistry::new("rvc", registrations).unwrap()
    }

    fn audio(frames: usize) -> Recording {
        Recording { rate: 16000, samples: vec![0.25; frames] }
    }

    #[test]
    fn absent_release_cannot_be_selected() {
        let mut rows = [row()];
        assert!(!slots::supports(MODEL));
        let selected = selection(&rows[0], &request("default", 0.0));
        assert_eq!(slots::resolve::<PackagedVc>("rvc", &rows, &selected, None).err(), Some("missing_release"));
        profiles::describe(&mut rows);
        assert_eq!(rows[0]["selection_reason"], "missing_release");
        assert_eq!(rows[0]["selectable"], false);
        assert!(rows[0]["profile_params"].is_null());
    }

    #[test]
    fn both_versions_keep_one_take_across_split_threshold_and_cancellation() {
        let registry = registry();
        let rows = [row()];
        for voice in ["default", "chocola"] {
            for blend in [0.0, 1.0] {
                let input = request(voice, blend);
                let selected = selection(&rows[0], &input);
                assert_eq!(json!(selected.request), json!(input.options));
                let bind = || registry.bind::<PackagedVc>(&rows, &selected).unwrap().unwrap();
                assert_eq!(bind().run(&rows, (audio(10), input.clone()), &|| true).err(), Some("cancelled"));
                for frames in [511999, 512000, 512001] {
                    let output = bind().run(&rows, (audio(frames), input.clone()), &|| false).unwrap();
                    assert_eq!(output.rate, 16000);
                    assert_eq!(output.samples.len(), frames);
                    assert_eq!(output.samples[0], -0.5);
                    assert_eq!(output.samples[frames - 1], 0.25);
                }
            }
        }
    }

    #[test]
    fn rejects_wrong_or_damaged_vectors_and_revoked_rights() {
        let run = |receipt, blend| {
            let input = request("chocola", blend);
            let mut session = Converter {
                request: input.validate("chocola", "isolated").unwrap(), receipt: Some(receipt),
            };
            session.process((audio(2), input), &|| false)
        };
        for change in 0..11 {
            let mut data = receipt(Choice::Chocola, 1, 256);
            let index = data.index.as_mut().unwrap();
            match change {
                0 => index.voice = Choice::Fraise,
                1 => index.dimension = 768,
                2 => index.version = 2,
                3 => index.vectors[0] = 1.0,
                4 => index.permitted = false,
                5 => data.index = None,
                6 => data.hubert_allowed = false,
                7 => data.rmvpe_allowed = false,
                8 => data.voice_allowed = false,
                9 => index.release = "other".into(),
                _ => data.version = 2,
            }
            assert!(run(data, 0.1).is_err());
        }
        let mut data = receipt(Choice::Chocola, 1, 256);
        data.index = None;
        assert!(run(data, 0.0).is_ok());
    }

    #[test]
    fn rejects_stale_package_stage_and_same_backend_switch() {
        let registry = registry();
        let mut row = row();
        let mut input = request("default", 0.0);
        let a = format!("t1-{}", "a".repeat(64));
        let b = format!("t1-{}", "b".repeat(64));
        row["targets"] = json!([{"targetId":a,"kind":"cpu","backend":"cpu","state":"ready"},
            {"targetId":b,"kind":"cpu","backend":"cpu","state":"ready"}]);
        assert!(input.fields(&row, "default", "isolated").is_err());
        row["requestedTargetId"] = json!(a);
        row["plannedTargetId"] = json!(a);
        row["revision"] = json!("1");
        input.target_id = Some(a.clone());
        input.planned_target_id = Some(a);
        input.revision = Some("1".into());
        let selected = selection(&row, &input);
        for (key, value) in [("release_id",json!("other")), ("profile_stage",json!("live")),
            ("installed",json!(false)), ("generation",json!("g2")), ("plannedTargetId",json!(b)), ("revision",json!("2"))] {
            let mut stale = row.clone();
            stale[key] = value;
            let bound = registry.bind::<PackagedVc>(std::slice::from_ref(&row), &selected).unwrap().unwrap();
            assert!(bound.run(&[stale], (audio(2), input.clone()), &|| false).is_err());
        }
    }

    #[test]
    fn only_packaged_options_are_accepted() {
        let input = request("default", 0.0);
        assert!(input.validate("manthos", "isolated").is_err());
        assert!(input.validate("default", "old").is_err());
        for (key, value) in [("voice_model_path",json!("x.pth")),("pitch_file",json!("x")),
            ("retrieval_index_file",json!("x")),("voice_id",json!("cpu")),("pitch_extractor",json!("same")),
            ("unvoiced_protection",json!(1.1)),("retrieval_blend",json!(-0.1)),("semitone_shift",json!(25))] {
            let mut body = json!(input);
            body["options"][key] = value;
            assert!(!serde_json::from_value::<Request>(body).is_ok_and(|r| r.validate("default","isolated").is_ok()));
        }
    }

    #[tokio::test]
    async fn mcp_to_transfer_refuses_unreleased_and_foreign_routes_before_enqueue() {
        use axum::body::{Body, to_bytes};
        use axum::http::Request as HttpRequest;
        use tower::ServiceExt;
        use crate::voices;

        if !crate::mcp::isolated_test("engines::profiles::rvc::tests::mcp_to_transfer_refuses_unreleased_and_foreign_routes_before_enqueue") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut state = crate::AppState::new(root.path());
        state.models_root = root.path().join("models");
        state.voices_dir = root.path().join("voices");
        let dir = &state.voices_dir;
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join("A.wav");
        crate::audio::wavio::write_mono_f32(&path, &[0.25; 32000], 16000).unwrap();
        voices::write_card(dir, "A", &voices::VoiceCard { consent:"own".into(), ..Default::default() }).unwrap();
        let original = std::fs::read(&path).unwrap();
        let api = crate::build_router(state.clone());
        let listing = voices::http::listing(dir);
        let args = json!({"mode":"conversion","source":"A","source_revision":listing["voices"][0]["revision"],
            "target":"default","target_revision":"isolated","method":row()["route_id"],
            "generation":"g1","rvc":request("default", 0.5)});
        let call = |args: Value| {
            let api = api.clone();
            async move {
                let call = HttpRequest::post("/mcp?profile=full")
                    .header("host","localhost").header("content-type","application/json")
                    .body(Body::from(json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                        "params":{"name":"voice_transfer","arguments":args}}).to_string())).unwrap();
                let response = api.oneshot(call).await.unwrap();
                serde_json::from_slice::<Value>(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap()
            }
        };
        let denied = call(args.clone()).await;
        assert_eq!(denied["result"]["isError"], true, "{denied}");
        assert!(denied.to_string().contains("missing_release"), "{denied}");
        assert!(slots::RVC_TRIAL.set((dir.clone(), row(), registry())).is_ok());
        let mut foreign = args.clone();
        foreign["method"] = slots::conversion_fixture::row()["route_id"].clone();
        assert_eq!(call(foreign).await["result"]["isError"], true);
        let mut mixed = args.clone();
        mixed["meanvc2"] = json!({"release_id":"isolated","seed":42});
        assert_eq!(call(mixed).await["result"]["isError"], true);
        let mut unsafe_input = args.clone();
        unsafe_input["rvc"]["options"]["voice_model_path"] = json!("unknown.pth");
        assert_eq!(call(unsafe_input).await["result"]["isError"], true);
        assert!(state.jobs.list(None).await.is_empty());
        assert!(!dir.join(".work/transfers").exists());

        let reply = call(args.clone()).await;
        let started = &reply["result"]["structuredContent"];
        assert!(started["job_id"].is_string(), "{reply}");
        let job = state.jobs.wait(started["job_id"].as_str().unwrap(), 5).await.unwrap();
        let result = &job["result"];
        assert_eq!(result["recipe"]["rvc"], args["rvc"], "{job}");
        assert_eq!(result["duration_s"], 2.0);
        assert!(!dir.join("Copy.wav").exists());
        use axum::{Json, extract::{Query, State}};
        let owner = format!("transfer:{}", started["preview_key"].as_str().unwrap());
        crate::app::RequestContext::new(owner, None).run(async {
            let keep = json!({"id":result["id"],"name":"Copy","generation":"g1",
                "reference_id":result["recipe"]["reference_id"]});
            let save = || voices::http::transfer_keep(State(state.clone()), Json(keep.clone()));
            assert!(!save().await.status().is_success());
            let query = Query(std::collections::HashMap::from([("id".into(), result["id"].as_str().unwrap().to_owned())]));
            let sample = voices::http::transfer_sample(State(state.clone()), query, HttpRequest::new(Body::empty())).await;
            assert!(sample.status().is_success());
            let bytes = to_bytes(sample.into_body(), usize::MAX).await.unwrap();
            assert!(save().await.status().is_success());
            assert_eq!(std::fs::read(dir.join("Copy.wav")).unwrap().as_slice(), bytes.as_ref());
            assert!(!save().await.status().is_success());
        }).await;
        assert_eq!(std::fs::read(path).unwrap(), original);
    }
}
