use super::Runtime;
use crate::engines::acpp::tiny::BackendSelection;
use crate::app::component_sessions::{tinyasr as packs, JobSnapshot, Lease};
use std::{path::Path, sync::Arc};

#[derive(Clone)]
pub(crate) struct Choice {
    job: JobSnapshot,
    backend: BackendSelection,
    lease: Arc<Lease>,
    unit: String,
    language: String,
    release: String,
    generation: String,
}

impl std::fmt::Debug for Choice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TinyASR").field("unit", &self.unit).field("language", &self.language)
            .field("generation", &self.generation).finish()
    }
}

// One Spanish package may be preferred for English; that preference must not
// preclude use of the Russian pack when dictating in Russian.
pub(crate) fn selected<'a>(candidates: &'a [String], preferred: Option<&str>, active: impl Fn(&str) -> bool)
    -> Result<Option<&'a str>, &'static str>
{
    if let Some(unit) = candidates.iter().find(|u| Some(u.as_str()) == preferred) {
        return Ok(active(unit).then_some(unit.as_str()));
    }
    if let Some(unit) = candidates.iter().find(|u| u.as_str() == packs::FILE_MODEL && active(u)) {
        return Ok(Some(unit.as_str()));
    }
    let mut choices = candidates.iter().filter(|unit| active(unit));
    let result = choices.next();
    if choices.next().is_some() { return Err("ambiguous_pack"); }
    Ok(result.map(String::as_str))
}

pub(crate) fn snapshot(repo: &Path, models: &Path) -> Result<JobSnapshot, String> {
    let selected = match super::components() {
        Some(job) => job,
        None => crate::app::component_sessions::Sessions::pin_live(repo, models)
            .map_err(|e| e.to_string())?,
    };
    selected.belongs_to(repo, models).then_some(selected).ok_or_else(|| "selection_changed".into())
}

impl Choice {
    pub(crate) fn resolve(job: &JobSnapshot, language: String, options: &[String], preferred: Option<&str>)
        -> Result<Option<Self>, String>
    {
        let Some(unit) = selected(options, preferred, |unit| packs::active(job, unit))? else { return Ok(None) };
        let lease = job.acquire(unit).map_err(|e| e.to_string())?;
        let result = Self {
            backend: BackendSelection::capture(job)?,
            release: packs::release(&lease).to_owned(),
            generation: lease.generation().to_owned(),
            language, unit: unit.to_owned(), job: job.clone(), lease,
        };
        result.confirm()?;
        Ok(Some(result))
    }

    pub(crate) fn pinned(job: &JobSnapshot, unit: &str, release: &str, generation: &str, language: &str,
        backend: BackendSelection)
        -> Result<Self, String>
    {
        if !packs::active(job, unit) { return Err("not_selected".into()); }
        let lease = job.acquire(unit).map_err(|e| e.to_string())?;
        let result = Self {
            job: job.clone(), backend, lease, unit: unit.into(), language: language.into(),
            release: release.into(), generation: generation.into(),
        };
        result.confirm()?;
        Ok(result)
    }

    pub(crate) fn language(&self) -> &str { &self.language }
    pub(crate) fn backend(&self) -> &'static str {
        self.backend.choice
    }
    pub(crate) fn unit(&self) -> &str { &self.unit }
    pub(crate) fn generation(&self) -> &str { &self.generation }
    pub(crate) fn confirm(&self) -> Result<(), String> {
        if !packs::languages_for(&self.unit).contains(&self.language.as_str()) {
            return Err("unsupported_language".into());
        }
        if self.lease.generation() != self.generation || packs::release(&self.lease) != self.release {
            return Err("generation_changed".into());
        }
        Ok(())
    }

    pub(crate) fn open(&self) -> Result<Runtime, String> {
        self.confirm()?;
        let path = packs::model_path(&self.lease, &self.release, &self.generation).map_err(|e| e.to_string())?;
        let client = super::Client::open(&self.job, &self.unit, &path, &self.language, self.backend.clone());
        Ok(Runtime { client, choice: self.clone() })
    }
}

#[cfg(test)]
mod tests {
    use super::selected;
    #[test]
    fn pack_preference_is_language_scoped_and_never_falls_back_if_broken() {
        let a = "tinyasr-en-ru-uk";
        let b = "tinyasr-en-es-it-pt";
        let en = [a.to_owned(), b.to_owned()];
        assert_eq!(selected(&en, Some("auto"), |_| true), Ok(Some(a)));
        assert_eq!(selected(&[b.to_owned(), a.to_owned()], None, |_| true), Ok(Some(a)));
        assert_eq!(selected(&en, Some(b), |_| true), Ok(Some(b)));
        assert_eq!(selected(&en, Some(b), |unit| unit == a), Ok(None));
        assert_eq!(selected(&en[..1], Some(b), |_| true), Ok(Some(a)));
        assert_eq!(selected(&en, None, |unit| unit == a), Ok(Some(a)));
        assert_eq!(selected(&en, None, |_| false), Ok(None));
    }
}
