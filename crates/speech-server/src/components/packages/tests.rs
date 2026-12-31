use super::*;
use super::super::{apply_to_manifest, built_in, channel, parse, tests::TEST_KEYS, variants::BUILDS};
use serde_json::{json, Value};

impl Snapshot {
    pub(crate) fn without_packages() -> Self {
        let envelope: Value = serde_json::from_str(super::super::tests::TEST_JSON).unwrap();
        snapshot(&envelope)
    }
}

fn document() -> Value {
    let mut envelope: Value = serde_json::from_str(super::super::tests::TEST_JSON).unwrap();
    envelope["packages"] = json!({
        "format":1,
        "files":[{
            "file_id":"model","role":"weights","root":"models",
            "path":"langid-voxlingua107/lang-id-voxlingua107-ecapa-Q8_0.gguf",
            "url":"https://example.org/model","bytes":17,"sha256":"b".repeat(64),"extract":"none"
        }],
        "units":[{
            "unit_id":"langid","kind":"model","family":"analysis",
            "label":{"en":"Language","ru":"Язык","zh":"语言","es":"Idioma","fr":"Langue","pt":"Idioma"},
            "releases":[{
                "release_id":"one","version":"1","order":1,"protocol":"langid","abi":"gguf",
                "builds":[{"os":"any","arch":"any","backend":"any","variant":"q8_0",
                    "roles":[{"role":"weights","file_id":"model"}]}]
            }]
        }]
    });
    envelope
}

fn snapshot(doc: &Value) -> Snapshot {
    let json = serde_json::to_vec(doc).unwrap();
    Snapshot::from_loaded(Arc::new(Loaded {
        package_digest: Default::default(),
        catalogue: parse(&json).unwrap(), json, signature: Vec::new(), source: "downloaded",
    }))
}

#[test]
fn cached_digest_follows_the_exact_catalogue_not_the_source_name() {
    use sha2::Digest;
    let mut doc = document();
    let first = snapshot(&doc);
    let same = Snapshot::from_loaded(first.loaded.clone());
    assert_eq!(first.loaded.package_digest.get(), Some(&same.digest()));
    doc["packages"]["files"][0]["bytes"] = json!(18);
    let replacement = snapshot(&doc);
    assert_ne!(first.digest(), replacement.digest());
    for snap in [first, same, replacement] {
        assert_eq!(snap.digest(), <[u8; 32]>::from(sha2::Sha256::digest(&snap.loaded.json)));
    }
}

fn choose(snapshot: &Snapshot, id: &str) -> Result<Selection> {
    snapshot.resolve(Build::Cpu, &[id.into()], &BTreeMap::new(), BTreeMap::new())
}

