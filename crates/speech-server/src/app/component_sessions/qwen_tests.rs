use super::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;

const MODEL: &str = "qwen3-tts-q8_0";
const MODEL_V1: &str = "model-test-v1";
const MODEL_V2: &str = "model-test-v2";
const MODEL_PATH: &str = "models/qwen3-tts/qwen-talker-1.7b-base-Q8_0.gguf";
const SIBLING_MODEL: &str = "qwen3-tts";
const SIBLING_PATH: &str = "models/qwen3-tts/qwen-talker-1.7b-base-Q4_K_M.gguf";
const CODEC_PATH: &str = "models/qwen3-tts/qwen-tokenizer-12hz-Q8_0.gguf";

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn source() -> Value {
    let mut doc: Value = serde_json::from_str(include_str!(
        "../../../../../distribution/components-src/tts.json"
    ))
    .unwrap();
    doc.as_object_mut().unwrap().remove("bindings");
    doc.as_object_mut().unwrap().remove("extensions");
    doc.as_object_mut().unwrap().remove("proofs");
    doc
}

fn snapshot(doc: Value) -> Snapshot {
    Snapshot::fixture(
        speech_setup::package_catalogue::parse(&serde_json::to_vec(&doc).unwrap()).unwrap(),
    )
}

fn request(
    snapshot: &Snapshot,
    unit: &str,
    release: &str,
    variant: &str,
    action: Action,
) -> Request {
    Request {
        unit_id: unit.into(),
        release_id: release.into(),
        variant: variant.into(),
        digest: snapshot.digest(),
        action,
        offline: true,
    }
}

