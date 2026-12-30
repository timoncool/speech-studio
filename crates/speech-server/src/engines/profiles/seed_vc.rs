use super::slots::{Cancel, Check, ConversionInput, Handler, Recording, Registration, Route, Session, Unit, Vc};
use super::{Choice, Fields, Parameter, ProfileSnapshot};
use acpp_server::Mode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const MODEL: &str = "seed_vc_mlx_q8_0";
const MAX_SAFE: u64 = 9_007_199_254_740_991;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Options {
    route: Choice,
    seed: u64,
    num_inference_steps: u32,
    intelligibility_guidance_scale: f64,
    similarity_guidance_scale: f64,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Request {
    #[serde(rename = "release_id")]
    release_id: String,
    target_id: Option<String>,
    planned_target_id: Option<String>,
    revision: Option<String>,
    pub options: Options,
}

pub(super) fn matches(row: &Value) -> bool {
    row["engine"] == "audio.cpp" && row["family"] == "seed_vc" && row["model"] == MODEL
        && row["task"] == "vc" && row["mode"] == "offline"
}

pub(super) fn rules(has: impl Fn(&str, &str) -> bool) -> Value {
    let mut result = json!({"session":{}, "request":{}});
    for (key, rule) in [
        ("route", json!({"type":"string","enum":["v2_vc"]})),
        ("seed", json!({"type":"integer","minimum":0,"maximum":MAX_SAFE})),
        ("num_inference_steps", json!({"type":"integer","minimum":1,"maximum":u32::MAX})),
        ("intelligibility_guidance_scale", json!({"type":"number"})),
        ("similarity_guidance_scale", json!({"type":"number"})),
    ] {
        if has("request_params", key) {
            result["request"][key] = rule;
        }
    }
    result
}

impl Options {
    pub(crate) fn fields(&self) -> Check<Fields> {
        if self.route != Choice::V2Vc || self.seed > MAX_SAFE || self.num_inference_steps == 0
            || !self.intelligibility_guidance_scale.is_finite() || !self.similarity_guidance_scale.is_finite()
        {
            return Err("unavailable");
        }
        Ok(Fields::from([
            ("route".into(), Parameter::Choice(Choice::V2Vc)),
            ("seed".into(), Parameter::Integer(self.seed)),
            ("num_inference_steps".into(), Parameter::Integer(self.num_inference_steps.into())),
            ("intelligibility_guidance_scale".into(), Parameter::Decimal(self.intelligibility_guidance_scale)),
            ("similarity_guidance_scale".into(), Parameter::Decimal(self.similarity_guidance_scale)),
        ]))
    }
}

impl Request {
    pub(crate) fn fields(&self, row: &Value) -> Check<Fields> {
        if !matches(row) || row["profile_slug"] != "seed_vc" || row["profile_stage"] != "vc"
            || row["selectable"] != true || self.release_id.trim().is_empty() || row["release_id"] != self.release_id
            || row["requestedTargetId"] != json!(self.target_id)
            || row["plannedTargetId"] != json!(self.planned_target_id) || row["revision"] != json!(self.revision)
            || !row["pendingTargetId"].is_null() || row["restartRequired"] == true
            || (row.get("targets").is_some() && (self.target_id.is_none() || self.planned_target_id.is_none()
                || self.revision.as_deref().is_none_or(str::is_empty)))
        {
            return Err("unavailable");
        }
        let fields = self.options.fields()?;
        if fields.keys().any(|key| row["request_params"].as_array().is_none_or(|a| !a.contains(&json!(key)))) {
            return Err("missing_contract");
        }
        Ok(fields)
    }
}

struct Converter {
    request: Fields,
    convert: Option<fn(Recording, Recording, Options, Cancel<'_>) -> Check<Recording>>,
}

impl Session<Vc> for Converter {
    fn process(&mut self, input: ConversionInput, cancelled: Cancel<'_>) -> Check<Recording> {
        if cancelled() { return Err("cancelled"); }
        let options = input.seed_vc.ok_or("missing_contract")?;
        if options.fields()? != self.request { return Err("unavailable"); }
        for audio in [&input.source, &input.target] {
            if audio.rate == 0 || audio.samples.iter().all(|s| *s == 0.0)
                || audio.samples.iter().any(|s| !s.is_finite())
            {
                return Err("unavailable");
            }
        }
        let convert = self.convert.ok_or("missing_contract")?;
        convert(input.source, input.target, options, cancelled)
    }
}

fn open(profile: &ProfileSnapshot, _: Cancel<'_>) -> Check<Box<dyn Session<Vc>>> {
    Ok(Box::new(Converter {
        request: profile.selection.request.clone(),
        convert: None,
    }))
}

pub(super) fn register() -> Vec<Registration> {
    vec![Registration {
        route: Route { engine: "audio.cpp", family: "seed_vc", model: MODEL, task: "vc", mode: Mode::Offline },
        unit: Unit::Unavailable, protocol: "", abi: "",
        verify: |_| Err("missing_release"),
        handler: Handler::Vc(open),
    }]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::profiles::{self, slots, ProfileSelection};

    fn request() -> Request {
        serde_json::from_value(json!({"release_id":"isolated","options":{
            "route":"v2_vc","seed":42,"num_inference_steps":30,
            "intelligibility_guidance_scale":0.7,"similarity_guidance_scale":0.7
        }})).unwrap()
    }

    fn row() -> Value {
        let mut row = json!({
            "engine":"audio.cpp","family":"seed_vc","model":MODEL,"task":"vc","mode":"offline",
            "profile_slug":"seed_vc","profile_stage":"vc","release_id":"isolated","generation":"g1",
            "planned_backend":"cpu","backend":"cpu","installed":true,"available":true,"running":true,
            "usable":true,"selectable":true,"files":["fixture"],"protocol":"test","abi":"test",
            "request_params":["route","seed","num_inference_steps","intelligibility_guidance_scale",
                "similarity_guidance_scale"]
        });
        row["route_id"] = profiles::route_id(&row).into();
        row
    }

    fn selection(row: &Value, input: &Request) -> ProfileSelection {
        ProfileSelection {
            route_id: profiles::route_id(row), session: Fields::new(), resource: None,
            target_id: input.target_id.clone(), request: input.fields(row).unwrap(),
        }
    }

    fn registry() -> slots::TestRegistry {
        let mut registrations = register();
        let registration = &mut registrations[0];
        registration.unit = Unit::Model { id: MODEL, variant: "q8_0", files: &[("fixture","fixture")] };
        registration.protocol = "test";
        registration.abi = "test";
        registration.verify = |row| {
            if row["release_id"] == "isolated" && row["profile_stage"] == "vc" {
                Ok(())
            } else {
                Err("unavailable")
            }
        };
        registration.handler = Handler::Vc(|profile, _| Ok(Box::new(Converter {
            request: profile.selection.request.clone(),
            convert: Some(|mut source, target, options, cancelled| {
                assert_eq!(json!(options), json!({"route":"v2_vc","seed":42,"num_inference_steps":30,
                    "intelligibility_guidance_scale":0.7,"similarity_guidance_scale":0.7}));
                if cancelled() { return Err("cancelled"); }
                if target.rate != source.rate { return Err("fixture_error"); }
                source.samples[0] = target.samples[0];
                Ok(source)
            }),
        })));
        slots::TestRegistry::new("seed_vc", registrations).unwrap()
    }

    fn input() -> ConversionInput {
        ConversionInput {
            source: Recording { samples: vec![0.1, 0.2], rate: 16000 },
            target: Recording { samples: vec![0.5], rate: 16000 },
            seed_vc: Some(request().options),
        }
    }

    #[test]
    fn unapproved_release_is_not_an_adapter_or_a_running_profile() {
        let mut rows = vec![row()];
        let selected = selection(&rows[0], &request());
        assert!(!slots::supports(MODEL));
        assert_eq!(slots::resolve::<Vc>("seed_vc", &rows, &selected, None).err(), Some("missing_contract"));
        profiles::describe(&mut rows);
        assert_eq!(rows[0]["selectable"], false);
        assert_eq!(rows[0]["selection_reason"], "missing_contract");
        assert!(rows[0]["profile_params"].is_null());
    }

    #[test]
    fn exact_v2_request_and_retry_after_failure_or_cancellation() {
        let registry = registry();
        let rows = [row()];
        let selected = selection(&rows[0], &request());
        let bind = || registry.bind::<Vc>(&rows, &selected).unwrap().unwrap();
        let mut empty = input();
        empty.target.samples.clear();
        assert_eq!(bind().run(&rows, empty, &|| false).err(), Some("unavailable"));
        let mut bad = input();
        bad.target.rate = 8000;
        assert_eq!(bind().run(&rows, bad, &|| false).err(), Some("fixture_error"));
        let calls = std::cell::Cell::new(0);
        let cancel = || {
            calls.set(calls.get() + 1);
            calls.get() >= 4
        };
        assert_eq!(bind().run(&rows, input(), &cancel).err(), Some("cancelled"));
        for _ in 0..2 {
            let audio = bind().run(&rows, input(), &|| false).unwrap();
            assert_eq!(audio.samples, [0.5, 0.2]);
        }
    }

    #[test]
    fn rejects_unrelated_stage_package_target_and_stale_generation() {
        let registry = registry();
        let mut row = row();
        let mut request = request();
        let selected = selection(&row, &request);
        for (key, value) in [("profile_stage",json!("live")),("mode",json!("streaming")),
            ("release_id",json!("other")),("installed",json!(false)),("generation",json!("g2"))] {
            let mut stale = row.clone();
            stale[key] = value;
            let bound = registry.bind::<Vc>(std::slice::from_ref(&row), &selected).unwrap().unwrap();
            assert!(bound.run(&[stale], input(), &|| false).is_err());
        }
        row["targets"] = json!([]);
        assert!(request.fields(&row).is_err());
        let a = format!("t1-{}", "a".repeat(64));
        let b = format!("t1-{}", "b".repeat(64));
        row["targets"] = json!([{"targetId":a,"kind":"cpu","backend":"cpu","state":"ready"},
            {"targetId":b,"kind":"cpu","backend":"cpu","state":"ready"}]);
        row["requestedTargetId"] = json!(a);
        row["plannedTargetId"] = json!(a);
        row["revision"] = "one".into();
        request.revision = Some("one".into());
        request.target_id = Some(a.clone());
        request.planned_target_id = Some(a);
        let selected = selection(&row, &request);
        let bound = registry.bind::<Vc>(std::slice::from_ref(&row), &selected).unwrap().unwrap();
        row["plannedTargetId"] = json!(b);
        assert!(request.fields(&row).is_err());
        assert!(bound.run(&[row], input(), &|| false).is_err());
    }

    #[test]
    fn rejects_v1_paths_unknown_parameters_and_incomplete_probes() {
        let mut row = row();
        row["request_params"] = json!(["seed"]);
        assert_eq!(request().fields(&row).unwrap_err(), "missing_contract");
        for (key, value) in [("route",json!("v1_svc")),("duration_scale",json!(1)),
            ("noise_file",json!("x")),("url",json!("https://example.invalid")),("seed",json!(-1)),
            ("num_inference_steps",json!(0)),("weight_type",json!("native"))] {
            let mut body = json!(request());
            body["options"][key] = value;
            assert!(!serde_json::from_value::<Request>(body).is_ok_and(|r| r.options.fields().is_ok()));
        }
    }
}
