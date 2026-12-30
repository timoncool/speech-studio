//! Keep the verified package alive for the lifetime of the server session.
//! Only the files actually opened by the native loader are exposed.
use super::{JobSnapshot, Lease, ModelEntry, Server};
use anyhow::{ensure, Context, Result};
use std::{fs, io::{self, Read, Write}, path::Path, sync::Arc};

const BASE: &[&str] = &[
    "mat-tts-v3/config.json",
    "mat-tts-v3/weights/int8.safetensors",
    "mat-tts-v3/weights/vocos_ru.safetensors",
    "mat-tts-v3/weights/voice_prior_gmm.npz",
    "ruaccent2/homograph_small/ctx_multi.onnx",
    "ruaccent2/homograph_small/cands.json",
    "ruaccent2/homograph_small/tokenizer/tokenizer.json",
    "ruaccent2/homograph_small/variants.json",
    "ruaccent2/homograph_small/var_table.npy",
    "ruaccent2/stress_small/model.onnx",
];
const CAM: &str = "mat-tts-v3-campplus/voxceleb_CAM++_LM.onnx";

fn native_path(rel: &str) -> String {
    if let Some(sub) = rel.strip_prefix("ruaccent2/") {
        format!("ruaccent/{sub}")
    } else {
        rel.split_once('/').unwrap().1.to_owned()
    }
}

fn stage(
    src: &Path,
    dest: &Path,
    bytes: u64,
    hash: &str,
    stop: &dyn Fn() -> bool,
) -> io::Result<()> {
    if stop() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let meta = src.symlink_metadata()?;
    if !meta.is_file() || meta.len() != bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            src.display().to_string(),
        ));
    }
    fs::create_dir_all(dest.parent().unwrap())?;
    // A hard link would let an in-place repair mutate an already accepted view.
    let mut source = fs::File::open(src)?;
    let mut target = fs::File::create_new(dest)?;
    let mut buffer = vec![0; 256 * 1024];
    let mut remaining = bytes;
    while remaining > 0 {
        if stop() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let count = remaining.min(buffer.len() as u64) as usize;
        source.read_exact(&mut buffer[..count])?;
        target.write_all(&buffer[..count])?;
        remaining -= count as u64;
    }
    drop(target);
    let actual = speech_setup::sha256_file(dest, stop)?.ok_or(io::ErrorKind::Interrupted)?;
    if actual != hash {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Mat-TTS SHA256: {}", src.display()),
        ));
    }
    Ok(())
}

const MAT: &str = "mat-tts-v3";
const STRESS: &str = "ruaccent2-small";
const SPEAKER: &str = "mat-tts-v3-campplus";

pub(crate) struct Package {
    root: std::path::PathBuf,
    view: tempfile::TempDir,
    leases: Vec<(&'static str, Arc<Lease>)>,
    pins: Vec<speech_setup::FileSpec>,
}

impl Package {
    fn confirm(&self, stop: &dyn Fn() -> bool) -> Result<()> {
        // An old job may first acquire its leases after a switch has already committed.
        let current = crate::model_storage::sessions(&self.root).pin()?;
        for (unit, lease) in &self.leases {
            ensure!(!stop(), "cancelled");
            let selected = current.acquire(unit).with_context(|| format!("verify {unit}"))?;
            lease.confirm(selected.generation(), true)?;
        }
        ensure!(!stop(), "cancelled");
        Ok(())
    }

