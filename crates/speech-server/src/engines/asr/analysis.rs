//! Both analysis models use the same signed server / device selection as ASR.
//! No in-process DLL, no ambient device defaults. The build used for the primary
//! recognizer need not equal either helper's build.
use super::*;

pub(crate) struct HelperPlan {
    pub(super) plan: ServerPlan,
    helper: &'static acpp_server::recognition::Helper,
    live_vad: std::sync::OnceLock<LiveInstance>,
}

impl HelperPlan {
    pub(crate) fn new(
        root: &Path,
        task: &str,
        helper: &'static acpp_server::recognition::Helper,
    ) -> Result<Self, String> {
        let repo = crate::engines::models::LAUNCH
            .get()
            .filter(|l| l.library == root)
            .map(|l| l.root.as_path())
            .or_else(|| root.parent())
            .ok_or("missing studio root")?;
        Self::pinned(root, task, helper, acpp::audio_snapshot(repo)?)
    }

    pub(crate) fn pinned(
        root: &Path,
        task: &str,
        helper: &'static acpp_server::recognition::Helper,
        snapshot: JobSnapshot,
    ) -> Result<Self, String> {
        if !matches!(
            (task, helper.id),
            ("langid", "langid") | ("vad", "silero-vad")
        ) {
            return Err("unsupported_model".into());
        }
        let repo = snapshot.studio_root().to_path_buf();
        let choice =
            crate::engines::models::server_choice(root, crate::engines::models::audio_stage(task));
        let plan = ServerPlan::new(&repo, root, acpp::build_for(choice)?, helper.id, snapshot)?;
        Ok(Self {
            plan,
            helper,
            live_vad: Default::default(),
        })
    }

    pub(crate) fn uses_legacy_gpu(&self) -> bool {
        self.plan.build != acpp_server::asset::Build::Cpu && self.plan.target().is_none()
    }

    pub(crate) fn missing(&self) -> Result<Vec<String>, String> {
        let mut missing = Vec::new();
        let plan = &self.plan;
        let h = self.helper;
        let member = format!("models/{}/{}", h.dir, h.file);
        let selected = plan
            .snapshot
            .inspect(&plan.repo_root, h.id, &member)
            .map_err(|e| e.to_string())?;
        if selected.is_none() && !crate::setup::manifest().iter().find(|c| c.id == h.id)
            .is_some_and(|c| crate::setup::status_at(&plan.repo_root, &plan.models_root, c).installed)
        {
            missing.push(h.id.into());
        }
        let build = plan.build;
        let program = acpp::program_in(&plan.snapshot, build)?;
        if !program.path.is_file() {
            missing.push(acpp::component(build).into());
        }
        if !program.external
            && !acpp::missing_beside(&plan.repo_root, build, &program.path).is_empty()
        {
            if let Some(id) = acpp::runtime_component(build) {
                missing.push(id.into());
            } else if program.path.is_file() {
                missing.push(acpp::component(build).into());
            }
        }
        Ok(missing)
    }

    fn with_server<T>(
        &self,
        stop: Option<&LiveStop>,
        run: impl FnOnce(&acpp_server::Server, &AtomicBool) -> Result<T, String>,
    ) -> Result<T, String> {
        let job = crate::jobs::current();
        let running = AtomicBool::new(false);
        let flag = stop
            .filter(|s| !s.finishing.load(Ordering::Acquire))
            .map(|s| &s.stopped)
            .or_else(|| job.as_ref().map(|j| j.cancellation()))
            .unwrap_or(&running);
        let check = || {
            if flag.load(Ordering::Acquire) {
                Err(crate::jobs::CANCELLED.into())
            } else {
                crate::jobs::check_cancelled()
            }
        };
        let plan = &self.plan;
        helper_request(check, || {
            // A live recognition stream owns the physical gate for a complete
            // phrase. Its pinned VAD instance must never re-enter that gate.
            let live_vad = stop.is_some() && plan.id == acpp_server::recognition::VAD.id;
            if let Some(held) = self.live_vad.get() {
                let server = held.server.lock().map_err(|_| "live_poisoned")?.clone();
                if !server.alive() {
                    return Err("generation_changed".into());
                }
                return run(&server, flag);
            }
            if let Some(target) = &plan.target {
                acpp::DeviceSession::wait_recognition(target, check)?;
            }
            let held = match stop {
                Some(s) => recognition_gate(plan.key(), Some(s))?,
                None => acpp::one_at_a_time_or_cancel(plan.key(), flag)?,
            };
            let server = plan.dispatch(|p| {
                acpp::DeviceSession::recognition(
                    &p.repo_root,
                    &p.models_root,
                    p.build,
                    p.id,
                    &p.snapshot,
                    &p.target,
                    flag,
                    &held,
                )
            })?;
            let result = run(&server, flag);
            if live_vad && result.is_ok() {
                let instance = LiveInstance::new(
                    plan,
                    server,
                    acpp_server::Server::config,
                    acpp::defer_unload_one,
                )?;
                self.live_vad
                    .set(instance)
                    .map_err(|_| "live_vad_already_active")?;
            } else {
                acpp::defer_unload_one(server, plan.id);
            }
            result
        })
    }

    pub(crate) fn probabilities(&self, samples: &[f32]) -> Result<Vec<f32>, String> {
        self.live_probabilities(samples, None)
    }

