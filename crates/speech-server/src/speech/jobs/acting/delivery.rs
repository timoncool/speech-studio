//! The compiler sees only trusted observations and instructions that this renderer can execute.
//! Neither user text nor reference audio travels inside a command or its cache key.
use crate::performance::{
    compile::{Control, Scope},
    contour, dynamics,
    features::{self, Missing, StyleReport, Tone},
    types::*,
};
use crate::speech::acting::style;
use std::collections::{BTreeMap, BTreeSet};
use Status::{Inapplicable, Invalid, Stale};

const NUMERIC: [&str; 3] = ["contrast_db", "span_st", "final_st_per_s"];

pub(in crate::speech) fn directs(engine: &crate::engines::Engine, kind: VoiceKind) -> bool {
    engine.direction
        && (!engine.direction_presets_only || kind == VoiceKind::Preset)
        && (engine.id == crate::engines::models::DRAMA_TTS
            || crate::engines::qwen_tts::is_engine(engine.id))
}

pub(in crate::speech) fn axes(native: bool, tone: Tone) -> BTreeSet<&'static str> {
    // Post-synthesis controls are not advertised as engine capabilities.
    let mut supported = BTreeSet::from(["contrast_db"]);
    if tone == Tone::NonTonal {
        supported.extend(["span_st", "final_st_per_s"]);
    }
    if native {
        supported.insert("intent");
    }
    supported
}

struct Instruction {
    axis: String,
    command: String,
    scope: Scope,
    measured: bool,
    required: bool,
}

pub(in crate::speech) struct Delivery {
    instructions: Vec<Instruction>,
    strength: f64,
    pub report: Option<StyleReport>,
}

fn value_ok(axis: &str, value: f64) -> bool {
    value.is_finite()
        && match axis {
            "span_st" | "contrast_db" => value >= 0.0,
            "final_st_per_s" => true,
            _ => false,
        }
}

fn numeric(axis: &str, value: f64, strength: f64) -> Result<String, Status> {
    if !value_ok(axis, value) || !(0.0..=1.0).contains(&strength) {
        return Err(Invalid);
    }
    Ok(format!(
        "delivery-v1:{axis}:{:016x}:{:016x}",
        value.to_bits(),
        strength.to_bits()
    ))
}

impl Delivery {
    /// style_inputs has already checked consent, the audio (if attached), the observation
    /// identity and analyzer version. No inference and no arbitrary feature → control cast.
    pub(in crate::speech) fn build(
        binding: &BlockBinding,
        revision: Option<&StyleRevision>,
        sample: Option<&PerformanceSample>,
        inherited: Scope,
        tempo_pair: bool,
        targets: &mut BTreeMap<String, f64>,
    ) -> Result<Self, Status> {
        let strength = binding.intensity.unwrap_or(1.0);
        if !(0.0..=1.0).contains(&strength) {
            return Err(Invalid);
        }
        let mut delivery = Self {
            instructions: Vec::new(),
            strength,
            report: None,
        };
        if binding.mode == Mode::Off || tempo_pair {
            return Ok(delivery);
        }
        if binding
            .pauses
            .as_ref()
            .is_some_and(|spans| !spans.is_empty())
        {
            return Err(Inapplicable);
        }
        if let Some(rev) = revision {
            if let Some(sample) = sample {
                let tone = style::sample_tone(sample);
                delivery.report = Some(StyleReport {
                    version: features::VERSION,
                    tone,
                    pitch_missing: (tone != Tone::NonTonal).then_some(Missing::LexicalTone),
                    features: rev.features.clone(),
                    unavailable: BTreeMap::new(),
                });
            } else if !style::manual(rev) {
                return Err(Stale);
            }
            for (name, point) in &rev.features {
                if !NUMERIC.contains(&name.as_str()) {
                    continue;
                }
                if inherited == Scope::Block
                    && binding.axes.as_ref().is_some_and(|a| a.contains_key(name))
                {
                    continue; // A numeric edit and its template have the same specificity.
                }
                delivery.instructions.push(Instruction {
                    axis: name.clone(),
                    command: numeric(name, point.low, strength)?,
                    scope: inherited,
                    measured: point.origin == Origin::Measured,
                    required: false,
                });
            }
        }
        for (name, value) in binding.axes.iter().flatten() {
            if !NUMERIC.contains(&name.as_str()) {
                return Err(Inapplicable);
            }
            delivery.instructions.push(Instruction {
                axis: name.clone(),
                command: numeric(name, *value, strength)?,
                scope: Scope::Block,
                measured: false,
                required: true,
            });
            targets.insert(name.clone(), *value);
        }
        if let Some(text) = binding.intent.as_deref().map(str::trim) {
            if text.is_empty() || strength != 0.0 && strength != 1.0 {
                return Err(Inapplicable);
            }
            delivery.instructions.push(Instruction {
                axis: "intent".into(),
                command: format!("delivery-v1:intent:{}", digest(text)),
                scope: Scope::Block,
                measured: false,
                required: true,
            });
        }
        Ok(delivery)
    }

