use super::*;

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DramaState {
    Missing,
    Confirmed,
    Outdated,
    Incompatible,
    Busy,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DramaRuntime {
    #[serde(skip)]
    verified: Option<FileSpec>,
    pub state: DramaState,
    pub current_version: Option<&'static str>,
    pub expected_version: Option<&'static str>,
    pub reason: Option<&'static str>,
    pub can_repair: Option<bool>,
    pub repair_id: Option<&'static str>,
    pub ru_ipa: bool,
    pub zh_pinyin: bool,
}

impl DramaRuntime {
    pub fn verified_pin(&self) -> Option<&FileSpec> {
        self.verified.as_ref()
    }

    pub(crate) fn is_pin(&self) -> bool {
        self.verified.is_some()
    }

    fn from_verification(result: Result<(), DlError>) -> Self {
        let (state, reason) = match result {
            Ok(()) => (DramaState::Outdated, "drama_runtime_unverified"),
            Err(e) if e.code == "busy" => (DramaState::Busy, e.code),
            Err(e) if e.code == "missing" => (DramaState::Missing, e.code),
            Err(e) => (DramaState::Incompatible, e.code),
        };
        let verified = (state == DramaState::Outdated).then_some(platform::DRAMA_ENGINE);
        Self {
            state,
            current_version: verified.as_ref().map(|_| "0.1.3"),
            verified,
            expected_version: None,
            reason: Some(reason),
            can_repair: None,
            repair_id: None,
            ru_ipa: false,
            zh_pinyin: false,
        }
    }
}

pub(super) fn inspect(roots: &Roots, f: &FileSpec) -> DramaRuntime {
    use std::os::windows::fs::OpenOptionsExt;
    let verify = || -> Result<(), DlError> {
        let path = roots.checked(f.dest_rel)?;
        // DELETE access without delete-on-close probes sharing restrictions without renaming.
        if let Err(error) = File::options().access_mode(0x10000).open(&path) {
            if matches!(error.raw_os_error(), Some(32 | 33)) {
                return Err(DlError::new("busy", error.to_string()));
            }
            if error.kind() != std::io::ErrorKind::NotFound {
                return Err(error.into());
            }
        }
        drama_windows::verify(f, &path, &|| false, &|_| {})?;
        roots.checked(f.dest_rel)?;
        Ok(())
    };
    DramaRuntime::from_verification(verify())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn verified_image_identifies_plain_runtime_only() {
        let runtime = DramaRuntime::from_verification(Ok(()));
        let pin = runtime.verified_pin().unwrap();
        assert_eq!(pin.dest_rel, "models/drama-engine/drama_engine.dll");
        assert_eq!(pin.size, 32_075_264);
        assert_eq!(pin.sha256, "677133f63605d72e3eceb148eb1fd3eee72f0aae02b65750da59bf60d041793f");
        assert_eq!(pin.url, "https://github.com/timoncool/drama-rs/releases/download/engine-0.1.3/drama_engine.dll");
        assert_eq!(runtime.current_version, Some("0.1.3"));
        assert_eq!(runtime.state, DramaState::Outdated);
        assert_eq!((runtime.expected_version, runtime.can_repair, runtime.repair_id), (None, None, None));
        assert!(!runtime.ru_ipa && !runtime.zh_pinyin);
        assert!(!serde_json::to_string(&runtime).unwrap().contains("drama_engine.dll"));
    }

    #[test]
    fn staged_substitution_rolls_back_the_library_and_receipt() {
        let tmp = tempfile::tempdir().unwrap();
        let roots = Roots::new(tmp.path(), &tmp.path().join("models"));
        let pin = platform::DRAMA_ENGINE;
        let dll = roots.target(pin.dest_rel);
        fs::create_dir_all(dll.parent().unwrap()).unwrap();
        fs::write(&dll, b"old").unwrap();
        fs::write(roots.record(&pin), b"old record").unwrap();
        let mut tx = transaction::Transaction::begin(&roots.data, &roots.models).unwrap();
        let stage = tx.stage_path(&dll).unwrap();
        fs::write(&stage, b"new").unwrap();
        tx.replace(&dll, &stage).unwrap();
        installation::save_program(&mut tx, &roots, &pin).unwrap();
        fs::write(&stage, b"bad").unwrap();
        assert!(tx.commit(&|| false, || panic!("substituted stage")).is_err());
        let reopened = transaction::Transaction::begin(&roots.data, &roots.models).unwrap();
        assert_eq!(fs::read(dll).unwrap(), b"old");
        assert_eq!(fs::read(roots.record(&pin)).unwrap(), b"old record");
        drop(reopened);
    }

    #[test]
    fn busy_external_dll_survives_import_and_reopen() {
        use std::os::windows::fs::OpenOptionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let roots = Roots::new(tmp.path(), &tmp.path().join("external"));
        let pin = platform::DRAMA_ENGINE;
        let dll = roots.target(pin.dest_rel);
        let source = tmp.path().join("neighbor");
        let candidate = source.join("drama-engine/drama_engine.dll");
        fs::create_dir_all(candidate.parent().unwrap()).unwrap();
        File::create(&candidate).unwrap().set_len(pin.size).unwrap();
        fs::create_dir_all(dll.parent().unwrap()).unwrap();
        fs::write(&dll, b"previous").unwrap();
        let all = [manifest().into_iter().find(|c| c.id == "drama3").unwrap()];
        let status = || status_in(&roots, &all[0], None).drama_runtime.unwrap().state;
        let guard = File::options().read(true).share_mode(1).open(&dll).unwrap();
        assert_eq!(status(), DramaState::Busy);
        let report = import_from_dir_in(&roots, &all, &source, Some("drama3"), true, false);
        assert!(!report.errors.is_empty());
        assert_eq!(report.files, 0);
        drop(guard);
        assert_eq!(status(), DramaState::Incompatible);
        assert!(import_from_neighbors_in(&roots, &all, &[("neighbor".into(), source)], false).is_empty());
        assert_eq!(fs::read(&dll).unwrap(), b"previous");
        assert!(!roots.models.join("drama3").exists());
    }

    #[test]
    fn receipt_cannot_hide_same_size_substitution() {
        let tmp = tempfile::tempdir().unwrap();
        let roots = Roots::new(tmp.path(), &tmp.path().join("models"));
        let pin = platform::DRAMA_ENGINE;
        let dll = roots.target(pin.dest_rel);
        fs::create_dir_all(dll.parent().unwrap()).unwrap();
        File::create(&dll).unwrap().set_len(pin.size).unwrap();
        write_record(tmp.path(), &pin, &[dll]).unwrap();
        assert!(!file_installed_in(&roots, &pin));
        let runtime = inspect(&roots, &pin);
        assert_eq!(runtime.state, DramaState::Incompatible);
        assert_eq!(runtime.reason, Some("hash_mismatch"));
        assert!(runtime.verified_pin().is_none());
        assert_eq!(runtime.current_version, None);
    }
}