    pub(crate) fn load(
        self,
        revision: &str,
        stop: &dyn Fn() -> bool,
        start: impl FnOnce(ModelEntry) -> Result<Server>,
    ) -> Result<Session> {
        ensure!(!stop(), "cancelled");
        let entry = ModelEntry::mat_tts_v3(MAT, self.view.path(), revision)?;
        let server = start(entry)?;
        let directory = self.view.path().canonicalize()?;
        ensure!(directory.parent() == Some(self.root.canonicalize()?.as_path()), "unsafe_generation");
        for spec in &self.pins {
            let rel = spec.dest_rel.strip_prefix("models/").context("invalid Mat-TTS pin")?;
            let path = directory.join(native_path(rel));
            let meta = path.symlink_metadata()?;
            ensure!(meta.is_file() && meta.len() == spec.size && path.canonicalize()? == path,
                "unsafe Mat-TTS member: {rel}");
            let actual = speech_setup::sha256_file(&path, stop)?.context("cancelled")?;
            ensure!(actual == spec.sha256, "Mat-TTS SHA256: {rel}");
        }
        self.confirm(stop)?;
        Ok(Session { server, _package: self })
    }
}

// Field order keeps the files and leases alive until the server has stopped.
pub(crate) struct Session {
    server: Server,
    _package: Package,
}

impl Session {
    pub(crate) fn server(&self) -> &Server {
        &self.server
    }
}

pub(crate) fn prepare(
    root: &Path,
    job: &JobSnapshot,
    clone_voice: bool,
    openrail_accepted: bool,
    stop: &dyn Fn() -> bool,
) -> Result<Package> {
    ensure!(openrail_accepted, "Mat-TTS requires OpenRAIL acceptance");
    let manifest = speech_setup::manifest();
    assemble(root, job, clone_voice, stop, |rel| {
        manifest.iter().flat_map(|c| c.files.iter())
            .find(|f| f.dest_rel.strip_prefix("models/") == Some(rel))
            .cloned()
            .context("missing Mat-TTS FileSpec")
    })
}

fn assemble(
    root: &Path,
    job: &JobSnapshot,
    clone_voice: bool,
    stop: &dyn Fn() -> bool,
    pin: impl Fn(&str) -> Result<speech_setup::FileSpec>,
) -> Result<Package> {
    ensure!(!stop(), "cancelled");
    ensure!(job.belongs_to(root, &crate::app::models_root(root)), "generation_changed");
    let mut leases = Vec::new();
    for unit in [MAT, STRESS].into_iter().chain(clone_voice.then_some(SPEAKER)) {
        ensure!(!stop(), "cancelled");
        let lease = job.acquire(unit).with_context(|| match unit {
            SPEAKER => "Mat-TTS cloning requires verified CAM++",
            STRESS => "Mat-TTS requires RUAccent small",
            _ => "Mat-TTS requires INT8",
        })?;
        leases.push((unit, lease));
    }
    let view = tempfile::Builder::new().prefix(".mat3-").tempdir_in(root)?;
    let canonical = root.canonicalize()?;
    let mut pins = Vec::new();
    for rel in BASE.iter().copied().chain(clone_voice.then_some(CAM)) {
        let spec = pin(rel)?;
        let unit = if rel == CAM { SPEAKER } else if rel.starts_with("ruaccent2/") { STRESS } else { MAT };
        let (_, lease) = leases.iter().find(|(id, _)| *id == unit).context("missing lease")?;
        let src = lease.lookup(spec.dest_rel)?;
        let expected = canonical.join("models/.speech-generations")
            .join(lease.generation()).join(spec.dest_rel);
        ensure!(src.canonicalize()? == expected, "unsafe_generation");
        stage(&src, &view.path().join(native_path(rel)), spec.size, spec.sha256, stop)
            .with_context(|| format!("Mat-TTS {rel}"))?;
        pins.push(spec);
    }
    let package = Package { root: root.into(), view, leases, pins };
    package.confirm(stop)?;
    Ok(package)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "needs a CUDA audio.cpp binary, installed original weights and reference WAV"]
    fn mat3_host_real_split_install() -> Result<(), Box<dyn std::error::Error>> {
        use acpp_server::{
            AcppError, Backend, Flow, ModelEntry, Server, ServerConfig, SpeechRequest, VoiceRef,
        };
        use std::{env, sync::atomic::AtomicBool, time::Duration};
        let root = std::path::PathBuf::from(env::var("MAT_ROOT")?);
        let job = crate::model_storage::sessions(&root).pin()?;
        let package = prepare(&root, &job, true, env::var("MAT_OPENRAIL")? == "accepted", &|| false)?;
        let model = "mat-tts-v3";
        let revision = env::var("MAT_SERVER_GIT")?;
        let data = tempfile::tempdir()?;
        let cfg = |entry: ModelEntry| -> Result<ServerConfig> { Ok(ServerConfig {
            exe: env::var("MAT_EXE")?.into(),
            models: vec![entry],
            backend: Backend::Cuda,
            device: 0,
            threads: 12,
            data_dir: data.path().to_owned(),
            log: false,
        }) };
        let timeout = Duration::from_secs(90);
        let stop = AtomicBool::new(false);
        let session = package.load(&revision, &|| false, |entry| {
            Ok(Server::start(&cfg(entry)?, timeout, &|_| {})?)
        })?;
        let server = session.server();
        let text = "На воротах висел замок. За рекой начинался лес.";
        let plain = SpeechRequest::mat_tts_v3(model, text, 42, None, timeout)?;
        let mut chunks = 0;
        let cancelled = server.speech_stream(&plain, &stop, &mut |_| {
            chunks += 1;
            Flow::Stop
        });
        assert_eq!(chunks, 1);
        assert!(matches!(cancelled, Err(AcppError::Cancelled)));
        let original = server.speech(&plain, &stop)?;
        let voice = VoiceRef::Wav(fs::read(env::var("MAT_WAV")?)?);
        let cloned = server.speech(
            &SpeechRequest::mat_tts_v3(model, text, 42, Some(voice), timeout)?,
            &stop,
        )?;
        server.unload(&[model])?;
        let retry = server.speech(&plain, &stop)?;
        for audio in [&original, &cloned, &retry] {
            assert_eq!(audio.sample_rate, 24_000);
            assert!(audio.samples.iter().all(|sample| sample.is_finite()));
            assert!(audio.samples.iter().any(|sample| sample.abs() > 0.01));
        }
        assert_ne!(original.samples, cloned.samples);
        assert_eq!(original.samples.len(), retry.samples.len());
        Ok(())
    }
    #[test]
    fn mat3_format_selected_split_package() -> Result<()> {
        use crate::app::{component_sessions::{Action, Request}, Downloads};
        use crate::components::packages::Snapshot;
        use serde_json::{json, Value};

        const HASH: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let mut doc: Value = serde_json::from_str(include_str!(
            "../../../../../distribution/components-src/tts.json"
        ))?;
        doc.as_object_mut().unwrap().remove("bindings");
        doc.as_object_mut().unwrap().remove("proofs");
        for file in doc["files"].as_array_mut().unwrap() {
            let name = file["path"].as_str().unwrap();
            if !name.starts_with("mat-tts-v3") && !name.starts_with("ruaccent2/") {
                continue;
            }
            let path = root.join("models").join(name);
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(path, b"abc")?;
            file["bytes"] = json!(3);
            file["sha256"] = json!(HASH);
        }
        let snapshot = Snapshot::fixture(serde_json::from_value(doc.clone())?);
        let sessions = crate::model_storage::sessions(root);
        sessions.set_fixture(snapshot.clone());
        let downloads = Downloads::open(root);
        let install = |id: &str, variant: &str| -> Result<()> {
            let unit = doc["units"].as_array().unwrap().iter().find(|u| u["unit_id"] == id).unwrap();
            let plan = sessions.prepare(Request {
                unit_id: id.into(), variant: variant.into(), digest: snapshot.digest(),
                release_id: unit["releases"][0]["release_id"].as_str().unwrap().into(),
                action: Action::Update, offline: true,
            })?;
            assert!(plan.execute(&downloads)?.is_none());
            Ok(())
        };
        let manifest = speech_setup::manifest();
        let pin = |rel: &str| {
            let mut spec = manifest.iter().flat_map(|c| c.files.iter())
                .find(|f| f.dest_rel.strip_prefix("models/") == Some(rel)).unwrap().clone();
            spec.size = 3;
            spec.sha256 = HASH;
            Ok(spec)
        };
        install(MAT, "int8")?;
        assert!(assemble(root, &sessions.pin()?, false, &|| false, pin).is_err());
        install(STRESS, "small")?;
        let job = sessions.pin()?;
        assert!(prepare(root, &job, false, false, &|| false).err().unwrap().to_string().contains("OpenRAIL"));
        assert!(prepare(root, &job, false, true, &|| false).is_err());
        let accepted = assemble(root, &job, false, &|| false, pin)?;
        let view = accepted.view.path().to_owned();
        assert!(!view.join(native_path(CAM)).exists());
        assert!(assemble(root, &job, true, &|| false, pin).err().unwrap().to_string().contains("CAM++"));
        install(SPEAKER, "campplus")?;
        assert!(assemble(root, &job, true, &|| false, pin).is_err());
        let clone = assemble(root, &sessions.pin()?, true, &|| false, pin)?;
        assert_eq!(fs::read(clone.view.path().join(native_path(CAM)))?, b"abc");
        drop(clone);
        let source = job.acquire(MAT)?.lookup(pin(BASE[0])?.dest_rel)?;
        let replace = |rel: &str| {
            if rel == BASE[1] {
                fs::remove_file(&source)?;
                fs::write(&source, b"bad")?;
            }
            pin(rel)
        };
        assert!(assemble(root, &job, false, &|| false, replace).is_err());
        assert!(assemble(root, &job, false, &|| false, pin).is_err());
        fs::write(&source, b"abc")?;
        let calls = std::cell::Cell::new(0);
        assert!(assemble(root, &job, false, &|| {
            calls.set(calls.get() + 1);
            calls.get() > 6
        }, pin).is_err());
        for rel in BASE {
            assert_eq!(fs::read(view.join(native_path(rel)))?, b"abc");
        }
        assert_eq!(fs::read_dir(root)?.flatten().filter(|e| e.file_name().to_string_lossy().starts_with(".mat3-")).count(), 1);
        drop(accepted);
        assert!(!view.exists());
        Ok(())
    }

