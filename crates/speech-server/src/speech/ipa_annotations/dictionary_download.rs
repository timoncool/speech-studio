use crate::setup::{self, Component, DlError, TransferPlan};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

#[cfg(test)]
mod tests;

#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Dictionary {
    IpaStressRu,
    IpaRuaccentHomographs,
    IpaRuaccentYoHomographs,
}

#[derive(Deserialize, Serialize, PartialEq, Eq, Debug)]
#[serde(deny_unknown_fields)]
pub(crate) struct Consent {
    pub id: Dictionary,
    version: String,
    sha256: String,
}

const VERSION: &str = "b78ae5ea1e62beaf138bed1865cd8c3b0b5ca855";

impl Dictionary {
    fn metadata(self) -> (&'static str, &'static str, &'static str, u64, &'static str) {
        match self {
            Self::IpaStressRu => ("uccharan_stress_ru", "1.2.2", "models/uccharan/stress-ru.ucd",
                5_523_390, "20eb24d983ce75ffe6bef09a872d777ae74a4f3ec5987ae241e750e512530daa"),
            Self::IpaRuaccentHomographs => ("ruaccent_homographs", VERSION, "models/ruaccent/dictionary/omographs.json.gz",
                219_047, "04a9e81c68d65f65ba493fe0110f99e79087548c2beeec3032e2b66e28706f36"),
            Self::IpaRuaccentYoHomographs => ("ruaccent_yo_homographs", VERSION, "models/ruaccent/dictionary/yo_homographs.json.gz",
                5_747, "c4ee777bbbab87f9eac838f370ad92974e079d02b21903e480c54b5f0c8c60d1"),
        }
    }

    pub(crate) fn consent(self) -> Consent {
        let (_, version, _, _, sha) = self.metadata();
        Consent { id: self, version: version.into(), sha256: sha.into() }
    }

    pub(crate) fn plan(self, data: &Path, models: &Path, all: Vec<Component>) -> Result<TransferPlan, DlError> {
        let (_, version, rel, size, sha) = self.metadata();
        if models.try_exists()? {
            crate::model_storage::reading_root(data, models)
                .map_err(|e| DlError::new("invalid_installation", e.to_string()))?;
        }
        let stress = self == Self::IpaStressRu;
        let plan = if stress {
            setup::ipa_stress_ru_plan(data, models, all)?
        } else if all.iter().any(|c| c.id == "ruaccent") {
            TransferPlan::addressed(data, models, all, &[("ruaccent", rel)])?
        } else {
            return Err(DlError::new("blocked_external_asset", rel));
        };
        let expected = if stress {
            "https://raw.githubusercontent.com/alexeydott/uccharan/115092916e32e6c039ed80592dc710311d0654f0/data/packs/stress-ru.ucd".to_owned()
        } else {
            format!("https://huggingface.co/ruaccent/accentuator/resolve/{version}/{}", &rel["models/ruaccent/".len()..])
        };
        if !matches!(plan.pins(), [f] if f.url == expected && f.dest_rel == rel && f.size == size
            && f.sha256 == sha && f.extract == setup::Extract::None) {
            return Err(DlError::new("requirement_changed", "dictionary_pin_changed"));
        }
        Ok(plan)
    }
}

impl Consent {
    pub(crate) fn token(&self) -> Result<String, DlError> {
        if *self != self.id.consent() {
            return Err(DlError::new("requirement_changed", "dictionary_pin_changed"));
        }
        Ok(format!("ipa:{}", serde_json::to_string(self).map_err(std::io::Error::other)?))
    }

    pub(crate) fn parse(token: &str) -> Result<Self, DlError> {
        let changed = || DlError::new("requirement_changed", "dictionary_pin_changed");
        let consent: Self = serde_json::from_str(token.strip_prefix("ipa:").ok_or_else(changed)?)
            .map_err(|_| changed())?;
        if consent.token()? != token { return Err(changed()); }
        Ok(consent)
    }
}

