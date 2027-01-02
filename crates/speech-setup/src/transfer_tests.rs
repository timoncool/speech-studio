use super::*;
use sha2::{Digest, Sha256};
use std::cell::Cell;
use std::fs;

fn spec(dest_rel: &'static str, bytes: &[u8], extract: Extract) -> FileSpec {
    FileSpec {
        url: "https://example.invalid/unused",
        dest_rel,
        size: bytes.len() as u64,
        sha256: String::leak(Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()),
        extract,
    }
}

fn component(id: &'static str, files: Vec<FileSpec>, markers: &'static [Marker]) -> Component {
    Component {
        id, name: id.into(), purpose: String::new(), requirement: Requirement::Required,
        delivery: Delivery::Download, size: files.iter().map(|f| f.size).sum(),
        files: files.leak(), markers, external_url: None,
    }
}

fn write(path: &Path, data: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
}

fn cached(root: &Path, f: &FileSpec, data: &[u8]) {
    let part = part_path(root, f);
    write(&part, data);
    write(&done_manifest_path(&part), &0u64.to_le_bytes());
}

fn tar(entries: &[(&str, &[u8], Option<&str>)]) -> Vec<u8> {
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
    for &(path, bytes, link) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o644);
        header.set_size(bytes.len() as u64);
        if let Some(target) = link {
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_link_name(target).unwrap();
        }
        header.as_mut_bytes()[..path.len()].copy_from_slice(path.as_bytes());
        header.set_cksum();
        builder.append(&header, bytes).unwrap();
    }
    builder.into_inner().unwrap().finish().unwrap()
}

fn no_neighbor(path: &Path, _: u64) -> Option<(PathBuf, String)> {
    panic!("unexpected source lookup: {}", path.display())
}

#[test]
fn pause_after_preallocation_keeps_a_resume_marker() {
    let tmp = tempfile::tempdir().unwrap();
    let roots = Roots::new(tmp.path(), &tmp.path().join("models"));
    let c = component("paused-range", vec![spec("models/resume/model.bin", b"abc", Extract::None)], &[]);
    let f = &c.files[0];
    let p = Planned { ci: 0, f, part: roots.part(f) };
    TEST_TRANSPORT.with(|slot| {
        *slot.borrow_mut() = Some(Arc::new(|_, range| {
            assert_eq!(range, Some((0, 0)));
            Ok(ureq::http::Response::builder().status(206).header("content-range", "bytes 0-0/3")
                .body(ureq::Body::builder().data(b"a")).unwrap())
        }));
    });
    let result = download_parts(&roots, &[&c], &[&p], &Default::default(),
        &|| file_len(&p.part) == f.size, &|_| {});
    TEST_TRANSPORT.with(|slot| *slot.borrow_mut() = None);
    assert_eq!(result.unwrap_err().code, CANCELLED);
    assert_eq!(fs::read(&p.part).unwrap(), [0; 3]);
    assert!(done_manifest_path(&p.part).is_file());
    assert!(completed_offsets(&p.part, f.size).unwrap().is_empty());
}

#[test]
fn measured_range_rejects_wrong_responses_and_cancel_before_retry() {
    let temp = tempfile::tempdir().unwrap();
    let part = temp.path().join("pin.part");
    let pin = spec("models/pin", b"abc", Extract::None);
    let file = Arc::new(File::create(&part).unwrap());
    let done = Arc::new(Mutex::new(File::create(done_manifest_path(&part)).unwrap()));
    let downloaded = Arc::new(AtomicU64::new(0));
    let abort = Arc::new(AtomicBool::new(false));
    let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let seen = calls.clone();
    let stop = abort.clone();
    TEST_TRANSPORT.with(|slot| {
        *slot.borrow_mut() = Some(Arc::new(move |_, range| {
            let mut seen = lock(&seen);
            seen.push(range);
            let (status, content, body) = match seen.len() {
                1 => (200, "bytes 0-2/3", "abc"),
                2 => (416, "bytes */3", ""),
                3 => (206, "bytes 1-3/4", "bcd"),
                4 => (206, "bytes 0-2/3", "abcd"),
                5 => (206, "bytes 0-2/3", "abc"),
                _ => {
                    stop.store(true, Ordering::SeqCst);
                    return Err(DlError::new("network", "connection lost"));
                }
            };
            Ok(ureq::http::Response::builder().status(status).header("content-range", content)
                .body(ureq::Body::builder().data(body.as_bytes())).unwrap())
        }));
    });
    let sources = DownloadSources::new(&pin, &[]);
    let get = || download_range(&agent, &pin, &sources, &file, 0, 2, &downloaded, &abort, &done);
    for _ in 0..4 {
        assert_eq!(get().unwrap_err().code, "invalid_range");
        assert_eq!(file.metadata().unwrap().len(), 0);
    }
    get().unwrap();
    assert_eq!(fs::read(&part).unwrap(), b"abc");
    assert_eq!(get().unwrap_err().code, CANCELLED);
    assert_eq!(*lock(&calls), vec![Some((0, 2)); 6]);
    TEST_TRANSPORT.with(|slot| *slot.borrow_mut() = None);
}

#[test]
fn signed_mirror_follows_the_pin_from_probe_to_chunks_and_whole_file() {
    let tmp = tempfile::tempdir().unwrap();
    let part = tmp.path().join("model.part");
    let pin = spec("models/pin", b"abc", Extract::None);
    let abort = Arc::new(AtomicBool::new(false));
    let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
    let mirror = "https://example.net/alternate";
    let sources = DownloadSources::new(&pin, &[pin.url.into(), mirror.into(), mirror.into()]);
    assert_eq!(sources.urls.len(), 2);
    let calls = Arc::new(Mutex::new(Vec::new()));
    let seen = calls.clone();
    TEST_TRANSPORT.with(|slot| {
        *slot.borrow_mut() = Some(Arc::new(move |url, range| {
            lock(&seen).push((url.to_string(), range));
            let response = ureq::http::Response::builder();
            let body = |data: &'static [u8]| ureq::Body::builder().data(data);
            if url != mirror { return Ok(response.status(404).body(body(b"")).unwrap()); }
            Ok(match range {
                Some((0, 0)) => response.status(206).header("content-range", "bytes 0-0/3").body(body(b"a")).unwrap(),
                Some((0, 2)) => response.status(206).header("content-range", "bytes 0-2/3").body(body(b"abc")).unwrap(),
                None => response.status(200).body(body(b"abc")).unwrap(),
                _ => panic!("unexpected range"),
            })
        }));
    });
    assert_eq!(probe(&agent, &sources, &|| false).unwrap(), (3, true));
    assert_eq!(sources.current(), (1, mirror));
    let downloaded = Arc::new(AtomicU64::new(0));
    {
        let file = Arc::new(File::create(&part).unwrap());
        let done = Arc::new(Mutex::new(File::create(done_manifest_path(&part)).unwrap()));
        download_range(&agent, &pin, &sources, &file, 0, 2, &downloaded, &abort, &done).unwrap();
    }
    assert_eq!(downloaded.load(Ordering::Relaxed), pin.size);
    verify_download(&pin, &part, &|| false, &|_| {}, 0, pin.size).unwrap();
    assert_eq!(verified_parts::read(&part, pin.size, Some(pin.sha256), &|| false).unwrap().len(), 1);
    let whole = tmp.path().join("whole");
    let next = DownloadSources::new(&pin, &[mirror.into()]);
    download_whole(&agent, &next, pin.size, &whole, &Arc::new(AtomicU64::new(0)), &abort).unwrap();
    verify_download(&pin, &whole, &|| false, &|_| {}, 0, pin.size).unwrap();
    assert_eq!(*lock(&calls), vec![
        (pin.url.into(), Some((0,0))), (mirror.into(), Some((0,0))), (mirror.into(), Some((0,2))),
        (pin.url.into(), None), (mirror.into(), None),
    ]);
    TEST_TRANSPORT.with(|slot| *slot.borrow_mut() = None);
}

#[test]
fn every_signed_source_is_reachable_for_probe_ranges_and_whole_transfers() {
    let tmp = tempfile::tempdir().unwrap();
    let pin = spec("models/long-chain", b"abc", Extract::None);
    let abort = Arc::new(AtomicBool::new(false));
    let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
    let mut urls: Vec<_> = (0..RETRIES).map(|i| format!("https://offline.test/{i}")).collect();
    urls.push("https://ready.test/last".into());
    let sources = || DownloadSources::new(&pin, &urls);
    TEST_TRANSPORT.with(|slot| {
        *slot.borrow_mut() = Some(Arc::new(|url, range| {
            let response = ureq::http::Response::builder();
            let body = |data: &'static [u8]| ureq::Body::builder().data(data);
            if url != "https://ready.test/last" {
                if range == Some((0, 2)) {
                    return Ok(response.status(206).header("content-range", "bytes 0-2/3").body(body(b"a")).unwrap());
                }
                return Ok(response.status(410).body(body(b"")).unwrap());
            }
            Ok(match range {
                Some((0, 0)) => response.status(206).header("content-range", "bytes 0-0/3").body(body(b"a")).unwrap(),
                Some((0, 2)) => response.status(206).header("content-range", "bytes 0-2/3").body(body(b"abc")).unwrap(),
                None => response.status(200).body(body(b"abc")).unwrap(),
                _ => panic!("unexpected range"),
            })
        }));
    });
    assert_eq!(probe(&agent, &sources(), &|| false).unwrap(), (3, true));
    let part = tmp.path().join("model.part");
    let count = Arc::new(AtomicU64::new(0));
    {
        let file = Arc::new(File::create(&part).unwrap());
        let done = Arc::new(Mutex::new(File::create(done_manifest_path(&part)).unwrap()));
        download_range(&agent, &pin, &sources(), &file, 0, 2, &count, &abort, &done).unwrap();
    }
    assert_eq!(count.load(Ordering::Relaxed), pin.size);
    verify_download(&pin, &part, &|| false, &|_| {}, 0, pin.size).unwrap();
    let whole = tmp.path().join("whole");
    download_whole(&agent, &sources(), pin.size, &whole, &count, &abort).unwrap();
    assert_eq!(count.load(Ordering::Relaxed), 2 * pin.size);
    verify_download(&pin, &whole, &|| false, &|_| {}, 0, pin.size).unwrap();
    TEST_TRANSPORT.with(|slot| *slot.borrow_mut() = None);
}

#[test]
fn mixed_download_attributes_only_terminal_transfer_failures() {
    let model = spec("models/mixed/model.bin", b"abc", Extract::None);
    let tool = FileSpec {
        url: "https://example.invalid/tool",
        ..spec("tools/mixed/helper.bin", b"abc", Extract::None)
    };
    let tool_url = tool.url;
    let dest = tool.dest_rel;
    let all = [
        component("mixed-model", vec![model], &[]),
        component("mixed-tool", vec![tool], &[]),
    ];
    let ids = all.each_ref().map(|c| c.id.to_string());
    for (stage, code, expected) in [
        ("probe", "http_status", Some(dest)),
        ("length", "size_mismatch", Some(dest)),
        ("whole", "http_status", Some(dest)),
        ("range", "http_status", Some(dest)),
        ("digest", "hash_mismatch", Some(dest)),
        ("cached", "hash_mismatch", None),
        ("cancel", CANCELLED, None),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        if stage == "cached" {
            cached(tmp.path(), &all[1].files[0], b"bad");
        }
        TEST_TRANSPORT.with(|slot| {
            *slot.borrow_mut() = Some(Arc::new(move |url, range| {
                assert_ne!(stage, "cached");
                let response = ureq::http::Response::builder();
                let body = |data: &'static [u8]| ureq::Body::builder().data(data);
                if url != tool_url {
                    return Ok(response.status(200).header("content-length", "3").body(body(b"abc")).unwrap());
                }
                Ok(match (stage, range) {
                    ("cancel", Some((0, 0))) => return Err(cancelled()),
                    ("probe", Some((0, 0))) | ("whole", None) | ("range", Some((0, 2))) =>
                        response.status(404).body(body(b"")).unwrap(),
                    ("length", Some((0, 0))) =>
                        response.status(200).header("content-length", "4").body(body(b"abcd")).unwrap(),
                    ("range", Some((0, 0))) =>
                        response.status(206).header("content-range", "bytes 0-0/3").body(body(b"a")).unwrap(),
                    ("whole" | "digest", Some((0, 0))) =>
                        response.status(200).header("content-length", "3").body(body(b"abc")).unwrap(),
                    ("digest", None) => response.status(200).body(body(b"bad")).unwrap(),
                    _ => panic!("unexpected request: {stage} {range:?}"),
                })
            }));
        });
        let result = installation::fetch(tmp.path(), &all, &ids, &|| false, &|_| {}, |_, _| None, |_| ());
        TEST_TRANSPORT.with(|slot| *slot.borrow_mut() = None);
        let error = result.unwrap_err();
        assert_eq!(error.code, code, "{stage}: {error}");
        assert_eq!(error.failed_download(), expected, "{stage}");
    }
}

