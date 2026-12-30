// Both modes use the same private render and QC implementation.
include!("render.rs");

use crate::performance::{features, score};
use crate::audio::wavio;
use uuid::Uuid;

pub(in crate::speech) fn mode(candidate: &pt::Candidate) -> Result<bool, String> {
    let paired = candidate.performance.variant == "pair";
    let budget = if paired { 2 } else { 1 };
    if candidate.performance.budget != budget
        || paired && candidate.rate.is_some_and(|rate| rate == 1.0 || !(0.7..=1.3).contains(&rate))
        || candidate.check == Some(false)
    {
        return Err("invalid audition budget or control".into());
    }
    Ok(paired)
}

// A probe is lease-local: neither side enters the project or the public job result.
pub(in crate::speech) enum Record {
    Ready(Box<Audition>),
    Excluded { checked: Vec<pt::FrozenTake>, reason: &'static str },
}

pub(in crate::speech) struct Audition {
    sides: [Side; 2],
    document: String,
    plan_hash: String,
    focus: Option<pt::Focus>,
}

struct Side {
    id: String,
    saved: pt::FrozenTake,
    pcm: Vec<f32>,
    take: Take,
    parameters: String,
    qc: pt::Qc,
}

impl Attempt {
    pub(super) fn run_pair(self) -> Record {
        let mut checked = Vec::new();
        match self.prepare_pair(&mut checked) {
            Ok(pair) => Record::Ready(Box::new(pair)),
            Err(error) => {
                let reason = if error == crate::jobs::CANCELLED { "cancelled" }
                    else if error.starts_with(crate::app::PROJECT_CHANGED) { "stale" }
                    else { "unavailable" };
                Record::Excluded { checked, reason }
            }
        }
    }

    fn prepare_pair(self, checked: &mut Vec<pt::FrozenTake>) -> Result<Audition, String> {
        if !crate::jobs::current().is_some_and(|job| job.probe) || !mode(&self.inputs.candidate)? {
            return Err("paired probe required".into());
        }
        let book = self.current()?;
        let id = &self.inputs.snapshot.block_id;
        let block = book.blocks().find(|b| b.id == *id).ok_or("missing block")?;
        let last = last_attempt(block, 2)?;
        let context = context(&book, block, &self.rows)?;
        let focus = context.binding.focus.iter().flatten().next().cloned();
        let scope = Scope {
            ids: Some(vec![id.clone()]), force: true, seed: Some(self.inputs.seed),
            selection: Some(self.inputs.selection.clone()), ..Default::default()
        };
        let sides = execute(&self.inputs.candidate, last, |number, rate| {
            self.current()?;
            let side = self.side(&book, block, &scope, number, number == last, rate)?;
            checked.push(side.saved.clone());
            Ok(side)
        })?;
        self.current()?;
        if sides[0].take.key == sides[1].take.key || sides[0].saved.audio == sides[1].saved.audio {
            return Err("indistinguishable audition sides".into());
        }
        Ok(Audition { sides, document: self.inputs.document, plan_hash: hash(&self.plan)?, focus })
    }

