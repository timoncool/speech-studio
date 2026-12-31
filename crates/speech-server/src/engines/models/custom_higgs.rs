use super::{resolve_tts, selection_writes, try_load_selection, write_selection};
use serde_json::Value;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Error, ErrorKind, Read};
use std::path::{Path, PathBuf};

const SIDECARS: [&str; 5] = [
    "config.json",
    "tokenizer.json",
    "tokenizer_config.json",
    "higgs_audio_v2_tokenizer_config.json",
    "chat_template.jinja",
];
const JSON_LIMIT: u64 = 64 << 20;

pub(super) fn local(value: &str) -> bool {
    if !Path::new(value).is_absolute()
        || value.contains('\0')
        || value.starts_with('\\')
        || value.starts_with("//")
        || value.starts_with("/\\")
    {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if !matches!(Path::new(value).components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
            || value[2..].contains(':')
        {
            return false;
        }
    }
    true
}

fn missing(path: &str) -> String {
    t!("render-higgs-model-custom-missing", path = path.to_owned())
}

fn invalid() -> Error {
    Error::new(ErrorKind::InvalidInput, "invalid or changed Higgs v3 directory")
}

fn chosen(selection: &Value) -> io::Result<Option<&str>> {
    match selection.get("higgs_model") {
        None => Ok(None),
        Some(Value::String(s)) if s == "none" => Ok(None),
        Some(Value::String(s)) if local(s) => Ok(Some(s)),
        _ => Err(invalid()),
    }
}

fn compatible(config: &Value) -> bool {
    let higgs = |s: &str| {
        let name = s.to_ascii_lowercase().replace(['-', '_'], "");
        matches!(name.as_str(), "higgsaudiov3" | "higgsaudiov3model" | "higgsaudiov3forconditionalgeneration" | "higgsaudiov3forcausallm")
    };
    let model = config.get("model_type");
    let architectures = config.get("architectures");
    (model.is_some() || architectures.is_some())
        && model.is_none_or(|v| v.as_str().is_some_and(higgs))
        && architectures.is_none_or(|v| v.as_array().is_some_and(|a| {
            !a.is_empty() && a.iter().all(|v| v.as_str().is_some_and(higgs))
        }))
}

fn names(dir: &Path) -> io::Result<Vec<String>> {
    let mut weights = None;
    let mut extras = Vec::new();
    for entry in fs::read_dir(dir)? {
        let name = entry?.file_name();
        if Path::new(&name).extension().and_then(|ext| ext.to_str()).is_some_and(|ext| ext.eq_ignore_ascii_case("gguf")) {
            if weights.replace(name.into_string().map_err(|_| invalid())?).is_some() {
                return Err(invalid());
            }
        } else if let Some(name) = name.to_str() {
            if SIDECARS.contains(&name) {
                extras.push(name.to_owned());
            } else if SIDECARS.iter().any(|s| s.eq_ignore_ascii_case(name)) {
                return Err(invalid());
            }
        }
    }
    extras.sort();
    if !SIDECARS[..2].iter().all(|s| extras.iter().any(|n| n == s)) {
        return Err(invalid());
    }
    extras.insert(0, weights.ok_or_else(invalid)?);
    Ok(extras)
}

struct Snapshot {
    dir: PathBuf,
    names: Vec<String>,
    files: Vec<(File, fs::Metadata)>,
    #[cfg(windows)]
    _directory: File,
}

impl Snapshot {
    fn open(value: &str) -> io::Result<Self> {
        if !local(value) {
            return Err(invalid());
        }
        let dir = fs::canonicalize(value)?;
        #[cfg(windows)]
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        #[cfg(windows)]
        let directory = {
            use std::path::{Component, Prefix};
            if !matches!(dir.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::VerbatimDisk(_) | Prefix::Disk(_))) {
                return Err(invalid());
            }
            // FILE_FLAG_BACKUP_SEMANTICS; keep the directory from being renamed during capture.
            OpenOptions::new().read(true).share_mode(3).custom_flags(0x02000000).open(&dir)?
        };
        let names = names(&dir)?;
        let mut files = Vec::new();
        for name in &names {
            let path = dir.join(name);
            if !fs::symlink_metadata(&path)?.is_file() {
                return Err(invalid());
            }
            let mut options = OpenOptions::new();
            #[cfg(windows)]
            // FILE_SHARE_READ only, FILE_FLAG_OPEN_REPARSE_POINT: no writes, swaps or link traversal.
            options.share_mode(1).custom_flags(0x00200000);
            #[cfg(unix)]
            options.custom_flags(libc::O_NOFOLLOW);
            let file = options.read(true).open(path)?;
            let meta = file.metadata()?;
            #[cfg(windows)]
            if meta.file_attributes() & 0x400 != 0 {
                return Err(invalid());
            }
            if !meta.is_file() || meta.len() == 0 || (name.ends_with(".json") && meta.len() > JSON_LIMIT) {
                return Err(invalid());
            }
            files.push((file, meta));
        }
        Ok(Self {
            dir, names, files,
            #[cfg(windows)]
            _directory: directory,
        })
    }

    fn verify(&self, value: &str) -> io::Result<()> {
        if fs::canonicalize(value)? != self.dir || names(&self.dir)? != self.names {
            return Err(invalid());
        }
        for (name, (_, before)) in self.names.iter().zip(&self.files) {
            let after = fs::symlink_metadata(self.dir.join(name))?;
            if !after.is_file() || before.len() != after.len() || before.modified()? != after.modified()? {
                return Err(invalid());
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let stamp = |m: &fs::Metadata| (m.dev(), m.ino(), m.ctime(), m.ctime_nsec());
                if stamp(before) != stamp(&after) {
                    return Err(invalid());
                }
            }
        }
        Ok(())
    }

    fn inspect(&mut self, full: bool) -> io::Result<blake3::Hash> {
        let mut hash = blake3::Hasher::new();
        let mut buffer = vec![0; 256 * 1024];
        for (name, (file, meta)) in self.names.iter().zip(&mut self.files) {
            hash.update(&(name.len() as u64).to_le_bytes());
            hash.update(name.as_bytes());
            hash.update(&meta.len().to_le_bytes());
            if name.ends_with(".json") {
                let mut bytes = Vec::new();
                file.take(JSON_LIMIT + 1).read_to_end(&mut bytes)?;
                if bytes.len() as u64 != meta.len() {
                    return Err(invalid());
                }
                let json: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
                if !json.is_object() || (name == "config.json" && !compatible(&json)) {
                    return Err(invalid());
                }
                hash.update(&bytes);
            } else {
                let mut total = 0;
                if name != "chat_template.jinja" {
                    let mut magic = [0; 4];
                    file.read_exact(&mut magic)?;
                    if &magic != b"GGUF" {
                        return Err(invalid());
                    }
                    hash.update(&magic);
                    total = 4;
                }
                if full {
                    loop {
                        let n = file.read(&mut buffer)?;
                        if n == 0 {
                            break;
                        }
                        total += n as u64;
                        hash.update(&buffer[..n]);
                    }
                    if total != meta.len() {
                        return Err(invalid());
                    }
                }
            }
        }
        Ok(hash.finalize())
    }
}

