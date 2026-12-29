use super::*;
use std::fs::{self, File};
use std::io::Write;

pub(super) struct History(pub PathBuf);

fn io(error: std::io::Error) -> String {
    format!("run_store_{:?}", error.kind())
}

fn valid(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

impl History {
    fn lock(&self) -> Result<File> {
        let file = File::options().read(true).write(true).create(true).truncate(false)
            .open(self.0.join(".history")).map_err(io)?;
        file.lock().map_err(io)?;
        Ok(file)
    }

    pub fn read(&self, id: &str) -> Result<Record> {
        if !valid(id) {
            return Err("run_not_found".into());
        }
        let bytes = fs::read(self.0.join(format!("{id}.json"))).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound { "run_not_found".into() } else { io(e) }
        })?;
        let record: Record = serde_json::from_slice(&bytes).map_err(|_| "invalid_run")?;
        if record.run.run_id != id || record.context.run_id != id || record.context.attempt != record.run.attempt {
            return Err("invalid_run".into());
        }
        Ok(record)
    }

    pub fn records(&self) -> Result<Vec<Record>> {
        let mut records = Vec::new();
        if self.0.try_exists().map_err(io)? {
            for entry in fs::read_dir(&self.0).map_err(io)? {
                let entry = entry.map_err(io)?;
                let name = entry.file_name();
                if let Some(id) = name.to_str().and_then(|s| s.strip_suffix(".json")).filter(|s| valid(s)) {
                    records.push(self.read(id)?);
                }
            }
        }
        records.sort_by_key(|r| std::cmp::Reverse(r.run.attempt));
        Ok(records)
    }

    pub fn replay(&self, request: &Request) -> Result<Option<Run>> {
        for record in self.records()? {
            if record.request.request_id == request.request_id {
                if record.request != *request {
                    return Err("request_conflict".into());
                }
                return Ok(Some(record.run));
            }
        }
        Ok(None)
    }

    fn save(&self, record: &Record, new: bool) -> Result<()> {
        let path = self.0.join(format!("{}.json", record.run.run_id));
        let mut pending = tempfile::NamedTempFile::new_in(&self.0).map_err(io)?;
        pending.write_all(&serde_json::to_vec(record).map_err(|_| "invalid_run")?).map_err(io)?;
        pending.as_file().sync_all().map_err(io)?;
        if new {
            pending.persist_noclobber(path).map_err(|e| io(e.error))?;
        } else {
            pending.persist(path).map_err(|e| io(e.error))?;
        }
        Ok(())
    }

    pub fn admit(&self, record: &mut Record) -> Result<std::result::Result<File, Run>> {
        fs::create_dir_all(&self.0).map_err(io)?;
        let _lock = self.lock()?;
        if let Some(run) = self.replay(&record.request)? {
            return Ok(Err(run));
        }
        let attempt = self.records()?.first().map_or(Ok(1), |r| r.run.attempt.checked_add(1).ok_or("attempt_limit"))?;
        record.run.attempt = attempt;
        record.context.attempt = attempt;
        let lease = File::create_new(self.0.join(format!("{}.lease", record.run.run_id))).map_err(io)?;
        lease.lock().map_err(io)?;
        self.save(record, true)?;
        Ok(Ok(lease))
    }

    pub fn update(&self, expected: &Run, change: impl FnOnce(&mut Run)) -> Result<Run> {
        let _lock = self.lock()?;
        let mut record = self.read(&expected.run_id)?;
        let run = &mut record.run;
        if run.attempt != expected.attempt || run.job_id != expected.job_id {
            return Err("attempt_conflict".into());
        }
        if !run.status.active() {
            return Ok(run.clone());
        }
        change(run);
        run.sequence += 1;
        self.save(&record, false)?;
        Ok(record.run)
    }

    pub fn observe(&self, expected: &Run, status: Option<JobStatus>) -> Result<()> {
        self.update(expected, |run| match status {
            None => run.status = Status::Cancelling,
            Some(JobStatus::Cancelled) => run.status = Status::Cancelled,
            _ => {
                run.status = Status::Failed;
                run.reason = Some("training_worker_failed".into());
            }
        })?;
        Ok(())
    }

    pub fn recover(&self) -> Result<()> {
        for record in self.records()?.into_iter().filter(|r| r.run.status.active()) {
            let file = File::options().read(true).write(true)
                .open(self.0.join(format!("{}.lease", record.run.run_id))).map_err(io)?;
            match file.try_lock() {
                Ok(()) => {
                    self.update(&record.run, |run| run.status = Status::Interrupted)?;
                }
                Err(std::fs::TryLockError::WouldBlock) => continue,
                Err(std::fs::TryLockError::Error(error)) => return Err(io(error)),
            }
        }
        Ok(())
    }
}