    fn side(&self, book: &SpeechProject, block: &Block, scope: &Scope, number: u32, managed: bool, rate: Option<f64>) -> Result<Side, String> {
        let input = &self.inputs;
        let snapshot = &input.snapshot;
        let applied = side_plan(&self.plan, managed);
        let keys = compile::keys(&applied, &input.render_base, Some(&compile::Applied {
            artifacts: input.artifacts.iter().map(|(k,v)| (k.as_str(), v.as_str())).collect(),
            audio: BTreeMap::new(), seed: Some(input.seed), fit_multiplier: rate,
        })).map_err(|e| format!("{e:?}"))?;
        if managed && keys != self.keys { return Err("stale managed key".into()); }
        let (samples, mut take) = with_dispatch(&input.paths, &snapshot.project_id, Some(scope),
            || self.render_for(book, block, &applied, rate))?;
        take.n = number;
        take.key = keys.render_key;
        let audio = self.check(book, block, &mut take, &samples)?;
        let held = crate::voices::RenderInput::open(&audio.decoded)?;
        let guard = || self.guard().map_err(crate::audio::media::acting_process::FlacError::Cancelled);
        audio.verify_decoded(guard).map_err(|e| e.to_string())?;
        let (pcm, rate) = wavio::read_mono_f32(&audio.decoded)?;
        audio.verify_decoded(guard).map_err(|e| e.to_string())?;
        held.verify(&audio.decoded)?;
        if rate != SR || pcm.len() != samples.len() {
            return Err("changed QC slice".into());
        }
        let context = context(book, block, &self.rows)?;
        let saved = pt::FrozenTake {
            block: block.id.clone(), take: number, audio: slice(&pcm)?,
            recipe_hash: hash(&(&applied, take.seed, &take.key, &keys.target_key))?,
            voice_fingerprint: snapshot.voice_fingerprint.clone(),
            speech_lang: snapshot.language_plan.speech_lang.effective.clone(),
            profile: snapshot.language_plan.profile.id.clone(), character_id: context.role.id.clone(),
            scene_id: context.scene.cloned(), mood_id: context.mood.cloned(), style_rev: context.style.cloned(),
        };
        Side::freeze(saved, pcm, take, &snapshot.settings_hash)
    }
}

fn side_plan(plan: &pt::PerformancePlan, managed: bool) -> pt::PerformancePlan {
    let mut side = plan.clone();
    if !managed {
        // Both sides are judged against the same target, only B receives the delivery.
        side.commands.clear();
        side.provenance.clear();
    }
    side
}

fn execute<T>(
    candidate: &pt::Candidate, last: u32, mut render: impl FnMut(u32, Option<f64>) -> Result<T, String>,
) -> Result<[T; 2], String> {
    if !mode(candidate)? || last < 2 { return Err("pair not authorized".into()); }
    let control = render(last - 1, None)?;
    crate::jobs::check_cancelled()?;
    let managed = render(last, candidate.rate)?;
    Ok([control, managed])
}

impl Side {
    fn freeze(saved: pt::FrozenTake, pcm: Vec<f32>, take: Take, settings: &str) -> Result<Self, String> {
        let parameters = hash(&(settings, &take.voice, &take.text, &take.spoken_text,
            &take.direction, take.temperature, take.top_k, take.top_p, take.max_tokens, take.native_speed))?;
        let check = take.qc.as_ref().ok_or("missing QC")?;
        let qc = if !check.text_checked || !check.ok() || !take.flawed.is_empty() {
            pt::Qc::Failed
        } else if check.notes.iter().any(|n| n == "listen") || check.heard.trim().is_empty() {
            pt::Qc::Pending
        } else {
            pt::Qc::Passed
        };
        Ok(Self { id: Uuid::new_v4().to_string(), saved, pcm, take, parameters, qc })
    }
}

fn slice(pcm: &[f32]) -> Result<pt::AudioSlice, String> {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    for &sample in pcm {
        digest.update(((sample * 32768.0) as i16).to_le_bytes());
    }
    Ok(pt::AudioSlice {
        hash: digest.finalize().iter().map(|b| format!("{b:02x}")).collect(),
        from: 0, to: pcm.len().try_into().map_err(|_| "slice too long")?,
        format: "pcm_s16le_mono".into(), sample_rate: SR,
    })
}

impl Side {
    fn measured<'a>(
        &'a self, plan: &'a pt::PerformancePlan, text: &'a str, clear: bool,
    ) -> Result<score::Take<'a>, String> {
        use features::{Boundary, Missing, PaceRule, Unit};
        let snapshot = &plan.snapshot;
        let language = &snapshot.language_plan;
        let lang = &language.speech_lang.effective;
        let check = self.take.qc.as_ref().ok_or("missing QC")?;
        let audio = slice(&self.pcm)?;
        let analysis = features::analyze_until(&self.pcm, SR, crate::jobs::cancelled);
        let measured = analysis.as_ref().map_err(|&reason| reason);
        let style = measured.and_then(|a| a.style(&score::Take::observation_id(&audio),
            crate::speech::acting::style::tone(lang), true));
        let pauses = measured.and_then(|a| a.rhythm_preview(&[]));
        let rhythm = measured.and_then(|a| {
            if self.qc != pt::Qc::Passed || language.profile.metric_unit != "word"
                || language.profile.alignment_unit != "word" || check.words != check.timed.len()
                || check.wer != 0.0 || check.timed.is_empty()
            {
                return Err(Missing::Unverified);
            }
            let mut intervals = Vec::new();
            for (word, start, end) in &check.timed {
                if word.trim().is_empty() || !start.is_finite() || !end.is_finite()
                    || *start < 0.0 || end <= start || *end > self.take.duration
                {
                    return Err(Missing::Boundary);
                }
                let frames = [*start, *end].map(|s| (s * SR as f64).round() as usize);
                intervals.push(a.native_interval([0, self.pcm.len()], frames)?);
            }
            let rule = PaceRule { unit: Unit::Word, language: lang, version: &language.profile.version };
            a.reviewed_rhythm(&intervals, rule, &vec![Boundary::Word; intervals.len() - 1], &[])
        });
        Ok(score::Take {
            saved: self.saved.clone(), text, reading: snapshot.reading.clone(), languages: language.clone(),
            engine: &plan.engine, build: &self.take.engine, model_hash: &snapshot.settings_hash,
            parameters_hash: &self.parameters, seed: self.take.seed, context_hash: &snapshot.neighbors_hash,
            reference: plan.reference_policy.as_ref().map(|p| p.audio.clone()),
            cohort: &snapshot.proposed_key, budget: 2,
            measured: score::Observations {
                parts: vec![score::Part {
                    source: [0, text.chars().count() as u32],
                    timing: pt::AudioSegment { from: 0, to: audio.to, sample_lang: lang.clone(), confirmed: true },
                    heard: Ok(&check.heard),
                }],
                audio, qc: self.qc, listener: clear.then(Vec::new), analysis, style, rhythm, pauses,
                focus: None, voice: None,
            },
        })
    }
}