#[test]
fn failed_download_is_not_part_of_error_text() {
    let pin = spec("models/private-pin", b"abc", Extract::None);
    let error = DlError::new("network", "connection lost").at_download(&pin);
    assert_eq!(error.clone().failed_download(), Some(pin.dest_rel));
    assert_eq!(error.to_string(), "connection lost");
    assert_eq!(format!("{error:?}"), r#"DlError { code: "network", detail: "connection lost" }"#);
}

#[test]
fn late_errors_cannot_skip_sources_or_retry_bad_data() {
    let pin = spec("models/pin", b"x", Extract::None);
    let sources = DownloadSources::new(&pin, &["https://one.test/model".into(), "https://two.test/model".into()]);
    for code in ["invalid_range", "size_mismatch", "hash_mismatch", CANCELLED, "io"] {
        assert!(!sources.advance(0, &DlError::new(code, "stop")));
    }
    assert_eq!(sources.current(), (0, pin.url));
    let error = DlError::new("network", "disconnected");
    assert!(sources.advance(0, &error));
    assert!(sources.advance(0, &error));
    assert_eq!(sources.current(), (1, "https://one.test/model"));
    assert!(sources.advance(1, &error));
    assert_eq!(sources.current(), (2, "https://two.test/model"));
    assert!(!sources.advance(2, &error));
}

#[test]
fn budget_reuses_only_intact_chunks_for_the_selected_pin() {
    let tmp = tempfile::tempdir().unwrap();
    let roots = Roots::new(tmp.path(), &tmp.path().join("models"));
    let bytes = vec![5; CHUNK as usize + 5];
    let pin = spec("models/chunks", &bytes, Extract::None);
    let part = roots.part(&pin);
    let manifest = done_manifest_path(&part);
    let budget = || installation::admission_space(&roots, &pin, &mut storage::Budget::default()).unwrap();
    let mut partial = bytes.clone();
    partial[0] = 8;
    write(&part, &partial);
    write(&manifest, &CHUNK.to_le_bytes());
    assert_eq!(budget(), (0, 2 * pin.size));
    let hash = Sha256::digest(&bytes[CHUNK as usize..]).into();
    let other = spec("models/chunks", &partial, Extract::None);
    verified_parts::append(&mut File::create(&manifest).unwrap(), &other, CHUNK, &hash).unwrap();
    assert_eq!(budget(), (0, 2 * pin.size));
    verified_parts::append(&mut File::create(&manifest).unwrap(), &pin, CHUNK, &hash).unwrap();
    assert_eq!(budget(), (5, 2 * pin.size - 5));
    write_at(&File::options().write(true).open(&part).unwrap(), &[9], CHUNK).unwrap();
    assert_eq!(budget(), (0, 2 * pin.size));
}

#[test]
fn verified_restart_ignores_damage_other_pins_and_torn_tail() {
    use std::io::Write;
    let tmp = tempfile::tempdir().unwrap();
    let part = tmp.path().join("model.part");
    let bytes = vec![7; CHUNK as usize + 5];
    let pin = spec("models/model", &bytes, Extract::None);
    write(&part, &bytes);
    let mut done = File::create(done_manifest_path(&part)).unwrap();
    for start in [0, CHUNK] {
        let hash = Sha256::digest(&bytes[start as usize..((start + CHUNK).min(pin.size)) as usize]);
        verified_parts::append(&mut done, &pin, start, &hash.into()).unwrap();
    }
    done.write_all(b"SPE").unwrap();
    drop(done);
    let resume = |sha| verified_parts::read(&part, pin.size, Some(sha), &|| false).unwrap();
    assert_eq!(resume(pin.sha256).len(), 2);
    let other = "0".repeat(64);
    assert!(resume(&other).is_empty());
    write_at(&File::options().write(true).open(&part).unwrap(), &[9], 0).unwrap();
    assert_eq!(resume(pin.sha256).into_keys().collect::<Vec<_>>(), [CHUNK]);
}

#[test]
fn offline_archive_checks_source_and_member_before_publication() {
    let tmp = tempfile::tempdir().unwrap();
    let archive = tar(&[("lib.bin", b"ok", None)]);
    let path = tmp.path().join("models/tool.tar.gz");
    write(&path, &archive);
    let file: package_catalogue::FileEntry = serde_json::from_value(json!({
        "file_id":"tool","role":"runtime","root":"models","path":"tool.tar.gz",
        "url":"https://example.invalid/tool","bytes":archive.len(),"extract":"tree",
        "sha256":spec("archive",&archive,Extract::Tree).sha256,
        "contents":[{"path":"lib.bin","bytes":2,"role":"library","sha256":spec("lib",b"ok",Extract::None).sha256}]
    })).unwrap();
    let stage = tempfile::tempdir().unwrap();
    TransferPlan::stage_offline(tmp.path(),stage.path(),std::slice::from_ref(&file)).unwrap();
    assert_eq!(fs::read(stage.path().join("models/lib.bin")).unwrap(), b"ok");
    write(&path, &vec![0; archive.len()]);
    let next = tempfile::tempdir().unwrap();
    assert!(TransferPlan::stage_offline(tmp.path(),next.path(),&[file]).is_err());
    assert!(!next.path().join("models/lib.bin").exists());
}

fn failure(root: &Path, c: &Component, cancel: &dyn Fn() -> bool) -> DlError {
    let ids = [c.id.to_string()];
    let result: Result<(), _> = installation::fetch(root, std::slice::from_ref(c), &ids, cancel, &|_| {}, no_neighbor,
        |_| panic!("completed on failure"));
    assert!(try_claim(&ids).is_some());
    result.unwrap_err()
}

fn recovered(root: &Path) {
    for _ in 0..2 {
        recover_installation(root, &root.join("models")).unwrap();
        assert!(!root.join(".speech-txn/journal.json").exists());
    }
}

#[test]
fn eng_remove_catalogue_keeps_gguf_without_engine_downloads() {
    let all = manifest();
    for c in &all {
        assert!(!c.id.starts_with("transcribe-engine"));
        assert!(c.files.iter().all(|f| !retired_file(f)), "{}", c.id);
        assert!(c.markers.iter().all(|m| !retired_path(m.rel)), "{}", c.id);
    }
    #[cfg(windows)]
    for c in windows_downloads() {
        assert!(!c.id.starts_with("transcribe-engine"));
        assert!(c.files.iter().all(|f| !retired_file(f)), "{}", c.id);
    }
    for (id, path) in [
        ("parakeet", "models/asr-gguf-parakeet-v3/parakeet-tdt-0.6b-v3-Q8_0.gguf"),
        ("parakeet-ultra", "models/asr-gguf-parakeet-ultra/parakeet-ultra-Q8_0.gguf"),
        ("asr-gguf-nemotron", "models/asr-gguf-nemotron/nemotron-3.5-asr-streaming-0.6b-Q8_0.gguf"),
        ("asr-gguf-gigaam-v4", "models/asr-gguf-gigaam-v4/gigaam-v4-e2e-rnnt-Q6_K.gguf"),
        ("asr-gguf-gigaam-multilingual", "models/asr-gguf-gigaam-multilingual/gigaam-multilingual-v2-e2e-rnnt-Q4_K_M.gguf"),
        ("silero-vad", "models/silero-vad/silero-vad-v6.2-F32.gguf"),
        ("langid", "models/langid-voxlingua107/lang-id-voxlingua107-ecapa-Q8_0.gguf"),
    ] {
        let c = all.iter().find(|c| c.id == id).unwrap();
        assert!(c.delivery == Delivery::Download);
        assert_eq!(c.files[0].dest_rel, path);
        assert_eq!(c.markers[0].rel, path);
        assert_eq!(c.markers[0].expect, c.files[0].size);
    }
}

#[test]
fn eng_remove_rejects_retired_ids_and_substituted_plans() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let models = root.join("models");
    let target = "models/example/file.bin";
    let pin = spec(target, b"new", Extract::None);
    let reject = |id: &'static str, f: FileSpec, code: &str| {
        let c = component(id, vec![f], &[]);
        let plan = TransferPlan::full(root, &models, vec![c], &[id.into()]).unwrap();
        let err = fetch_plan(&plan, &|| false, &|_| {}, || Ok((None, ())), || Ok(()), |_| ()).unwrap_err();
        assert_eq!(err.code, code);
    };
    for id in ["transcribe-engine", "transcribe-engine-cpu", "transcribe-engine-vulkan", "transcribe-engine-cuda12"] {
        let ids = [id.to_owned()];
        assert_eq!(check_space(root, &ids).unwrap_err().code, "unknown_component");
        assert_eq!(fetch_components(root, &ids, &|| false, &|_| {}, |_| ()).unwrap_err().code, "unknown_component");
        reject(id, pin.clone(), "unknown_component");
    }
    reject("alias", FileSpec { url: "https://example.invalid/transcribe.cpp/release.zip", ..pin.clone() }, "invalid_installation");
    reject("alias", FileSpec { dest_rel: "models/TRANSCRIBE-ENGINE-CPU/_engine.zip", ..pin }, "invalid_installation");
    assert!(!root.join(target).exists());
}

#[cfg(all(windows, target_arch = "x86_64"))]
mod direct_tcpp {
    use super::*;
    use acpp_server::asset::Build as Server;
    use std::io::{Cursor, Write};