pub fn higgs_source(mroot: &Path) -> Result<(PathBuf, String), String> {
    let selection = try_load_selection(mroot).map_err(|_| missing("active.json"))?;
    let Some(value) = chosen(&selection).map_err(|_| missing("active.json"))? else {
        let (dir, quant) = resolve_tts(mroot, &selection);
        return Ok((dir.join(format!("{quant}.gguf")), quant));
    };
    let mut snapshot = Snapshot::open(value).map_err(|_| missing(value))?;
    let digest = snapshot.inspect(true).map_err(|_| missing(value))?;
    snapshot.verify(value).map_err(|_| missing(value))?;
    let current = try_load_selection(mroot).map_err(|_| missing("active.json"))?;
    if current.get("higgs_model") != selection.get("higgs_model") {
        return Err(t!("render-model-changed"));
    }
    Ok((Path::new(value).join(&snapshot.names[0]), format!("custom-{digest}")))
}

pub(crate) fn status(selection: &Value) -> Option<String> {
    match chosen(selection) {
        Ok(None) => None,
        Err(_) => Some(missing("active.json")),
        Ok(Some(value)) => Snapshot::open(value)
            .and_then(|mut snapshot| {
                snapshot.inspect(false)?;
                snapshot.verify(value)
            })
            .err()
            .map(|_| missing(value)),
    }
}