impl Audition {
    pub(in crate::speech) fn ids(&self) -> [&str; 2] {
        let mut ids = self.sides.each_ref().map(|side| side.id.as_str());
        ids.sort_unstable();
        ids
    }

    pub(in crate::speech) fn verify(&self, book: &SpeechProject) -> Result<(), String> {
        if hash(&book)? != self.document { return Err("stale pair".into()); }
        Ok(())
    }

    pub(in crate::speech) fn audio(&self, id: &str) -> Result<Vec<u8>, String> {
        let side = self.sides.iter().find(|side| side.id == id).ok_or("unknown side")?;
        Ok(wavio::encode_wav(&side.pcm, SR as i32, 1))
    }

    pub(in crate::speech) fn reveal(
        &self, plan: &pt::PerformancePlan, text: &str, clear: bool,
    ) -> Result<Value, String> {
        if hash(plan)? != self.plan_hash || pt::digest(text) != plan.snapshot.reading.selected.digest {
            return Err("stale pair inputs".into());
        }
        let [control, managed] = &self.sides;
        let a = control.measured(plan, text, clear)?;
        let b = managed.measured(plan, text, clear)?;
        let report = score::compare(&score::Comparison {
            control: &a, attempt: &b, focus: self.focus.as_ref(), neutral: None, calibration: None,
            cancelled: crate::jobs::cancelled(),
        });
        Ok(json!({"control":control.id,"attempt":managed.id,"report":report}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "дома тихо";

    fn candidate() -> pt::Candidate {
        pt::Candidate {
            request_id: Uuid::new_v4().to_string(), expected_revision: 1,
            performance: pt::CandidatePerformance {
                plan_id: "intent".into(), route: pt::Route::TtsStyle, variant: "pair".into(),
                seed: Some("73".into()), budget: 2,
            },
            match_previous: None, voice: None, rate: Some(1.1), check: Some(true),
        }
    }

    #[test]
    fn manner_comparison_is_not_a_speed_effect_or_a_change_to_the_authorized_request() {
        let (_, mut plan) = fixture(|_| {});
        plan.targets = BTreeMap::from([("contrast_db".into(), 6.0)]);
        plan.commands = vec!["delivery-v1:contrast_db:4018000000000000:3ff0000000000000".into()];
        plan.provenance = BTreeMap::from([("contrast_db".into(), "Role".into())]);
        let mut request = candidate();
        request.rate = None;
        let [control, managed] = execute(&request, 9, |n, rate| {
            assert!(rate.is_none());
            let side = side_plan(&plan, n == 9);
            delivery::Applied::decode(&side)?;
            Ok(side)
        }).unwrap();
        assert!(control.commands.is_empty() && control.provenance.is_empty());
        assert_eq!(managed, plan);
        assert_eq!(control.targets, managed.targets);
        let keys = |side| compile::keys(side, "same-voice", Some(&compile::Applied {
            artifacts: BTreeMap::new(), audio: BTreeMap::new(), seed: Some(73), fit_multiplier: None,
        })).unwrap();
        assert_ne!(keys(&control).render_key, keys(&managed).render_key);
        assert_eq!(keys(&control).target_key, keys(&managed).target_key);
        assert_eq!(request.rate, None);
    }

    #[test]
    fn one_authorization_covers_both_or_neither() {
        let mut request = candidate();
        for budget in [1, 3] {
            request.performance.budget = budget;
            assert!(execute::<()>(&request, 9, |_, _| panic!("unauthorized")).is_err());
        }
        request.performance.budget = 2;
        let mut calls = vec![];
        let result = execute(&request, 9, |number, rate| {
            calls.push((number, rate));
            if number == 9 { Err("unavailable".into()) } else { Ok(number) }
        });
        assert_eq!(result.unwrap_err(), "unavailable");
        assert_eq!(calls, [(8, None), (9, Some(1.1))]);
    }

    #[tokio::test]
    async fn cancelled_probe_never_enters_the_second_render() {
        let queue = crate::jobs::JobQueue::new();
        let (started, ready) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let job: crate::jobs::JobFn = Box::new(move |_| {
            let mut started = Some(started);
            execute(&candidate(), 9, |number, _| {
                assert_eq!(number, 8);
                started.take().unwrap().send(()).unwrap();
                wait.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
                Ok(())
            })?;
            Ok(Value::Null)
        });
        let (id, done) = queue.enqueue_awaitable(JobMeta::probe(Some("book")), job).await.unwrap();
        ready.await.unwrap();
        queue.cancel(&id).await.unwrap();
        release.send(()).unwrap();
        assert_eq!(done.await.unwrap().unwrap_err(), crate::jobs::CANCELLED);
    }

    fn fixture(change: impl Fn(&mut Take)) -> (Audition, pt::PerformancePlan) {
        let example: Value = serde_json::from_str(include_str!("../../../../../../contracts/performance-v1/example.json")).unwrap();
        let mut plan: pt::PerformancePlan = serde_json::from_value(example["plans"][0].clone()).unwrap();
        plan.route = pt::Route::TtsStyle;
        plan.reference_policy = None;
        let snap = &mut plan.snapshot;
        snap.reading.original.digest = pt::digest(TEXT);
        snap.reading.selected = snap.reading.original.clone();
        snap.reading.prepared_digest = pt::digest(TEXT);
        snap.language_plan.segments.clear();
        let request = candidate();
        let block = Block { id: snap.block_id.clone(), ..Default::default() };
        let effective = seed(&block, &tts_host::Params::default(), 8, request.performance.seed.as_deref()).unwrap();
        let sides = execute(&request, 9, |number, rate| {
            let mut take = Take {
                n: number, text: TEXT.into(), spoken_text: Some(TEXT.into()), spoken_lang: Some("ru".into()),
                voice: plan.voice_id.clone(), engine: plan.adapter_version.clone(),
                seed: effective,
                duration: 0.4, fit_stretch: rate.unwrap_or(1.0), ..Default::default()
            };
            let mut qc = crate::audio::qc::check(TEXT, TEXT, "normal", "ru");
            qc.timed = vec![("дома".into(), 0.0, 0.2), ("тихо".into(), 0.2, 0.4)];
            take.qc = Some(qc);
            if number == 9 { change(&mut take); }
            let pcm: Vec<_> = (0..SR * 2 / 5).map(|i| {
                let t = i as f32 / SR as f32;
                let speed = take.fit_stretch as f32;
                let phase = std::f32::consts::TAU * t * (200.0 + speed * 40.0 * t);
                (0.25 + t * speed * 0.2) * phase.sin()
            }).collect();
            let saved = pt::FrozenTake {
                block: snap.block_id.clone(), take: number, audio: slice(&pcm)?,
                recipe_hash: hash(&(take.seed, rate))?, voice_fingerprint: snap.voice_fingerprint.clone(),
                speech_lang: "ru".into(), profile: snap.language_plan.profile.id.clone(),
                character_id: "actor".into(), scene_id: None, mood_id: None, style_rev: None,
            };
            Side::freeze(saved, pcm, take, &snap.settings_hash)
        }).unwrap();
        let document = hash(&SpeechProject::default()).unwrap();
        (Audition { sides, document, plan_hash: hash(&plan).unwrap(), focus: None }, plan)
    }

    #[test]
    fn blind_audio_and_real_score_are_separate_from_selection() {
        let (pair, plan) = fixture(|_| {});
        let [a, b] = &pair.sides;
        assert_eq!(a.parameters, b.parameters);
        assert_eq!((a.take.seed, b.take.seed), (73, 73));
        assert_ne!(a.saved.recipe_hash, b.saved.recipe_hash);
        assert_ne!(a.saved.audio, b.saved.audio);
        let ids = pair.ids();
        assert_ne!(ids[0], ids[1]);
        for id in ids {
            assert!(Uuid::parse_str(id).is_ok());
            let bytes = pair.audio(id).unwrap();
            assert!(bytes.starts_with(b"RIFF"));
        }
        assert!(pair.audio("8").is_err());
        let before = pair.reveal(&plan, TEXT, false).unwrap();
        assert_eq!(before["report"]["outcome"], "listen");
        let revealed = pair.reveal(&plan, TEXT, true).unwrap();
        assert_eq!(revealed["report"]["outcome"], "comparable", "{revealed}");
        assert_eq!(revealed["report"]["authorizes_adoption"], false);
        assert!(revealed.get("winner").is_none());
        pair.verify(&SpeechProject::default()).unwrap();
        assert!(pair.verify(&sp::from_text("other", TEXT, "A")).is_err());
        assert!(pair.reveal(&plan, "other", true).is_err());
        let mut changed = plan;
        changed.snapshot.revision += 1;
        assert!(pair.reveal(&changed, TEXT, true).is_err());
    }

    #[test]
    fn different_preparation_settings_seed_qc_and_replaced_audio_do_not_rank() {
        for change in [
            (|t: &mut Take| t.spoken_text = Some("другое".into())) as fn(&mut Take),
            |t| t.temperature += 0.1,
            |t| t.seed += 1,
            |t| t.qc.as_mut().unwrap().passed = false,
        ] {
            let (pair, plan) = fixture(change);
            let result = pair.reveal(&plan, TEXT, true).unwrap();
            assert_eq!(result["report"]["outcome"], "excluded");
            assert_eq!(result["report"]["authorizes_adoption"], false);
        }
        let (mut pair, plan) = fixture(|_| {});
        pair.sides[1].pcm[0] = 0.5;
        let report = pair.reveal(&plan, TEXT, true).unwrap();
        assert_eq!(report["report"]["outcome"], "excluded");
        assert!(report["report"]["measurements"].is_null());
        let (pair, plan) = fixture(|t| { t.qc.as_mut().unwrap().timed.truncate(1); });
        let report = pair.reveal(&plan, TEXT, true).unwrap();
        assert_eq!(report["report"]["outcome"], "listen");
    }
}