pub(crate) fn status(data: &Path, models: &Path, catalog: fn() -> Vec<Component>) -> Value {
    use Dictionary::*;
    serde_json::to_value([IpaStressRu, IpaRuaccentHomographs, IpaRuaccentYoHomographs].map(|id| {
        let (source, version, _, size, sha) = id.metadata();
        let stress = id == IpaStressRu;
        let result = id.plan(data, models, catalog()).and_then(|plan| plan.intact(&|| false));
        let (installed, reason) = match result {
            Ok(ready) => (Some(ready), None),
            Err(e) => (None, Some(e.code)),
        };
        let mut row = json!({"id":id,"source":source,"version":version,"size":size,"sha256":sha,
            "sharedComponent":(!stress).then_some("ruaccent"),
            "license":if stress {"CC-BY-SA-4.0"} else {"MIT"},
            "terms":if stress {
                "https://github.com/alexeydott/uccharan/blob/115092916e32e6c039ed80592dc710311d0654f0/DATA_LICENSES.md"
            } else {
                "https://github.com/alexeydott/uccharan/blob/ef1bd1f75824c6073b7e65e200464e51a1fb8e65/data/ruaccent-dictionaries/LICENSE.ruaccent"
            },
            "installed":installed,"reason":reason});
        if stress {
            row["attribution"] = json!("Wiktionary contributors via kaikki.org");
        }
        row
    })).expect("dictionary status values")
}

fn checkpoint(stop: &dyn Fn() -> bool) -> Result<(), DlError> {
    if stop() { Err(DlError::new(setup::CANCELLED, "dictionary_cancelled")) } else { Ok(()) }
}

fn receive(
    input: impl std::io::Read, output: &mut std::fs::File, pin: &setup::FileSpec,
    stop: &dyn Fn() -> bool, progress: &setup::ProgressCb,
) -> Result<(), DlError> {
    use sha2::{Digest, Sha256};
    use std::io::{Read, Write};
    let mut stream = input.take(pin.size + 1);
    let mut hash = Sha256::new();
    let mut done = 0u64;
    let mut buffer = [0; 32768];
    loop {
        checkpoint(stop)?;
        let count = stream.read(&mut buffer)?;
        checkpoint(stop)?;
        if count == 0 { break; }
        done += count as u64;
        if done > pin.size { return Err(DlError::new("size_mismatch", pin.dest_rel)); }
        output.write_all(&buffer[..count])?;
        hash.update(&buffer[..count]);
        progress(json!({"phase":"download","downloaded":done,"total":pin.size}));
    }
    if done != pin.size { return Err(DlError::new("size_mismatch", pin.dest_rel)); }
    if hash.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>() != pin.sha256 {
        return Err(DlError::new("hash_mismatch", pin.dest_rel));
    }
    output.sync_all()?;
    checkpoint(stop)
}

pub(crate) fn install(
    data: &Path, models: &Path, plan: &TransferPlan, stop: &dyn Fn() -> bool, progress: &setup::ProgressCb,
    validate: impl Fn() -> Result<(), DlError>, seal: impl FnOnce() -> Result<(), DlError>,
) -> Result<(), DlError> {
    install_with(data, models, plan, stop, progress, validate, seal, |url| {
        // Only the two pinned HF dictionaries (<=219047 bytes). Keep the
        // consent boundary: no user credentials or mirror, verify via receive.
        if url.starts_with("https://huggingface.co/") {
            let [pin] = plan.pins() else { return Err(DlError::new("invalid_installation", "dictionary_pin_count")); };
            let mut bytes = Vec::new();
            match setup::stream_public_xet(url, pin.size, 0, stop, |chunk| {
                bytes.extend_from_slice(chunk);
                Ok(())
            }) {
                Ok(true) => return Ok(Box::new(std::io::Cursor::new(bytes)) as Box<dyn std::io::Read>),
                Ok(false) => {}
                Err(e) if e.code == "network" => checkpoint(stop)?,
                Err(e) => return Err(e),
            }
        }
        let network = |e: reqwest::Error| DlError::new("network", e.without_url().to_string());
        let response = reqwest::blocking::Client::builder()
            .https_only(true).no_proxy().redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(60)).build().map_err(network)?
            .get(url).send().map_err(network)?;
        if response.status() != reqwest::StatusCode::OK {
            return Err(DlError::new("http_status", response.status().to_string()));
        }
        Ok(Box::new(response) as Box<dyn std::io::Read>)
    })
}