    fn zip_bundle(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for &(name, bytes) in entries {
            writer.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    const CPU: &str = "transcribe-engine-cpu";
    const BUNDLE: &[(&str, &[u8])] = &[("audiocpp_server.exe", b"new"), ("ggml.dll", b"ggml")];

    struct Upgrade {
        tmp: tempfile::TempDir,
        old: FileSpec,
        dll: PathBuf,
        record: PathBuf,
        zip: FileSpec,
        archive_record: PathBuf,
        all: Vec<Component>,
    }

    impl Upgrade {
        fn new(id: &'static str, entries: &[(&str, &[u8])]) -> Self {
            let (server, suffix) = match id {
                CPU => (Server::Cpu, "-cpu"),
                "transcribe-engine" => (Server::Cuda13, ""),
                "transcribe-engine-vulkan" => (Server::Vulkan, "-vulkan"),
                _ => panic!("unexpected backend"),
            };
            let parts = platform::server_parts(server);
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path();
            let mut old = spec(format!("models/{id}/transcribe_engine.dll").leak(), b"old", Extract::None);
            old.url = format!("https://github.com/timoncool/transcribe.cpp/releases/download/engine-0.1.4/transcribe_engine{suffix}.dll").leak();
            let dll = root.join(old.dest_rel);
            let record = record_path(root, &old);
            write(&dll, b"old");
            write_record(root, &old, std::slice::from_ref(&dll)).unwrap();
            let data = zip_bundle(entries);
            let mut zip = spec(parts.files[0].dest_rel, &data, Extract::Flat);
            zip.url = parts.files[0].url;
            let archive_record = record_path(root, &zip);
            assert!(!archive_record.exists());
            cached(root, &zip, &data);
            let all = vec![component(build::component(server), vec![zip.clone()], parts.markers)];
            Self { tmp, old, dll, record, zip, archive_record, all }
        }

        fn fetch(&self, cancel: &dyn Fn() -> bool, progress: &ProgressCb) -> Result<(), DlError> {
            let root = self.tmp.path();
            let result = installation::fetch((root, &self.zip, &self.old), &self.all,
                &[self.all[0].id.into()], cancel, progress, no_neighbor, |_| {});
            recovered(root);
            result
        }

        fn installed(&self) {
            let root = self.tmp.path();
            assert!(archive_installed(root, &self.zip));
            assert!(!part_path(root, &self.zip).exists());
            assert!(!done_manifest_path(&part_path(root, &self.zip)).exists());
            let receipt: Value = serde_json::from_slice(&fs::read(&self.archive_record).unwrap()).unwrap();
            assert_eq!(receipt["archive"], self.zip.dest_rel);
            assert_eq!(receipt["url"], self.zip.url);
            assert_eq!(receipt["sha256"], self.zip.sha256);
            assert_eq!(receipt["files"].as_array().unwrap().len(), 2);
            assert_eq!(receipt["digests"].as_object().unwrap().len(), 2);
            for &(name, bytes) in BUNDLE {
                let path = self.archive_record.with_file_name(name);
                assert_eq!(fs::read(&path).unwrap(), bytes);
                let rel = path.strip_prefix(root).unwrap().to_str().unwrap().replace('\\', "/");
                assert_eq!(receipt["digests"][&rel], sha256_file(&path, &|| false).unwrap().unwrap());
            }
        }

        fn not_published(&self) {
            assert!(!self.archive_record.exists());
            assert!(part_path(self.tmp.path(), &self.zip).exists());
            for &(name, _) in BUNDLE {
                assert!(!self.archive_record.with_file_name(name).exists());
            }
        }
    }

    #[test]
    fn eng_remove_cached_upgrade_cannot_replace_a_direct_pair() {
        let u = Upgrade::new(CPU, BUNDLE);
        let root = u.tmp.path();
        let receipt = fs::read(&u.record).unwrap();
        let mut forbidden = u.all.clone();
        forbidden[0].id = CPU;
        let plan = TransferPlan::full(root, &root.join("models"), forbidden.clone(), &[CPU.into()]).unwrap();
        let err = fetch_plan(&plan, &|| false, &|_| {}, || Ok((None, ())), || Ok(()), |_| ()).unwrap_err();
        assert_eq!(err.code, "unknown_component");
        // A cached archive reaching unpack without the public plan still cannot authorize retirement.
        let err = installation::fetch(root, &forbidden, &[CPU.into()], &|| false, &|_| {}, no_neighbor, |_| ()).unwrap_err();
        assert_eq!(err.code, "invalid_installation");
        recovered(root);
        u.not_published();
        assert_eq!(fs::read(&u.dll).unwrap(), b"old");
        assert_eq!(fs::read(&u.record).unwrap(), receipt);
    }

    #[test]
    fn separate_library_installs_the_bundle_without_retiring_either_direct_pair() {
        let u = Upgrade::new(CPU, BUNDLE);
        let root = u.tmp.path();
        let library = tempfile::tempdir().unwrap();
        let roots = Roots::new(root, &library.path().join("библиотека 音声"));
        let old_record = fs::read(&u.record).unwrap();
        write(&roots.target(u.old.dest_rel), b"old");
        write(&roots.record(&u.old), &old_record);
        let data = fs::read(part_path(root, &u.zip)).unwrap();
        write(&roots.part(&u.zip), &data);
        write(&done_manifest_path(&roots.part(&u.zip)), &0u64.to_le_bytes());
        for _ in 0..2 {
            installation::fetch_in(&roots, (root, &u.zip, &u.old), &u.all, &[u.all[0].id.into()],
                &|| false, &|_| {}, no_neighbor, |_| {}).unwrap();
            recover_installation(root, &roots.models).unwrap();
            assert!(installed::archive_installed_in(&roots, &u.zip));
            assert!(roots.record(&u.zip).is_file());
            assert_eq!(roots.record(&u.zip), u.archive_record);
            assert!(!roots.part(&u.zip).exists());
            assert_eq!(fs::read(part_path(root, &u.zip)).unwrap(), data);
            for &(name, bytes) in BUNDLE {
                assert_eq!(fs::read(u.archive_record.with_file_name(name)).unwrap(), bytes);
                assert!(!u.dll.with_file_name(name).exists());
            }
            for path in [&u.dll, &roots.target(u.old.dest_rel)] {
                assert_eq!(fs::read(path).unwrap(), b"old");
                assert_eq!(fs::read(with_suffix(path, ".json")).unwrap(), old_record);
            }
        }
    }

    #[test]
    fn eng_remove_direct_dll_is_not_a_previous_archive_member() {
        for id in [CPU, "transcribe-engine-vulkan", "transcribe-engine"] {
            let u = Upgrade::new(id, BUNDLE);
            let root = u.tmp.path();
            let neighbor = root.join(if id == CPU { "models/transcribe-engine" } else { "models/transcribe-engine-cpu" });
            let active = neighbor.join("transcribe_engine.dll");
            let notes = u.dll.with_file_name("other.dll");
            write(&active, b"active");
            write(&notes, b"user");
            let old_record = fs::read(&u.record).unwrap();
            u.fetch(&|| false, &|_| {}).unwrap();
            u.installed();
            assert!(!u.dll.exists());
            assert!(!u.record.exists());
            u.fetch(&|| false, &|_| {}).unwrap();
            assert!(!u.dll.exists());
            assert!(!u.record.exists());
            write(&u.dll, b"old");
            write(&u.record, &old_record);
            u.fetch(&|| false, &|_| {}).unwrap();
            u.installed();
            assert_eq!(fs::read(&u.dll).unwrap(), b"old");
            assert_eq!(fs::read(&u.record).unwrap(), old_record);
            assert_eq!(fs::read(active).unwrap(), b"active");
            assert_eq!(fs::read(notes).unwrap(), b"user");
        }
    }

    #[test]
    fn unproven_direct_pair_survives_even_a_forged_previous_archive() {
        for case in ["no receipt", "foreign", "traversal", "backslash", "url", "other backend", "mixed",
            "archive", "digests", "extra", "duplicate", "two files", "partial", "wrong size", "wrong hash",
            "wrong id", "wrong pin", "missing marker", "protected", "shared receipt", "hardlink", "busy"] {
            let mut u = Upgrade::new(CPU, BUNDLE);
            let root = u.tmp.path();
            let bytes = fs::read(&u.record).unwrap();
            let mut direct: Value = serde_json::from_slice(&bytes).unwrap();
            let mut busy = None;
            let alias = root.join("alias");
            match case {
                "no receipt" => fs::remove_file(&u.record).unwrap(),
                "foreign" => write(&u.dll, b"mod"),
                "traversal" => direct["files"][0]["path"] = json!("models/other/../transcribe-engine-cpu/transcribe_engine.dll"),
                "backslash" => direct["files"][0]["path"] = json!(u.old.dest_rel.replace('/', "\\")),
                "url" => direct["url"] = json!(format!("{}?mirror", u.old.url)),
                "other backend" => direct["url"] = json!(u.old.url.replace("-cpu.dll", ".dll")),
                "mixed" => direct["url"] = json!(u.old.url.replace("0.1.4", "0.1.3")),
                "archive" => direct["archive"] = Value::Null,
                "digests" => direct["digests"] = json!({}),
                "extra" => direct["files"][0]["extra"] = json!(false),
                "duplicate" => {
                    let text = String::from_utf8(bytes).unwrap().replace("\"size\": 3", "\"size\": 3, \"size\": 3");
                    assert_eq!(text.matches("\"size\"").count(), 2);
                    write(&u.record, text.as_bytes());
                }
                "two files" => direct["files"] = json!([direct["files"][0], direct["files"][0]]),
                "partial" => write(&u.record, b"{"),
                "wrong size" => direct["files"][0]["size"] = json!(4),
                "wrong hash" => direct["sha256"] = json!(u.old.sha256.to_uppercase()),
                "wrong id" => u.all[0].id = "other",
                "wrong pin" => {
                    let mut zip = u.zip.clone();
                    zip.url = "https://example.invalid/other";
                    u.all[0].files = vec![zip.clone()].leak();
                    u.zip = zip;
                }
                "missing marker" => u.all[0].markers = &[],
                "protected" => u.all.push(component("other", vec![], &[
                    Marker { rel: "models/transcribe-engine-cpu/TRANSCRIBE_ENGINE.DLL.JSON", expect: 0 },
                ])),
                "shared receipt" => {
                    let other = spec("models/transcribe-engine-cpu/other.zip", b"other", Extract::Flat);
                    write_record(root, &other, std::slice::from_ref(&u.dll)).unwrap();
                    u.all.push(component("other", vec![other], &[]));
                }
                "hardlink" => fs::hard_link(&u.dll, &alias).unwrap(),
                "busy" => {
                    use std::os::windows::fs::OpenOptionsExt;
                    busy = Some(File::options().read(true).share_mode(0).open(&u.dll).unwrap());
                }
                _ => unreachable!(),
            }
            if !matches!(case, "no receipt" | "partial" | "duplicate") {
                write(&u.record, &serde_json::to_vec(&direct).unwrap());
            }
            let expected = u.record.exists().then(|| fs::read(&u.record).unwrap());
            let entry = u.archive_record.with_file_name("audiocpp_server.exe");
            write(&entry, b"old");
            let entry_rel = platform::SERVER_CPU.markers[0].rel;
            let dll = if case == "foreign" { b"mod" } else { b"old" };
            let digest = spec(u.old.dest_rel, dll, Extract::None).sha256;
            let forged = json!({
                "archive":u.zip.dest_rel,"sha256":"prior","url":"prior",
                "files":[{"path":entry_rel,"size":3},{"path":u.old.dest_rel,"size":3}],
                "digests":{(entry_rel):u.old.sha256,(u.old.dest_rel):digest}
            });
            write(&u.archive_record, &serde_json::to_vec(&forged).unwrap());
            u.fetch(&|| false, &|_| {}).unwrap_or_else(|e| panic!("{case}: {e}"));
            drop(busy);
            u.installed();
            assert_eq!(fs::read(&u.dll).unwrap(), dll, "{case}");
            assert_eq!(u.record.exists().then(|| fs::read(&u.record).unwrap()), expected, "{case}");
            if case == "hardlink" {
                assert_eq!(fs::read(alias).unwrap(), b"old");
            }
        }
    }

    #[test]
    fn links_and_incoming_collisions_never_replace_the_direct_pair() {
        for name in ["TRANSCRIBE_ENGINE.DLL", "transcribe_engine.dll.JSON"] {
            let u = Upgrade::new(CPU, &[BUNDLE[0], BUNDLE[1], (name, b"new")]);
            let before = fs::read(&u.record).unwrap();
            assert_eq!(u.fetch(&|| false, &|_| {}).unwrap_err().code, "invalid_installation");
            u.not_published();
            assert_eq!(fs::read(&u.dll).unwrap(), b"old");
            assert_eq!(fs::read(&u.record).unwrap(), before);
        }
        for symbolic in [false, true] {
            let u = Upgrade::new(CPU, BUNDLE);
            let alias = u.tmp.path().join("foreign");
            let before = fs::read(&u.record).unwrap();
            if symbolic {
                write(&alias, b"old");
                fs::remove_file(&u.dll).unwrap();
                match std::os::windows::fs::symlink_file(&alias, &u.dll) {
                    Ok(()) => {}
                    Err(e) if e.raw_os_error() == Some(1314) => {
                        eprintln!("Windows denied creating the test symlink: {e}");
                        continue;
                    }
                    Err(e) => panic!("{e}"),
                }
            } else {
                fs::hard_link(&u.record, &alias).unwrap();
            }
            u.fetch(&|| false, &|_| {}).unwrap();
            u.installed();
            assert_eq!(fs::read(&u.dll).unwrap(), b"old");
            assert_eq!(fs::read(&u.record).unwrap(), before);
            if symbolic {
                assert_eq!(fs::read_link(&u.dll).unwrap(), alias);
            } else {
                assert_eq!(fs::read(alias).unwrap(), before);
            }
        }
    }

    #[test]
    fn direct_changes_after_proof_between_retirements_and_before_apply_abort() {
        // From extract: one checkpoint, two per ZIP member, then the first DLL digest.
        // The locked second digest precedes the checkpoint between the two retirements.
        for (point, receipt, disappear) in [
            (7, false, false), (7, true, false), (7, true, true),
            (9, true, false), (9, false, true), (10, false, false), (10, true, true),
        ] {
            let u = Upgrade::new(CPU, BUNDLE);
            let original = fs::read(&u.record).unwrap();
            let target = if receipt { &u.record } else { &u.dll };
            let count = Cell::new(None);
            let result = u.fetch(&|| {
                if let Some(n) = count.get() {
                    count.set(Some(n + 1));
                    if n + 1 == point {
                        if disappear {
                            fs::remove_file(target).unwrap();
                        } else {
                            write(target, b"mod");
                        }
                    }
                }
                false
            }, &|event| {
                if event["phase"] == "extract" {
                    count.set(Some(0));
                }
            });
            let err = result.unwrap_err();
            assert!(err.detail.contains("changed"), "{point}: {err}");
            u.not_published();
            if disappear {
                assert!(!target.exists());
            } else {
                assert_eq!(fs::read(target).unwrap(), b"mod");
            }
            if receipt {
                assert_eq!(fs::read(&u.dll).unwrap(), b"old");
            } else {
                assert_eq!(fs::read(&u.record).unwrap(), original);
            }
        }
    }

    #[test]
    fn eng_remove_cancelled_direct_upgrade_rolls_back_and_can_retry() {
        for phase in ["extract", "published", "retired"] {
            let u = Upgrade::new(CPU, BUNDLE);
            let before = fs::read(&u.record).unwrap();
            let extracting = Cell::new(false);
            let err = u.fetch(&|| match phase {
                "extract" => extracting.get(),
                "published" => u.archive_record.exists(),
                "retired" => !u.record.exists(),
                _ => unreachable!(),
            }, &|event| {
                if event["phase"] == "extract" {
                    extracting.set(true);
                }
            }).unwrap_err();
            assert_eq!(err.code, CANCELLED);
            u.not_published();
            assert_eq!(fs::read(&u.dll).unwrap(), b"old");
            assert_eq!(fs::read(&u.record).unwrap(), before);
            u.fetch(&|| false, &|_| {}).unwrap();
            u.installed();
            assert!(!u.dll.exists());
            assert!(!u.record.exists());
        }
    }

    #[test]
    fn verification_rejects_rewritten_bundle_or_receipt_and_restores_both_direct_files() {
        for receipt in [false, true] {
            let u = Upgrade::new(CPU, BUNDLE);
            let original = fs::read(&u.record).unwrap();
            let root = u.tmp.path();
            let target = if receipt { u.archive_record.clone() } else { u.archive_record.with_file_name("audiocpp_server.exe") };
            let saved = std::cell::RefCell::new(None);
            let result: Result<(), DlError> = installation::fetch(
                (root, &u.zip, &u.old), &u.all, &[u.all[0].id.into()], &|| {
                    if !u.record.exists() && saved.borrow().is_none() {
                        let bytes = fs::read(&target).unwrap();
                        let modified = fs::metadata(&target).unwrap().modified().unwrap();
                        let replacement = if receipt {
                            let mut json: Value = serde_json::from_slice(&bytes).unwrap();
                            json["digests"] = json!({});
                            serde_json::to_vec(&json).unwrap()
                        } else {
                            b"mod".to_vec()
                        };
                        write(&target, &replacement);
                        saved.replace(Some((bytes, modified, replacement)));
                    }
                    false
                }, &|_| {}, no_neighbor, |_| panic!("published a modified installation"),
            );
            let err = result.unwrap_err();
            assert!(err.detail.contains(if receipt { "changed engine receipt" } else { "invalid archive installation" }), "{err}");
            assert!(err.detail.contains("recovery failed:"), "{err}");
            let (bytes, modified, replacement) = saved.into_inner().unwrap();
            assert_eq!(fs::read(&target).unwrap(), replacement);
            assert_eq!(fs::read(&u.dll).unwrap(), b"old");
            assert_eq!(fs::read(&u.record).unwrap(), original);
            // Recovery must wait for the external writer to return the exact published file.
            write(&target, &bytes);
            File::options().write(true).open(&target).unwrap().set_modified(modified).unwrap();
            recovered(root);
            u.not_published();
            assert_eq!(fs::read(&u.dll).unwrap(), b"old");
            assert_eq!(fs::read(&u.record).unwrap(), original);
        }
    }
}

#[test]
fn addressed_snapshot_publishes_only_requested_pins_and_rolls_back_selection() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let models = tmp.path().join("library");
    let roots = Roots::new(&data, &models);
    let codec = spec("models/test/codec.gguf", b"abc", Extract::None);
    let talker = spec("models/test/base.gguf", b"base", Extract::None);
    let archive = tar(&[("engine.dll", b"dll", None)]);
    let dll = spec("models/test/_engine.tgz", &archive, Extract::Flat);
    let mut all = vec![
        component("mixed-codec", vec![codec.clone(), dll.clone()], &[
            Marker { rel: "models/test/codec.gguf", expect: 3 },
            Marker { rel: "models/test/engine.dll", expect: 3 },
        ]),
        component("paired-talkers", vec![talker.clone(), spec("models/test/custom.gguf", b"extra", Extract::None)], &[]),
        component("alternative-codec", vec![spec(codec.dest_rel, b"zzz", Extract::None)], &[]),
    ];
    let addresses = [("mixed-codec", codec.dest_rel), ("paired-talkers", talker.dest_rel), ("mixed-codec", codec.dest_rel)];
    let plan = TransferPlan::addressed(&data, &models, all.clone(), &addresses).unwrap();
    assert_eq!((plan.bytes(), plan.pins().len()), (7, 2));
    assert!(TransferPlan::addressed(&data, &models, all.clone(), &[addresses[0], ("alternative-codec", codec.dest_rel)]).is_err());
    assert!(TransferPlan::addressed(&data, &models, all.clone(), &[("mixed-codec", talker.dest_rel)]).is_err());
    all.clear();
    let active = models.join("active.json");
    write(&active, b"old");
    write(&data.join(codec.dest_rel), b"foreign");
    write(&data.join("models/active.json"), b"foreign");
    write(&roots.part(&talker), b"base");
    write(&done_manifest_path(&roots.part(&talker)), &0u64.to_le_bytes());
    let source = tmp.path().join("neighbor");
    write(&source, b"abc");
    let lock = std::sync::Mutex::new(());
    let calls = Cell::new(0);
    for round in 0..4 {
        plan.check_space().unwrap();
        let result = installation::execute(&roots, None,
            #[cfg(all(windows, target_arch = "x86_64"))]
            data.as_path(),
            plan.components(), plan.ids(), &addresses, &PackageMirrors::new(), &|| round == 1 && !lock.try_lock().is_ok(), &|_| {},
            |dest, size| {
                assert_eq!(dest, roots.target(codec.dest_rel));
                assert_eq!(size, 3);
                calls.set(calls.get() + 1);
                Some((source.clone(), "dub".into()))
            },
            || Ok(((round != 3).then(|| b"new".to_vec()), lock.lock().unwrap())),
            || {
                assert!(lock.try_lock().is_err());
                assert_eq!(fs::read(&active).unwrap(), b"new");
                if round == 0 { Err(DlError::new("io", "host refused")) } else { Ok(()) }
            }, |_| assert!(lock.try_lock().is_ok()));
        assert_eq!(result.is_ok(), round >= 2);
        assert!(lock.try_lock().is_ok());
        assert_eq!(fs::read(&active).unwrap(), if round >= 2 { b"new" } else { b"old" });
        assert_eq!(roots.target(codec.dest_rel).exists(), round >= 2);
        assert_eq!(roots.target(talker.dest_rel).exists(), round >= 2);
        assert!(!models.join("test/custom.gguf").exists());
        assert!(!roots.record(&dll).exists());
    }
    assert_eq!(calls.get(), 3);
    for full in [false, true] {
        let all = plan.components().to_vec();
        let bundle = if full {
            TransferPlan::full(&data, &models, all, &["mixed-codec".into()]).unwrap()
        } else {
            TransferPlan::addressed(&data, &models, all, &[("mixed-codec", dll.dest_rel)]).unwrap()
        };
        assert_eq!(bundle.bytes(), dll.size + if full { codec.size } else { 0 });
        if full { fs::remove_file(roots.record(&dll)).unwrap(); }
        write(&roots.part(&dll), &archive);
        bundle.check_space().unwrap();
        fetch_plan(&bundle, &|| false, &|_| {}, || Ok((None, ())), || Ok(()), |_| ()).unwrap();
        assert!(roots.record(&dll).is_file());
        assert!(!roots.part(&dll).exists());
        assert_eq!(fs::read(&active).unwrap(), b"new");
        assert_eq!(fs::read(data.join(codec.dest_rel)).unwrap(), b"foreign");
        assert_eq!(fs::read(data.join("models/active.json")).unwrap(), b"foreign");
    }
}

#[test]
fn addressed_budget_ignores_the_unrequested_archive_but_not_an_impossible_selected_pin() {
    let tmp = tempfile::tempdir().unwrap();
    let models = tmp.path().join("remote");
    let small = spec("models/test/codec", b"abc", Extract::None);
    let mut large = spec("models/test/bundle.tgz", b"never", Extract::Flat);
    large.size = u64::MAX;
    let c = component("budget", vec![small.clone()], &[]);
    let mixed = Component { files: vec![small.clone(), large.clone()].leak(), ..c };
    let prepare = |path| TransferPlan::addressed(tmp.path(), &models, vec![mixed.clone()], &[("budget", path)]);
    prepare(small.dest_rel).unwrap().check_space().unwrap();
    assert_eq!(prepare(large.dest_rel).unwrap().check_space().unwrap_err().code, "disk_space");
    assert!(!models.exists());

    let roots = Roots::new(tmp.path(), &models);
    write(&models.join("test/other.dll"), b"abc");
    write(&roots.record(&large), json!({
        "url": large.url, "sha256": large.sha256, "archive": large.dest_rel,
        "files": [{"path":"models/test/other.dll","size":3}]
    }).to_string().as_bytes());
    prepare(large.dest_rel).unwrap().check_space().unwrap();
    let mut record: Value = serde_json::from_slice(&fs::read(roots.record(&large)).unwrap()).unwrap();
    record["digests"] = json!({"models/test/other.dll": small.sha256});
    write(&roots.record(&large), record.to_string().as_bytes());
    prepare(large.dest_rel).unwrap().check_space().unwrap();
    write(&models.join("test/other.dll"), b"bad");
    assert_eq!(prepare(large.dest_rel).unwrap().check_space().unwrap_err().code, "disk_space");
    write(&models.join("test/other.dll"), b"abc");
    let incomplete = Component {
        markers: &[Marker { rel: "models/test/required.dll", expect: 3 }],
        ..mixed.clone()
    };
    let plan = TransferPlan::addressed(tmp.path(), &models, vec![incomplete], &[("budget", large.dest_rel)]).unwrap();
    assert_eq!(plan.check_space().unwrap_err().code, "disk_space");
}

#[test]
fn addressed_archive_requires_its_marker_and_never_owns_selection() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let models = tmp.path().join("external");
    write(&models.join("active.json"), b"old");
    let archive = tar(&[("other.dll", b"bad", None)]);
    for rel in ["models/ACTIVE", "models/active.JSON", "models/Active.json.tmp"] {
        let c = component("collision", vec![spec(rel, &archive, Extract::Flat)], &[]);
        assert!(TransferPlan::addressed(&data, &models, vec![c], &[("collision", rel)]).is_err());
    }
    let file = spec("models/test/_engine.tgz", &archive, Extract::Flat);
    let c = component("missing-entry", vec![file.clone()], &[Marker { rel: "models/test/engine.dll", expect: 3 }]);
    let plan = TransferPlan::addressed(&data, &models, vec![c], &[("missing-entry", file.dest_rel)]).unwrap();
    write(&Roots::new(&data, &models).part(&file), &archive);
    assert!(fetch_plan(&plan, &|| false, &|_| {}, || Ok((None, ())), || Ok(()), |_| ()).is_err());
    assert!(!models.join("test/other.dll").exists());
    assert_eq!(fs::read(models.join("active.json")).unwrap(), b"old");
}

