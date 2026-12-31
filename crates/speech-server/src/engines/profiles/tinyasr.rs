//! TinyASR is a model in the selected audio.cpp server, not a native speech-studio plugin.
use super::slots::{self, Asr, Cancel, Check, LiveFrame, LiveResult, Recognition, Transcript};
use super::ProfileSnapshot;
use crate::app::component_sessions::{tinyasr as pack, JobSnapshot};
use crate::engines::tinyasr;
use crate::engines::acpp::tiny::BackendSelection;
use serde_json::Value;

#[cfg(test)]
mod live_tests;

pub(super) fn register() -> Vec<slots::Registration> {
    pack::PACKS.iter().flat_map(|&(model, _, _)| {
        let entry = |mode, handler| slots::Registration {
            route: slots::Route { engine: "tinyasr", family: "tinyasr", model, task: "asr", mode },
            unit: slots::Unit::TinyAsrPack, protocol:"tinyasr", abi:"gguf", verify, handler,
        };
        [
            entry(acpp_server::Mode::Offline, slots::Handler::Asr(plan)),
            entry(acpp_server::Mode::Streaming, slots::Handler::Live(plan_live)),
        ]
    }).collect()
}

fn verify(row: &Value) -> Check<()> {
    let model = row["model"].as_str().ok_or("model_missing")?;
    if row["variant"] != "q4_0" || row["abi"] != "gguf" || row["protocol"] != "tinyasr" {
        return Err("unsupported_variant");
    }
    if !super::acpp_on_demand(row) || !row["backend"].is_null() && row["backend"] != row["planned_backend"] {
        return Err("backend_conflict");
    }
    let job = tinyasr::components().ok_or("missing_contract")?;
    let release = row["release_id"].as_str().ok_or("missing_release")?;
    let generation = row["generation"].as_str().ok_or("identity_unknown")?;
    let lease = job.acquire(model).map_err(|_| "missing_release")?;
    pack::model_path(&lease, release, generation).map_err(|_| "generation_changed")?;
    if row["files"] != pack::profile_files(&lease).map_err(|_| "generation_changed")? {
        return Err("generation_changed");
    }
    Ok(())
}

struct Selected {
    job: JobSnapshot,
    backend: BackendSelection,
    unit: String,
    release: String,
    generation: String,
}

impl Selected {
    fn load(profile: &ProfileSnapshot, cancelled: Cancel<'_>) -> Check<Self> {
        if cancelled() { return Err("cancelled"); }
        let job = tinyasr::components().ok_or("missing_contract")?;
        let release = profile.binding[0].as_str().ok_or("missing_release")?;
        let generation = profile.binding[3].as_str().ok_or("identity_unknown")?;
        let unit = profile.binding[8]["model"].as_str().ok_or("model_missing")?;
        let backend = BackendSelection::capture(&job).map_err(|_| "backend_conflict")?;
        if profile.binding[8]["backend"] != crate::engines::acpp::backend_key(backend.build.backend()) {
            return Err("backend_conflict");
        }
        let lease = job.acquire(unit).map_err(|_| "missing_release")?;
        pack::model_path(&lease, release, generation).map_err(|_| "generation_changed")?;
        Ok(Self { job, backend, unit:unit.into(), release:release.into(), generation:generation.into() })
    }

    fn choice(&self, language: &str) -> Check<tinyasr::Choice> {
        if !pack::languages_for(&self.unit).contains(&language) { return Err("unsupported_language"); }
        tinyasr::Choice::pinned(&self.job, &self.unit, &self.release, &self.generation, language, self.backend.clone())
            .map_err(|_| "generation_changed")
    }
}

fn failure(reason: String) -> &'static str {
    match reason.as_str() {
        "cancelled" => "cancelled",
        "generation_changed" => "generation_changed",
        "invalid_audio" => "invalid_audio",
        "backend_conflict" => "backend_conflict",
        "unavailable" => "unavailable",
        _ => { tracing::error!("TinyASR audio.cpp: {reason}"); "recognition_failed" }
    }
}