    #[test]
    fn mat3_format_native_layout_and_pins() {
        let manifest = speech_setup::manifest();
        for rel in BASE.iter().copied().chain([CAM]) {
            let pins = manifest
                .iter()
                .flat_map(|c| c.files.iter())
                .filter(|f| f.dest_rel.strip_prefix("models/") == Some(rel))
                .collect::<Vec<_>>();
            assert_eq!(pins.len(), 1, "{rel}");
            assert!(pins[0].size > 0 && pins[0].sha256.len() == 64);
        }
        assert_eq!(native_path(CAM), "voxceleb_CAM++_LM.onnx");
        assert_eq!(native_path(BASE[9]), "ruaccent/stress_small/model.onnx");
        assert_eq!(native_path(BASE[1]), "weights/int8.safetensors");
    }

    #[test]
    fn mat3_format_rejects_missing_corrupt_and_cancelled() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let job = crate::model_storage::sessions(dir).pin().unwrap();
        assert!(prepare(dir, &job, false, true, &|| false).is_err());
        assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
        let src = dir.join("source");
        fs::write(&src, b"abc").unwrap();
        let dst = dir.join("dest");
        assert_eq!(
            stage(&src, &dst, 3, "bad", &|| true).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
        assert_eq!(
            stage(&src, &dst, 4, "bad", &|| false).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            stage(&src, &dst, 3, "bad", &|| false).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}