pub(crate) fn select(root: &Path, key: &str, value: &str, busy: impl Fn() -> bool) -> io::Result<()> {
    select_on(root, key, value, busy, ["cpu", "cuda", "vulkan", "metal"])
}

fn select_on(root: &Path, key: &str, value: &str, busy: impl Fn() -> bool, lanes: [&str; 4]) -> io::Result<()> {
    if !matches!(key, "tts" | "higgs_model") || !super::is_selection_value(key, value) {
        return Err(invalid());
    }
    if busy() {
        return Err(ErrorKind::WouldBlock.into());
    }
    let before = try_load_selection(root)?;
    let snapshot = if key == "higgs_model" && value != "none" {
        let mut snapshot = Snapshot::open(value).map_err(|_| invalid())?;
        snapshot.inspect(true).map_err(|_| invalid())?;
        Some(snapshot)
    } else {
        None
    };
    let _held = selection_writes();
    if busy() {
        return Err(ErrorKind::WouldBlock.into());
    }
    // Live requests can hold the audio server outside the job queue. Never wait for
    // a device while holding selection_writes: loading a model takes both locks.
    let _gates = lanes
        .into_iter()
        .map(crate::engines::acpp::try_one_at_a_time)
        .collect::<Option<Vec<_>>>()
        .ok_or(ErrorKind::WouldBlock)?;
    let mut selection = try_load_selection(root)?;
    if selection.get("higgs_model") != before.get("higgs_model") || selection.get("tts") != before.get("tts") {
        return Err(ErrorKind::WouldBlock.into());
    }
    if let Some(snapshot) = snapshot.as_ref() {
        snapshot.verify(value).map_err(|_| invalid())?;
    }
    let slots = selection.as_object_mut().ok_or_else(invalid)?;
    slots.remove("higgs_model_error");
    if key == "higgs_model" && value == "none" {
        slots.remove(key);
    } else {
        slots.insert(key.into(), value.into());
    }
    write_selection(root, &selection)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::profiles::packages::AUDIO_FIXTURE_LOCK;
    use std::io::Write;

    // Real mutexes, private names: unrelated streaming tests can hold the process-wide CPU lane.
    const LANES: [&str; 4] = ["custom-cpu", "custom-cuda", "custom-vulkan", "custom-metal"];
    fn select(root: &Path, key: &str, value: &str, busy: impl Fn() -> bool) -> io::Result<()> {
        select_on(root, key, value, busy, LANES)
    }

    fn fixture() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, data) in [
            ("voice.GgUf", "GGUFa"),
            ("config.json", r#"{"model_type":"higgs_audio_v3","id":"a"}"#),
            ("tokenizer.json", r#"{"id":"a"}"#),
            ("tokenizer_config.json", r#"{"id":"a"}"#),
            ("higgs_audio_v2_tokenizer_config.json", r#"{"id":"a"}"#),
            ("chat_template.jinja", "a"),
        ] {
            fs::write(dir.path().join(name), data).unwrap();
        }
        dir
    }

    #[test]
    fn content_not_metadata_or_location_identifies_every_file() {
        let _fixture = AUDIO_FIXTURE_LOCK.blocking_lock();
        let root = tempfile::tempdir().unwrap();
        let dir = fixture();
        let other = fixture();
        let select_dir = |dir: &Path| select(root.path(), "higgs_model", dir.to_str().unwrap(), || false).unwrap();
        select_dir(dir.path());
        let source = || higgs_source(root.path()).unwrap();
        let (path, first) = source();
        assert_eq!(path, dir.path().join("voice.GgUf"));
        assert!(first.starts_with("custom-"));
        for name in names(dir.path()).unwrap() {
            let path = dir.path().join(&name);
            let original = fs::read(&path).unwrap();
            let time = path.metadata().unwrap().modified().unwrap();
            let mut changed = original.clone();
            let index = changed.iter().rposition(|&b| b == b'a').unwrap();
            changed[index] = b'b';
            let overwrite = |data: &[u8]| {
                let mut file = OpenOptions::new().write(true).open(&path).unwrap();
                file.write_all(data).unwrap();
                file.set_modified(time).unwrap();
                drop(file);
                assert_eq!(path.metadata().unwrap().modified().unwrap(), time);
            };
            overwrite(&changed);
            assert_ne!(source().1, first, "{name}");
            overwrite(&original);
            assert_eq!(source().1, first, "{name}");
        }
        select_dir(other.path());
        assert_eq!(source().1, first);
        fs::rename(other.path().join("voice.GgUf"), other.path().join("new.gguf")).unwrap();
        assert_ne!(source().1, first);
        select_dir(dir.path());
        assert_eq!(source().1, first);
        let optional = dir.path().join("chat_template.jinja");
        fs::remove_file(&optional).unwrap();
        assert_ne!(source().1, first);
        fs::write(optional, "a").unwrap();
        assert_eq!(source().1, first);
    }

    #[test]
    fn rejects_bad_candidates_before_persisting() {
        let _fixture = AUDIO_FIXTURE_LOCK.blocking_lock();
        let root = tempfile::tempdir().unwrap();
        let dir = fixture();
        let attempt = || select(root.path(), "higgs_model", dir.path().to_str().unwrap(), || false);
        for (name, data) in [
            ("extra.gguf", "GGUF"),
            ("voice.GgUf", ""),
            ("voice.GgUf", "wrong"),
            ("config.json", "{}"),
            ("config.json", r#"{"model_type":"llama"}"#),
            ("config.json", r#"{"model_type":"higgs_audio_v2"}"#),
            ("tokenizer.json", "[]"),
            ("tokenizer_config.json", "{"),
        ] {
            let path = dir.path().join(name);
            let old = path.exists().then(|| fs::read(&path).unwrap());
            fs::write(&path, data).unwrap();
            assert!(attempt().is_err(), "{name}");
            match old {
                Some(bytes) => fs::write(path, bytes).unwrap(),
                None => fs::remove_file(path).unwrap(),
            }
        }
        File::create(dir.path().join("tokenizer.json")).unwrap().set_len(JSON_LIMIT + 1).unwrap();
        assert!(attempt().is_err());
        assert!(!root.path().join("active.json").exists());
    }

    #[test]
    fn disappearance_and_explicit_reset_preserve_quant() {
        let _fixture = AUDIO_FIXTURE_LOCK.blocking_lock();
        let root = tempfile::tempdir().unwrap();
        let dir = fixture();
        let value = dir.path().to_str().unwrap();
        let root = root.path();
        select(root, "tts", "q6_k", || false).unwrap();
        select(root, "higgs_model", value, || false).unwrap();
        assert!(status(&try_load_selection(root).unwrap()).is_none());
        fs::remove_file(dir.path().join("config.json")).unwrap();
        let saved = try_load_selection(root).unwrap();
        assert_eq!(saved["higgs_model"], value);
        assert!(status(&saved).is_some());
        assert!(higgs_source(root).is_err());
        select(root, "higgs_model", "none", || false).unwrap();
        let reset = try_load_selection(root).unwrap();
        assert_eq!(reset["tts"], "q6_k");
        assert!(status(&reset).is_none());
        assert!(dir.path().join("voice.GgUf").exists());
    }

    #[test]
    fn busy_changed_snapshot_and_write_failure_leave_selection_intact() {
        let _fixture = AUDIO_FIXTURE_LOCK.blocking_lock();
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let dir = fixture();
        let value = dir.path().to_str().unwrap();
        select(root, "tts", "q8_0", || false).unwrap();
        let before = try_load_selection(root).unwrap();
        let checked = std::cell::Cell::new(false);
        for lane in LANES {
            let _occupied = crate::engines::acpp::one_at_a_time(lane);
            assert_eq!(select(root, "higgs_model", value, || false).unwrap_err().kind(), ErrorKind::WouldBlock);
            assert_eq!(try_load_selection(root).unwrap(), before);
        }
        assert_eq!(select(root, "higgs_model", value, || checked.replace(true)).unwrap_err().kind(), ErrorKind::WouldBlock);
        checked.set(false);
        assert!(select(root, "higgs_model", value, || {
            if checked.replace(true) {
                fs::write(dir.path().join("second.gguf"), "GGUF").unwrap();
            }
            false
        }).is_err());
        fs::remove_file(dir.path().join("second.gguf")).unwrap();
        fs::create_dir(root.join("active.json.tmp")).unwrap();
        assert!(select(root, "higgs_model", value, || false).is_err());
        assert_eq!(try_load_selection(root).unwrap(), before);
    }
}