fn plan(profile: &ProfileSnapshot, cancelled: Cancel<'_>) -> Check<Box<dyn slots::Session<Asr>>> {
    Ok(Box::new(Selected::load(profile, cancelled)?))
}

impl slots::Session<Asr> for Selected {
    fn process(&mut self, input: Recognition, cancelled: Cancel<'_>) -> Check<Transcript> {
        if cancelled() {return Err("cancelled");}
        if input.prompt.is_some() { return Err("unsupported_parameter"); }
        let language = crate::app::tinyasr_options(&input.language).0;
        let choice = self.choice(&language)?;
        let runtime = choice.open().map_err(failure)?;
        let segments = runtime.transcribe(&input.wav, cancelled).map_err(failure)?;
        Ok(Transcript{segments, detected_language:None})
    }
}

enum Source {
    Pack(Selected),
    Fixed(tinyasr::Choice),
}

struct Streaming {
    source: Option<Source>,
    session: Option<(String, tinyasr::Recognition)>,
}

fn plan_live(profile: &ProfileSnapshot, cancelled: Cancel<'_>) -> Check<Box<dyn slots::Session<slots::Live>>> {
    Ok(Box::new(Streaming::new(Source::Pack(Selected::load(profile, cancelled)?))))
}

pub(crate) fn choice_live(choice: tinyasr::Choice, cancelled: Cancel<'_>) -> Check<Box<dyn slots::Session<slots::Live>>> {
    if cancelled() { return Err("cancelled"); }
    choice.confirm().map_err(failure)?;
    Ok(Box::new(Streaming::new(Source::Fixed(choice))))
}

impl Streaming {
    fn new(source:Source) -> Self { Self {source:Some(source), session:None} }

    fn input(&mut self, frame:LiveFrame, cancelled:Cancel<'_>) -> Check<LiveResult> {
        let source = self.source.as_ref().ok_or("session_closed")?;
        let pcm = match frame {
            LiveFrame::Recognize {pcm16k,lang} => {
                if pcm16k.len()>16_000 || !pcm16k.iter().all(|x| (-1.0..=1.0).contains(x)) {
                    return Err("invalid_frame");
                }
                if let Some((language,_)) = &self.session {
                    if *language != lang {return Err("language_changed");}
                } else {
                    let choice = match source {
                        Source::Fixed(selected) if selected.language()==lang => selected.clone(),
                        Source::Fixed(_) => return Err("language_changed"),
                        Source::Pack(selected) => selected.choice(&lang)?,
                    };
                    let session = choice.open().and_then(|runtime|runtime.into_session(&lang)).map_err(failure)?;
                    self.session = Some((lang,session));
                }
                pcm16k
            },
            LiveFrame::Flush => Vec::new(),
            _ => return Err("invalid_frame"),
        };
        let Some((_,stream)) = &mut self.session else { return Ok(LiveResult::TimedText(String::new(),vec![])); };
        let seal = pcm.is_empty();
        let (text, words) = stream.live(&pcm,seal,cancelled).map_err(failure)?;
        Ok(if seal { LiveResult::TimedText(text,words) } else { LiveResult::Text(text,vec![]) })
    }
}

