//! Local handlers are immutable. Only a fresh server probe can authorize a call.
#![allow(dead_code)]

#[path = "../../../build.rs"]
mod discovery;

use super::{ProfileSelection, ProfileSnapshot};
use serde_json::Value;
use std::collections::BTreeSet;
use std::sync::LazyLock;
use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
use acpp_server::Mode;

pub(crate) type Check<T> = Result<T, &'static str>;
pub(crate) type Cancel<'a> = &'a dyn Fn() -> bool;

pub(crate) trait Session<T: Task>: Send {
    fn process(&mut self, input: T::Input, cancelled: Cancel<'_>) -> Check<T::Output>;
}

pub(crate) type Plan<T> = fn(&ProfileSnapshot, Cancel<'_>) -> Check<Box<dyn Session<T>>>;

mod sealed { pub trait Stage {} }

pub(crate) trait Task: sealed::Stage + Sized {
    const NAME: &'static str;
    type Input;
    type Output;
    fn plan(handler: &Handler) -> Option<Plan<Self>>;
}

macro_rules! tasks {
    ($($stage:ident: $name:literal, $input:ty => $output:ty;)+) => {
        pub(crate) enum Handler {
            $($stage(Plan<$stage>)),+
        }

        impl Handler {
            fn stage(&self) -> &'static str {
                match self { $(Self::$stage(_) => $name),+ }
            }

            fn window(&self) -> &'static str {
                match self {
                    Self::Vad(_) | Self::Align(_) | Self::Diar(_) | Self::Paired(_) => "asr",
                    _ => self.stage(),
                }
            }
        }

        $(
            pub(crate) struct $stage;
            impl sealed::Stage for $stage {}
            impl Task for $stage {
                const NAME: &'static str = $name;
                type Input = $input;
                type Output = $output;
                fn plan(handler: &Handler) -> Option<Plan<Self>> {
                    if let Handler::$stage(plan) = handler { Some(*plan) } else { None }
                }
            }
        )+
    };
}

pub(crate) struct Recognition {
    pub wav: std::path::PathBuf,
    pub language: String,
    pub prompt: Option<String>,
}