    pub(crate) fn live_probabilities(
        &self,
        samples: &[f32],
        stop: Option<&LiveStop>,
    ) -> Result<Vec<f32>, String> {
        if self.helper.id != acpp_server::recognition::VAD.id {
            return Err("missing_vad_plan".into());
        }
        if samples.is_empty() {
            return Ok(Vec::new());
        }
        self.with_server(stop, |server, cancel| {
            let mut stream = server.vad_stream(self.plan.id).map_err(|e| e.to_string())?;
            let mut output = Vec::with_capacity(samples.len().div_ceil(dub_asr::vad::FRAME));
            for (index, chunk) in samples.chunks(WINDOW).enumerate() {
                output.extend(
                    stream
                        .push(chunk, index + 1 == samples.len().div_ceil(WINDOW), cancel)
                        .map_err(|e| e.to_string())?,
                );
            }
            dub_asr::vad::validate_frames(&output, samples.len())?;
            Ok(output)
        })
    }

    pub(crate) fn probabilities_from(
        &self,
        total: usize,
        read: impl FnMut(usize, usize) -> Result<Vec<f32>, String>,
    ) -> Result<Vec<f32>, String> {
        if self.helper.id != acpp_server::recognition::VAD.id {
            return Err("missing_vad_plan".into());
        }
        if total == 0 {
            return Ok(Vec::new());
        }
        self.with_server(None, |server, cancel| {
            let mut stream = server.vad_stream(self.plan.id).map_err(|e| e.to_string())?;
            continuous(total, read, |chunk, last| {
                stream.push(chunk, last, cancel).map_err(|e| e.to_string())
            })
        })
    }

    pub(crate) fn detect(
        &self,
        pcm: &[f32],
        allowed: &[&str],
    ) -> Result<acpp_server::recognition::LangGuess, String> {
        self.detect_with_stop(pcm, allowed, None)
    }

    pub(crate) fn detect_with_stop(
        &self,
        pcm: &[f32],
        allowed: &[&str],
        stop: Option<&LiveStop>,
    ) -> Result<acpp_server::recognition::LangGuess, String> {
        if self.helper.id != acpp_server::recognition::LANGID.id {
            return Err("missing_language_plan".into());
        }
        let ranked = self.with_server(stop, |server, cancel| {
            server
                .detect_language(self.plan.id, pcm, &[], cancel)
                .map_err(|e| e.to_string())
        })?;
        restrict(ranked, allowed)
    }
}

// About 1.9 MiB of float audio. Never split the recurrent state at read boundaries.
const WINDOW: usize = 30 * dub_asr::vad::SR;

fn continuous(
    total: usize,
    mut read: impl FnMut(usize, usize) -> Result<Vec<f32>, String>,
    mut push: impl FnMut(&[f32], bool) -> Result<Vec<f32>, String>,
) -> Result<Vec<f32>, String> {
    let mut output = Vec::with_capacity(total.div_ceil(dub_asr::vad::FRAME));
    for begin in (0..total).step_by(WINDOW) {
        crate::jobs::check_cancelled()?;
        let end = begin.saturating_add(WINDOW).min(total);
        let samples = read(begin, end)?;
        if samples.len() != end - begin {
            return Err("short_vad_read".into());
        }
        output.extend(push(&samples, end == total)?);
    }
    dub_asr::vad::validate_frames(&output, total)?;
    Ok(output)
}

// /language renormalizes inside the allowed set. Compute mass from the
// unfiltered distribution first, or every unrelated clip would pass the gate.
pub(super) fn restrict(
    mut ranked: Vec<(String, f32)>,
    allowed: &[&str],
) -> Result<acpp_server::recognition::LangGuess, String> {
    acpp_server::language::validate_ranking(&ranked).map_err(|e| e.to_string())?;
    if allowed.is_empty() {
        return Ok(acpp_server::recognition::LangGuess {
            ranked,
            allowed_mass: 1.0,
        });
    }
    ranked.retain(|(language, _)| allowed.contains(&language.as_str()));
    let mass = ranked.iter().map(|p| f64::from(p.1)).sum::<f64>();
    if mass <= 0.0 || mass > 1.0001 {
        return Err("invalid_language_mass".into());
    }
    for (_, score) in &mut ranked {
        *score = (f64::from(*score) / mass) as f32;
    }
    Ok(acpp_server::recognition::LangGuess {
        ranked,
        allowed_mass: mass.min(1.0) as f32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn probabilities_cross_read_boundaries_and_flush_exactly_once() {
        let mut seen = 0;
        let mut emitted = 0;
        let mut flushes = 0;
        let total = WINDOW * 3 + 7;
        let result = continuous(
            total,
            |a, b| {
                assert!(b - a <= WINDOW);
                Ok((a..b).map(|i| i as f32).collect())
            },
            |samples, last| {
                assert_eq!(samples[0] as usize, seen);
                seen += samples.len();
                flushes += usize::from(last);
                let n = if last { seen.div_ceil(512) } else { seen / 512 };
                let values = vec![0.8; n - emitted];
                emitted = n;
                Ok(values)
            },
        )
        .unwrap();
        assert_eq!(
            (seen, flushes, result.len()),
            (total, 1, total.div_ceil(512))
        );
        assert!(continuous(513, |_, _| Ok(vec![0.; 512]), |_, _| panic!()).is_err());
        assert!(continuous(513, |_, _| Ok(vec![0.; 513]), |_, _| Ok(vec![0.1])).is_err());
    }
    #[test]
    fn restricted_detector_preserves_evidence_outside_the_model_languages() {
        let ranked = vec![("ru".into(), 0.9), ("de".into(), 0.08), ("en".into(), 0.02)];
        let own = restrict(ranked.clone(), &["de", "en"]).unwrap();
        assert!((own.allowed_mass - 0.1).abs() < 0.0001);
        assert!((own.ranked[0].1 - 0.8).abs() < 0.0001);
        assert_eq!(own.ranked[0].0, "de");
        assert!(restrict(ranked, &["zh"]).is_err());
    }
}
