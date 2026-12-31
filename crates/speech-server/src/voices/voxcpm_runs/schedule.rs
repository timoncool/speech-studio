use super::*;
use crate::app::component_sessions::devices::PhysicalLease;
use crate::components::capabilities::targets::target_id;
use crate::engines::{acpp, hw};
use std::{cell::RefCell, fs::File};

pub(super) struct Work {
    record: Record,
    pub(super) prepared: data::Prepared,
    attempt: adapter::Attempt,
    device: Device,
}

enum Device {
    Native(process::Runner, profile::Resolved, Option<hw::cards::CardId>),
    #[cfg(test)]
    Simulated(tests::Simulation),
}

pub(super) struct Guard {
    pub(super) _physical: PhysicalLease,
    pub(super) _gates: Vec<std::sync::MutexGuard<'static, ()>>,
}

impl Device {
    fn acquire(&self) -> Result<Option<Guard>> {
        match self {
            Self::Native(_, _, Some(card)) => {
                let inventory = hw::refresh_local_inventory();
                let key = hw::DeviceKey::Cuda(card.clone());
                let group = inventory.memory_group(&key).map_err(|_| "identity_unknown")?;
                let physical = PhysicalLease::train(group.clone()).map_err(|e| e.to_string())?;
                let gates = acpp::training_gates(&group, &inventory)?;
                Ok(Some(Guard { _physical: physical, _gates: gates }))
            }
            Self::Native(_, _, None) => Ok(None),
            #[cfg(test)]
            Self::Simulated(sim) => sim.acquire(),
        }
    }

    fn plan(&self, operation: train::Operation<'_>) -> Result<train::Plan> {
        let (base, binary, device) = match self {
            Self::Native(_, resolved, _) => (resolved.base(), resolved.binary, resolved.device),
            #[cfg(test)]
            Self::Simulated(sim) => (train::Base::VoxrGgufWithVae(&sim.model), train::Binary::CpuOnly, train::Device::Cpu),
        };
        train::plan(base, binary, device, operation).map_err(|_| "invalid_recipe".into())
    }
}

fn check_space(root: &Path, request: &Request) -> Result<()> {
    #[cfg(windows)]
    let free = {
        use std::os::windows::ffi::OsStrExt;
        let path: Vec<u16> = root.as_os_str().encode_wide().chain([0]).collect();
        let mut available = 0;
        // The NUL-terminated directory and writable counter outlive the call.
        if unsafe { windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
            path.as_ptr(), &mut available, std::ptr::null_mut(), std::ptr::null_mut()) } == 0 {
            return Err("space_unknown".into());
        }
        available
    };
    #[cfg(not(windows))]
    let free = sysinfo::Disks::new_with_refreshed_list()
        .map_err(|_| "space_unknown")?.iter()
        .filter(|disk| root.starts_with(disk.mount_point()))
        .max_by_key(|disk| disk.mount_point().components().count())
        .ok_or("space_unknown")?.available_space();
    // q/v: 120 pairs of f32 matrices; native output, staging and publication.
    let version = 120 * 4096 * 4 * u64::from(request.rank) + 1024 * 1024;
    if version.saturating_mul(3 * (u64::from(request.epochs) + 1)) > free {
        return Err("storage_full".into());
    }
    Ok(())
}

fn code(error: process::Error) -> String {
    match error {
        process::Error::OutOfMemory => "out_of_memory".into(),
        process::Error::AdapterLoad => "adapter_load_failed".into(),
        process::Error::Cancelled => jobs::CANCELLED.into(),
        other => format!("voxcpm_{other:?}"),
    }
}

impl Runs {
    fn device(&self, request: &Request) -> Result<Device> {
        #[cfg(test)]
        if let Some(sim) = &self.simulation {
            return Ok(Device::Simulated(sim.clone()));
        }
        let release = Some(&self.release);
        let snapshot = profile::snapshot(&self.repo, &self.models, release);
        let row = snapshot.devices.iter().find(|row| match row.kind {
            train::Device::Cpu => request.device_id == "cpu",
            train::Device::Cuda => row.card_id().is_some_and(|id| target_id("cuda", id) == request.device_id),
        }).ok_or("device_missing")?;
        let runner = process::Runner::select(&snapshot, row, train::Tool::VoxcpmFinetune).map_err(code)?;
        let resolved = snapshot.select(row, train::Tool::VoxcpmFinetune)
            .and_then(|selected| selected.recheck(&self.repo, &self.models, release))
            .map_err(|reason| code(process::Error::Profile(reason)))?;
        Ok(Device::Native(runner, resolved, row.card_id().cloned()))
    }