    pub(in crate::speech) fn controls(&self) -> Vec<Control<'_>> {
        self.instructions
            .iter()
            .map(|i| Control {
                axis: &i.axis,
                scope: i.scope,
                command: &i.command,
                strength: self.strength,
                required: i.required,
                observation: i.measured.then_some(i.axis.as_str()),
            })
            .collect()
    }
}

#[derive(Default)]
pub(super) struct Applied {
    contrast: Option<f64>,
    span: Option<f64>,
    slope: Option<f64>,
    strength: Option<f64>,
    intent: Option<String>,
}

impl Applied {
    pub(super) fn decode(plan: &PerformancePlan) -> Result<Self, String> {
        if plan.commands.len() != plan.provenance.len() {
            return Err("invalid command provenance".into());
        }
        let mut applied = Self::default();
        for command in &plan.commands {
            let mut fields = command.split(':');
            if fields.next() != Some("delivery-v1") {
                return Err("unknown delivery version".into());
            }
            let axis = fields.next().ok_or("missing axis")?;
            if !matches!(
                plan.provenance.get(axis).map(String::as_str),
                Some("Role" | "Scene" | "Block")
            ) {
                return Err("invalid control scope".into());
            }
            if axis == "intent" {
                let key = fields.next().ok_or("missing instruction")?;
                if key.len() != 64
                    || !key.bytes().all(|b| b.is_ascii_hexdigit())
                    || fields.next().is_some()
                    || applied.intent.replace(key.into()).is_some()
                {
                    return Err("invalid instruction".into());
                }
                continue;
            }
            let number = |field: Option<&str>| {
                field
                    .filter(|s| s.len() == 16)
                    .and_then(|s| u64::from_str_radix(s, 16).ok())
                    .map(f64::from_bits)
                    .ok_or("bad delivery number")
            };
            let value = number(fields.next())?;
            let strength = number(fields.next())?;
            if strength == 0.0
                || numeric(axis, value, strength).as_ref().ok() != Some(command)
                || applied
                    .strength
                    .replace(strength)
                    .is_some_and(|s| s != strength)
                || plan.targets.get(axis) != Some(&value)
            {
                return Err("inconsistent delivery".into());
            }
            let slot = match axis {
                "contrast_db" => &mut applied.contrast,
                "span_st" => &mut applied.span,
                "final_st_per_s" => &mut applied.slope,
                _ => return Err("unknown control".into()),
            };
            if slot.replace(value).is_some() {
                return Err("duplicate control".into());
            }
        }
        if applied.span.is_some() || applied.slope.is_some() {
            let languages = &plan.snapshot.language_plan;
            if std::iter::once(&languages.speech_lang)
                .chain(languages.segments.iter().map(|s| &s.speech_lang))
                .any(|l| style::tone(&l.effective) != Tone::NonTonal)
            {
                return Err("pitch not authorized for language".into());
            }
        }
        Ok(applied)
    }

    pub(super) fn direction(
        &self,
        base: &str,
        native: bool,
        intent: Option<&str>,
    ) -> Result<Option<String>, String> {
        let mut words = base.trim().to_owned();
        if let Some(expected) = &self.intent {
            let text = intent
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or("missing author instruction")?;
            if !native || digest(text) != *expected {
                return Err("stale author instruction".into());
            }
            if !words.is_empty() {
                words.push('\n');
            }
            words.push_str(text);
        }
        Ok((native && !words.is_empty()).then_some(words))
    }

