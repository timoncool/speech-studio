//! Keep the verified package alive for the lifetime of the server session.
//! Only the files actually opened by the native loader are exposed.
use super::{JobSnapshot, Lease, ModelEntry, Server};
use super::{Build, Flow, SpeechRequest, VoiceRef};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
pub(crate) use speech_engines::catalog::MAT3 as MAT;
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

pub(crate) type Options = std::collections::BTreeMap<String, String>;

pub(crate) fn validate(options: &Options) -> Result<(), String> {
    for (key, value) in options {
        let valid = match key.as_str() {
            "gender" => matches!(value.as_str(), "any" | "male" | "female"),
            "emotion" => matches!(value.as_str(), "neutral" | "happy" | "angry" | "sad" | "surprised" | "fear" | "ironic" | "disgust"),
            "style" => matches!(value.as_str(), "normal" | "whisper" | "shout" | "cheerful" | "calm" | "tense" | "sarcastic" | "tender"),
            "ref_mode" => matches!(value.as_str(), "auto" | "speaker_only" | "always_ref"),
            "prev_text" => true,
            _ => false,
        };
        if !valid { return Err(format!("invalid Mat-TTS option {key}")); }
    }
    Ok(())
}

fn request(text: &str, lang: &str, seed: u64, wav: Option<&Path>, options: &Options) -> Result<SpeechRequest, String> {
    if !crate::engines::stress::is_russian(text, if lang.is_empty() { "auto" } else { lang }) {
        return Err("unsupported_language".into());
    }
    validate(options)?;
    let voice = wav.map(|path| fs::read(path).map(VoiceRef::Wav)).transpose().map_err(|e| e.to_string())?;
    let mut request = SpeechRequest::mat_tts_v3(MAT, text, seed, voice, Duration::from_secs(90))
        .map_err(|e| e.to_string())?;
    for (name, value) in options {
        request.options.insert(name.clone(), serde_json::Value::String(value.clone()));
    }
    Ok(request)
}

fn revision(build: Build) -> Result<&'static str, String> {
    let asset = build.server().ok_or("missing_release")?;
    let git = asset.url.split_once("/download/server-").and_then(|(_, tail)| tail.split_once('/'))
        .map(|(git, _)| git).ok_or("missing Mat-TTS server revision")?;
    ModelEntry::mat_tts_v3(MAT, Path::new(MAT), git).map_err(|e| e.to_string())?;
    Ok(git)
}