#[test]
fn admission_reservation_moves_with_the_worker_without_relocking() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("profile");
    let models = tmp.path().join("library");
    let pin = spec("models/test/installed.gguf", b"abc", Extract::None);
    write(&models.join("test/installed.gguf"), b"abc");
    let plan = TransferPlan::full(&data, &models,
        vec![component("reserved-test", vec![pin], &[])], &["reserved-test".into()]).unwrap();
    plan.reserve().unwrap();
    let other = tmp.path().join("other");
    let competing = || try_claim_storage(&other, &models);
    assert!(competing().is_err());
    plan.check_space().unwrap();
    assert!(competing().is_err());
    std::thread::spawn(move || {
        fetch_plan(&plan, &|| false, &|_| {}, || Ok((None, ())), || Ok(()), |_| ()).unwrap();
    }).join().unwrap();
    drop(competing().unwrap());
}

#[test]
fn archived_residents_track_members_in_their_actual_roots() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let models = tmp.path().join("external/models");
    let roots = Roots::new(&data, &models);
    for (id, archive, rel) in [
        ("qwen3-tts-engine", "models/qwen3-tts/_engine.zip", "models/qwen3-tts/qwen.dll"),
        ("audiocpp-cpu", "tools/audiocpp/_server.zip", "tools/audiocpp/server.exe"),
        ("cuda-runtime", "models/higgs-engine/_cublas.whl", "models/higgs-engine/cublas64_13.dll"),
    ] {
        let pin = spec(archive, b"pin", Extract::Flat);
        let target = roots.target(rel);
        write(&target, b"abc");
        #[cfg(unix)]
        if rel.starts_with("tools/") {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
        }
        write(&roots.record(&pin), json!({
            "archive":archive, "url":pin.url, "sha256":pin.sha256, "files":[{"path":rel,"size":3}],
            "digests":{(rel):spec(rel, b"abc", Extract::None).sha256}
        }).to_string().as_bytes());
        let c = component(id, vec![pin.clone()], &[]);
        let plan = TransferPlan::addressed(&data, &models, vec![c.clone()], &[(id, archive)]).unwrap();
        assert!(status_at(&data, &models, &c).installed);
        let record = fs::read(roots.record(&pin)).unwrap();
        let mut old: Value = serde_json::from_slice(&record).unwrap();
        old.as_object_mut().unwrap().remove("digests");
        write(&roots.record(&pin), old.to_string().as_bytes());
        assert_eq!(status_at(&data, &models, &c).missing, [archive]);
        assert!(!plan.intact(&|| false).unwrap());
        write(&roots.record(&pin), &record);
        assert!(plan.intact(&|| false).unwrap());
        let before = plan.identities(archive).unwrap();
        assert_eq!(before, plan.identities(archive).unwrap());
        let replacement = target.with_extension("new");
        write(&replacement, b"xyz");
        fs::remove_file(&target).unwrap();
        fs::rename(replacement, &target).unwrap();
        assert_ne!(before, plan.identities(archive).unwrap());
        assert_eq!(status_at(&data, &models, &c).missing, [archive]);
        write(&target, b"abc");
        #[cfg(unix)]
        if rel.starts_with("tools/") {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
        }
        for status in [status_at(&data, &models, &c), summary_at(&data, &models, &c)] {
            assert!(status.installed);
            assert_eq!((status.bytes_on_disk, status.space_needed), (pin.size, 0));
        }
        assert!(plan.intact(&|| false).unwrap());
        fs::create_dir_all(roots.part(&pin)).unwrap();
        plan.check_space().unwrap();
    }
}