fn put(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn fixture_with_two_model_versions() -> Snapshot {
    let mut doc = source();
    let units = doc["units"].as_array_mut().unwrap();
    let model = units
        .iter_mut()
        .find(|unit| unit["unit_id"] == MODEL)
        .unwrap();
    let prior = model["releases"][0].clone();
    let mut next = prior.clone();
    next["release_id"] = json!(MODEL_V2);
    next["version"] = json!("test version 2");
    next["order"] = json!(2);
    next["builds"][0]["roles"][0]["file_id"] = json!(format!("{MODEL}-test-v2"));
    model["releases"].as_array_mut().unwrap()[0]["release_id"] = json!(MODEL_V1);
    model["releases"].as_array_mut().unwrap()[0]["version"] = json!("test version 1");
    model["releases"].as_array_mut().unwrap()[0]["order"] = json!(1);
    model["releases"].as_array_mut().unwrap().push(next);

    let files = doc["files"].as_array_mut().unwrap();
    let old = files
        .iter_mut()
        .find(|file| file["file_id"] == format!("{MODEL}-base"))
        .unwrap();
    old["bytes"] = json!(MODEL_V1.len());
    old["sha256"] = json!(sha(MODEL_V1.as_bytes()));
    let mut new = old.clone();
    new["file_id"] = json!(format!("{MODEL}-test-v2"));
    new["url"] = json!("https://example.invalid/qwen-model-test-v2.gguf");
    // Each release has a separate transport, but both expose the same logical file.
    new["path"] = json!(format!("modules/{MODEL}/{MODEL_V2}/{}", MODEL_PATH.trim_start_matches("models/")));
    new["marker"] = new["path"].clone();
    new["bytes"] = json!(MODEL_V2.len());
    new["sha256"] = json!(sha(MODEL_V2.as_bytes()));
    files.push(new);

    // The dependency is intentionally the same small, pinned codec in both generations.
    let codec = files
        .iter_mut()
        .find(|file| file["file_id"] == "qwen3-tts-codec-codec")
        .unwrap();
    codec["bytes"] = json!(b"codec-v1".len());
    codec["sha256"] = json!(sha(b"codec-v1"));
    let sibling = files
        .iter_mut()
        .find(|file| file["file_id"] == "qwen3-tts-base")
        .unwrap();
    sibling["bytes"] = json!(b"q4-sibling".len());
    sibling["sha256"] = json!(sha(b"q4-sibling"));
    snapshot(doc)
}

fn seed_model(plan: &Plan, dir: &Path, model_bytes: &[u8]) {
    for member in &plan.receipt.files {
        let bytes = if member.path == CODEC_PATH {
            b"codec-v1".as_slice()
        } else if member.sha256 == sha(model_bytes) {
            model_bytes
        } else {
            panic!("unexpected qwen member in test plan: {}", member.path)
        };
        assert_eq!(member.bytes, bytes.len() as u64);
        assert_eq!(member.sha256, sha(bytes));
        put(&dir.join(&member.path), bytes);
    }
}

#[test]
fn model_update_select_and_rollback_keep_both_real_generations_and_sibling_slot() {
    let root = tempfile::tempdir().unwrap();
    let input = tempfile::tempdir().unwrap();
    let snapshot = fixture_with_two_model_versions();
    let sessions = Sessions::open(root.path());
    sessions.set_fixture(snapshot.clone());

    // Q4_K_M is a sibling model slot, not another version of Q8_0.
    let q4_release = snapshot
        .units()
        .unwrap()
        .iter()
        .find(|unit| unit.unit_id == SIBLING_MODEL)
        .unwrap()
        .releases[0]
        .release_id
        .clone();
    let sibling = sessions
        .prepare(request(
            &snapshot,
            SIBLING_MODEL,
            &q4_release,
            "q4_k_m",
            Action::Update,
        ))
        .unwrap();
    seed_model(&sibling, input.path(), b"q4-sibling");
    sibling.import_from_dir(input.path()).unwrap();
    let sibling_key = sibling.generation().to_owned();
    let sibling_path = sibling
        .receipt
        .member_path(
            root.path(),
            sibling
                .receipt
                .files
                .iter()
                .find(|member| member.path == SIBLING_PATH)
                .unwrap(),
        )
        .unwrap();

    let first = sessions
        .prepare(request(&snapshot, MODEL, MODEL_V1, "q8_0", Action::Update))
        .unwrap();
    seed_model(&first, input.path(), MODEL_V1.as_bytes());
    first.import_from_dir(input.path()).unwrap();
    let first_key = first.generation().to_owned();
    let first_path = first
        .receipt
        .member_path(
            root.path(),
            first
                .receipt
                .files
                .iter()
                .find(|member| member.sha256 == sha(MODEL_V1.as_bytes()))
                .unwrap(),
        )
        .unwrap();
    assert_eq!(fs::read(&first_path).unwrap(), MODEL_V1.as_bytes());
    assert_eq!(
        first.status().unwrap().selected.as_deref(),
        Some(first_key.as_str())
    );

    // A different real Qwen quantization is an independent slot and must not be treated as
    // a second version of Q8_0. Use a second release only within the Q8_0 slot here.
    let second = sessions
        .prepare(request(&snapshot, MODEL, MODEL_V2, "q8_0", Action::Update))
        .unwrap();
    seed_model(&second, input.path(), MODEL_V2.as_bytes());
    second.import_from_dir(input.path()).unwrap();
    let second_key = second.generation().to_owned();
    assert_ne!(first_key, second_key);
    assert_ne!(
        first_path,
        second
            .receipt
            .member_path(
                root.path(),
                second
                    .receipt
                    .files
                    .iter()
                    .find(|member| member.sha256 == sha(MODEL_V2.as_bytes()))
                    .unwrap()
            )
            .unwrap()
    );
    assert_eq!(
        first.status().unwrap().selected.as_deref(),
        Some(second_key.as_str())
    );
    assert_eq!(
        first.status().unwrap().previous.as_deref(),
        Some(first_key.as_str())
    );
    assert_eq!(fs::read(&first_path).unwrap(), MODEL_V1.as_bytes());
    assert_eq!(
        sibling.status().unwrap().selected.as_deref(),
        Some(sibling_key.as_str())
    );
    assert_eq!(fs::read(&sibling_path).unwrap(), b"q4-sibling");

    let live = sessions.pin().unwrap().acquire(MODEL).unwrap();
    assert_eq!(live.generation(), second_key);
    assert_eq!(
        fs::read(live.lookup(MODEL_PATH).unwrap()).unwrap(),
        MODEL_V2.as_bytes()
    );
    drop(live);

    let rollback = sessions
        .prepare(request(
            &snapshot,
            MODEL,
            MODEL_V1,
            "q8_0",
            Action::Rollback,
        ))
        .unwrap();
    rollback
        .execute(&crate::app::Downloads::open(root.path()))
        .unwrap();
    let selected = sessions.pin().unwrap().acquire(MODEL).unwrap();
    assert_eq!(selected.generation(), first_key);
    assert_eq!(
        fs::read(selected.lookup(MODEL_PATH).unwrap()).unwrap(),
        MODEL_V1.as_bytes()
    );
    assert_eq!(fs::read(&first_path).unwrap(), MODEL_V1.as_bytes());
    assert_eq!(fs::read(&sibling_path).unwrap(), b"q4-sibling");
    assert!(second.status().unwrap().verified);
}

/// Uses the publication draft's actual signed-package pins and SHA-named local archive pool.
/// The host must really support each requested backend; no mocked catalogue or files are used.
#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
#[ignore = "requires Windows x64, a publication draft/archive pool, and host-supported CUDA 12, CUDA 13, and Vulkan"]
fn real_qwen_bundle_paths_are_generation_scoped_and_verified() -> Result<()> {
    let draft =
        PathBuf::from(std::env::var_os("SPEECH_PUBLICATION_PATH").context("missing draft")?);
    let pool = PathBuf::from(
        std::env::var_os("SPEECH_PUBLICATION_ARCHIVES").context("missing archive pool")?,
    );
    let value: Value = serde_json::from_slice(&fs::read(&draft)?)?;
    let packages: speech_setup::package_catalogue::Catalogue = serde_json::from_value(
        value
            .get("packages")
            .cloned()
            .context("draft has no packages")?,
    )?;
    let snapshot = Snapshot::fixture(packages);
    let root = tempfile::tempdir()?;
    let sessions = Sessions::open(root.path());
    sessions.set_fixture(snapshot.clone());
    let downloads = crate::app::Downloads::open(root.path());
    let mut generations = Vec::new();

    for (unit, variant, module) in [
        ("qwen3-tts-engine", "bundle-cpu", None),
        (
            "qwen3-tts-vulkan",
            "bundle-vulkan",
            Some("models/qwen3-tts/ggml-vulkan.dll"),
        ),
        (
            "qwen3-tts-cuda12",
            "bundle-cuda12",
            Some("models/qwen3-tts/ggml-cuda.dll"),
        ),
        (
            "qwen3-tts-cuda13",
            "bundle-cuda13",
            Some("models/qwen3-tts/ggml-cuda.dll"),
        ),
    ] {
        let release = snapshot
            .units()
            .unwrap()
            .iter()
            .find(|row| row.unit_id == unit)
            .unwrap()
            .releases
            .iter()
            .find(|row| row.builds.iter().any(|build| build.variant == variant))
            .context("missing Qwen release for requested variant")?
            .release_id
            .clone();
        let plan =
            sessions.prepare(request(&snapshot, unit, &release, variant, Action::Install))
                .with_context(|| format!("prepare {unit} {variant}"))?;
        let source = tempfile::tempdir()?;
        let staged = tempfile::tempdir()?;
        for file in plan.selection().files() {
            let payload = pool.join(&file.sha256);
            let metadata = payload
                .symlink_metadata()
                .context("missing SHA-named publication payload")?;
            ensure!(
                metadata.is_file() && !metadata.file_type().is_symlink(),
                "unsafe Qwen archive payload"
            );
            ensure!(
                metadata.len() == file.bytes && sha(&fs::read(&payload)?) == file.sha256,
                "Qwen archive pin mismatch"
            );
            let transport = source.path().join(file.root.destination(&file.path));
            put(&transport, &fs::read(payload)?);
        }
        speech_setup::TransferPlan::stage_offline(
            source.path(),
            staged.path(),
            plan.selection().files(),
        )?;
        plan.import_from_dir(staged.path())?;
        ensure!(
            plan.status()?.verified,
            "Qwen generation did not verify after import"
        );
        let key = plan.generation().to_owned();
        for member in &plan.receipt.files {
            let installed = plan.receipt.member_path(root.path(), member)?;
            ensure!(
                installed.is_file()
                    && installed.metadata()?.len() == member.bytes
                    && sha(&fs::read(&installed)?) == member.sha256,
                "installed Qwen member differs from its pin"
            );
        }
        if let Some(logical) = module {
            let member = plan
                .receipt
                .files
                .iter()
                .find(|member| {
                    member.path.ends_with("ggml-cuda.dll")
                        || member.path.ends_with("ggml-vulkan.dll")
                })
                .context("missing device module receipt")?;
            let actual = plan.receipt.member_path(root.path(), member)?;
            ensure!(
                actual.ends_with(logical.trim_start_matches("models/")),
                "module path not projected into its generation"
            );
            ensure!(
                actual.starts_with(root.path().join(BASE).join(&key)),
                "module path is not beneath its own generation"
            );
        }
        generations.push((unit.to_owned(), key, plan.receipt.clone()));
    }

    // All four slots can be selected together because each module depends
    // on the same ABI and identical base files, not the same GPU backend.
    for (unit, _, receipt) in &generations {
        let chosen = sessions.prepare(request(
            &snapshot, unit, &receipt.release, &receipt.variant, Action::Select,
        ))?;
        chosen.execute(&downloads)?;
    }
    sessions.drain(true)?;
    let active = sessions.pin()?;
    for (unit, key, _) in &generations {
        ensure!(active.acquire(unit)?.generation() == key, "missing selected Qwen slot {unit}");
    }

    for (_, key, receipt) in &generations {
        ensure!(receipt.key == *key, "stored Qwen generation key changed");
        for member in &receipt.files {
            let installed = receipt.member_path(root.path(), member)?;
            ensure!(
                installed.is_file()
                    && installed.metadata()?.len() == member.bytes
                    && sha(&fs::read(installed)?) == member.sha256,
                "a later Qwen operation changed an installed sibling generation"
            );
        }
    }

    let module = |name: &str| -> Result<PathBuf> {
        let (_, _, receipt) = generations.iter().find(|(id, _, _)| id == name).context("no generation")?;
        let file = receipt.files.iter().find(|m| m.path.ends_with("ggml-cuda.dll")).context("no module")?;
        receipt.member_path(root.path(), file)
    };
    ensure!(module("qwen3-tts-cuda12")? != module("qwen3-tts-cuda13")?, "CUDA siblings alias");

    // Current real pins provide only one release per module slot. Rollback is intentionally
    // rejected here rather than incorrectly treating cuda12/cuda13/Vulkan as one slot.
    for (unit, _, receipt) in &generations {
        let error = sessions
            .prepare(request(
                &snapshot,
                unit,
                &receipt.release,
                &receipt.variant,
                Action::Rollback,
            ))
            .err();
        ensure!(
            error.is_some_and(|error| error.to_string().contains("rollback_unavailable")),
            "expected no previous release in current real Qwen slot {unit}"
        );
    }
    Ok(())
}