pub(crate) struct Transcript {
    pub segments: Vec<dub_asr::Segment>,
    pub detected_language: Option<String>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct Interval {
    pub start_sample: usize,
    pub end_sample: usize,
}

pub(crate) struct Comparison {
    pub speaker: String,
    pub reference_voice: String,
    pub samples: Vec<f32>,
    pub reference: std::path::PathBuf,
}

pub(crate) struct Score {
    pub score: f64,
    pub threshold: f64,
    pub calibration: String,
}

tasks! {
    Tts: "tts", (acpp_server::SpeechRequest, super::Fields) => acpp_server::SpeechRequest;
    Asr: "asr", Recognition => Transcript;
    Vad: "vad", (Vec<f32>, u32) => Vec<Interval>;
    Align: "align", (std::path::PathBuf, String, Vec<String>) => Vec<Vec<dub_asr::Word>>;
    Diar: "diar", (std::path::PathBuf, u8) => Vec<dub_asr::Turn>;
    Paired: "paired", Comparison => Score;
    Ops: "ops", Vec<f32> => Vec<f32>;
    Instruments: "ops", std::path::PathBuf => Vec<acpp_server::TaskAudio>;
    Beats: "ops", std::path::PathBuf => Vec<super::Marker>;
    Dialogue: "ops", (std::path::PathBuf, u32) => [Vec<f32>; 2];
    Live: "live", LiveFrame => LiveResult;
    Vc: "vc", ConversionInput => Recording;
    PackagedVc: "vc", (Recording, RvcRequest) => Recording;
    Duplex: "duplex", Vec<f32> => Vec<f32>;
}

// Each decoder returns a whole hypothesis, never a space-joined delta. The
// stable offset counts UTF-8 bytes in this hypothesis, not tokenizer pieces.
pub(crate) struct ConfuciusHypothesis {
    pub text: String,
    pub stable_bytes: usize,
}

pub(crate) trait ConfuciusDecoder: Send {
    fn open(&mut self, session: &super::Fields, request: &super::Fields, cancelled: Cancel<'_>) -> Check<()>;
    fn feed(&mut self, pcm16k: &[f32], language: &str, cancelled: Cancel<'_>) -> Check<ConfuciusHypothesis>;
    fn finish(self: Box<Self>, cancelled: Cancel<'_>) -> Check<String>;
}

pub(crate) enum LiveFrame {
    #[cfg(speech_profile = "confucius")]
    OpenConfucius {
        profile: ProfileSnapshot,
        decoder: Box<dyn ConfuciusDecoder>,
    },
    OpenConversion { target: Recording, seed: u64, stop: std::sync::Arc<std::sync::atomic::AtomicBool> },
    Convert { pcm16k: Vec<f32> },
    OpenAsr { server: std::sync::Arc<acpp_server::Server>, job: crate::app::component_sessions::JobSnapshot, model: &'static str, lang: String },
    Clean { pcm: Vec<f32>, rate: u32 },
    Recognize { pcm16k: Vec<f32>, lang: String },
    Turn {
        pcm16k: Vec<f32>, root: std::path::PathBuf, models: std::path::PathBuf,
        threshold: f64, held: Option<acpp_server::Backend>,
        stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    },
    Flush,
    Reset,
}

pub(crate) enum LiveResult {
    Converted(Vec<f32>),
    Opened(Result<acpp_server::LiveAsr, String>),
    Clean(Vec<f32>),
    Text(String, Vec<(f64, f64)>),
    TimedText(String, Vec<dub_asr::Word>),
    Turn(Result<bool, String>),
    Done,
}

#[derive(Default)]
pub(crate) struct CleanupDelay {
    rate: u32,
    owner: Option<Arc<AtomicBool>>,
    outstanding: std::collections::VecDeque<(f32, bool)>,
}

impl CleanupDelay {
    // Only uncommitted input can cross a session boundary, never the old decoder's output.
    pub(crate) fn reclaim(&mut self, queue: &mut std::collections::VecDeque<Vec<f32>>) {
        if !self.owner.as_ref().is_some_and(|flag| flag.load(Ordering::Acquire)) {
            return;
        }
        self.owner = None;
        for group in self.outstanding.make_contiguous().chunk_by(|a, b| a.1 == b.1).rev() {
            queue.push_front(group.iter().map(|&(sample, _)| sample).collect());
        }
        self.outstanding.clear();
    }

    pub(crate) fn append(&mut self, owner: &Arc<AtomicBool>,
        rate: u32, input: &[f32], mut output: Vec<f32>, pending: &mut Vec<f32>, guarded: &mut Vec<f32>)
        -> Check<()>
    {
        if owner.load(Ordering::Acquire) { return Err("cancelled"); }
        if self.owner.as_ref().is_some_and(|old| !Arc::ptr_eq(old, owner) || self.rate != rate)
            || rate == 0 || output.len() > self.outstanding.len() + input.len()
            || self.outstanding.len() + input.len() - output.len() > rate as usize
            || output.iter().any(|sample| !sample.is_finite())
        {
            return Err("invalid_frame");
        }
        self.rate = rate;
        self.owner = Some(owner.clone());
        if guarded.is_empty() { guarded.extend_from_slice(pending); }
        let silent = input.iter().all(|x| *x == 0.0);
        if self.outstanding.is_empty() && input.len() == output.len() {
            if silent { output.fill(0.0); }
            guarded.extend_from_slice(input);
        } else {
            // Mute and gate decisions belong to the source frame, not to the frame returning its audio.
            self.outstanding.extend(input.iter().map(|&sample| (sample, silent)));
            let count = output.len();
            for (clean, (original, muted)) in output.iter_mut().zip(self.outstanding.drain(..count)) {
                guarded.push(original);
                if muted { *clean = 0.0; }
            }
        }
        pending.extend(output);
        Ok(())
    }

    pub(crate) fn finish(&mut self, owner: &Arc<AtomicBool>,
        rate: u32, tail: Vec<f32>, pending: &mut Vec<f32>, guarded: &mut Vec<f32>) -> Check<()>
    {
        if tail.len() != self.outstanding.len() { return Err("invalid_frame"); }
        self.append(owner, rate, &[], tail, pending, guarded)?;
        self.owner = None;
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unit {
    Builtin(&'static str),
    Model {
        id: &'static str,
        variant: &'static str,
        files: &'static [(&'static str, &'static str)],
    },
    // Three independently pinned members in one generation, not a single Model adapter.
    TinyAsrPack,
    Unpackaged,
    Unavailable,
}

#[derive(PartialEq)]
pub(crate) struct Route {
    pub engine: &'static str,
    pub family: &'static str,
    pub model: &'static str,
    pub task: &'static str,
    pub mode: Mode,
}

pub(crate) struct Registration {
    pub route: Route,
    pub unit: Unit,
    pub protocol: &'static str,
    pub abi: &'static str,
    // The module confirms its consumer, backend, generation and complete installed layout.
    pub verify: fn(&Value) -> Check<()>,
    pub handler: Handler,
}

struct Slot {
    slug: &'static str,
    family: &'static str,
    registration: Registration,
}

pub(crate) struct Recording {
    pub samples: Vec<f32>,
    pub rate: u32,
}

pub(crate) struct ConversionInput {
    pub source: Recording,
    pub target: Recording,
    pub seed_vc: Option<SeedOptions>,
}

pub(crate) use super::seed_vc::{Options as SeedOptions, Request as SeedRequest};
pub(crate) use super::meanvc2::{Request as MeanRequest, Stream as ConversionStream};
pub(crate) use super::rvc::Request as RvcRequest;

pub(crate) fn has_conversion() -> bool {
    SLOTS.iter().any(|slot| matches!(slot.registration.handler, Handler::Vc(_) | Handler::PackagedVc(_))
        && slot.registration.unit != Unit::Unavailable)
}

#[cfg(test)]
pub(crate) mod conversion_fixture {
    use super::*;

    pub static ROOT: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

    struct Converter;
    impl Session<Vc> for Converter {
        fn process(&mut self, input: ConversionInput, _: Cancel<'_>) -> Check<Recording> {
            let mut output = input.source;
            for sample in &mut output.samples {
                *sample *= input.target.samples[0];
            }
            Ok(output)
        }
    }

    pub(super) static TEST: LazyLock<Vec<Slot>> = LazyLock::new(|| vec![Slot {
        slug: "fixture_vc", family: "audio",
        registration: Registration {
            route: Route { engine: "fixture", family: "fixture", model: "base", task: "vc", mode: Mode::Offline },
            unit: Unit::Unpackaged, protocol: "pcm", abi: "test",
            verify: |_| Ok(()), handler: Handler::Vc(|_, _| Ok(Box::new(Converter))),
        },
    }]);

    pub fn row() -> Value {
        let mut row = serde_json::json!({
            "engine":"fixture","family":"fixture","model":"base","task":"vc","mode":Mode::Offline,
            "planned_backend":"cpu","backend":"cpu","available":true,"installed":true,"running":true,
            "usable":true,"release_id":"base","generation":"g1","protocol":"pcm","abi":"test","files":["test"]
        });
        row["route_id"] = super::super::route_id(&row).into();
        annotate(&TEST, std::slice::from_mut(&mut row));
        row
    }
}

static SLOTS: LazyLock<Vec<Slot>> = LazyLock::new(|| {
    collect(super::registrations()).expect("invalid local profile registration")
});

fn collect(modules: Vec<(&'static str, Vec<Registration>)>) -> Check<Vec<Slot>> {
    let names = discovery::parse(include_str!("slot_names.tsv")).map_err(|_| "invalid_table")?;
    let mut slots: Vec<Slot> = Vec::new();
    for (slug, registrations) in modules {
        let &(family, ref stages) = names.get(slug).ok_or("unknown_profile")?;
        for registration in registrations {
            let stage = registration.handler.stage();
            let route = &registration.route;
            let compatible = match (route.task, &route.mode) {
                ("sep", Mode::Offline) if slug == "deformer" => route.family == "deformer"
                    && route.engine == "audio.cpp" && matches!(registration.handler, Handler::Instruments(_)),
                ("vc", Mode::Streaming) if slug == "meanvc2" => stage == "live",
                ("midi", Mode::Offline) => slug == "beat" && route.family == "beat_this"
                    && matches!(registration.handler, Handler::Beats(_)),
                ("sep", Mode::Offline) if slug == "sidon" => route.family == "dialogue_sidon2"
                    && matches!(registration.handler, Handler::Dialogue(_)),
                ("clon", _) => stage == "tts",
                ("turn", _) | ("asr" | "live", Mode::Streaming) => stage == "live",
                ("live", _) => false,
                ("asr" | "vad" | "align" | "diar" | "paired", Mode::Offline) => {
                    let role = match slug {
                        "giga_vad" => "vad",
                        "delta_nemo_diar" => "diar",
                        "spk" => "paired",
                        _ => stage,
                    };
                    route.task == role && role == stage
                }
                ("vad" | "align" | "diar" | "paired", _) => false,
                _ => route.task == stage,
            };
            let window = registration.handler.window();
            let unavailable = registration.unit == Unit::Unavailable;
            if !compatible || !stages.contains(window) || registration.protocol.is_empty() != unavailable
                || registration.abi.is_empty() != unavailable || route.model.is_empty() || route.engine.is_empty()
                || route.family.is_empty()
            {
                return Err("unsupported_stage");
            }
            match registration.unit {
                #[cfg(speech_profile = "confucius")]
                Unit::Unavailable if slug == "confucius" && route.engine == "audio.cpp"
                    && route.family == super::confucius::FAMILY && route.task == "asr"
                    && super::confucius::MODELS.contains(&route.model) => {}
                Unit::Unavailable if slug == "gradium" && stage == "tts" && route.task == "tts"
                    && route.engine == "audio.cpp" && route.family == "gradium_phonon"
                    && route.mode == Mode::Streaming => {}
                Unit::Unavailable if slug == "voxtream" && stage == "tts" && route.task == "tts"
                    && route.engine == "audio.cpp" && route.family == "voxtream3"
                    && route.model == "voxtream3" && route.mode == Mode::Streaming => {}
                Unit::Unavailable if slug == "deformer" && route.task == "sep" && stage == "ops" => {}
                Unit::Unavailable if slug == "drama_nv" && stage == "tts" && route.task == "tts"
                    && route.engine == "audio.cpp" && route.mode == Mode::Offline => {}
                Unit::Unavailable if slug == "neutts" && stage == "tts" && route.task == "tts"
                    && matches!(route.mode, Mode::Offline | Mode::Streaming)
                    && route.engine == "audio.cpp" && route.family == "neutts_mini"
                    && route.model == "neutts_mini_q8_0" => {}
                Unit::Unavailable if slug == "meanvc2" && route.task == "vc"
                    && matches!((&route.mode, stage), (Mode::Offline, "vc") | (Mode::Streaming, "live")) => {}
                Unit::TinyAsrPack if family == "-" && slug == "tinyasr" && route.engine == slug
                    && route.family == slug && route.task == "asr"
                    && crate::app::component_sessions::tinyasr::PACKS.iter().any(|p| route.model == p.0)
                    && registration.protocol == slug && registration.abi == "gguf" => {}
                Unit::Unpackaged if family == "-" => {}
                Unit::Unavailable if slug == "reuse" && stage == "live" && route.task == "live"
                    && route.engine == "audio.cpp" && route.mode == Mode::Streaming => {}
                Unit::Unavailable if matches!(slug, "seed_vc" | "rvc") && stage == "vc" && route.mode == Mode::Offline => {}
                Unit::Unavailable if slug == "crisper" && matches!(stage, "asr" | "align")
                    && route.mode == Mode::Offline && route.engine == "audio.cpp" => {}
                Unit::Unavailable if slug == "fluid" && route.engine == "audio.cpp"
                    && route.family == "fluid_speech" && route.task == "asr"
                    && matches!(route.model, "fluid_speech_pro_q8_0" | "fluid_speech_pro_clean_q8_0") => {}
                Unit::Builtin(id) if super::packages::legacy_unit(id)
                    && super::packages::legacy_family(id) == family => {}
                Unit::Model { id, variant, files } if family != "-" && !id.is_empty()
                    && !super::packages::legacy_unit(id) && !variant.is_empty() && !files.is_empty() => {
                    if route.engine == "audio.cpp" && crate::components::capabilities::audio_specs().iter()
                        .any(|&(model, _, _, _)| model == route.model)
                    {
                        return Err("reserved_model");
                    }
                    let mut roles = BTreeSet::new();
                    let mut paths = BTreeSet::new();
                    for &(role, path) in files {
                        if role.is_empty() || !roles.insert(role) || !paths.insert(path.to_ascii_lowercase())
                            || path.contains(['{', '}', '\\', ':'])
                            || path.split('/').any(|p| matches!(p, "" | "." | ".."))
                        {
                            return Err("invalid_layout");
                        }
                    }
                }
                _ => return Err("unsupported_unit"),
            }
            for old in &slots {
                let prior = &old.registration;
                let beat_variants = slug == "beat" && route.task == "midi" && prior.route.task == "midi"
                    && prior.route.model != route.model;
                let sidon_variants = slug == "sidon" && prior.route.model != route.model;
                let mean_variants = slug == "meanvc2" && prior.route.model != route.model;
                let fluid_variants = slug == "fluid" && prior.route.model != route.model;
                let confucius_variants = slug == "confucius" && prior.route.model != route.model
                    && route.family == "confucius4_r2t2" && prior.route.family == route.family;
                let instrument_variants = slug == "deformer" && prior.route.model != route.model;
                let giga_variants = slug == "delta_giga_asr" && prior.route.model != route.model
                    && route.family == "gigaam_asr" && prior.route.family == route.family;
                let cohere_variants = slug == "tcpp_cohere" && prior.route.model != route.model
                    && route.family == "cohere_asr2" && prior.route.family == route.family
                    && [route.model, prior.route.model].into_iter().all(|id|
                        matches!(id, "cohere-transcribe-2.0" | "cohere-transcribe-2.0-nano"));
                let small_variants = slug == "zonos_small" && prior.route.model != route.model
                    && route.family == "zonos3_small" && prior.route.family == route.family;
                if prior.route == *route || (old.slug == slug && prior.handler.stage() == stage
                    && !(slug == "tinyasr" && prior.route.model != route.model)
                    && !cohere_variants && !beat_variants && !mean_variants && !giga_variants && !fluid_variants && !confucius_variants
                    && !sidon_variants && !instrument_variants && !small_variants && !(slug == "gradium" && prior.route.model != route.model)
                    && !(slug == "neutts" && route.mode != prior.route.mode))
                {
                    return Err("duplicate_registration");
                }
                if let (Unit::Model { id, .. }, Unit::Model { id: other, .. }) = (registration.unit, prior.unit) {
                    if id.eq_ignore_ascii_case(other) && (old.slug != slug || prior.unit != registration.unit
                        || prior.protocol != registration.protocol || prior.abi != registration.abi)
                    {
                        return Err("conflicting_unit");
                    }
                }
            }
            slots.push(Slot { slug, family, registration });
        }
    }
    Ok(slots)
}

pub(crate) fn listening(row: &Value) -> Option<(&'static str, Unit)> {
    SLOTS.iter().find_map(|slot| {
        let r = &slot.registration;
        (r.handler.window() == "asr" && matches(r, row)).then_some((slot.slug, r.unit))
    })
}

/// Reuse the same contract for discovery, catalog verification and launch.
/// These registrations supply one native model, not an in-process plugin.
pub(crate) fn analysis_route(row: &Value) -> Option<&'static Route> {
    SLOTS.iter().find_map(|slot| {
        let r = &slot.registration;
        (matches!(r.unit, Unit::Builtin(_) | Unit::Model { .. }) && r.route.engine == "audio.cpp"
            && matches!(r.route.task, "asr" | "diar" | "turn")
            && matches!(r.handler.window(), "live" | "asr") && matches(r, row)).then_some(&r.route)
    })
}

/// Published TTS routes remain owned by their model profile, not by the reserved base inventory.
pub(crate) fn tts_models() -> impl Iterator<Item = &'static Route> {
    SLOTS.iter().filter_map(|slot| {
        let r = &slot.registration;
        (slot.slug == "index_tail" && r.route.engine == "audio.cpp" && r.route.family == "index_tts2"
            && r.route.model == "index_tts2" && r.route.task == "tts" && r.route.mode == Mode::Offline
            && matches!(r.handler, Handler::Tts(_)) && matches!(r.unit, Unit::Model { .. })).then_some(&r.route)
    })
}

pub(crate) fn analysis_models() -> impl Iterator<Item = (&'static Route, &'static str, &'static str)> {
    SLOTS.iter().filter_map(|slot| {
        let r = &slot.registration;
        let Unit::Model { id, files: [("weights", file)], .. } = r.unit else { return None };
        (r.route.engine == "audio.cpp" && matches!(r.route.task, "asr" | "diar" | "turn")
            && matches!(r.handler.window(), "live" | "asr")).then_some((&r.route, id, *file))
    })
}

pub(super) fn listening_routes() -> impl Iterator<Item = &'static Route> {
    SLOTS.iter().filter_map(|slot| {
        let r = &slot.registration;
        (r.handler.window() == "asr" || (r.handler.window() == "live" && matches!(r.route.task, "turn" | "asr"))).then_some(&r.route)
    })
}

pub(super) fn add_unavailable_listening(rows: &mut Vec<Value>) {
    for slot in SLOTS.iter() {
        let registration = &slot.registration;
        if registration.unit != Unit::Unavailable || (registration.handler.window() != "asr" && !matches!(slot.slug, "fluid" | "confucius"))
            || rows.iter().any(|row| matches(registration, row))
        {
            continue;
        }
        let route = &registration.route;
        rows.push(crate::components::capabilities::route(
            route.engine, route.family, route.model, route.task, route.mode.clone(), false,
        ));
    }
}

pub(crate) fn models(family: &str) -> impl Iterator<Item = (&'static str, speech_setup::package_catalogue::Adapter)> + '_ {
    adapters(&SLOTS, family)
}

fn adapters<'a>(slots: &'a [Slot], family: &'a str)
    -> impl Iterator<Item = (&'static str, speech_setup::package_catalogue::Adapter)> + 'a
{
    use speech_setup::package_catalogue::{Adapter, Extract, FileRule, Kind, Root};
    let mut seen = BTreeSet::new();
    slots.iter().filter(move |s| s.family == family).filter_map(move |slot| {
        let r = &slot.registration;
        let Unit::Model { id, variant, files } = r.unit else { return None };
        if !seen.insert(id) { return None; }
        Some((id, Adapter {
            kind: Kind::Model, family: slot.family.into(), protocol: r.protocol.into(), abi: r.abi.into(),
            variant: variant.into(), training: None,
            files: files.iter().map(|&(role, path)| FileRule {
                role: role.into(), root: Root::Models, path: path.into(),
                extract: Extract::None, members: Default::default(),
            }).collect(),
        }))
    })
}

fn matches(r: &Registration, row: &Value) -> bool {
    let route = &r.route;
    row["engine"] == route.engine && row["family"] == route.family && row["model"] == route.model
        && row["task"] == route.task && row["mode"] == serde_json::json!(route.mode)
}

pub(super) fn supports(id: &str) -> bool {
    SLOTS.iter().any(|slot| matches!(slot.registration.unit, Unit::Model { id: unit, .. } if unit == id))
}

pub(super) fn package(row: &Value) -> Option<(&'static str, &'static str, &'static Registration)> {
    SLOTS.iter().find_map(|slot| {
        let r = &slot.registration;
        let Unit::Model { id, .. } = r.unit else { return None };
        matches(r, row).then_some((id, slot.family, r))
    })
}

pub(super) fn resolve_extension<'a>(routes: &'a [Value], selection: &ProfileSelection,
    previous: Option<&ProfileSnapshot>) -> Option<Result<ProfileSnapshot, &'a str>>
{
    if SLOTS.is_empty() { return None; }
    let row = routes.iter().find(|row| row["route_id"] == selection.route_id)?;
    let slot = SLOTS.iter().find(|slot| (!matches!(slot.registration.unit, Unit::Builtin(_))
        || if matches!(slot.slug, "delta_giga_asr" | "tcpp_turn") { row["packages"].is_array() }
            else { slot.registration.handler.window() == "asr" })
        && matches(&slot.registration, row))?;
    Some(check(slot, routes, selection, previous))
}

fn check<'a>(slot: &Slot, routes: &'a [Value], selection: &ProfileSelection, previous: Option<&ProfileSnapshot>)
    -> Result<ProfileSnapshot, &'a str>
{
    let r = &slot.registration;
    if r.unit == Unit::Unavailable {
        #[cfg(speech_profile = "gradium")]
        if slot.slug == "gradium" {
            let mut rows = routes.iter().filter(|row| row["route_id"] == selection.route_id);
            let row = rows.next().ok_or("route_missing")?;
            if rows.next().is_some() { return Err("ambiguous_route"); }
            if !matches(r, row) || super::route_id(row) != selection.route_id {
                return Err("route_changed");
            }
            super::gradium::validate(selection)?;
            (r.verify)(row)?;
            return Err("missing_release");
        }
        if slot.slug == "deformer" {
            let row = routes.iter().find(|row| row["route_id"] == selection.route_id).ok_or("route_missing")?;
            if !matches(r, row) || super::route_id(row) != selection.route_id { return Err("route_changed"); }
            (r.verify)(row)?;
        }
        if matches!(slot.slug, "meanvc2" | "rvc" | "neutts") { return Err("missing_release"); }
        if r.handler.window() == "asr" || matches!(slot.slug, "reuse" | "fluid" | "confucius" | "voxtream" | "drama_nv") {
            let mut matching = routes.iter().filter(|row| row["route_id"] == selection.route_id);
            let row = matching.next().ok_or("route_missing")?;
            if !matches(r, row) || super::route_id(row) != selection.route_id {
                return Err("route_changed");
            }
            if matches!(slot.slug, "drama_nv" | "fluid" | "confucius") && matching.next().is_some() {
                return Err("ambiguous_route");
            }
            #[cfg(speech_profile = "confucius")]
            if slot.slug == "confucius" {
                super::confucius::validate(selection, row)?;
            }
            #[cfg(speech_profile = "fluid")]
            if slot.slug == "fluid" {
                super::fluid::validate(selection, row)?;
            }
            if slot.slug == "voxtream" && matching.next().is_some() { return Err("ambiguous_route"); }
            #[cfg(speech_profile = "reuse")]
            if slot.slug == "reuse" {
                if matching.next().is_some() { return Err("ambiguous_route"); }
                super::reuse::settings(selection)?;
            }
            (r.verify)(row)?;
        }
        return Err("missing_contract");
    }
    let profile = super::resolve_with(routes, selection, previous, |row| matches(r, row))?;
    let row = routes.iter().find(|row| row["route_id"] == selection.route_id).unwrap();
    let on_demand = r.unit == Unit::TinyAsrPack && super::acpp_on_demand(row);
    if (row["running"] != true && !on_demand) || row["usable"] != true { return Err("probe_required"); }
    if row["protocol"] != r.protocol { return Err("unsupported_protocol"); }
    if row["abi"] != r.abi { return Err("unsupported_abi"); }
    if r.unit == Unit::TinyAsrPack && row["files"].as_array().is_none_or(|files| files.len() != 1) {
        return Err("packages_absent");
    }
    if r.handler.window() == "asr" {
        if r.unit == Unit::Unpackaged { return Err("packages_absent"); }
        if let Unit::Model { variant, .. } = r.unit {
            if row.get("variant").is_some_and(|v| v != variant) { return Err("unsupported_variant"); }
        }
    }
    if row["generation"].as_str().is_none_or(str::is_empty)
        || row["release_id"].as_str().is_none_or(str::is_empty)
        || (!row["selectedReleaseId"].is_null() && row["selectedReleaseId"] != row["release_id"])
        || row["files"].as_array().is_none_or(Vec::is_empty)
    {
        return Err("identity_unknown");
    }
    (r.verify)(row)?;
    Ok(profile)
}

pub(super) fn describe(routes: &mut [Value]) {
    annotate(&SLOTS, routes);
}

fn annotate(slots: &[Slot], routes: &mut [Value]) {
    for index in 0..routes.len() {
        let row = &mut routes[index];
        if let Some(fields) = row.as_object_mut() {
            fields.remove("profile_slug");
            fields.remove("profile_stage");
        }
        let Some(slot) = slots.iter().find(|slot| matches(&slot.registration, row)) else { continue };
        let selection = ProfileSelection {
            route_id: super::route_id(row), session: Default::default(), request: Default::default(),
            resource: None, target_id: row["requestedTargetId"].as_str()
                .or_else(|| row["plannedTargetId"].as_str()).map(str::to_owned),
        };
        let window = slot.registration.handler.window();
        match check(slot, routes, &selection, None).map_err(str::to_owned) {
            Ok(_) => {
                routes[index]["profile_slug"] = slot.slug.into();
                routes[index]["profile_stage"] = window.into();
            }
            Err(reason) if routes[index]["analysisProfile"] == true => {
                // A failed probe must not erase the package offers needed for installation.
                routes[index]["selectable"] = false.into();
                routes[index]["selection_reason"] = reason.into();
            }
            Err(reason) if window == "asr" || slot.registration.unit == Unit::Unavailable => {
                routes[index]["selectable"] = false.into();
                if slot.registration.unit == Unit::Unavailable {
                    routes[index]["profile_params"] = Value::Null;
                    if slot.slug == "reuse" {
                        routes[index]["profile_slug"] = Value::Null;
                        routes[index]["profile_stage"] = Value::Null;
                    }
                    if matches!(slot.slug, "fluid" | "gradium" | "confucius") || (slot.slug == "voxtream" && reason == "missing_release") {
                        routes[index]["profile_slug"] = slot.slug.into();
                        routes[index]["profile_stage"] = window.into();
                    }
                    if window == "asr" || matches!(slot.slug, "reuse" | "fluid" | "confucius" | "gradium" | "voxtream" | "deformer" | "drama_nv" | "neutts") {
                        if slot.slug == "confucius" {
                            routes[index]["runningReleaseId"] = Value::Null;
                            routes[index]["runningTargetId"] = Value::Null;
                            routes[index]["languages"] = Value::Null;
                        }
                        for key in ["installed", "available", "selected", "running", "usable"] {
                            routes[index][key] = false.into();
                        }
                        for key in ["release_id", "generation", "protocol", "abi", "files", "capabilities"] {
                            routes[index][key] = Value::Null;
                        }
                        for key in ["reason", "identity_reason", "packageReason"] {
                            routes[index][key] = reason.as_str().into();
                        }
                        routes[index]["packages"] = serde_json::json!([]);
                    } else {
                        routes[index]["profile_slug"] = Value::Null;
                        routes[index]["profile_stage"] = Value::Null;
                    }
                }
                routes[index]["selection_reason"] = reason.into();
            }
            Err(_) => {}
        }
    }
}

pub(super) fn live_handler<'a>(routes: &'a [Value], row: &Value, selection: &ProfileSelection)
    -> Result<(ProfileSnapshot, Plan<Live>), &'a str>
{
    let slot = SLOTS.iter().find(|s| matches(&s.registration, row)).ok_or("missing_contract")?;
    let plan = Live::plan(&slot.registration.handler).ok_or("missing_contract")?;
    let snapshot = check(slot, routes, selection, None)?;
    Ok((snapshot, plan))
}

pub(crate) fn speech_slug(row: &Value) -> Check<&'static str> {
    SLOTS.iter().find(|slot| matches(&slot.registration, row)
        && Tts::plan(&slot.registration.handler).is_some())
        .map(|slot| slot.slug).ok_or("unsupported_mode")
}

impl Bound<'_, Tts> {
    pub(super) fn open(&self, cancelled: Cancel<'_>) -> Check<Box<dyn Session<Tts>>> {
        if cancelled() { return Err("cancelled"); }
        let mut loader = self.profile.clone();
        loader.selection.request.clear();
        (self.plan)(&loader, cancelled)
    }
}

pub(crate) struct Bound<'s, T: Task> {
    slot: &'s Slot,
    profile: ProfileSnapshot,
    plan: Plan<T>,
}

pub(crate) fn resolve<'a, T: Task>(slug: &str, routes: &'a [Value], selection: &ProfileSelection,
    previous: Option<&ProfileSnapshot>) -> Result<Option<Bound<'static, T>>, &'a str>
{
    #[cfg(test)]
    if slug == "fixture_vc" {
        return bind(&conversion_fixture::TEST, slug, routes, selection, previous);
    }
    #[cfg(test)]
    if slug == "rvc" {
        if let Some((_, row, registry)) = RVC_TRIAL.get() {
            if routes == std::slice::from_ref(row) {
                return bind(&registry.0, slug, routes, selection, previous);
            }
        }
    }
    bind(&SLOTS, slug, routes, selection, previous)
}

fn bind<'s, 'a, T: Task>(slots: &'s [Slot], slug: &str, routes: &'a [Value], selection: &ProfileSelection,
    previous: Option<&ProfileSnapshot>) -> Result<Option<Bound<'s, T>>, &'a str>
{
    let Some((slot, plan)) = slots.iter().find_map(|s| {
        T::plan(&s.registration.handler).filter(|_| s.slug == slug && (!matches!(slug,
            "sidon" | "beat" | "meanvc2" | "tcpp_cohere" | "delta_giga_asr" | "fluid" | "confucius" | "gradium" | "deformer" | "zonos_small" | "neutts" | "tinyasr")
            || routes.iter().any(|row| row["route_id"] == selection.route_id && {
                // Pick the GGUF by model. check() reports missing weights before a mode
                // mismatch; falling through here would silently select a different engine.
                if s.registration.unit == Unit::TinyAsrPack {
                    row["model"] == s.registration.route.model
                } else {
                    matches(&s.registration, row)
                }
            })))
            .map(|p| (s, p))
    }) else { return Ok(None) };
    let profile = check(slot, routes, selection, previous)?;
    Ok(Some(Bound { slot, profile, plan }))
}

impl<T: Task> Bound<'_, T> {
    pub(super) fn open_checked<'a>(&self, routes: &'a [Value], cancelled: Cancel<'_>)
        -> Result<Box<dyn Session<T>>, &'a str>
    {
        if cancelled() { return Err("cancelled"); }
        let profile = check(self.slot, routes, &self.profile.selection, Some(&self.profile))?;
        (self.plan)(&profile, cancelled)
    }
    pub(crate) fn snapshot(&self) -> &ProfileSnapshot { &self.profile }
    pub(crate) fn selection(&self) -> &ProfileSelection { &self.profile.selection }