impl slots::Session<slots::Live> for Streaming {
    fn process(&mut self, frame:LiveFrame,cancelled:Cancel<'_>) -> Check<LiveResult> {
        let terminal=matches!(frame,LiveFrame::Reset|LiveFrame::Flush);
        let result=if matches!(frame,LiveFrame::Reset) { Ok(LiveResult::Done) }
            else if cancelled() { Err("cancelled") }
            else { self.input(frame,cancelled).and_then(|result| if cancelled() {Err("cancelled")} else {Ok(result)}) };
        if terminal || result.is_err() { self.session=None;self.source=None; }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::capabilities::tinyasr_candidate;
    use crate::engines::profiles::{self, ProfileSelection};
    use serde_json::json;

    #[test]
    fn resolver_refuses_unreleased_files_and_live() {
        let mut routes = [tinyasr_candidate()];
        profiles::describe(&mut routes);
        let row = &routes[0];
        assert_eq!(slots::listening(row).unwrap().0, "tinyasr");
        assert_eq!(row["selection_reason"], pack::file_reason());
        assert_eq!(row["selectable"], false);
        assert!(row["backend"].is_null() && row["release_id"].is_null());
        let selection: ProfileSelection = serde_json::from_value(json!({"route_id":row["route_id"]})).unwrap();
        assert!(selection.checked(None).is_ok());
        assert!(matches!(slots::resolve::<Asr>("tinyasr", &routes, &selection, None), Err(reason) if reason == pack::file_reason()));
        assert!(matches!(slots::resolve::<slots::Live>("tinyasr", &routes, &selection, None), Err(reason) if reason == pack::file_reason()));

        let row = &mut routes[0];
        for key in ["installed", "available", "running", "usable"] { row[key] = true.into(); }
        row["reason"] = Value::Null;
        row["backend"] = "cpu".into();
        row["protocol"] = "tinyasr".into();
        row["abi"] = "gguf".into();
        row["release_id"] = "foreign".into();
        assert!(matches!(slots::resolve::<Asr>("tinyasr", &routes, &selection, None), Err("packages_absent")));
        routes[0]["files"] = json!([{"fileId":"weights","role":"weights","bytes":1}]);
        routes[0]["variant"] = json!("q4_0");
        routes[0]["running"] = false.into();
        routes[0]["backend"] = Value::Null;
        routes[0]["acppOnDemand"] = true.into();
        routes[0]["generation"] = json!("fabricated");
        assert!(matches!(slots::resolve::<Asr>("tinyasr", &routes, &selection, None), Err("missing_contract")));
        let mut other = selection.clone();
        other.target_id = Some("foreign".into());
        assert!(matches!(slots::resolve::<Asr>("tinyasr", &routes, &other, None), Err("target_missing")));
        routes[0]["task"] = "vad".into();
        assert!(slots::listening(&routes[0]).is_none());
        assert!(slots::resolve::<Asr>("tinyasr", &routes, &selection, None).is_err());
    }

    #[test]
    fn listening_project_retains_the_route_but_never_runs_an_unapproved_release() {
        use crate::listening::ListenProject;

        let mut rows = [tinyasr_candidate()];
        profiles::describe(&mut rows);
        let mut payload = json!(ListenProject::new("test", "recording.wav", "test"));
        payload["settings"]["lang"] = json!("uk");
        let selected = json!({"route_id":rows[0]["route_id"], "session":{}, "request":{}});
        payload["settings"]["profiles"] = json!({"asr":selected});
        let project: ListenProject = serde_json::from_value(payload.clone()).unwrap();
        project.validate().unwrap();
        assert_eq!(json!(project)["settings"]["profiles"]["asr"], selected);
        let asr = project.settings.profiles.unwrap().asr.unwrap();
        assert!(matches!(profiles::resolve(&rows, &asr, None), Err(reason) if reason == pack::file_reason()));
        for invalid in [
            json!({"vad":selected}),
            json!({"asr":{"route_id":asr.route_id,"request":{"return_timestamps":true}}}),
            json!({"asr":{"route_id":asr.route_id,"session":{"seed":1}}}),
        ] {
            payload["settings"]["profiles"] = invalid;
            let project: ListenProject = serde_json::from_value(payload.clone()).unwrap();
            assert!(project.validate().is_err());
        }
    }


    #[test]
    fn every_known_model_has_file_and_streaming_sessions_with_the_same_abi() {
        let all = register();
        assert_eq!(all.len(),2*pack::PACKS.len());
        for &(unit,_,_) in pack::PACKS {
            let routes:Vec<_>=all.iter().filter(|r| r.route.model==unit).collect();
            assert_eq!(routes.len(),2);
            assert_ne!(routes[0].route.mode,routes[1].route.mode);
            assert!(routes.iter().all(|r| r.abi=="gguf" && r.protocol=="tinyasr"));
            assert!(!pack::languages_for(unit).is_empty());
        }
    }
}