#[test]
fn a_marker_prefix_does_not_identify_an_archive() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let first = tar(&[("other.dll", b"abc", None)]);
    let second = tar(&[("foobar.dll", b"xyz", None)]);
    let a = spec("models/test/_foo.tgz", &first, Extract::Flat);
    let b = spec("models/test/_engine.tgz", &second, Extract::Flat);
    let c = component("shared-dir", vec![a.clone(), b.clone()], &[Marker { rel: "models/test/foobar.dll", expect: 3 }]);
    let plan = TransferPlan::addressed(root, &root.join("models"), vec![c.clone()],
        &[(c.id, a.dest_rel), (c.id, b.dest_rel)]).unwrap();
    cached(root, &a, &first);
    cached(root, &b, &second);
    installation::fetch(root, &[c], plan.ids(), &|| false, &|_| {}, no_neighbor, |_| ()).unwrap();
    assert!(plan.intact(&|| false).unwrap());
}

#[test]
fn a_verified_program_without_a_receipt_needs_no_download_budget_and_keeps_host_errors() {
    let tmp = tempfile::tempdir().unwrap();
    let roots = Roots::new(&tmp.path().join("data"), &tmp.path().join("external"));
    let f = spec("models/test/device.dll", b"abc", Extract::None);
    let c = component("qwen3-tts-vulkan", vec![f.clone()], &[]);
    let plan = TransferPlan::addressed(&roots.data, &roots.models, vec![c.clone()], &[(c.id, f.dest_rel)]).unwrap();
    write(&roots.target(f.dest_rel), b"xyz");
    assert!(!plan.intact(&|| false).unwrap());
    write(&roots.target(f.dest_rel), b"abc");
    assert!(plan.intact(&|| false).unwrap());
    assert!(!roots.record(&f).exists());
    assert!(plan.status(&c).installed);
    write(&roots.record(&f), b"{");
    assert_eq!(plan.status(&c).missing, [f.dest_rel]);
    assert!(!plan.intact(&|| false).unwrap());
    write(&roots.record(&f), br#"{"sha256":"other","url":"","files":[]}"#);
    assert!(!plan.intact(&|| false).unwrap());
    fs::remove_file(roots.record(&f)).unwrap();
    fs::create_dir(roots.part(&f)).unwrap();
    plan.check_space().unwrap();
    fs::remove_dir(roots.part(&f)).unwrap();
    for code in ["requirement_blocked", "requirement_changed"] {
        let err = fetch_plan(&plan, &|| false, &|_| {}, || Ok((None, ())),
            || Err(DlError::new(code, "host refused")), |_| ()).unwrap_err();
        assert_eq!((err.code, err.detail.as_str()), (code, "host refused"));
        assert!(!roots.record(&f).exists());
    }
    fetch_plan(&plan, &|| false, &|_| {}, || Ok((None, ())), || Ok(()), |_| ()).unwrap();
    assert!(roots.record(&f).exists());
}

#[test]
fn truncated_cuda_receipt_repairs_only_the_owning_wheel() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let blas = tar(&[("cublas64.dll", b"abc", None), ("cublasLt64.dll", b"xyz", None)]);
    let runtime = tar(&[("cudart64.dll", b"def", None)]);
    let a = spec("models/test/_cublas.tgz", &blas, Extract::Flat);
    let b = spec("models/test/_cudart.tgz", &runtime, Extract::Flat);
    let c = component("cuda-test", vec![a.clone(), b.clone()], &[
        Marker { rel: "models/test/cublas64.dll", expect: 3 },
        Marker { rel: "models/test/cublasLt64.dll", expect: 3 },
        Marker { rel: "models/test/cudart64.dll", expect: 3 },
    ]);
    let plan = TransferPlan::addressed(root, &root.join("models"), vec![c.clone()],
        &[(c.id, a.dest_rel), (c.id, b.dest_rel)]).unwrap();
    let fetch = || installation::fetch(root, std::slice::from_ref(&c), plan.ids(), &|| false, &|_| {}, no_neighbor, |_| ());
    cached(root, &a, &blas);
    cached(root, &b, &runtime);
    fetch().unwrap();
    let intact = fs::read(record_path(root, &b)).unwrap();
    let path = root.join("models/test/cublas64.dll");
    write_record(root, &a, &[path]).unwrap();
    fs::remove_file(root.join("models/test/cublasLt64.dll")).unwrap();
    assert!(!plan.intact(&|| false).unwrap());
    assert!(plan.status(&c).missing.iter().any(|p| p == a.dest_rel));
    assert!(!plan.status(&c).missing.iter().any(|p| p == b.dest_rel));
    cached(root, &a, &blas);
    plan.check_space().unwrap();
    fetch().unwrap();
    assert!(plan.intact(&|| false).unwrap());
    assert_eq!(fs::read(root.join("models/test/cublasLt64.dll")).unwrap(), b"xyz");
    fetch().unwrap();
    assert_eq!(fs::read(record_path(root, &b)).unwrap(), intact);
}

#[test]
fn mixed_profile_uses_one_snapshot_for_cache_programs_receipts_and_removal() {
    let tmp = tempfile::tempdir().unwrap();
    let roots = Roots::new(&tmp.path().join("данные"), &tmp.path().join("音声"));
    let codec = spec("models/qwen3-tts/codec.gguf", b"abc", Extract::None);
    let dll = spec("models/qwen3-tts/qwen.dll", b"dll", Extract::None);
    let tools = tar(&[("bundle/helper.exe", b"cli", None)]);
    let bundle = spec("tools/app/tool.tgz", &tools, Extract::Flat);
    let runtime = tar(&[("pkg/ort.dll", b"ort", None)]);
    let native = spec("models/runtime/ort.tgz", &runtime, Extract::Tree);
    let weights = tar(&[("словарь", b"vocab", None)]);
    let extra = spec("models/qwen3-tts/extra.tgz", &weights, Extract::Flat);
    let all = [component("split-mixed", vec![codec.clone(), dll.clone(), bundle.clone(), native.clone(), extra.clone()], &[
        Marker { rel: "models/qwen3-tts/qwen.dll", expect: 3 },
        Marker { rel: "models/qwen3-tts/словарь", expect: 5 },
        Marker { rel: "tools/app/helper.exe", expect: 3 },
        Marker { rel: "models/runtime/pkg/ort.dll", expect: 3 },
    ])];
    let ids = [all[0].id.into()];
    let source = tmp.path().join("другая/qwen3-tts/codec.gguf");
    write(&source, b"abc");
    write(&roots.data.join(codec.dest_rel), b"old");
    for (f, data) in [(&dll, &b"dll"[..]), (&bundle, &tools), (&native, &runtime), (&extra, &weights)] {
        let part = roots.part(f);
        assert!(part.starts_with(&roots.models));
        write(&part, data);
        write(&done_manifest_path(&part), &0u64.to_le_bytes());
    }
    let status = installed::status_in(&roots, &all[0], None);
    assert_eq!(status.bytes_on_disk, all[0].size - codec.size);
    assert_eq!(status.space_needed, codec.size + 2 * (bundle.size + native.size + extra.size) + dll.size);
    let lookups = Cell::new(0);
    for _ in 0..2 {
        installation::check_space_in(&roots, &all, &ids).unwrap();
        installation::fetch_in(&roots,
            #[cfg(all(windows, target_arch = "x86_64"))]
            roots.data.as_path(),
            &all, &ids, &|| false, &|_| {}, |dest, size| {
                assert_eq!(dest, roots.models.join("qwen3-tts/codec.gguf"));
                assert_eq!(size, 3);
                lookups.set(lookups.get() + 1);
                Some((source.clone(), "dub".into()))
            }, |_| {}).unwrap();
        assert_eq!(lookups.get(), 1);
        assert!(installed::status_in(&roots, &all[0], None).installed);
        assert!(!roots.models.join("models").exists());
        assert!(roots.data.join("models/runtime/pkg/ort.dll").exists());
        assert!(roots.data.join("tools/app/helper.exe").exists());
        assert!(roots.models.join("qwen3-tts/qwen.dll.json").exists());
        assert_eq!(fs::read(roots.models.join("qwen3-tts/словарь")).unwrap(), b"vocab");
    }
    let record = roots.record(&extra);
    let original = fs::read(&record).unwrap();
    let mut forged: Value = serde_json::from_slice(&original).unwrap();
    assert_eq!(forged["files"][0]["path"], "models/qwen3-tts/словарь");
    assert_eq!(forged["archive"], extra.dest_rel);
    assert!(forged["digests"]["models/qwen3-tts/словарь"].is_string());
    forged["files"][0]["path"] = json!("models/qwen3-tts/../other");
    write(&record, &serde_json::to_vec(&forged).unwrap());
    write(&roots.models.join("other"), b"vocab");
    assert!(!installed::archive_installed_in(&roots, &extra));
    assert!(remove_files_in(&roots, &all, &ids, |_| vec![]).is_err());
    assert_eq!(fs::read(roots.models.join("other")).unwrap(), b"vocab");
    assert_eq!(fs::read(roots.target(codec.dest_rel)).unwrap(), b"abc");
    write(&record, &original);
    assert_eq!(remove_files_in(&roots, &all, &ids, |_| vec![]).unwrap().removed, ids);
    assert!(!roots.models.join("qwen3-tts").exists());
    assert_eq!(fs::read(roots.data.join(codec.dest_rel)).unwrap(), b"old");
    assert_eq!(fs::read(source).unwrap(), b"abc");
}