pub(crate) fn verify_build(build: Build, entry: &ModelEntry, exe: &Path, health: &serde_json::Value,
    request: &[String]) -> Result<()> {
    let asset = build.server().context("missing_release")?;
    let git = revision(build).map_err(anyhow::Error::msg)?;
    let identify = |file: &Path| -> Result<_> {
        Ok((file.metadata()?.len(), speech_setup::sha256_file(file, &crate::jobs::cancelled)?.context("cancelled")?))
    };
    let (size, digest) = identify(exe)?;
    let folder = exe.parent().context("invalid server path")?;
    let mut hashes = Vec::new();
    for member in fs::read_dir(folder)? {
        let member = member?;
        let name = member.file_name().into_string().map_err(|_| anyhow::anyhow!("invalid server member"))?;
        if !name.starts_with("onnxruntime") && !name.starts_with("libonnxruntime") { continue; }
        ensure!(member.file_type()?.is_file(), "invalid Mat-TTS runtime: {name}");
        let (bytes, hash) = identify(&member.path())?;
        hashes.push((name, bytes, hash));
    }
    ensure!(!hashes.is_empty(), "missing Mat-TTS ONNX runtime");
    hashes.sort_by(|a, b| a.0.cmp(&b.0));
    let ort = hashes.iter().map(|(name, bytes, hash)| (name.as_str(), *bytes, hash.as_str())).collect::<Vec<_>>();
    let params = ["seed", "gender", "emotion", "style", "prev_text", "ref_mode"];
    ensure!(params.len() == request.len() && params.iter().all(|name| request.iter().any(|p| p == *name)),
        "invalid Mat-TTS request parameters");
    let observed = acpp_server::asset::MatServer {
        url: asset.url, archive: (asset.size, asset.sha256), build,
        os: std::env::consts::OS, arch: std::env::consts::ARCH, abi: "v1",
        program: (size, &digest), ort: &ort, git,
        version: health["version"].as_str().context("missing server version")?,
        family: &entry.family, task: &entry.task, mode: entry.mode, request_params: &params,
    };
    observed.verify_speech(entry, health)?;
    Ok(())
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Identity {
    pub repo: std::path::PathBuf,
    library: std::path::PathBuf,
    pub placement: super::VoicePlacement,
    pub tag: String,
    cam: bool,
}

impl Identity {
    pub(crate) fn capture(library: &Path) -> Result<Self, String> {
        crate::jobs::check_cancelled()?;
        if std::env::var_os("SPEECH_STUDIO_AUDIOCPP_SERVER").is_some() {
            return Err("Mat-TTS requires a verified server".into());
        }
        let repo = super::tts_host::service_profile(library)?.or_else(|| library.parent().map(Path::to_owned))
            .ok_or("invalid library")?;
        let settings = crate::engines::models::try_load_selection(library).map_err(|e| e.to_string())?;
        if settings.get("tts_backend").or_else(|| settings.get("local_backend"))
            .is_some_and(|v| !matches!(v.as_str(), Some("auto" | "cpu" | "gpu" | "cuda" | "vulkan")))
        {
            return Err("backend_unavailable".into());
        }
        let build = super::build_for(crate::engines::models::server_choice(library, "tts_backend"))?;
        let placement = super::VoicePlacement::capture(library, build, MAT, MAT)?;
        let git = revision(placement.build)?;
        if !settings.get("mat3_openrail").is_some_and(|v| v == "1") {
            return Err("Mat-TTS requires OpenRAIL acceptance".into());
        }
        let job = super::audio_snapshot(&repo)?;
        if !job.belongs_to(&repo, library) { return Err("generation_changed".into()); }
        let mut tag = format!("{MAT}:int8:{git}");
        for unit in [MAT, STRESS, super::server_unit(placement.build)] {
            let lease = job.acquire(unit).map_err(|e| format!("{unit}: {e:#}"))?;
            tag.push_str(&format!(":{}", lease.generation()));
        }
        let cam = super::selected(&job, SPEAKER)?;
        if let Some(lease) = &cam { tag.push_str(&format!(":{}", lease.generation())); }
        Ok(Self { repo, library: library.into(), placement, tag, cam: cam.is_some() })
    }

    pub(crate) fn verify(&self) -> Result<(), String> {
        if Self::capture(&self.library)? != *self { return Err("generation_changed".into()); }
        Ok(())
    }
}

pub(crate) struct Model {
    identity: Identity,
    session: Session,
    cancel: AtomicBool,
}

impl Model {
    pub(crate) fn load(identity: &Identity) -> Result<Self, String> {
        let root = &identity.repo;
        let build = identity.placement.build;
        let job = super::audio_snapshot(root)?;
        let stop = AtomicBool::new(false);
        let current = crate::jobs::current();
        let cancel = current.as_ref().and_then(|job| job.probe_stop()).unwrap_or(&stop);
        let stopped = || crate::jobs::cancelled() || cancel.load(Ordering::SeqCst);
        identity.verify()?;
        let settings = crate::engines::models::try_load_selection(&identity.library).map_err(|e| e.to_string())?;
        let accepted = settings.get("mat3_openrail").is_some_and(|v| v == "1");
        let package = prepare(root, &job, identity.cam, accepted, &stopped).map_err(|e| format!("{e:#}"))?;
        let _gate = super::one_at_a_time_or_cancel(super::backend_key(build.backend()), cancel)?;
        let session = package.load(revision(build)?, &stopped, |entry| {
            let config = super::config(root, vec![entry], build);
            super::launch_bound(root, config, build, MAT, &job, None, Some(&super::placement::Call::backend(cancel)))
                .map_err(anyhow::Error::msg)
        }).map_err(|e| format!("{e:#}"))?;
        let model = Self { identity: identity.clone(), session, cancel: AtomicBool::new(false) };
        model.check_server(cancel)?;
        Ok(model)
    }

    fn check_server(&self, cancel: &AtomicBool) -> Result<(), String> {
        let server = &self.session.server;
        let entry = server.config().models.iter().find(|m| m.id == MAT).ok_or("model_missing")?;
        let expected = ModelEntry::mat_tts_v3(MAT, self.session._package.view.path(), revision(self.identity.placement.build)?)
            .map_err(|e| e.to_string())?;
        if entry != &expected || server.speech_rate(MAT).map_err(|e| e.to_string())? != 24_000 {
            return Err("generation_changed".into());
        }
        crate::components::capabilities::check_mat3(server, &expected, self.identity.placement.build, cancel)
    }

    pub(crate) fn checked_tag(&self) -> Result<String, String> {
        self.identity.verify()?;
        self.session._package.confirm(&crate::jobs::cancelled).map_err(|e| format!("{e:#}"))?;
        super::instance_config(&self.session.server)?;
        Ok(self.identity.tag.clone())
    }

    pub(crate) fn cancel(&self) { self.cancel.store(true, Ordering::SeqCst); }

    pub(crate) fn speak(&self, text: &str, lang: &str, seed: u64, wav: Option<&Path>, options: &Options,
        mut emit: impl FnMut(&[f32])) -> Result<Vec<f32>, String> {
        self.cancel.store(false, Ordering::SeqCst);
        crate::jobs::check_cancelled()?;
        if wav.is_some() && !self.identity.cam { return Err("Mat-TTS cloning requires verified CAM++".into()); }
        let req = request(text, lang, seed, wav, options)?;
        let _gate = super::one_at_a_time_or_cancel(super::backend_key(self.identity.placement.build.backend()), &self.cancel)?;
        self.checked_tag()?;
        self.check_server(&self.cancel)?;
        let server = &self.session.server;
        super::speech_session(server, MAT)?;
        let mut samples = Vec::new();
        let result = server.speech_stream(&req, &self.cancel, &mut |chunk| {
            if self.cancel.load(Ordering::SeqCst) { return Flow::Stop; }
            samples.extend_from_slice(chunk);
            emit(chunk);
            if self.cancel.load(Ordering::SeqCst) { Flow::Stop } else { Flow::Continue }
        });
        if self.cancel.swap(false, Ordering::SeqCst) { return Err(crate::jobs::CANCELLED.into()); }
        let done = result.map_err(|e| super::localize(&e))?;
        if samples.is_empty() || samples.len() != done.samples || samples.iter().any(|sample| !sample.is_finite()) {
            return Err("invalid Mat-TTS stream".into());
        }
        self.checked_tag()?;
        Ok(samples)
    }
}

impl Drop for Model {
    fn drop(&mut self) {
        super::defer_unload_pinned(self.session.server.clone(), vec![MAT], self.session._package.clone());
    }
}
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

    pub(crate) fn load<S: Into<Arc<Server>>>(
        self,
        revision: &str,
        stop: &dyn Fn() -> bool,
        start: impl FnOnce(ModelEntry) -> Result<S>,
    ) -> Result<Session> {
        ensure!(!stop(), "cancelled");
        let entry = ModelEntry::mat_tts_v3(MAT, self.view.path(), revision)?;
        let server = start(entry)?.into();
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
        Ok(Session { server, _package: Arc::new(self) })
    }
}