    fn parent(&self, request: &Request) -> Result<Option<adapter::Snapshot>> {
        let Some(id) = &request.warm_start_adapter_id else { return Ok(None) };
        if !self.release.can_warm_start {
            return Err("warm_start_unsupported".into());
        }
        let parent = self.library.open(id, &self.profile).map_err(|_| "invalid_parent")?;
        parent.warm_start(request.recipe().factors).map_err(|_| "incompatible_parent")?;
        Ok(Some(parent))
    }

    pub(super) fn input<'a>(&self, request: &Request, prepared: &'a data::Prepared) -> Result<train::Finetune<'a>> {
        let store = data::Store::new(&self.root);
        let latest = store.read(&request.dataset_id, None).map_err(|e| e.code)?;
        if latest.summary.revision != request.revision {
            return Err(format!("revision_conflict:{}", latest.summary.revision));
        }
        let input = store.finetune(prepared, request.recipe()).map_err(|e| e.code)?;
        if input.kept_rows != latest.summary.train_count + latest.summary.holdout_count
            || input.eval_rows != latest.summary.holdout_count {
            return Err("row_count_changed".into());
        }
        Ok(input)
    }

    pub(super) fn prepare(&self, request: Request) -> Result<(Run, Option<(Work, File)>)> {
        let history = self.history();
        if let Some(run) = history.replay(&request)? {
            return Ok((run, None));
        }
        request.validate()?;
        if request.profile_id != self.profile.profile_id {
            return Err("invalid_request".into());
        }
        let device = self.device(&request)?;
        let _guard = device.acquire()?;
        check_space(&self.root, &request)?;
        let parent = self.parent(&request)?;
        let prepared = data::Store::new(&self.root)
            .prepare(&request.dataset_id, request.revision, request.max_patches).map_err(|e| e.code)?;
        let input = self.input(&request, &prepared)?;
        let attempt = self.library.begin().map_err(|_| "attempt_failed")?;
        let output = attempt.native_output();
        device.plan(train::Operation::Train {
            run: input, out: &output, activation_checkpointing: request.activation_checkpointing,
            warm_start: parent.as_ref().map(|p| p.warm_start(input.recipe.factors)).transpose()
                .map_err(|_| "incompatible_parent")?,
        })?;
        let context = adapter::RunContext {
            run_id: uuid::Uuid::new_v4().simple().to_string(), attempt: 0,
            profile: self.profile.clone(), dataset_sha256: prepared.digest.clone(),
            dataset_id: request.dataset_id.clone(), revision: request.revision,
            device_id: request.device_id.clone(), epochs: request.epochs, rank: request.rank,
            alpha: request.alpha, lr: request.lr, max_patches: request.max_patches,
            seed: request.seed, activation_checkpointing: request.activation_checkpointing,
            warm_start_adapter_id: request.warm_start_adapter_id.clone(), eval_rows: input.eval_rows,
        };
        let run = Run {
            run_id: context.run_id.clone(), job_id: jobs::new_job_id(), attempt: 0, sequence: 1,
            status: Status::Queued, dataset_id: request.dataset_id.clone(), revision: request.revision,
            profile_id: request.profile_id.clone(), device_id: request.device_id.clone(),
            recipe: json!({"epochs":request.epochs,"rank":request.rank,"alpha":request.alpha,"lr":request.lr,
                "seed":request.seed,"max_patches":request.max_patches,"activation_checkpointing":request.activation_checkpointing,
                "warm_start_adapter_id":request.warm_start_adapter_id}),
            metrics: json!({}), adapter_ids: Vec::new(), can_resume: adapter::CAN_RESUME,
            can_warm_start: false, reason: None,
        };
        let cli = self.release.programs.iter().find(|pin| pin.name == "voxcpm_finetune.exe").ok_or("missing_runner")?;
        let warm_sha256 = parent.as_ref().map(|snapshot| parent_sha(snapshot, &request));
        let mut record = Record {
            cancellations: Vec::new(),
            request, run, context, output, rows: input.kept_rows, tsv_sha256: prepared.manifest_sha.clone(),
            cli_sha256: cli.sha256.into(), warm_sha256,
        };
        match history.admit(&mut record)? {
            Err(existing) => Ok((existing, None)),
            Ok(lease) => Ok((record.run.clone(), Some((Work { record, prepared, attempt, device }, lease)))),
        }
    }

    pub(super) fn execute(&self, work: Work, progress: jobs::ProgressFn) -> Result<Value> {
        let expected = work.record.run.clone();
        let mut versions = Vec::new();
        let guard = work.device.acquire();
        let outcome = match &guard {
            Ok(_) => self.train(work, &progress, &mut versions),
            Err(reason) => Err(reason.clone()),
        };
        let ctl = jobs::current().ok_or("missing_job")?;
        let cancelled = ctl.commit_preview(|| {}).is_err();
        let saved = self.history().update(&expected, |run| {
            run.adapter_ids = versions.iter().map(|v| v.adapter_id.clone()).collect();
            run.can_warm_start = versions.iter().any(|v| v.can_warm_start);
            run.status = if cancelled { Status::Cancelled } else if outcome.is_ok() {
                Status::Completed
            } else {
                Status::Failed
            };
            run.reason = outcome.as_ref().err().filter(|e| *e != jobs::CANCELLED).cloned();
        })?;
        report(&progress, &saved);
        if cancelled {
            return Err(jobs::CANCELLED.into());
        }
        outcome?;
        Ok(json!({"run_id":saved.run_id,"attempt":saved.attempt,"status":saved.status}))
    }

    fn train(&self, work: Work, progress: &jobs::ProgressFn, versions: &mut Vec<adapter::Adapter>) -> Result<()> {
        let Work { record, prepared, mut attempt, device } = work;
        let history = self.history();
        let running = history.update(&record.run, |run| {
            if run.status == Status::Queued {
                run.status = Status::Running;
            }
        })?;
        jobs::check_cancelled()?;
        if running.status != Status::Running {
            return Err("stale_attempt".into());
        }
        report(progress, &running);
        check_space(&self.root, &record.request)?;
        let input = self.input(&record.request, &prepared)?;
        let parent = self.parent(&record.request)?;
        if parent.as_ref().map(|snapshot| parent_sha(snapshot, &record.request)) != record.warm_sha256 || input.kept_rows != record.rows
            || prepared.manifest_sha != record.tsv_sha256 || prepared.digest != record.context.dataset_sha256 {
            return Err("input_changed".into());
        }
        attempt.start(record.context.clone()).map_err(|_| "invalid_attempt")?;
        let warm_start = parent.as_ref().map(|p| p.warm_start(input.recipe.factors)).transpose()
            .map_err(|_| "incompatible_parent")?;
        let operation = |out| train::Operation::Train {
            run: input, out, warm_start, activation_checkpointing: record.request.activation_checkpointing,
        };
        let staging = attempt.output().to_owned();
        let training = device.plan(operation(&staging))?.training.ok_or("invalid_plan")?;
        let current = adapter::Current {
            profile: &self.profile, can_warm_start: self.release.can_warm_start,
            can_compare: self.release.can_compare, can_render: false,
        };
        let mut failure = None;
        let result = self.library.produce(attempt, &training, &current, |session| {
            anyhow::ensure!(session.runner_output() == record.output, "output changed");
            let mut evidence = self.challenge.begin(session.context(), session.challenge()).map_err(anyhow::Error::msg)?;
            let context = serde_json::to_vec(session.context())?;
            let still_owner = || history.read(&running.run_id).is_ok_and(|owner| {
                owner.run.job_id == running.job_id && owner.run.attempt == running.attempt
                    && owner.run.status == Status::Running && owner.request == record.request
                    && serde_json::to_vec(&owner.context).is_ok_and(|saved| saved == context)
                    && owner.output == record.output
            });
            anyhow::ensure!(still_owner() && !jobs::cancelled(), "stale_attempt");
            self.input(&record.request, &prepared).map_err(anyhow::Error::msg)?;
            let session = RefCell::new(session);
            let mut count = 0;
            let notify = |event: train::Event| {
                if let train::Event::Eval(metric) = &event {
                    session.borrow_mut().evaluation(metric).map_err(|_| process::Error::Metric)?;
                }
                let saved = history.update(&running, |run| {
                    if run.status == Status::Running {
                        metric(run, event);
                    }
                }).map_err(|_| process::Error::Event)?;
                report(progress, &saved);
                Ok(())
            };
            let capture = |artifact, file: &mut File| {
                session.borrow_mut().capture(artifact, file).map_err(|_| process::Error::Validation)?;
                if let process::Artifact::Epoch(epoch) = artifact {
                    count = epoch;
                }
                Ok(())
            };
            let op = operation(&record.output);
            let result = match &device {
                Device::Native(runner, _, _) => runner.run_observed(&self.repo, &self.models, Some(&self.release),
                    record.output.parent().ok_or_else(|| anyhow::anyhow!("invalid output"))?,
                    op, Some(evidence.producer()?), || !still_owner(), notify, capture),
                #[cfg(test)]
                Device::Simulated(sim) => sim.run(op, notify, capture),
            };
            let session = session.into_inner();
            match result {
                Ok(measured) => {
                    let saved = history.update(&running, |run| {
                        run.metrics["elapsed_ms"] = json!(measured.elapsed.as_millis());
                        if let Ok(ram) = measured.ram {
                            run.metrics["peak_ram_bytes"] = json!(ram.bytes);
                            run.metrics["peak_scope"]["ram"] = json!("process_sample");
                        }
                        if let Ok(vram) = measured.vram {
                            run.metrics["peak_vram_bytes"] = json!(vram.bytes);
                            run.metrics["peak_scope"]["vram"] = json!("device_sample");
                        }
                    }).map_err(anyhow::Error::msg)?;
                    report(progress, &saved);
                }
                Err(error) => failure = Some(code(error)),
            }
            // No cancellation can win between accepting the primary and
            // installing the authenticated receipt.
            if jobs::current().expect("job thread").commit_preview(|| {}).is_err() {
                failure = Some(jobs::CANCELLED.into());
            }
            if failure.is_some() {
                anyhow::ensure!(count != 0, "no valid epochs");
                session.interrupted(count, evidence.finish(Some(count))?)
            } else {
                session.success(evidence.finish(None)?)
            }
        });
        let (attempt, provenance) = result.map_err(|_| failure.clone().unwrap_or_else(|| "producer_evidence_failed".into()))?;
        let published = self.library.register(&attempt, &training, &provenance, &current)
            .map_err(|_| "publication_failed")?;
        *versions = published.versions;
        if published.durability_error.is_some() {
            return Err("publication_durability_failed".into());
        }
        match failure {
            Some(reason) => Err(reason),
            None => Ok(()),
        }
    }
}