#[test]
fn storage_guard_serializes_writers_and_releases_on_unwind_or_error() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let models = data.join("models");
    let roots = Roots::new(data, &models);
    let all = [component("move-guard", vec![spec("models/app/file", b"abc", Extract::None)], &[])];
    let ids = ["move-guard".into()];
    let guard = try_claim_storage(data, &models).unwrap();
    assert_eq!(try_claim_storage(data, &models).err().unwrap().kind(), std::io::ErrorKind::WouldBlock);
    assert_eq!(failure(data, &all[0], &|| false).code, "busy");
    assert_eq!(remove_files_in(&roots, &all, &ids, |_| vec![]).unwrap_err().code, "busy");
    assert!(import_from_dir_in(&roots, &all, data, None, false, false).errors[0].starts_with("busy:"));
    std::thread::spawn(move || drop(guard)).join().unwrap();
    assert!(!data.join(".speech-txn/journal.json").exists());
    assert!(std::panic::catch_unwind(|| {
        let _guard = try_claim_storage(data, &models).unwrap();
        panic!("interrupted move");
    }).is_err());
    assert!(!data.join(".speech-txn/journal.json").exists());
    assert!(!import_from_dir_in(&roots, &all, &data.join("absent"), None, false, false).errors.is_empty());
    let next = data.join("новая");
    drop(try_claim_storage(data, &next).unwrap());
    for dir in [&models, &next] {
        assert_eq!(fs::read_dir(dir.join(".speech-txn")).unwrap().count(), 1);
    }
    recover_installation(data, &next).unwrap();
}

#[test]
fn cached_integrity_is_bound_to_the_pin_and_honors_cancellation() {
    let temp = tempfile::tempdir().unwrap();
    let roots = Roots::new(temp.path(), &temp.path().join("models"));
    let file = spec("models/test/codec", b"abc", Extract::None);
    write(&roots.target(file.dest_rel), b"abc");
    assert!(matches_digest(&roots, file.dest_rel, file.sha256, &|| false).unwrap());
    assert!(matches_digest(&roots, file.dest_rel, file.sha256, &|| panic!("unexpected rehash")).unwrap());
    let plan = TransferPlan::full(&roots.data, &roots.models,
        vec![component("codec", vec![file.clone()], &[])], &["codec".into()]).unwrap();
    assert_eq!(plan.intact(&|| true).unwrap_err().code, CANCELLED);
    assert!(!matches_digest(&roots, file.dest_rel, "wrong", &|| false).unwrap());
    assert!(plan.intact(&|| false).unwrap());
}

#[cfg(unix)]
#[test]
fn losing_execute_permission_marks_the_server_archive_for_repair() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let bytes = tar(&[("audiocpp_server", b"abc", None)]);
    let f = spec("tools/audiocpp-cpu/_server.tgz", &bytes, Extract::Flat);
    let c = component("audiocpp-cpu", vec![f.clone()], &[]);
    let plan = TransferPlan::full(root, &root.join("models"), vec![c.clone()], &[c.id.into()]).unwrap();
    cached(root, &f, &bytes);
    let repair = || fetch_plan(&plan, &|| false, &|_| {}, || Ok((None, ())), || Ok(()), |_| ()).unwrap();
    repair();
    let server = root.join("tools/audiocpp-cpu/audiocpp_server");
    fs::set_permissions(server, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(plan.status(&c).missing, [f.dest_rel]);
    assert!(!plan.intact(&|| false).unwrap());
    repair();
    assert!(plan.status(&c).installed);
    assert!(plan.intact(&|| false).unwrap());
}

#[test]
#[cfg(windows)]
fn same_windows_generation_does_not_hide_damage_or_restoration() {
    let temp = tempfile::tempdir().unwrap();
    let part = temp.path().join("model.part");
    let pin = spec("models/model", b"abc", Extract::None);
    write(&part, b"xyz");
    let generation = opened_identity(&File::open(&part).unwrap()).unwrap();
    // Two in-place writes can share both Windows timestamps and the file ID.
    let matches = || cached_digest(part.clone(), pin.sha256, &|| false, || Ok(generation.clone())).unwrap();
    assert!(!matches());
    write(&part, b"abc");
    assert!(matches());
    write(&part, b"xyz");
    assert!(!matches());
}

#[test]
fn whole_file_parts_without_offsets_need_only_publication_space() {
    let temp = tempfile::tempdir().unwrap();
    let roots = Roots::new(temp.path(), &temp.path().join("external"));
    for (kind, stage) in [(Extract::None, 3), (Extract::Flat, 6)] {
        let f = spec("models/test/archive.zip", b"abc", kind);
        let space = || installation::admission_space(&roots, &f, &mut storage::Budget::default()).unwrap();
        write(&roots.part(&f), b"xyz");
        assert_eq!(space(), (0, stage + 3));
        write(&roots.part(&f), b"abc");
        assert_eq!(space(), (3, stage));
        let c = component("qwen3-tts-engine", vec![f.clone()], &[]);
        for status in [status_at(&roots.data, &roots.models, &c), summary_at(&roots.data, &roots.models, &c)] {
            assert_eq!((status.bytes_on_disk, status.space_needed), (3, stage));
        }
        if kind == Extract::None {
            write(&roots.target(f.dest_rel), b"xyz");
            let status = status_at(&roots.data, &roots.models, &c);
            assert!(!status.installed);
            assert_eq!(status.space_needed, stage);
        }
        assert!(!done_manifest_path(&roots.part(&f)).exists());
        if kind == Extract::None {
            installation::fetch_in(&roots,
                #[cfg(all(windows, target_arch = "x86_64"))]
                roots.data.as_path(),
                &[c], &["qwen3-tts-engine".into()], &|| false,
                &|event| assert_ne!(event["phase"], "download"), no_neighbor, |_| ()).unwrap();
            assert_eq!(fs::read(roots.target(f.dest_rel)).unwrap(), b"abc");
        }
    }
}

#[test]
fn sparse_cache_credits_only_distinct_completed_offsets_and_rejects_bad_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let roots = Roots::new(tmp.path(), &tmp.path().join("chosen"));
    let mut f = spec("models/язык/model.bin", b"x", Extract::None);
    f.size = CHUNK + 5;
    let part = roots.part(&f);
    write(&part, b"");
    File::options().write(true).open(&part).unwrap().set_len(f.size).unwrap();
    let pending = || installation::pending_file_space(&roots, &f, false, &mut storage::Budget::default()).unwrap();
    assert_eq!(pending(), (0, f.size));
    let done = done_manifest_path(&part);
    write(&done, &[CHUNK, CHUNK, 1, 2 * CHUNK].map(u64::to_le_bytes).concat());
    assert_eq!(pending(), (0, f.size), "bare offsets cannot authenticate a chunk");
    let hash = Sha256::digest([0u8; 5]).into();
    verified_parts::append(&mut File::create(&done).unwrap(), &f, CHUNK, &hash).unwrap();
    assert_eq!(pending(), (5, f.size - 5));
    verified_parts::append(&mut File::options().append(true).open(&done).unwrap(), &f, CHUNK, &hash).unwrap();
    assert_eq!(pending(), (0, f.size), "duplicate journal entries are not resumable");
    fs::remove_file(&done).unwrap();
    fs::create_dir(&done).unwrap();
    let all = [component("bad-cache-path", vec![f], &[])];
    assert!(installation::check_space_in(&roots, &all, &["bad-cache-path".into()]).is_err());
    assert_eq!(ensure_space(&part, 1).unwrap_err().code, "io");
    assert_eq!(ensure_space(tmp.path(), u64::MAX).unwrap_err().code, "disk_space");
}

#[test]
fn same_size_wrong_second_direct_leaves_previous_program_and_receipt() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let first = spec("tools/app/run", b"new", Extract::None);
    let last = spec("models/app/last", b"pin", Extract::None);
    write(&root.join(first.dest_rel), b"old");
    write(&record_path(root, &first), b"old receipt");
    cached(root, &first, b"new");
    cached(root, &last, b"bad");
    let c = component("bad-second", vec![first.clone(), last.clone()], &[]);
    assert_eq!(failure(root, &c, &|| false).code, "hash_mismatch");
    recovered(root);
    assert_eq!(fs::read(root.join(first.dest_rel)).unwrap(), b"old");
    assert_eq!(fs::read(record_path(root, &first)).unwrap(), b"old receipt");
    assert_eq!(fs::read(part_path(root, &first)).unwrap(), b"new");
    assert_eq!(resumed_bytes(&part_path(root, &first), first.size), first.size);
    assert!(!root.join(last.dest_rel).exists());
    assert!(!part_path(root, &last).exists());
}

#[test]
fn invalid_final_archive_cannot_publish_a_direct_or_an_earlier_archive() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let first = spec("models/app/first", b"new", Extract::None);
    let data = tar(&[("bundle/a.dll", b"new", None), ("bundle/new.dll", b"extra", None)]);
    let archive = spec("models/app/a.tgz", &data, Extract::Flat);
    let last = spec("tools/app/b.tgz", b"not gzip", Extract::Tree);
    write(&root.join("models/app/a.dll"), b"old");
    write(&record_path(root, &archive), b"previous");
    cached(root, &first, b"new");
    cached(root, &archive, &data);
    cached(root, &last, b"not gzip");
    let c = component("bad-last", vec![first.clone(), archive.clone(), last], &[]);
    assert_eq!(failure(root, &c, &|| false).code, "extract");
    recovered(root);
    assert_eq!(fs::read(root.join("models/app/a.dll")).unwrap(), b"old");
    assert_eq!(fs::read(record_path(root, &archive)).unwrap(), b"previous");
    assert_eq!(fs::read(part_path(root, &archive)).unwrap(), data);
    assert!(!root.join("models/app/new.dll").exists());
    assert!(!root.join(first.dest_rel).exists());
}

#[test]
fn cancellation_between_replacements_and_final_verification_roll_back() {
    for cancel_early in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let app = spec("tools/app/run", b"new", Extract::None);
        let dest = root.join(app.dest_rel);
        let record = record_path(root, &app);
        let last = spec("models/app/extra", b"extra", Extract::None);
        write(&dest, b"old");
        write(&record, b"prior receipt");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&dest, fs::Permissions::from_mode(0o640)).unwrap();
        }
        cached(root, &app, b"new");
        cached(root, &last, b"extra");
        let anchor = spec("models/app/anchor", b"pin", Extract::None);
        let path = root.join(anchor.dest_rel);
        write(&path, b"pin");
        let marks: &'static [Marker] = &[Marker { rel: "models/app/extra", expect: 5 }];
        let c = component("rollback", vec![app.clone(), last.clone(), anchor], marks);
        let changed = Cell::new(false);
        let final_state = Cell::new(false);
        let error = failure(root, &c, &|| {
            if fs::read(&dest).unwrap() == b"new" {
                changed.set(true);
                if root.join(last.dest_rel).exists() && !final_state.replace(true) {
                    write(&path, b"bad");
                }
                return cancel_early;
            }
            false
        });
        assert!(changed.get());
        assert_eq!(final_state.get(), !cancel_early);
        assert_eq!(error.code, if cancel_early { CANCELLED } else { "io" });
        recovered(root);
        assert_eq!(fs::read(&dest).unwrap(), b"old");
        assert_eq!(fs::read(record).unwrap(), b"prior receipt");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(dest).unwrap().permissions().mode() & 0o777, 0o640);
        }
        assert!(!root.join(last.dest_rel).exists());
        for p in [&app, &last] {
            assert_eq!(resumed_bytes(&part_path(root, p), p.size), p.size);
        }
    }
}