#[test]
fn profile_fragment_slot_policy_is_unique_and_scoped() {
    let table = include_str!("../../engines/profiles/slot_names.tsv");
    let mut previous = "";
    let mut count = 0;
    for line in table.lines() {
        let columns: Vec<_> = line.split('\t').collect();
        assert_eq!(columns.len(), 3);
        let [name, owner, stages] = columns.as_slice() else { unreachable!() };
        assert!(*name > previous);
        assert!(name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'));
        assert!(["audio", "tts", "analysis", "-"].contains(owner));
        let stages: Vec<_> = stages.split(',').collect();
        assert!(stages.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(stages.iter().all(|stage| ["asr", "live", "tts", "vc", "ops", "duplex"].contains(stage)));
        if *name == "haru" { assert_eq!((*owner, stages.as_slice()), ("audio", ["duplex"].as_slice())); }
        previous = name;
        count += 1;
    }
    // The former standalone GigaAM and Nemotron diarization slots have
    // merged with the corresponding audio.cpp implementations.
    assert_eq!(count, 42);
    for line in ["delta_giga_asr\taudio\tasr,live", "delta_nemo_diar\tanalysis\tasr",
        "tcpp_turn\tanalysis\tlive", "tcpp_vocab\tanalysis\tasr"] {
        assert!(table.lines().any(|entry| entry == line), "{line}");
    }
    assert!(!table.lines().any(|s| s.starts_with("tcpp_giga\t") || s.starts_with("tcpp_diar\t")));
}

const PROFILE_BYTES: &[u8] = include_bytes!("../../../tests/fixtures/components/profiles-roundtrip.json");

const VAD_PATH: &str = "GigaAM-VAD-GGUF/gigaam-vad-f32.gguf";

fn registered_profile_fragment() -> Value {
    let mut doc: Value = serde_json::from_slice(PROFILE_BYTES).unwrap();
    let release = &mut doc["packages"]["units"][0]["releases"][0];
    release["protocol"] = json!("gigaam_vad");
    release["builds"][0]["variant"] = json!("f32");
    let file = &mut doc["packages"]["files"][0];
    file["path"] = json!(VAD_PATH);
    file["marker"] = json!(VAD_PATH);
    doc
}

#[test]
fn profile_fragment_resolves_shared_codec_once() {
    let ids = ["spk".into(), "giga_vad".into()];
    // The PowerShell format sample uses a generic Parakeet layout even for the reserved VAD slot.
    let sample = parse(PROFILE_BYTES).unwrap().packages.unwrap();
    let registry = Registry::new(Build::Cpu, sample.units());
    let generic = sample.resolve(&registry.host, &ids).unwrap();
    assert_eq!(generic.files.len(), 3);
    assert_eq!(generic.files.iter().filter(|file| file.role == "codec").count(), 1);
    for id in &ids {
        let single = sample.resolve(&registry.host, std::slice::from_ref(id)).unwrap();
        assert_eq!(single.files.len(), 2);
        assert!(single.files.iter().any(|file| file.path == format!("asr/{id}/v1/model.gguf")));
        assert!(single.files.iter().any(|file| file.file_id == "qwen3-tts-codec"));
    }
    assert!(choose(&Snapshot::fixture(sample), "giga_vad").is_err());

    let snap = snapshot(&registered_profile_fragment());
    let plan = snap.resolve(Build::Cpu, &ids, &BTreeMap::new(), BTreeMap::new()).unwrap();
    assert_eq!(plan.files().len(), 3);
    assert_eq!(plan.files().iter().filter(|file| file.role == "codec").count(), 1);
    for id in ids {
        let selection = choose(&snap, &id).unwrap();
        assert_eq!(selection.files().len(), 2);
        let path = if id == "giga_vad" { VAD_PATH } else { "asr/spk/v1/model.gguf" };
        assert!(selection.files().iter().any(|file| file.path == path));
        assert!(selection.files().iter().any(|file| file.file_id == "qwen3-tts-codec"));
    }
}

#[test]
fn profile_fragment_rejects_invalid_pins_and_foreign_layouts() {
    let doc = registered_profile_fragment();
    choose(&snapshot(&doc), "giga_vad").unwrap();
    for (pointer, value) in [
        ("/packages/files/0/sha256", json!("invalid")),
        ("/packages/files/0/role", json!("codec")),
        ("/packages/files/0/path", json!("../model.gguf")),
        ("/packages/units/0/releases/0/builds/0/roles", json!([])),
    ] {
        let mut bad = doc.clone();
        *bad.pointer_mut(pointer).unwrap() = value;
        assert!(parse(&serde_json::to_vec(&bad).unwrap()).is_err(), "{pointer}");
    }
    for (pointer, value) in [
        ("/packages/units/0/family", json!("audio")),
        ("/packages/units/1/unit_id", json!("foreign-codec")),
        ("/packages/units/0/releases/0/builds/0/needs/0/abi", json!("other")),
    ] {
        let mut bad = doc.clone();
        *bad.pointer_mut(pointer).unwrap() = value;
        if pointer.ends_with("unit_id") {
            for index in [0, 2] {
                bad["packages"]["units"][index]["releases"][0]["builds"][0]["needs"][0]["unit_id"] = json!("foreign-codec");
            }
        }
        assert!(choose(&snapshot(&bad), "giga_vad").is_err(), "{pointer}");
    }
}

fn langid() -> Component {
    speech_setup::manifest().into_iter().find(|c| c.id == "langid").unwrap()
}

#[tokio::test]
async fn invalid_packages_never_publish_or_replace_a_signed_snapshot() {
    let store = channel::CatalogueStore::new(TEST_KEYS);
    let root = tempfile::tempdir().unwrap();
    let initial = store.state(root.path());
    let active = Snapshot::from_loaded(built_in());
    assert!(!active.units().unwrap().is_empty());
    for malformed in [Value::Null, json!({}), json!({"format":2,"files":[],"units":[]}), json!("secret")] {
        let mut doc = document();
        doc["packages"] = malformed;
        let bytes = serde_json::to_vec(&doc).unwrap();
        assert!(parse(&bytes).is_err());
        let check = store.check(root.path(), false, false, |_| async {
            Ok((bytes.clone(), super::super::tests::TEST_SIGNATURE.as_bytes().to_vec()))
        }).await;
        assert_eq!(check.unwrap().check_status, "rejected");
        let state = store.state(root.path());
        assert!(state.candidate.is_none());
        assert_eq!(state.digest, initial.digest);
        assert_eq!(state.revision, initial.revision);
        assert_eq!(Snapshot::from_loaded(store.current()).digest(), active.digest());
    }
}

#[test]
fn signed_r2_keeps_the_host_download_inventory_in_order() {
    let original = speech_setup::manifest();
    let builds = super::super::Builds {
        audio: speech_setup::build::build(),
        llama: speech_setup::llama_build(),
        qwen: speech_setup::build::build_for("gpu").ok(),
    };
    let projected = apply_to_manifest(&built_in(), builds, original.clone());
    let ids = |components: &[Component]| components.iter().map(|c| c.id).collect::<Vec<_>>();
    assert_eq!(ids(&projected), ids(&original));
    // Other tests can already have registered the process-wide manifest transform.
    let mut required = vec![
        "higgs", "higgs-q6_k", "higgs-q4_k_m", "mat-tts-v3", "mat-tts-v3-campplus", "audio8",
        "supertonic3", "parakeet", "asr-gguf-nemotron", "asr-gguf-gigaam-v4",
        "asr-gguf-gigaam-multilingual", "crisperwhisper-turbo", "roformer", "roformer-q5",
        "roformer-q4", "voice-gate", "wake-word", "ruaccent2-dictionary", "smart-turn",
        "silero-vad", "langid", "dpdfnet", "fish-audio", "voxcpm2", "ytdlp",
    ];
    if !cfg!(target_os = "macos") {
        required.extend(["bsroformer-engine", "bsroformer-engine-cpu", "bsroformer-engine-vulkan",
            "onnxruntime", "qwen3-tts-vulkan"]);
    }
    let missing: Vec<_> = required.into_iter().filter(|&id| !projected.iter().any(|c| c.id == id)).collect();
    assert!(missing.is_empty(), "missing signed slots: {missing:?}");
    let media = projected.iter().find(|c| c.id == "ytdlp").unwrap();
    assert_eq!(media.files.len(), 2);
    assert_eq!(media.files[1].dest_rel, "tools/yt-dlp/_deno.zip");
    assert_eq!(media.files[1].extract, Extract::Flat);
    assert!(choose(&Snapshot::from_loaded(built_in()), "fish-audio").is_err());
}

#[cfg(windows)]
#[test]
fn signed_r2_keeps_card_specific_inventory_without_a_live_device() {
    let downloads = speech_setup::windows_downloads();
    for (id, backend) in [
        ("bsroformer-engine-cuda12", Build::Cuda12), ("cuda12-runtime", Build::Cuda12),
        ("qwen3-tts-cuda12", Build::Cuda12), ("qwen3-tts-cuda13", Build::Cuda13),
    ] {
        let download = downloads.iter().find(|d| d.id == id).unwrap();
        let mut slot = langid();
        slot.id = if id.starts_with("qwen3-tts-cuda") { "qwen3-tts-cuda" } else { download.id };
        slot.files = download.files;
        slot.markers = &[];
        slot.size = slot.files.iter().map(|f| f.size).sum();
        let builds = super::super::Builds { qwen: Some(backend), ..BUILDS };
        let projected = apply_to_manifest(&built_in(), builds, vec![slot]);
        assert_eq!(projected.len(), 1, "{id}");
        assert_eq!(projected[0].files[0].sha256, download.files[0].sha256);
    }
}

#[test]
fn signed_r2_inventory_rejects_withdrawal_missing_deno_edge_and_changed_archive() {
    let signed = built_in();
    let original = speech_setup::manifest();
    for id in ["fish-audio", "voxcpm2", "ytdlp", "deno"] {
        let mut doc: Value = serde_json::from_slice(&signed.json).unwrap();
        let packages = &mut doc["packages"];
        let unit = packages["units"].as_array_mut().unwrap().iter_mut().find(|u| u["unit_id"] == id).unwrap();
        match id {
            "ytdlp" => {
                for build in unit["releases"][0]["builds"].as_array_mut().unwrap() {
                    build["needs"] = json!([]);
                }
            }
            "deno" => {
                let mut conflicting = doc.clone();
                for file in conflicting["packages"]["files"].as_array_mut().unwrap().iter_mut()
                    .filter(|f| f["path"] == "yt-dlp/_deno.zip") {
                    file["sha256"] = json!("a".repeat(64));
                }
                assert_eq!(pkg::parse(&serde_json::to_vec(&conflicting["packages"]).unwrap())
                    .unwrap_err().code, "pin_conflict");
                assert!(parse(&serde_json::to_vec(&conflicting).unwrap()).is_err());

                let archive = format!("deno-{}-archive", std::env::consts::OS);
                let file = doc["packages"]["files"].as_array_mut().unwrap().iter_mut()
                    .find(|f| f["file_id"] == archive).unwrap();
                file["sha256"] = json!("a".repeat(64));
            }
            _ => unit["releases"][1]["withdrawn"] = json!(true),
        }
        let owner = if id == "deno" { "ytdlp" } else { id };
        let slot = original.iter().find(|c| c.id == owner).unwrap_or_else(|| panic!("missing {owner}"));
        assert!(snapshot(&doc).manifest(BUILDS, vec![slot.clone()]).is_empty(), "{id}");
    }
}

#[test]
fn signed_catalogue_projects_complete_model_slots_without_moving_shared_dependencies() {
    let signed = built_in();
    assert_eq!(signed.catalogue.revision, 3);
    let packages = signed.catalogue.packages.as_ref().unwrap();
    let manifest = apply_to_manifest(&signed, BUILDS, speech_setup::manifest());
    let slot = |id: &str| manifest.iter().find(|c| c.id == id).unwrap_or_else(|| panic!("missing {id}"));
    for (id, count) in [
        ("qwen3-tts", 2), ("qwen3-tts-q8_0", 2), ("qwen3-tts-engine", 2),
        ("qwen3-tts-design", 1), ("qwen3-tts-design-q8_0", 1), ("qwen3-tts-ru-stress", 1),
        ("ruaccent", 9), ("ruaccent-omograph-big", 2),
        ("ruaccent2-small", 10), ("ruaccent2-medium", 10), ("ruaccent2-large", 10),
        ("ruaccent2-stress-small", 2), ("ruaccent2-stress-big", 2), ("ruaccent2-patch", 1),
        ("gemma", 2), ("gemma-q5_0", 2), ("gemma-q6_k", 2), ("gemma-q8_0", 2),
        ("sortformer", 2), ("parakeet-ultra", 1), ("wespeaker", 1),
    ] {
        let component = slot(id);
        assert_eq!(component.files.len(), count, "{id}");
        assert_eq!(component.size, component.files.iter().map(|f| f.size).sum::<u64>(), "{id}");
        for file in component.files {
            assert!(packages.files().iter().any(|pin| pin.root.destination(&pin.path) == file.dest_rel
                && pin.bytes == file.size && pin.sha256 == file.sha256 && pin.url == file.url),
                "{id}: {}", file.dest_rel);
        }
    }
    for (id, quant) in [("qwen3-tts", "Q4_K_M"), ("qwen3-tts-q8_0", "Q8_0")] {
        for role in ["base", "customvoice"] {
            let name = format!("qwen-talker-1.7b-{role}-{quant}.gguf");
            assert!(slot(id).files.iter().any(|file| file.dest_rel.ends_with(&name)));
        }
    }
    assert!(slot("qwen3-tts-engine").files.iter().any(|f| f.dest_rel.ends_with("qwen-tokenizer-12hz-Q8_0.gguf")));
    for name in ["yo_words.json.gz", "omographs.json.gz"] {
        assert!(slot("ruaccent").files.iter().any(|f| f.dest_rel.ends_with(name)));
    }
    assert!(!slot("ffmpeg").files.is_empty());
    #[cfg(not(target_os = "macos"))]
    {
        for id in ["drama3", "cuda-runtime", "onnxruntime-gpu", "cudnn"] {
            assert!(!slot(id).files.is_empty());
        }
        let snapshot = Snapshot::from_loaded(signed.clone());
        assert!(choose(&snapshot, "drama3").is_err());
        assert!(choose(&snapshot, "cuda-runtime").is_err());
    }
}

#[test]
fn r2_group_rejects_a_changed_sibling_or_dependency_without_using_component_overrides() {
    let signed = built_in();
    let manifest = speech_setup::manifest();
    for id in ["qwen3-tts-customvoice", "qwen3-tts-codec", "ruaccent"] {
        let mut doc: Value = serde_json::from_slice(&signed.json).unwrap();
        let packages = &mut doc["packages"];
        let unit = packages["units"].as_array().unwrap().iter().find(|u| u["unit_id"] == id).unwrap();
        let file_id = unit["releases"][0]["builds"][0]["roles"][0]["file_id"].clone();
        let file = packages["files"].as_array_mut().unwrap().iter_mut().find(|f| f["file_id"] == file_id).unwrap();
        file["sha256"] = json!("b".repeat(64));
        let projected = snapshot(&doc).manifest(BUILDS, manifest.clone());
        let has = |key: &str| projected.iter().any(|c| c.id == key);
        assert_eq!(has("ruaccent"), id != "ruaccent");
        assert_eq!(has("qwen3-tts"), id == "ruaccent");
        assert_eq!(has("qwen3-tts-q8_0"), id != "qwen3-tts-codec");
        assert_eq!(has("qwen3-tts-engine"), id != "qwen3-tts-codec");
    }
}

#[test]
fn source_roundtrip_uses_production_registry() {
    let bytes = include_bytes!("../../../tests/fixtures/components/source-roundtrip.json");
    let snap = Snapshot::from_loaded(Arc::new(Loaded {
        package_digest: Default::default(),
        catalogue: parse(bytes).unwrap(), json: bytes.to_vec(), signature: Vec::new(), source: "downloaded",
    }));
    assert_eq!(snap.units().unwrap().len(), 4);
    assert_eq!(choose(&snap, "new-asr").unwrap().files()[0].path, "asr/new-asr/v1/model.gguf");
    assert_eq!(choose(&snap, "official-voices").unwrap().files()[0].path, "voices.json");
    #[cfg(all(windows, target_arch = "x86_64"))]
    for (id, paths) in [
        ("ffmpeg", vec!["ffmpeg/ffmpeg.exe", "ffmpeg/ffprobe.exe"]),
        ("onnxruntime", vec!["onnxruntime-win-x64-1.31.1/lib/onnxruntime.dll"]),
    ] {
        let plan = choose(&snap, id).unwrap();
        let file = &plan.files()[0];
        assert_eq!(file.marker_bytes(), Some(9));
        assert_eq!(file.contents.iter().map(|m| file.member_path(m)).collect::<Vec<_>>(), paths);
    }
    let doc: Value = serde_json::from_slice(bytes).unwrap();
    for (pointer, value) in [
        ("/packages/files/0/contents/1/path", json!("bin/ffprobe.EXE")),
        ("/packages/files/0/contents/1/role", json!("ffmpeg")),
        ("/packages/files/0/contents/1/bytes", json!(0)),
        ("/packages/files/0/contents/1/sha256", json!("")),
        ("/packages/files/0/marker", json!("bin/ffmpeg.exe")),
        ("/packages/files/3/contents/0/path", json!("../onnxruntime.dll")),
        ("/packages/files/3/marker", json!("onnxruntime.dll")),
        ("/packages/files/3/contents/0/sha256", json!("")),
        ("/packages/files/0/contents", json!([doc["packages"]["files"][0]["contents"][0]])),
        ("/packages/format", json!(2)),
    ] {
        let mut bad = doc.clone();
        *bad.pointer_mut(pointer).unwrap() = value;
        assert!(parse(&serde_json::to_vec(&bad).unwrap()).is_err(), "{pointer}");
    }
    let mut bad = doc;
    bad["packages"]["units"][1]["releases"][0]["release_id"] = json!("v2");
    assert!(choose(&snapshot(&bad), "new-asr").is_err());
}

#[test]
fn source_roundtrip_generations_require_distinct_destinations() {
    let bytes = include_bytes!("../../../tests/fixtures/components/source-roundtrip.json");
    let mut doc: Value = serde_json::from_slice(bytes).unwrap();
    let packages = &mut doc["packages"];
    let releases = packages["units"][1]["releases"].as_array_mut().unwrap();
    let mut next = releases[0].clone();
    next["release_id"] = json!("v2");
    next["version"] = json!("2.0");
    next["order"] = json!(2);
    next["builds"][0]["roles"][0]["file_id"] = json!("new-asr-v2");
    releases.push(next);
    let files = packages["files"].as_array_mut().unwrap();
    let mut pin = files[1].clone();
    pin["file_id"] = json!("new-asr-v2");
    pin["sha256"] = json!("5".repeat(64));
    files.push(pin);
    assert_eq!(pkg::parse(&serde_json::to_vec(&doc["packages"]).unwrap()).unwrap_err().code,
        "destination_conflict");
    let pin = doc["packages"]["files"].as_array_mut().unwrap().last_mut().unwrap();
    pin["path"] = json!("asr/new-asr/v2/model.gguf");
    pin["marker"] = pin["path"].clone();
    let snap = snapshot(&doc);
    assert_eq!(choose(&snap, "new-asr").unwrap().files()[0].path, "asr/new-asr/v2/model.gguf");
    let old = snap.resolve(Build::Cpu, &["new-asr".into()],
        &[("new-asr".into(), "v1".into())].into(), BTreeMap::new()).unwrap();
    assert_eq!(old.files()[0].path, "asr/new-asr/v1/model.gguf");
}

#[test]
fn transfer_owns_the_original_pin_and_the_production_marker() {
    use sha2::{Digest, Sha256};
    let weights = [1u8; 17];
    let digest: String = Sha256::digest(weights).iter().map(|byte| format!("{byte:02x}")).collect();
    let mut doc = document();
    doc["packages"]["files"][0]["sha256"] = json!(digest);
    let first = snapshot(&doc);
    let plan = choose(&first, "langid").unwrap();
    assert_eq!(first.digest(), plan.digest());
    assert_eq!(plan.bytes(), 17);
    let base = langid();
    let mut foreign = base.clone();
    foreign.id = "foreign";
    let conflict = apply_to_manifest(&first.loaded, BUILDS, vec![base.clone(), foreign]);
    assert_eq!(conflict.len(), 1);
    assert_eq!(conflict[0].id, "foreign");
    let projected = apply_to_manifest(&first.loaded, BUILDS, vec![base.clone()]);
    let again = apply_to_manifest(&first.loaded, BUILDS, vec![base.clone()]);
    assert!(std::ptr::eq(projected[0].files, again[0].files));
    assert_eq!(projected[0].markers[0].expect, 17);
    assert_eq!(projected[0].files[0].url, "https://example.org/model");
    drop(first);
    let root = tempfile::tempdir().unwrap();
    let models = root.path().join("models");
    std::fs::create_dir(&models).unwrap();
    let transfer = plan.transfer(root.path(), &models, vec![base]).unwrap();
    assert!(!transfer.status(&projected[0]).installed);
    let target = root.path().join(projected[0].markers[0].rel);
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(&target, [2u8; 17]).unwrap();
    assert!(!transfer.status(&projected[0]).installed);
    std::fs::write(target, weights).unwrap();
    assert!(transfer.status(&projected[0]).installed);
    doc["packages"]["files"][0]["mirrors"] = json!(["https://example.net/mirror"]);
    let moved = choose(&snapshot(&doc), "langid").unwrap();
    assert_ne!(moved.digest(), plan.digest());
    assert!(plan.same_execution(&moved));
    let next_transfer = moved.transfer(root.path(), &models, vec![langid()]).unwrap();
    assert_eq!(next_transfer.mirrors(next_transfer.pins()[0].dest_rel), ["https://example.net/mirror"]);
    assert!(transfer.mirrors(transfer.pins()[0].dest_rel).is_empty());
    let staged = moved.staged_transfer(root.path(), &models, &"3".repeat(64)).unwrap();
    assert_eq!(staged.mirrors(staged.pins()[0].dest_rel), ["https://example.net/mirror"]);
    doc["packages"]["files"][0]["sha256"] = json!("c".repeat(64));
    let next = choose(&snapshot(&doc), "langid").unwrap();
    assert!(!plan.same_execution(&next));
    assert_eq!(transfer.pins()[0].sha256, digest);
    assert_eq!(plan.files()[0].sha256, transfer.pins()[0].sha256);
}

#[test]
fn projection_respects_foreign_files_directories_and_external_components() {
    let snap = snapshot(&document());
    let base = langid();
    let plan = choose(&snap, "langid").unwrap();
    let root = tempfile::tempdir().unwrap();
    use speech_setup::Marker;
    const CONFLICTS: &[[Marker; 1]] = &[
        [Marker { rel: "models/LANGID-voxlingua107", expect: 0 }],
        [Marker {
            rel: "models/langid-voxlingua107/lang-id-voxlingua107-ecapa-Q8_0.gguf/child",
            expect: 0,
        }],
    ];
    for markers in CONFLICTS {
        let mut foreign = base.clone();
        foreign.id = "foreign";
        foreign.files = &[];
        foreign.markers = markers;
        let manifest = vec![base.clone(), foreign];
        let projected = apply_to_manifest(&snap.loaded, BUILDS, manifest.clone());
        assert_eq!(projected.len(), 1);
        assert_eq!(projected[0].id, "foreign");
        let error = plan.transfer(root.path(), root.path(), manifest).err().unwrap();
        assert_eq!(error.to_string(), "destination_conflict");
    }
    let mut external = base;
    external.delivery = Delivery::External;
    external.external_url = Some("https://example.org/external");
    external.files = &[];
    let projected = apply_to_manifest(&snap.loaded, BUILDS, vec![external]);
    assert_eq!(projected[0].external_url, Some("https://example.org/external"));
    assert!(projected[0].files.is_empty());
    let error = plan.transfer(root.path(), root.path(), projected).err().unwrap();
    assert_eq!(error.to_string(), "external_component");
}

#[test]
fn incompatible_package_is_not_a_v1_override() {
    for value in ["other", "voices"] {
        let mut doc = document();
        doc["packages"]["units"][0]["family"] = json!(value);
        let snap = snapshot(&doc);
        assert!(choose(&snap, "langid").err().unwrap().to_string().contains("unsupported_family"));
        assert!(apply_to_manifest(&snap.loaded, BUILDS, vec![langid()]).is_empty());
    }
    let mut doc = document();
    let mut wrong = doc.clone();
    wrong["packages"]["files"][0]["path"] = json!("other/model.gguf");
    assert!(choose(&snapshot(&wrong), "langid").err().unwrap().to_string().contains("layout_denied"));
    doc["packages"]["files"][0]["role"] = json!("module");
    doc["packages"]["units"][0]["releases"][0]["builds"][0]["roles"][0]["role"] = json!("module");
    assert!(choose(&snapshot(&doc), "langid").is_err());
}

#[test]
fn new_model_exact_requests_dependencies_and_unknown_neighbors() {
    let mut doc = document();
    let packages = &mut doc["packages"];
    let mut model = packages["units"][0].clone();
    model["unit_id"] = json!("new-asr");
    let release = &mut model["releases"][0];
    release["protocol"] = json!("parakeet-tdt-v3");
    release["builds"][0]["roles"][0]["file_id"] = json!("asr");
    release["builds"][0]["needs"] = json!([{"unit_id":"langid","release_id":"one","abi":"gguf"}]);
    let mut future = release.clone();
    future["order"] = json!(2);
    future["release_id"] = json!("two");
    future["version"] = json!("2");
    future["abi"] = json!("future");
    model["releases"].as_array_mut().unwrap().push(future);
    let mut file = packages["files"][0].clone();
    file["file_id"] = json!("asr");
    file["path"] = json!("asr/new-asr/one/model.gguf");
    packages["files"].as_array_mut().unwrap().push(file);
    packages["units"].as_array_mut().unwrap().push(model);
    let mut foreign = packages["units"][0].clone();
    foreign["unit_id"] = json!("neighbor");
    foreign["family"] = json!("unknown");
    packages["units"].as_array_mut().unwrap().push(foreign);
    let snap = snapshot(&doc);
    assert_eq!(snap.units().unwrap().len(), 3);
    assert!(choose(&snap, "neighbor").is_err());
    let plan = choose(&snap, "new-asr").unwrap();
    assert_eq!(plan.choices()[0].unit_id, "langid");
    assert_eq!(plan.choices()[1].skipped[0].1.code, "unsupported_abi");
    let root = tempfile::tempdir().unwrap();
    let models = root.path().join("models");
    std::fs::create_dir(&models).unwrap();
    assert_eq!(plan.transfer(root.path(), &models, Vec::new()).err().unwrap().to_string(), "missing_consumer");
    let mut supported = doc.clone();
    supported["packages"]["units"][1]["unit_id"] = json!("parakeet");
    supported["packages"]["files"][1]["path"] = json!("asr-gguf-parakeet-v3/parakeet-tdt-0.6b-v3-Q8_0.gguf");
    let both = choose(&snapshot(&supported), "parakeet").unwrap();
    let transfer = both.transfer(root.path(), &models, Vec::new()).unwrap();
    assert_eq!(transfer.ids(), &["langid", "parakeet"]);
    assert_eq!(transfer.pins().len(), 2);
    assert_eq!(transfer.bytes(), 34);
    let exact = |snap: &Snapshot, release: &str, variant: &str| {
        snap.resolve(Build::Cpu, &["new-asr".into()], &[("new-asr".into(), release.into())].into(),
            [("new-asr".into(), variant.into())].into())
    };
    assert!(exact(&snap, "one", "q8_0").unwrap().choices()[1].pinned);
    assert!(exact(&snap, "one", "q4").is_err());
    assert!(exact(&snap, "two", "q8_0").err().unwrap().to_string().contains("unsupported_abi"));
    let mut incompatible = doc.clone();
    incompatible["packages"]["units"][1]["releases"][0]["builds"][0]["needs"][0]["abi"] = json!("future");
    assert!(exact(&snapshot(&incompatible), "one", "q8_0").err().unwrap().to_string().contains("dependency_abi"));
    doc["packages"]["units"][0]["releases"][0]["withdrawn"] = json!(true);
    assert!(exact(&snapshot(&doc), "one", "q8_0").err().unwrap().to_string().contains("withdrawn"));
}

#[test]
fn independent_backends_select_their_own_generation() {
    let mut doc = document();
    let releases = doc["packages"]["units"][0]["releases"].as_array_mut().unwrap();
    let mut next = releases[0].clone();
    next["release_id"] = json!("next");
    next["version"] = json!("2");
    next["order"] = json!(2);
    let build = &mut next["builds"][0];
    build["os"] = json!(std::env::consts::OS);
    build["arch"] = json!(std::env::consts::ARCH);
    build["backend"] = json!("vulkan");
    releases.push(next);
    let snap = snapshot(&doc);
    let cpu = choose(&snap, "langid").unwrap();
    assert_eq!(cpu.choices()[0].release_id, "one");
    assert_eq!(cpu.choices()[0].skipped[0].1.code, "backend_unavailable");
    let vulkan = snap.resolve(Build::Vulkan, &["langid".into()], &BTreeMap::new(), BTreeMap::new()).unwrap();
    assert_eq!(vulkan.choices()[0].release_id, "next");
    assert_eq!(vulkan.builds()[0].backend, "vulkan");
}

#[test]
#[cfg(not(target_os = "macos"))]
fn selected_qwen_build_owns_the_shared_module_and_never_falls_through_to_v1() {
    const MODULE: &str = if cfg!(windows) {
        "models/qwen3-tts/ggml-cuda.dll"
    } else {
        "models/qwen3-tts/libggml-cuda.so"
    };
    let mut base = langid();
    base.id = "qwen3-tts-cuda";
    base.size = 7;
    base.files = &[speech_setup::FileSpec {
        url: "https://example.org/old", dest_rel: MODULE, size: 7, sha256: "0", extract: Extract::None,
    }];
    base.markers = &[speech_setup::Marker { rel: MODULE, expect: 7 }];
    for (backend, key, selected, other) in [
        ("cuda12", "qwen3-tts-cuda12", Build::Cuda12, Build::Cuda13),
        ("cuda13", "qwen3-tts-cuda13", Build::Cuda13, Build::Cuda12),
    ] {
        let builds = super::super::Builds { qwen: Some(selected), ..BUILDS };
        let mut doc = document();
        doc["components"][key] = doc["components"]["langid"].clone();
        let file = &mut doc["packages"]["files"][0];
        file["path"] = json!(MODULE.strip_prefix("models/").unwrap());
        file["role"] = json!("module");
        let unit = &mut doc["packages"]["units"][0];
        unit["unit_id"] = json!(key);
        unit["kind"] = json!("engine");
        unit["family"] = json!("tts");
        let release = &mut unit["releases"][0];
        release["protocol"] = json!("qwen3-tts");
        release["abi"] = json!("ggml");
        release["builds"][0] = json!({
            "os":std::env::consts::OS, "arch":std::env::consts::ARCH, "backend":backend,
            "variant":"cuda", "roles":[{"role":"module","file_id":"model"}]
        });
        let snap = snapshot(&doc);
        let projected = snap.manifest(builds, vec![base.clone()]);
        assert_eq!(projected[0].id, base.id);
        assert_eq!(projected[0].files[0].dest_rel, MODULE);
        assert_eq!(projected[0].files[0].url, "https://example.org/model");
        assert_eq!(projected[0].markers[0].expect, 17);
        assert!(snap.resolve(other, &[key.into()], &BTreeMap::new(), BTreeMap::new()).is_err());
        let mut ambiguous = doc.clone();
        let mut group = ambiguous["packages"]["units"][0].clone();
        group["unit_id"] = json!(base.id);
        ambiguous["packages"]["units"].as_array_mut().unwrap().push(group);
        let ambiguous = snapshot(&ambiguous);
        assert!(ambiguous.manifest(builds, vec![base.clone()]).is_empty());
        let plan = ambiguous.resolve(selected, &[key.into(), base.id.into()], &BTreeMap::new(), BTreeMap::new()).unwrap();
        let root = tempfile::tempdir().unwrap();
        let error = plan.transfer(root.path(), root.path(), vec![base.clone()]).err().unwrap();
        assert_eq!(error.to_string(), "ambiguous_package");
        doc["packages"]["units"][0]["releases"][0]["withdrawn"] = json!(true);
        assert!(snapshot(&doc).manifest(builds, vec![base.clone()]).is_empty());
    }
}

#[test]
#[cfg(windows)]
fn archive_adapters_bind_local_programs_and_tree_layout() {
    for (id, kind, family, protocol, abi, variant, root, archive, mode, role, members) in [
        ("ffmpeg", "tool", "tools", "ffmpeg", "cli", "pair", "tools", "ffmpeg/_ffmpeg.zip",
            "pick", "archive", vec![("bin/ffmpeg.exe", "ffmpeg"), ("bin/ffprobe.exe", "ffprobe")]),
        ("ffmpeg", "tool", "tools", "ffmpeg", "cli", "pair", "tools", "ffmpeg/_ffmpeg.zip",
            "pick", "archive", vec![("video/ffmpeg.exe", "ffmpeg"), ("probe/ffprobe.exe", "ffprobe")]),
        ("onnxruntime", "runtime", "runtime", "onnxruntime", "1.31.1", "cpu", "runtime", "_ort.zip",
            "tree", "runtime", vec![("onnxruntime-win-x64-1.31.1/lib/onnxruntime.dll", "library")]),
    ] {
        let mut doc = document();
        let packages = &mut doc["packages"];
        let file = &mut packages["files"][0];
        file["root"] = json!(root);
        file["path"] = json!(archive);
        file["extract"] = json!(mode);
        file["role"] = json!(role);
        file["contents"] = json!(members.iter().map(|(path, member_role)| json!({
            "role":member_role,"path":path,"bytes":9,"sha256":"c".repeat(64)
        })).collect::<Vec<_>>());
        let unit = &mut packages["units"][0];
        unit["unit_id"] = json!(id);
        unit["family"] = json!(family);
        unit["kind"] = json!(kind);
        let release = &mut unit["releases"][0];
        release["protocol"] = json!(protocol);
        release["abi"] = json!(abi);
        release["builds"][0] = json!({"os":"windows","arch":std::env::consts::ARCH,
            "variant":variant,"backend":"cpu","roles":[{"role":role,"file_id":"model"}]});
        let selection = choose(&snapshot(&doc), id).unwrap();
        assert_eq!(selection.files()[0].contents.len(), members.len());
        let mut moved = doc.clone();
        moved["packages"]["files"][0]["contents"][0]["path"] = json!(format!("other/{}", members[0].0));
        assert!(choose(&snapshot(&moved), id).err().unwrap().to_string().contains("layout_denied"));
        doc["packages"]["files"][0]["contents"][0]["role"] = json!("installer");
        assert!(choose(&snapshot(&doc), id).err().unwrap().to_string().contains("layout_denied"));
    }
}

#[test]
fn only_official_voice_data_and_no_executable_or_transfer() {
    let mut doc = document();
    let packages = &mut doc["packages"];
    packages["files"][0]["path"] = json!("voices.json");
    packages["files"][0]["role"] = json!("voices");
    packages["files"][0]["root"] = json!("voice");
    let unit = &mut packages["units"][0];
    unit["unit_id"] = json!("official-voices");
    unit["kind"] = json!("data");
    unit["family"] = json!("voices");
    let release = &mut unit["releases"][0];
    release["protocol"] = json!("voices.json");
    release["abi"] = json!("v1");
    release["builds"][0]["variant"] = json!("official");
    release["builds"][0]["roles"][0]["role"] = json!("voices");
    let plan = choose(&snapshot(&doc), "official-voices").unwrap();
    assert_eq!(plan.files()[0].path, "voices.json");
    let root = tempfile::tempdir().unwrap();
    assert!(plan.transfer(root.path(), root.path(), Vec::new()).is_err());
    doc["packages"]["files"][0]["path"] = json!("user/voices.json");
    assert!(choose(&snapshot(&doc), "official-voices").is_err());
}