fn parent_sha(snapshot: &adapter::Snapshot, request: &Request) -> String {
    let (record, epoch) = snapshot.provenance();
    if request.warm_start_adapter_id.as_ref().is_some_and(|id| id.ends_with("-best") || id.ends_with("-last")) {
        return record.primary_sha256.clone();
    }
    record.epoch_sha256[epoch as usize - 1].clone()
}

fn report(progress: &jobs::ProgressFn, run: &Run) {
    progress(json!({"stage":"voxcpm_train","run_id":run.run_id,"attempt":run.attempt,
        "sequence":run.sequence,"status":run.status,"metrics":run.metrics}))
}

fn metric(run: &mut Run, event: train::Event) {
    match event {
        train::Event::Diagnostic => (),
        train::Event::RowProcessed { epoch, epochs, row_index, rows, diff, stop, total } => {
            if run.metrics["epoch"].as_u64().is_some_and(|n| n > u64::from(epoch)) {
                return;
            }
            let eval = (run.metrics["epoch"] == epoch).then(|| run.metrics.get("eval_total").cloned()).flatten();
            run.metrics = json!({"epoch":epoch,"epochs":epochs,"row":row_index + 1,"rows":rows,
                "loss_diff":diff,"loss_stop":stop,"loss_total":total});
            if let Some(total) = eval {
                run.metrics["eval_total"] = total;
            }
        }
        train::Event::Eval(eval) => {
            if run.metrics["epoch"].as_u64() > eval.epoch.map(u64::from) {
                return;
            }
            if run.metrics["epoch"] != json!(eval.epoch) {
                run.metrics = json!({"epoch":eval.epoch});
            }
            run.metrics["eval_total"] = json!(eval.eval_total);
        }
    }
}