#[test]
fn changed_second_destination_aborts_replace_and_restores_first() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let first = spec("models/a", b"one", Extract::None);
    let second = spec("models/b", b"two", Extract::None);
    write(&root.join(first.dest_rel), b"old");
    cached(root, &first, b"one");
    cached(root, &second, b"two");
    let c = component("replace-failure", vec![first, second], &[]);
    let error = failure(root, &c, &|| {
        if fs::read(root.join("models/a")).unwrap() == b"one" {
            write(&root.join("models/b"), b"external");
        }
        false
    });
    assert!(error.detail.contains("component file changed"), "{error}");
    recovered(root);
    assert_eq!(fs::read(root.join("models/a")).unwrap(), b"old");
    assert_eq!(fs::read(root.join("models/b")).unwrap(), b"external");
}

#[test]
fn writer_contention_and_recovery_error_are_not_disk_space_or_cancellation() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let c = component("writer", vec![spec("models/b", b"new", Extract::None)], &[]);
    let writer = transaction::Transaction::begin(root, &root.join("models")).unwrap();
    assert_eq!(failure(root, &c, &|| false).code, "busy");
    drop(writer);
    recovered(root);
    write(&root.join(".speech-txn/journal.json"), b"bad");
    let error = failure(root, &c, &|| false);
    assert_eq!(error.code, "io");
    assert!(error.detail.contains("journal.json"));
    assert_eq!(fs::read(root.join(".speech-txn/journal.json")).unwrap(), b"bad");
}

#[test]
fn shared_pin_order_claim_repeat_and_receipt_repair_without_transfer() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let app = spec("tools/test/run", b"new", Extract::None);
    let other = spec("tools/test/run", b"bad", Extract::None);
    let all = [
        component("shared-one", vec![app.clone()], &[Marker { rel: "tools/test/run", expect: 3 }]),
        component("shared-two", vec![app.clone()], &[]),
        component("alternative", vec![other], &[]),
    ];
    let ids = ["shared-two".into(), "shared-one".into()];
    let conflict = ["shared-one".into(), "alternative".into()];
    let failed: Result<(), _> = installation::fetch(root, &all, &conflict, &|| false, &|_| {}, no_neighbor, |_| panic!());
    assert_eq!(failed.unwrap_err().code, "invalid_installation");
    assert!(!root.join(".speech-txn").exists());
    cached(root, &app, b"new");
    let calls = Cell::new(0);
    for round in 0..3 {
        if round == 2 {
            fs::remove_file(record_path(root, &app)).unwrap();
            installation::check_space(root, &all, &ids).unwrap();
            assert!(!record_path(root, &app).exists());
        }
        let result = installation::fetch(root, &all, &ids, &|| false, &|_| {}, no_neighbor, |selected| {
            assert_eq!(selected.iter().map(|c| c.id).collect::<Vec<_>>(), ["shared-one", "shared-two"]);
            assert!(try_claim(&ids).is_none());
            assert!(!root.join(".speech-txn/journal.json").exists());
            assert_eq!(read_record(root, &app).unwrap().sha256, app.sha256);
            assert_eq!(fs::read(root.join(app.dest_rel)).unwrap(), b"new");
            assert!(!part_path(root, &app).exists());
            calls.set(calls.get() + 1);
            43
        }).unwrap();
        assert_eq!(result, 43);
        assert_eq!(calls.get(), round + 1);
        assert!(try_claim(&ids).is_some());
    }
    write(&part_path(root, &app), b"zzz");
    assert_eq!(fs::read(root.join(app.dest_rel)).unwrap(), b"new");
}

#[test]
fn wrong_or_unreadable_neighbor_schedules_download_before_any_replacement() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let app = spec("tools/same/prog", b"new", Extract::None);
    let dest = root.join(app.dest_rel);
    let record = record_path(root, &app);
    let wrong = root.join("other/same/prog");
    write(&dest, b"old");
    write(&record, b"previous");
    write(&wrong, b"bad");
    let c = component("neighbor-rejected", vec![app], &[]);
    for candidate in [&wrong, &root.join("missing/same/prog")] {
        let downloading = Cell::new(false);
        let result: Result<(), _> = installation::fetch(
            root, std::slice::from_ref(&c), &[c.id.into()], &|| downloading.get(),
            &|event| {
                assert_ne!(event["phase"], "taken");
                if event["phase"] == "download" {
                    downloading.set(true);
                }
            },
            |_, _| Some((candidate.to_owned(), "dub".into())), |_| panic!("completed on cancellation"),
        );
        assert_eq!(result.unwrap_err().code, CANCELLED);
        assert!(downloading.get());
        assert!(!lock(taken()).contains_key(c.id));
        assert_eq!(fs::read(&dest).unwrap(), b"old");
        assert_eq!(fs::read(&record).unwrap(), b"previous");
        assert_eq!(fs::read(&wrong).unwrap(), b"bad");
    }
}

#[test]
fn canceled_neighbor_check_and_changed_after_lookup_do_not_publish() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let app = spec("tools/same/prog", b"new", Extract::None);
    let source = root.join("other/same/prog");
    let dest = root.join(app.dest_rel);
    let record = record_path(root, &app);
    write(&dest, b"previous");
    write(&record, b"old receipt");
    let c = component("neighbor-race", vec![app], &[]);
    for cancel in [true, false] {
        write(&source, b"new");
        let verified = Cell::new(false);
        let result: Result<(), _> = installation::fetch(
            root, std::slice::from_ref(&c), &[c.id.into()], &|| {
                if !verified.get() {
                    return false;
                }
                if !cancel {
                    write(&source, b"bad");
                    verified.set(false);
                }
                cancel
            },
            &|event| {
                assert_eq!(event["phase"], "verify");
                verified.set(true);
            },
            |_, _| Some((source.clone(), "dub".into())), |_| panic!("unexpected completion"),
        );
        assert_eq!(result.unwrap_err().code, if cancel { CANCELLED } else { "hash_mismatch" });
        assert!(!lock(taken()).contains_key(c.id));
        assert_eq!(fs::read(&dest).unwrap(), b"previous");
        assert_eq!(fs::read(&record).unwrap(), b"old receipt");
    }
}

#[test]
fn neighbor_is_private_until_commit_and_cannot_change_its_source() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let app = spec("tools/same/prog", b"new", Extract::None);
    let source = root.join("neighbor/same/prog");
    write(&source, b"new");
    let dest = root.join(app.dest_rel);
    write(&dest, b"old");
    let alias = root.join("alias");
    fs::hard_link(&source, &alias).unwrap();
    let id = "neighbor-private";
    let ids = [id.into()];
    let lookup = |path: &Path, size| {
        assert_eq!(path.file_name().unwrap(), "prog");
        assert_eq!(path.parent().unwrap().file_name().unwrap(), "same");
        assert_eq!(size, 3);
        Some((source.clone(), "dub".to_string()))
    };
    let c = component(id, vec![app.clone()], &[]);
    let result: Result<(), _> = installation::fetch(root, std::slice::from_ref(&c), &ids,
        &|| fs::read(&dest).unwrap() == b"new", &|_| {}, lookup, |_| panic!());
    assert_eq!(result.unwrap_err().code, CANCELLED);
    assert!(!lock(taken()).contains_key(id));
    assert_eq!(fs::read(&dest).unwrap(), b"old");
    installation::fetch(root, &[c], &ids, &|| false, &|_| {}, lookup, |_| {
        assert_eq!(lock(taken()).get(id).unwrap(), "dub");
    }).unwrap();
    assert_eq!(fs::read(&dest).unwrap(), b"new");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&alias).unwrap().permissions().mode() & 0o111, 0);
        assert_eq!(fs::metadata(&dest).unwrap().permissions().mode() & 0o111, 0o111);
    }
    write(&dest, b"edit");
    assert_eq!(fs::read(alias).unwrap(), b"new");
}

#[test]
fn writable_cache_cannot_alias_installed_data() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let f = spec("models/app/program", b"new", Extract::None);
    write(&root.join(f.dest_rel), b"original");
    fs::hard_link(root.join(f.dest_rel), part_path(root, &f)).unwrap();
    let c = component("linked-cache", vec![f.clone()], &[]);
    assert_eq!(failure(root, &c, &|| false).code, "invalid_installation");
    assert_eq!(fs::read(root.join(f.dest_rel)).unwrap(), b"original");
}

#[test]
fn unsafe_names_links_collisions_and_receipt_aliases_fail_in_private_tree() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(&root.join("outside"), b"user");
    for data in [
        tar(&[("../../outside", b"bad", None)]),
        tar(&[("C:/outside", b"bad", None)]),
        tar(&[("/outside", b"bad", None)]),
        tar(&[("path/a", b"x", None), ("other/A", b"y", None)]),
        tar(&[("dir", b"x", None), ("dir/item", b"y", None)]),
        tar(&[("file", b"", Some("../outside"))]),
        tar(&[("file", b"", Some("absent"))]),
        tar(&[("a", b"", Some("b")), ("b", b"", Some("a"))]),
        tar(&[(".speech-txn/anything", b"x", None)]),
        tar(&[(".speech-owned/anything", b"x", None)]),
        tar(&[("app.tgz.json", b"bad", None)]),
        tar(&[("target.part.done", b"bad", None)]),
    ] {
        let f = spec("models/app/app.tgz", &data, Extract::Flat);
        cached(root, &f, &data);
        let c = component("unsafe-archive", vec![f.clone()], &[]);
        assert!(matches!(failure(root, &c, &|| false).code, "extract" | "invalid_installation"));
        assert!(!record_path(root, &f).exists());
        assert_eq!(fs::read(root.join("outside")).unwrap(), b"user");
    }
}

#[test]
fn tree_and_local_soname_chain_use_final_paths_and_skip_stubs() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let tree = tar(&[("pkg/lib/runtime", b"runtime", None)]);
    let first = spec("models/runtime/a.tgz", &tree, Extract::Tree);
    let (lib, alias, last) = if cfg!(windows) {
        ("lib.dll", "alias.dll", "last.dll")
    } else {
        ("lib.so.1.2", "lib.so.1", "lib.so")
    };
    let libs = tar(&[
        (&format!("pkg/{last}"), b"", Some(alias)),
        (&format!("pkg/{alias}"), b"", Some(&format!("./{lib}"))),
        (&format!("stubs/{lib}"), b"stub", None),
        (&format!("pkg/{lib}"), b"real", None),
    ]);
    let second = spec("models/libs/b.tgz", &libs, Extract::Libs);
    cached(root, &first, &tree);
    cached(root, &second, &libs);
    let c = component("tree-libs", vec![first.clone(), second.clone()], &[Marker { rel: "models/runtime/pkg/lib/runtime", expect: 7 }]);
    for _ in 0..2 {
        installation::fetch(root, std::slice::from_ref(&c), &[c.id.into()], &|| false, &|_| {}, no_neighbor, |_| {}).unwrap();
        assert!(archive_installed(root, &second));
        let record = read_record(root, &first).unwrap();
        assert_eq!(record.files[0].path, "models/runtime/pkg/lib/runtime");
        assert_eq!(record.files[0].size, 7);
        let link = root.join("models/libs").join(last);
        assert_eq!(fs::read(&link).unwrap(), b"real");
        #[cfg(unix)]
        assert_eq!(fs::read_link(link).unwrap(), Path::new(lib));
    }
}

#[test]
fn separate_pick_receipts_together_supply_the_program_pair() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut files = Vec::new();
    let mut markers = Vec::new();
    for (&name, rel) in FFMPEG_PICK.iter().zip(["tools/media/_ffmpeg.tgz", "tools/media/_ffprobe.tgz"]) {
        let data = tar(&[(name, b"bin", None)]);
        let f = spec(rel, &data, Extract::Pick);
        cached(root, &f, &data);
        markers.push(Marker { rel: format!("tools/media/{name}").leak(), expect: 3 });
        files.push(f);
    }
    let c = component("split-media", files, markers.leak());
    let plan = TransferPlan::full(root, &root.join("models"), vec![c.clone()], &[c.id.into()]).unwrap();
    for _ in 0..2 {
        plan.check_space().unwrap();
        installation::fetch(root, std::slice::from_ref(&c), plan.ids(), &|| false, &|_| {}, no_neighbor, |_| ()).unwrap();
        assert!(plan.intact(&|| false).unwrap());
        assert!(plan.status(&c).installed);
        for f in c.files {
            assert_eq!(read_record(root, f).unwrap().files.len(), 1);
        }
    }
}