// The host transfers a package pin to the deferred unload before dropping its session.
pub(crate) struct Session {
    server: Arc<Server>,
    _package: Arc<Package>,
}

#[cfg(test)]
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
    fn mat3_host_preview_two_scenes_and_retry() {
        let preview = request("З+амок.", "ru", 42, None, &Options::new()).unwrap();
        assert_eq!(preview.input, "З+амок.");
        let first = Options::from([("gender".into(), "female".into()), ("style".into(), "calm".into()),
            ("emotion".into(), "happy".into()), ("ref_mode".into(), "auto".into()),
            ("prev_text".into(), "Вчера.".into())]);
        let scene = request("Привет.", "ru", 1, None, &first).unwrap();
        assert_eq!(scene.options["prev_text"], "Вчера.");
        let second = request("Пока.", "ru", 2, None, &Options::new()).unwrap();
        assert_eq!(second.options.len(), 1);
        assert_eq!(second.options["seed"], 2);
        assert!(second.voice_ref.is_none());
        assert!(request("Hello", "en", 2, None, &first).is_err());
        assert!(request("Привет", "ru", 2, None, &Options::from([("style".into(), "happy".into())])).is_err());
        assert!(ModelEntry::mat_tts_v3(MAT, Path::new(MAT), "b257ecbf").is_err());
    }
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
        doc.as_object_mut().unwrap().remove("extensions");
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