fn install_with<R: std::io::Read>(
    data: &Path, models: &Path, plan: &TransferPlan, stop: &dyn Fn() -> bool, progress: &setup::ProgressCb,
    validate: impl Fn() -> Result<(), DlError>, seal: impl FnOnce() -> Result<(), DlError>,
    open: impl FnOnce(&str) -> Result<R, DlError>,
) -> Result<(), DlError> {
    let [pin] = plan.pins() else { return Err(DlError::new("invalid_installation", "dictionary_pin_count")); };
    let changed = || DlError::new("requirement_changed", "dictionary_target_changed");
    let root = || crate::model_storage::reading_root(data, models).map_err(|_| changed());
    let physical = root()?;
    let generation = setup::MoveWriter::stored_identity(&physical)?;
    let identity = || match setup::file_identity(data, models, pin.dest_rel) {
        Ok(identity) => Ok(Some(identity)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(DlError::from(e)),
    };
    let original = identity()?;
    let current = || {
        checkpoint(stop)?;
        if root()? != physical || setup::MoveWriter::stored_identity(&physical)? != generation {
            return Err(changed());
        }
        validate()
    };
    current()?;
    if plan.intact(stop)? {
        current()?;
        if identity()? != original { return Err(changed()); }
        return seal();
    }
    let target = setup::MoveWriter::generation_source(data, &physical, pin.dest_rel)?;
    let part_rel = format!("{}.part", pin.dest_rel);
    let part = setup::MoveWriter::generation_source(data, &physical, &part_rel)?;
    let publish = || setup::fetch_plan(plan, stop, progress, || {
        current()?;
        if identity()? != original { return Err(changed()); }
        Ok((None, ()))
    }, || { current()?; seal() }, |_| ());
    if part.try_exists()? {
        let meta = std::fs::symlink_metadata(&part)?;
        if !meta.is_file() || meta.len() != pin.size || setup::sha256_file(&part, stop)?.as_deref() != Some(pin.sha256) {
            checkpoint(stop)?;
            return Err(DlError::new("busy", "dictionary_partial_download"));
        }
        current()?;
        return publish();
    }
    // Supply only a verified, complete part to the reserved transaction. The
    // ordinary range transport allows mirrors and credentials, unlike consent.
    let mut stage = tempfile::NamedTempFile::new_in(&physical)?;
    let streamed = (|| {
        let response = open(pin.url)?;
        receive(response, stage.as_file_mut(), pin, stop, progress)?;
        current()?;
        if identity()? != original { return Err(changed()); }
        std::fs::create_dir_all(target.parent().ok_or_else(changed)?)?;
        if setup::MoveWriter::generation_source(data, &physical, pin.dest_rel)? != target { return Err(changed()); }
        Ok::<_, DlError>(())
    })();
    if let Err(error) = streamed {
        stage.close().map_err(|e| DlError::new("cleanup_failed", e.to_string()))?;
        return Err(error);
    }
    match stage.persist_noclobber(&part) {
        Ok(file) => drop(file),
        Err(error) => {
            error.file.close().map_err(|e| DlError::new("cleanup_failed", e.to_string()))?;
            return Err(error.error.into());
        }
    };
    let staged = setup::file_identity(data, &physical, &part_rel)?;
    let result = current().and_then(|_| publish());
    if part.try_exists()? {
        if root()? != physical || setup::MoveWriter::stored_identity(&physical)? != generation
            || setup::file_identity(data, &physical, &part_rel)? != staged {
            return Err(DlError::new("cleanup_failed", "dictionary_part_changed"));
        }
        std::fs::remove_file(&part).map_err(|e| DlError::new("cleanup_failed", e.to_string()))?;
    }
    result
}