#[test]
fn addressed_archive_ignores_the_alternative_and_budgets_same_size_corruption() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let codec = spec("models/test/codec", b"abc", Extract::None);
    let data = tar(&[("selected.dll", b"dll", None)]);
    let archive = spec("models/test/_engine.tgz", &data, Extract::Flat);
    let alternative = spec(archive.dest_rel, b"alternative", Extract::Flat);
    let a = component("codec-only", vec![codec.clone(), alternative], &[
        Marker { rel: "models/test/unselected.dll", expect: 3 },
    ]);
    let b = component("selected-engine", vec![archive.clone()], &[
        Marker { rel: "models/test/selected.dll", expect: 3 },
    ]);
    let addresses = [(a.id, codec.dest_rel), (b.id, archive.dest_rel)];
    let plan = TransferPlan::addressed(root, &root.join("models"), vec![a, b], &addresses).unwrap();
    cached(root, &codec, b"abc");
    cached(root, &archive, &data);
    fetch_plan(&plan, &|| false, &|_| {}, || Ok((None, ())), || Ok(()), |_| ()).unwrap();
    assert!(plan.intact(&|| false).unwrap());
    assert!(!root.join("models/test/unselected.dll").exists());
    for (pin, path, original) in [
        (&codec, codec.dest_rel, b"abc"), (&archive, "models/test/selected.dll", b"dll"),
    ] {
        // Only a pin requiring repair should consult its cache for space credit.
        let part = part_path(root, pin);
        fs::create_dir_all(&part).unwrap();
        plan.check_space().unwrap();
        write(&root.join(path), b"bad");
        assert!(!plan.intact(&|| false).unwrap());
        assert_eq!(plan.check_space().unwrap_err().code, "invalid_installation");
        write(&root.join(path), original);
        fs::remove_dir(part).unwrap();
    }
}

#[test]
fn pick_requires_both_programs_even_with_old_probe_present() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let data = tar(&[(FFMPEG_PICK[0], b"one", None)]);
    let f = spec("tools/media/media.tgz", &data, Extract::Pick);
    cached(root, &f, &data);
    let probe = root.join("tools/media").join(FFMPEG_PICK[1]);
    write(&probe, b"old");
    let c = component("pick-pair", vec![f], &[]);
    assert!(failure(root, &c, &|| false).detail.contains("missing program"));
    assert!(!root.join("tools/media").join(FFMPEG_PICK[0]).exists());
    assert_eq!(fs::read(probe).unwrap(), b"old");
}

#[test]
fn removal_requires_ownership_even_for_a_matching_digest_in_the_same_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let roots = Roots::new(root, &root.join("models"));
    let bytes = tar(&[("app", b"exe", None), ("payload.txt", b"data", None), ("lib.dll", b"lib", None)]);
    let archive = spec("models/app/app.tgz", &bytes, Extract::Flat);
    cached(root, &archive, &bytes);
    let all = [component("remove-owned", vec![archive.clone()], &[Marker { rel: "models/app/app", expect: 3 }])];
    let ids = [all[0].id.into()];
    installation::fetch(root, &all, &ids, &|| false, &|_| {}, no_neighbor, |_| {}).unwrap();
    let record = roots.record(&archive);
    let mut forged: Value = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
    let rel = "models/app/notes.txt";
    let notes = roots.target(rel);
    write(&notes, b"user");
    forged["files"].as_array_mut().unwrap().push(json!({"path":rel,"size":4}));
    forged["digests"][rel] = json!(sha256_file(&notes, &|| false).unwrap().unwrap());
    write(&record, &serde_json::to_vec(&forged).unwrap());

    let report = remove_files_in(&roots, &all, &ids, |_| vec![]).unwrap();
    assert_eq!(report.removed, ids);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert!(notes.is_file(), "a forged receipt removed the user's file");
    assert_eq!(fs::read(notes).unwrap(), b"user");
    for file in ["app", "payload.txt", "lib.dll", "app.tgz.json"] {
        assert!(!roots.models.join("app").join(file).exists(), "{file}");
    }
}

#[test]
fn a_receipt_without_the_installing_profiles_witness_cannot_authorize_extra_files() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("source");
    let owner = Roots::new(&root, &root.join("models"));
    let other = Roots::new(&tmp.path().join("other"), &owner.models);
    let bytes = tar(&[("app", b"exe", None), ("lib.dll", b"lib", None)]);
    let archive = spec("models/app/app.tgz", &bytes, Extract::Flat);
    cached(&root, &archive, &bytes);
    let all = [component("remove-unproven", vec![archive.clone()], &[Marker { rel: "models/app/app", expect: 3 }])];
    let ids = [all[0].id.into()];
    installation::fetch(root.as_path(), &all, &ids, &|| false, &|_| {}, no_neighbor, |_| {}).unwrap();
    assert!(installed::archive_installed_in(&other, &archive));
    let report = remove_files_in(&other, &all, &ids, |_| vec![]).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert!(!other.target("models/app/app").exists());
    assert!(!other.record(&archive).exists());
    assert_eq!(fs::read(other.target("models/app/lib.dll")).unwrap(), b"lib");
}

#[test]
fn retire_only_owned_unchanged_unshared_members_even_with_forged_receipt() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let first = tar(&[
        ("app", b"old", None), ("retire.dll", b"old", None),
        ("modified.dll", b"old", None), ("shared.dll", b"old", None),
    ]);
    let archive = spec("models/app/app.tgz", &first, Extract::Flat);
    let id = "update";
    cached(root, &archive, &first);
    let c = component(id, vec![archive.clone()], &[]);
    installation::fetch(root, &[c], &[id.into()], &|| false, &|_| {}, no_neighbor, |_| {}).unwrap();
    let outside = root.join("outside");
    write(&outside, b"user");
    write(&root.join("models/app/modified.dll"), b"mod");
    write(&root.join("models/app/notes.txt"), b"user");
    let path = record_path(root, &archive);
    let mut r: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for target in ["models/app/../../outside", "models/app/notes.txt"] {
        r["files"].as_array_mut().unwrap().push(json!({"path": target, "size": 4}));
        r["digests"][target] = json!(sha256_file(&outside, &|| false).unwrap().unwrap());
    }
    write(&path, &serde_json::to_vec(&r).unwrap());
    let next = tar(&[("app", b"new", None)]);
    let replacement = spec(archive.dest_rel, &next, Extract::Flat);
    cached(root, &replacement, &next);
    let all = [
        component(id, vec![replacement], &[]),
        component("shared-owner", vec![spec("models/app/shared.dll", b"old", Extract::None)], &[]),
    ];
    installation::fetch(root, &all, &[id.into()], &|| false, &|_| {}, no_neighbor, |_| {}).unwrap();
    assert!(!root.join("models/app/retire.dll").exists());
    assert_eq!(fs::read(root.join("models/app/app")).unwrap(), b"new");
    assert_eq!(fs::read(root.join("models/app/modified.dll")).unwrap(), b"mod");
    assert_eq!(fs::read(root.join("models/app/shared.dll")).unwrap(), b"old");
    assert_eq!(fs::read(root.join("models/app/notes.txt")).unwrap(), b"user");
    assert_eq!(fs::read(outside).unwrap(), b"user");
}

#[test]
fn unrelated_receipt_and_foreign_tree_do_not_authorize_removal() {
    for (extract, old_archive, old_app, library, new_app) in [
        (Extract::Flat, "models/app/other.tgz", "app", "other.dll", "app"),
        (Extract::Flat, "models/app/app.tgz", "other", "other.dll", "app"),
        (Extract::Tree, "models/app/app.tgz", "pkg/bin/app", "private/other.dll", "pkg/bin/app"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let first = tar(&[(old_app, b"old", None), (library, b"user", None)]);
        let prior = spec(old_archive, &first, extract);
        cached(root, &prior, &first);
        let old = component("unrelated", vec![prior.clone()], &[]);
        installation::fetch(root, &[old], &["unrelated".into()], &|| false, &|_| {}, no_neighbor, |_| {}).unwrap();
        let next = tar(&[(new_app, b"new", None)]);
        let current = spec("models/app/app.tgz", &next, extract);
        if old_archive != current.dest_rel {
            fs::copy(record_path(root, &prior), record_path(root, &current)).unwrap();
        }
        cached(root, &current, &next);
        let markers: &'static [Marker] = if extract == Extract::Tree {
            &[Marker { rel: "models/app/pkg/bin/app", expect: 3 }]
        } else {
            &[Marker { rel: "models/app/app", expect: 3 }]
        };
        let c = component("replacement", vec![current], markers);
        installation::fetch(root, &[c], &["replacement".into()], &|| false, &|_| {}, no_neighbor, |_| {}).unwrap();
        assert_eq!(fs::read(root.join("models/app").join(new_app)).unwrap(), b"new");
        assert_eq!(fs::read(root.join("models/app").join(library)).unwrap(), b"user");
    }
}

#[test]
#[ignore = "network: run alone; public test image, no model or credentials"]
fn xet_fixture() {
    assert!(std::env::var("HF_TOKEN").unwrap_or_default().is_empty());
    let url = "https://huggingface.co/datasets/huggingface/documentation-images/resolve/main/cats.png";
    let sha256 = "33e53e0656ed8336c87a0e6f6441e3d75c4d64c3af225b11fca44fe95a8bc487";
    let size = 677543;
    let c = component("fixture", vec![FileSpec {
        url, dest_rel: "models/fixture.png", size, sha256, extract: Extract::None,
    }], &[]);
    let f = &c.files[0];
    for mirror in [false, true] {
        set_hf_mirror(mirror);
        let tmp = tempfile::tempdir().unwrap();
        let roots = Roots::new(tmp.path(), &tmp.path().join("models"));
        let p = Planned { ci: 0, f, part: roots.part(f) };
        let source = DownloadSources::new(f, &[]);
        let transfer = hf_transfer::connect(source.current().1, size).unwrap().expect("Xet handshake");
        let mut slice = Vec::new();
        transfer.read(1024..4096, &|| false, |b| { slice.extend_from_slice(b); Ok(()) }).unwrap();
        download_parts(&roots, &[&c], &[&p], &Default::default(), &|| false, &|_| {}).unwrap();
        let bytes = fs::read(&p.part).unwrap();
        assert_eq!(slice, &bytes[1024..4096]);
        assert_eq!(spec("unused", &bytes, Extract::None).sha256, sha256);
        println!("mirror={mirror} Xet range and full file verified: {size} bytes");
    }
    set_hf_mirror(false);
}

#[test]
fn xet_resume_records_only_complete_blocks_across_stream_boundaries() {
    let tmp = tempfile::tempdir().unwrap();
    let part = tmp.path().join("test.part");
    let bytes = vec![17; CHUNK as usize + 19];
    let pin = spec("test", &bytes, Extract::None);
    let file = File::create(&part).unwrap();
    file.set_len(pin.size).unwrap();
    let done = Mutex::new(File::create(done_manifest_path(&part)).unwrap());
    let count = AtomicU64::new(0);
    let mut first = Checkpoints::new(&pin, &file, &done, &count, 0);
    first.push(&bytes[..71]).unwrap();
    first.push(&bytes[71..bytes.len()-3]).unwrap();
    assert_eq!(first.committed, CHUNK);
    let read = || verified_parts::read(&part, pin.size, Some(pin.sha256), &|| false).unwrap();
    assert_eq!(read().len(), 1);
    count.store(first.committed, Ordering::Relaxed);
    let mut resume = Checkpoints::new(&pin, &file, &done, &count, first.committed);
    resume.push(&bytes[CHUNK as usize..]).unwrap();
    assert_eq!(read().len(), 2);
    assert_eq!(count.load(Ordering::Relaxed), pin.size);
    assert_eq!(fs::read(&part).unwrap(), bytes);
}