    pub(super) fn shape(&self, mut samples: Vec<f32>, rate: u32) -> Result<Vec<f32>, String> {
        let Some(strength) = self.strength else {
            return Ok(samples);
        };
        let count = samples.len();
        let reason = |missing| {
            if missing == Missing::Cancelled {
                crate::jobs::CANCELLED.to_owned()
            } else {
                format!("delivery measurement: {missing:?}")
            }
        };
        if self.span.is_some() || self.slope.is_some() {
            samples = contour::shape(
                &samples,
                rate,
                self.span,
                self.slope,
                strength,
                crate::jobs::cancelled,
            )
            .map_err(reason)?;
        }
        if let Some(target) = self.contrast {
            samples = dynamics::shape(&samples, rate, target, strength, crate::jobs::cancelled)
                .map_err(reason)?;
        }
        if samples.len() != count || samples.iter().any(|s| !s.is_finite()) {
            return Err("invalid delivery audio".into());
        }
        Ok(samples)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn binding() -> BlockBinding {
        serde_json::from_value(json!({
            "schema":1, "blockId":"b17","mode":"inherit","intensity":0.75,
            "axes":{"contrast_db": 6.0}
        }))
        .unwrap()
    }

    fn plan() -> PerformancePlan {
        let doc: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../../../contracts/performance-v1/example.json"
        ))
        .unwrap();
        let mut plan: PerformancePlan = serde_json::from_value(doc["plans"][0].clone()).unwrap();
        plan.route = Route::TtsStyle;
        plan.snapshot.language_plan.segments.clear();
        plan.snapshot.language_plan.speech_lang.effective = "ru".into();
        plan.commands.clear();
        plan.provenance.clear();
        plan.targets.clear();
        plan
    }

    #[test]
    fn authorized_contrast_changes_actual_pcm_without_changing_duration_or_speed() {
        let binding = binding();
        let mut plan = plan();
        let delivery =
            Delivery::build(&binding, None, None, Scope::Role, false, &mut plan.targets).unwrap();
        let controls = delivery.controls();
        assert_eq!(controls.len(), 1);
        let control = &controls[0];
        assert!(control.required && control.observation.is_none());
        assert_eq!(control.axis, "contrast_db");
        assert_eq!(control.scope, Scope::Block);
        assert_eq!(control.strength, 0.75);
        plan.commands.push(control.command.into());
        plan.provenance.insert(control.axis.into(), "Block".into());
        let pcm: Vec<_> = (0..32000)
            .map(|i| {
                let gain = if i < 16000 { 0.06 } else { 0.36 };
                gain * (i as f32 * 0.025 * std::f32::consts::PI).sin()
            })
            .collect();
        let spread = |p: &[f32]| {
            features::analyze_rhythm_until(p, 16000, || false)
                .unwrap()
                .contrast_db
                .unwrap()
        };
        let shaped = Applied::decode(&plan)
            .unwrap()
            .shape(pcm.clone(), 16000)
            .unwrap();
        assert_eq!(pcm.len(), shaped.len());
        assert!((spread(&shaped) - 6.0).abs() < (spread(&pcm) - 6.0).abs());
        assert!(shaped
            .iter()
            .zip(&pcm)
            .all(|(a, b)| a.signum() == b.signum()));
        plan.targets.insert("contrast_db".into(), 7.0);
        assert!(Applied::decode(&plan).is_err());
        let tempo =
            Delivery::build(&binding, None, None, Scope::Role, true, &mut plan.targets).unwrap();
        assert!(tempo.controls().is_empty());
    }

    #[test]
    fn instruction_is_bound_to_its_source_and_only_a_supported_voice_can_receive_it() {
        let mut request = binding();
        request.axes = None;
        request.intensity = None;
        request.intent = Some("speak quietly".into());
        let mut plan = plan();
        let delivery =
            Delivery::build(&request, None, None, Scope::Role, false, &mut plan.targets).unwrap();
        let cmd = delivery.controls()[0].command;
        assert!(!cmd.contains("quietly"));
        plan.commands.push(cmd.to_owned());
        plan.provenance.insert("intent".into(), "Block".into());
        let applied = Applied::decode(&plan).unwrap();
        assert_eq!(
            applied
                .direction("serious", true, request.intent.as_deref())
                .unwrap()
                .as_deref(),
            Some("serious\nspeak quietly")
        );
        assert!(applied
            .direction("", false, request.intent.as_deref())
            .is_err());
        assert!(applied.direction("", true, Some("changed")).is_err());
        request.intensity = Some(0.6);
        assert!(
            Delivery::build(&request, None, None, Scope::Role, false, &mut plan.targets).is_err()
        );
        plan.commands[0].push_str(":extra");
        assert!(Applied::decode(&plan).is_err());
    }

    #[test]
    fn manual_and_inherited_controls_respect_priority_and_never_authorize_lexical_pitch() {
        let mut request = binding();
        let mut plan = plan();
        let rev: StyleRevision = serde_json::from_value(json!({
            "id":"manual","rev":2,"name":"Soft","sampleLang":"en","purpose":"style",
            "features":{"contrast_db":{"low":8.0,"high":8.0,"confidence":0.0,"origin":"user","observations":[]}},
            "analyzerVersion":features::VERSION
        })).unwrap();
        let inherited = Delivery::build(
            &request,
            Some(&rev),
            None,
            Scope::Role,
            false,
            &mut plan.targets,
        )
        .unwrap();
        assert_eq!(
            inherited
                .controls()
                .iter()
                .map(|c| c.scope)
                .collect::<Vec<_>>(),
            [Scope::Role, Scope::Block]
        );
        let edit = Delivery::build(
            &request,
            Some(&rev),
            None,
            Scope::Block,
            false,
            &mut plan.targets,
        )
        .unwrap();
        assert_eq!(edit.controls().len(), 1);
        assert_eq!(plan.targets["contrast_db"], 6.0);
        request.mode = Mode::Off;
        assert!(Delivery::build(
            &request,
            Some(&rev),
            None,
            Scope::Role,
            false,
            &mut plan.targets
        )
        .unwrap()
        .controls()
        .is_empty());
        assert!(!axes(true, Tone::Review).contains("span_st"));
        assert!(!axes(false, Tone::NonTonal).contains("intent"));
        plan.commands.push(numeric("span_st", 2.0, 1.0).unwrap());
        plan.targets.insert("span_st".into(), 2.0);
        plan.provenance.insert("span_st".into(), "Role".into());
        assert!(Applied::decode(&plan).is_ok());
        plan.snapshot.language_plan.speech_lang.effective = "zh".into();
        assert!(Applied::decode(&plan).is_err());
        plan.commands[0] = "custom:span_st:3".into();
        assert!(Applied::decode(&plan).is_err());
        assert!(numeric("span_st", -1., 1.).is_err());
        assert!(numeric("span_st", f64::NAN, 1.).is_err());
    }
}