    pub(crate) fn run<'a>(self, routes: &'a [Value], input: T::Input, cancelled: Cancel<'_>)
        -> Result<T::Output, &'a str>
    {
        let mut session = self.open_checked(routes, cancelled)?;
        if cancelled() { return Err("cancelled"); }
        let output = session.process(input, cancelled)?;
        if cancelled() { return Err("cancelled"); }
        Ok(output)
    }
}

#[cfg(test)]
pub(crate) struct TestRegistry(Vec<Slot>);

#[cfg(test)]
pub(crate) static RVC_TRIAL: std::sync::OnceLock<(std::path::PathBuf, Value, TestRegistry)> =
    std::sync::OnceLock::new();

#[cfg(test)]
impl TestRegistry {
    pub(crate) fn new(slug: &'static str, registrations: Vec<Registration>) -> Check<Self> {
        collect(vec![(slug, registrations)]).map(Self)
    }

    pub(crate) fn bind<'a, T: Task>(&self, routes: &'a [Value], selection: &ProfileSelection)
        -> Result<Option<Bound<'_, T>>, &'a str>
    {
        bind(&self.0, self.0.first().ok_or("route_missing")?.slug, routes, selection, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::acpp;
    use serde_json::json;

    #[test]
    fn matrix_matches_rust_modules_and_excludes_infrastructure() {
        let names = discovery::parse(include_str!("slot_names.tsv")).unwrap();
        assert_eq!(names.len(), 42); // GigaAM and Nemo Diar each have one implementation, not a second FFI slot.
        assert!(names.contains_key("delta_nemo_diar") && names.contains_key("delta_giga_asr"));
        assert!(!names.contains_key("tcpp_diar") && !names.contains_key("tcpp_giga"));
        assert_eq!(super::super::MODULES.len(), names.len());
        for ((module, slug), name) in super::super::MODULES.iter().zip(names.keys()) {
            assert_eq!(module, slug);
            assert_eq!(slug, name);
        }
        for slug in ["packages", "slots", "synthesis", "tests", "../a", "a.rs", "A", "1a"] {
            assert!(discovery::parse(&format!("{slug}\taudio\tasr")).is_err());
        }
        assert!(discovery::parse("a\taudio\tasr\na\taudio\ttts").is_err());
        assert!(discovery::parse("a\taudio\tasr,asr").is_err());
    }

    #[cfg(speech_profile = "index_tail")]
    #[test]
    fn index_tts_profile_never_claims_a_reserved_model() {
        assert!(!crate::components::capabilities::audio_specs().iter().any(|r| r.0 == "index_tts2"));
        assert!(collect(super::super::registrations()).is_ok());
        assert_eq!(tts_models().filter(|route| route.model == "index_tts2").count(), 1);
        let mut foreign = super::super::index_tail::register().pop().unwrap();
        foreign.route.model = crate::engines::acpp::AUDIO8;
        assert_eq!(collect(vec![("index_tail", vec![foreign])]).err(), Some("reserved_model"));
        let mut duplicated = super::super::index_tail::register();
        duplicated.extend(super::super::index_tail::register());
        assert!(collect(vec![("index_tail", duplicated)]).is_err());
    }

    #[test]
    fn discovery_tracks_only_exact_regular_files() {
        use std::fs;
        let dir = tempfile::tempdir().unwrap();
        let names = discovery::parse("beat\taudio\tops").unwrap();
        let discover = || discovery::present(dir.path(), &names);
        fs::write(dir.path().join("unknown.rs"), "").unwrap();
        assert!(discover().unwrap().is_empty());
        let module = dir.path().join("beat.rs");
        fs::write(&module, "").unwrap();
        assert_eq!(discover().unwrap(), BTreeSet::from(["beat"]));
        fs::remove_file(&module).unwrap();
        assert!(discover().unwrap().is_empty());
        fs::create_dir(&module).unwrap();
        assert!(discover().is_err());
        fs::remove_dir(&module).unwrap();
        fs::write(dir.path().join("Beat.rs"), "").unwrap();
        assert!(discover().is_err());
    }

    struct Stream;
    impl Session<Tts> for Stream {
        fn process(&mut self, (input, _): (acpp_server::SpeechRequest, super::super::Fields), cancelled: Cancel<'_>) -> Check<acpp_server::SpeechRequest> {
            let stop = std::sync::atomic::AtomicBool::new(cancelled());
            let body = json!({"model":acpp::AUDIO8, "input":input.input});
            // A relative URL fails in the production request builder before any socket is opened.
            acpp::request_wav("/v1/audio/speech", &body, std::time::Duration::from_secs(1), &stop)
                .map(|_| input).map_err(|error| {
                    assert!(error.starts_with(acpp::TRANSPORT_ERROR), "{error}");
                    "transport"
                })
        }
    }

    fn phrase() -> (acpp_server::SpeechRequest, super::super::Fields) {
        (acpp_server::SpeechRequest {
            model: acpp::AUDIO8.into(), input: "test".into(), voice_ref: None, reference_text: None,
            language: None, options: Default::default(), stall: std::time::Duration::from_secs(1),
        }, Default::default())
    }

    fn audio() -> Registration {
        Registration {
            route: Route { engine: "audio.cpp", family: "audio8_tts", model: acpp::AUDIO8,
                task: "tts", mode: Mode::Streaming },
            unit: Unit::Builtin("audio8"), protocol: "audio8", abi: "gguf",
            verify: |row| {
                if row["files"] != json!(["weights"]) { return Err("layout_denied"); }
                Ok(())
            },
            handler: Handler::Tts(|profile, _| {
                profile.selection.checked(Some(acpp::AUDIO8))?;
                Ok(Box::new(Stream))
            }),
        }
    }

    fn fixture() -> (Vec<Slot>, Vec<Value>, ProfileSelection) {
        let slots = collect(vec![("delta_audio8", vec![audio()])]).unwrap();
        let mut row = json!({
            "engine":"audio.cpp","family":"audio8_tts","model":acpp::AUDIO8,"task":"tts",
            "mode":Mode::Streaming,"planned_backend":"cpu","backend":"cpu","available":true,
            "installed":true,"running":true,"usable":true,"release_id":"r1","generation":"g1",
            "protocol":"audio8","abi":"gguf","files":["weights"],"request_params":["seed"]
        });
        row["route_id"] = super::super::route_id(&row).into();
        let selection = serde_json::from_value(json!({"route_id":row["route_id"],"request":{"seed":7}})).unwrap();
        (slots, vec![row], selection)
    }

    #[test]
    fn haru_is_only_audio_duplex_and_needs_a_verified_consumer() {
        let names = discovery::parse(include_str!("slot_names.tsv")).unwrap();
        assert_eq!(names["haru"], ("audio", BTreeSet::from(["duplex"])));
        assert!(collect(vec![("haru", vec![audio()])]).is_err());
        let (_, rows, selection) = fixture();
        assert!(bind::<Duplex>(&[], "haru", &rows, &selection, None).unwrap().is_none());
        assert!(bind::<Live>(&[], "haru", &rows, &selection, None).unwrap().is_none());
        assert!(bind::<Tts>(&[], "haru", &rows, &selection, None).unwrap().is_none());
        let haru = Registration {
            route: Route { engine: "audio.cpp", family: "haru", model: "haru",
                task: "duplex", mode: Mode::Streaming },
            unit: Unit::Model { id: "haru", variant: "test", files: &[("weights", "haru/model")] },
            protocol: "test-duplex", abi: "test",
            handler: Handler::Duplex(|_, _| Err("not_running")),
            verify: |_| Err("unverified"),
        };
        let slots = collect(vec![("haru", vec![haru])]).unwrap();
        assert_eq!(adapters(&slots, "tts").count(), 0);
        let (unit, adapter) = adapters(&slots, "audio").next().unwrap();
        assert_eq!(unit, "haru");
        assert_eq!(adapter.files[0].path, "haru/model");
        assert_eq!(adapter.files[0].extract, speech_setup::package_catalogue::Extract::None);
        let mut row = json!({
            "engine":"audio.cpp","family":"haru","model":"haru","task":"duplex",
            "mode":Mode::Streaming,"planned_backend":"cpu","backend":"cpu","available":true,
            "installed":true,"running":true,"usable":true,"release_id":"r1","generation":"g1",
            "protocol":"test-duplex","abi":"test","files":["weights"]
        });
        row["route_id"] = super::super::route_id(&row).into();
        let selected = serde_json::from_value(json!({"route_id":row["route_id"]})).unwrap();
        let routes = std::slice::from_ref(&row);
        assert!(bind::<Live>(&slots, "haru", routes, &selected, None).unwrap().is_none());
        assert!(bind::<Tts>(&slots, "haru", routes, &selected, None).unwrap().is_none());
        let mut with_seed = selected.clone();
        with_seed.request = selection.request;
        assert!(matches!(bind::<Duplex>(&slots, "haru", routes, &with_seed, None),
            Err("unknown_request_parameter")));
        assert!(matches!(bind::<Duplex>(&slots, "haru", &[row], &selected, None), Err("unverified")));
    }

    #[test]
    fn only_verified_routes_keep_local_tags() {
        let (slots, mut rows, _) = fixture();
        rows[0]["profile_slug"] = "haru".into();
        annotate(&slots, &mut rows);
        assert_eq!(rows[0]["profile_slug"], "delta_audio8");
        assert_eq!(rows[0]["profile_stage"], "tts");
        rows[0]["usable"] = false.into();
        annotate(&slots, &mut rows);
        assert!(rows[0].get("profile_slug").is_none());
        assert!(rows[0].get("profile_stage").is_none());
    }

    #[test]
    fn audio8_transport_failure_and_cancellation_do_not_publish_audio() {
        let (slots, rows, selection) = fixture();
        let open = || bind::<Tts>(&slots, "delta_audio8", &rows, &selection, None).unwrap().unwrap();
        assert_eq!(open().run(&rows, phrase(), &|| false).err(), Some("transport"));
        let calls = std::cell::Cell::new(0);
        assert_eq!(open().run(&rows, phrase(), &|| {
            calls.set(calls.get() + 1);
            calls.get() == 2
        }).err(), Some("cancelled"));
        assert_eq!(open().run(&rows, phrase(), &|| true).err(), Some("cancelled"));
        assert!(bind::<Asr>(&slots, "delta_audio8", &rows, &selection, None).unwrap().is_none());
    }

    #[test]
    fn stale_or_ambiguous_bindings_are_refused() {
        assert!(collect(vec![("delta_audio8", vec![audio(), audio()])]).is_err());
        assert!(collect(vec![("chotu", vec![audio()]), ("delta_audio8", vec![audio()])]).is_err());
        let (slots, rows, selection) = fixture();
        let open = || bind::<Tts>(&slots, "delta_audio8", &rows, &selection, None).unwrap().unwrap();
        for (field, value, reason) in [
            ("generation", json!("g2"), "generation_changed"),
            ("backend", json!("cuda"), "backend_conflict"),
            ("task", json!("asr"), "route_changed"),
            ("reason", json!("withdrawn"), "withdrawn"),
        ] {
            let mut changed = rows.clone();
            changed[0][field] = value;
            assert_eq!(open().run(&changed, phrase(), &|| false).err(), Some(reason));
        }
        for (field, value, reason) in [
            ("abi", json!("unknown"), "unsupported_abi"),
            ("protocol", json!("unknown"), "unsupported_protocol"),
            ("files", json!([]), "identity_unknown"),
            ("files", json!(["other"]), "layout_denied"),
        ] {
            let mut changed = rows.clone();
            changed[0][field] = value;
            assert_eq!(bind::<Tts>(&slots, "delta_audio8", &changed, &selection, None).err(), Some(reason));
        }
    }
}
