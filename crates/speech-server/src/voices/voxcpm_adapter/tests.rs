use std::{fs, path::Path};
use safetensors::tensor::{serialize, Dtype, SafeTensors, TensorView};

use super::*;
use super::super::voxcpm_train::{plan, Base, Binary, Device, Finetune, Operation, Recipe, Training};

const SMALL: Factors = Factors { rank: 2, alpha: 4. };
const FULL: Factors = Factors { rank: 1, alpha: 2. };

impl Library {
    pub(crate) fn fail_publication(&mut self) {
        self.before_publish = Some(|_, _, _| anyhow::bail!("publication failure"));
    }

    pub(crate) fn test_weights() -> Vec<u8> {
        fixture(true, false)
    }
}

fn fixture(full: bool, omit: bool) -> Vec<u8> {
    let factors = if full { FULL } else { SMALL };
    let rank = factors.rank as usize;
    let metadata = [
        ("lora_rank".to_string(), factors.rank.to_string()),
        ("lora_alpha".to_string(), factors.alpha.to_string()),
        ("lora_targets".to_string(), "v_proj,q_proj".to_string()),
    ].into_iter().collect();
    let mut tensors = Vec::new();
    let mut a = vec![0; rank * 2048 * 4];
    let mut b = vec![0; rank * 2048 * 4];
    a[..4].copy_from_slice(&1f32.to_le_bytes());
    a[(rank * 2048 - 1) * 4..].copy_from_slice(&2f32.to_le_bytes());
    b[..4].copy_from_slice(&3f32.to_le_bytes());
    b[(rank * 256 - 1) * 4..rank * 256 * 4].copy_from_slice(&(-4f32).to_le_bytes());
    let modules = if full { format::projections() } else { vec![("v_proj".into(), 2048, 256)] };
    for (name, input, output) in modules {
        tensors.push((format!("{name}.lora_a"),
            TensorView::new(Dtype::F32, vec![rank, input], &a[..rank * input * 4]).unwrap()));
        tensors.push((format!("{name}.lora_b"),
            TensorView::new(Dtype::F32, vec![output, rank], &b[..rank * output * 4]).unwrap()));
    }
    if omit {
        tensors.pop();
    }
    serialize(tensors, Some(metadata)).unwrap()
}

fn small(bytes: &[u8]) -> anyhow::Result<()> {
    format::validate_map(bytes, SMALL, &[("v_proj".into(), 2048, 256)])
}

fn edit(bytes: &[u8], from: &str, to: &str) -> Vec<u8> {
    let end = 8 + u64::from_le_bytes(bytes[..8].try_into().unwrap()) as usize;
    let header = std::str::from_utf8(&bytes[8..end]).unwrap();
    assert!(header.contains(from), "{from}");
    let mut changed = header.replacen(from, to, 1);
    while changed.len() % 8 != 0 {
        changed.push(' ');
    }
    [(changed.len() as u64).to_le_bytes().as_slice(), changed.as_bytes(), &bytes[end..]].concat()
}

#[test]
fn full_map() {
    let bytes = fixture(true, false);
    let tensors = SafeTensors::deserialize(&bytes).unwrap();
    assert_eq!(tensors.len(), 240);
    for (branch, last, input) in [
        ("base_lm", 27, 2048), ("residual_lm", 7, 2048),
        ("feat_encoder.encoder", 11, 1024), ("feat_decoder.estimator.decoder", 11, 1024),
    ] {
        let name = format!("{branch}.layers.{last}.self_attn");
        assert_eq!(tensors.tensor(&format!("{name}.q_proj.lora_a")).unwrap().shape(), [1, input]);
        assert_eq!(tensors.tensor(&format!("{name}.v_proj.lora_b")).unwrap().shape(), [256, 1]);
    }
    validate(&bytes, FULL).unwrap();
    let missing = fixture(true, true);
    assert_eq!(SafeTensors::deserialize(&missing).unwrap().len(), 239);
    assert!(validate(&missing, FULL).is_err());
    for replacement in ["audio_vae.layers.0", "base_lm.layers.28"] {
        let wrong = edit(&bytes, "base_lm.layers.0.", &format!("{replacement}."));
        assert_eq!(SafeTensors::deserialize(&wrong).unwrap().len(), 240);
        assert!(validate(&wrong, FULL).is_err());
    }
}

#[test]
fn single_scale() {
    let bytes = fixture(false, false);
    let original = bytes.clone();
    small(&bytes).unwrap();
    let tensors = SafeTensors::deserialize(&bytes).unwrap();
    let at = |key: &str, index: usize| {
        let tensor = tensors.tensor(key).unwrap();
        f32::from_le_bytes(tensor.data()[index * 4..index * 4 + 4].try_into().unwrap())
    };
    let delta = |row: usize, col: usize| {
        (0..2).map(|r| at("v_proj.lora_b", row * 2 + r) * at("v_proj.lora_a", r * 2048 + col))
            .sum::<f32>() * SMALL.alpha / SMALL.rank as f32
    };
    assert_eq!(delta(0, 0), 6.);
    assert_eq!(delta(255, 2047), -16.);
    assert_eq!(delta(0, 2047), 0.);
    assert_eq!(bytes, original);
}

#[test]
fn malformed() {
    let bytes = fixture(false, false);
    assert!(small(&[]).is_err());
    assert!(small(&fixture(false, true)).is_err());
    assert!(small(&bytes[..bytes.len() - 1]).is_err());
    assert!(small(&[bytes.as_slice(), &[0]].concat()).is_err());
    for (from, to) in [
        ("lora_a\"", "lora_A\""), ("lora_b", "lora_b.weight"),
        ("[2,2048]", "[2048,2]"), ("[256,2]", "[2,256]"),
        ("[2,2048]", "[0,2048]"), ("F32", "I32"),
        ("lora_rank", "rank"), ("lora_alpha", "alpha"),
        ("v_proj,q_proj", "v_proj,v_proj"), ("v_proj,q_proj", "q_proj"),
        ("[0,", "[1,"), ("\"2\"", "\"3\""), ("\"4\"", "\"NaN\""),
        ("\"4\"", "4"), ("\"lora_rank\":", "\"lora_rank\":\"2\",\"lora_rank\":"),
        ("\"v_proj.lora_a\":", "\"v_proj.lora_a\":{},\"v_proj.lora_a\":"),
        ("\"lora_rank\":", "\"LORA_RANK\":\"2\",\"lora_rank\":"),
    ] {
        assert!(small(&edit(&bytes, from, to)).is_err(), "{to}");
    }
    let mut huge = bytes;
    huge[..8].fill(255);
    assert!(small(&huge).is_err());
}

#[test]
fn invalid_weights() {
    let bytes = fixture(false, false);
    for key in ["v_proj.lora_a", "v_proj.lora_b"] {
        let tensors = SafeTensors::deserialize(&bytes).unwrap();
        let tensor = tensors.tensor(key).unwrap();
        let start = tensor.data().as_ptr() as usize - bytes.as_ptr() as usize;
        for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut bad = bytes.clone();
            bad[start..start + 4].copy_from_slice(&value.to_le_bytes());
            assert!(small(&bad).is_err());
        }
        if key.ends_with('b') {
            let mut zero = bytes.clone();
            zero[start..start + tensor.data().len()].fill(0);
            assert!(small(&zero).is_err());
        }
    }
}

const PRODUCER_KEY: [u8; 32] = [91; 32];

// Independent producer fixture: sign the original outputs, never the files
// subsequently passed through the adapter's staging writer.
fn evidence(session: &Production<'_>, first: &[u8], second: &[u8], primary: &[u8], best_epoch: Option<u32>) -> [u8; 32] {
    let record = Provenance {
        run: session.context().clone(), best_epoch,
        epoch_sha256: vec![storage::digest(first), storage::digest(second)],
        primary_sha256: storage::digest(primary),
    };
    let mut mac = blake3::Hasher::new_keyed(&PRODUCER_KEY);
    mac.update(b"speech/voxcpm2/producer/v1\0");
    mac.update(&session.challenge());
    mac.update(&serde_json::to_vec(&record).unwrap());
    *mac.finalize().as_bytes()
}

fn library(root: &Path) -> Library {
    Library::new(root, [37; 32], [8; 16], PRODUCER_KEY)
}

fn context(run_id: &str, eval_rows: usize) -> RunContext {
    let recipe = Recipe { factors: FULL, epochs: 2, ..Recipe::default() };
    RunContext {
        profile: Profile { profile_id: "vox".into(), train_gguf_sha256: "a".repeat(64),
            voxr_revision: VOXR.into(), voxr_version: "test-1".into(),
            voxr_archive_sha256: "d".repeat(64) },
        dataset_sha256: "b".repeat(64), dataset_id: "set".into(), revision: 2,
        run_id: run_id.into(), attempt: 1, device_id: "cpu".into(),
        rank: FULL.rank, alpha: FULL.alpha, lr: recipe.lr, epochs: recipe.epochs,
        seed: recipe.seed, max_patches: recipe.max_patches, activation_checkpointing: false,
        warm_start_adapter_id: None, eval_rows,
    }
}

// Publishing requires native pinned storage, not provided by macOS.
#[cfg(target_os = "macos")]
#[test]
fn unsupported_storage_never_starts_an_attempt() {
    let root = tempfile::tempdir().unwrap();
    let error = library(root.path()).begin().err().expect("storage must fail closed");
    assert!(format!("{error:#}").contains("unsupported adapter storage platform"));
    assert!(!root.path().join("objects").exists());
}

fn start_run(lib: &Library, eval_rows: usize, run_id: &str) -> (Attempt, Training, Recipe) {
    let mut attempt = lib.begin().unwrap();
    assert_eq!(attempt.output().parent(), Some(attempt.staging_dir()));
    assert!(attempt.staging_dir().is_absolute());
    assert!(!attempt.staging_dir().exists());
    let recipe = Recipe { factors: FULL, epochs: 2, ..Recipe::default() };
    attempt.start(context(run_id, eval_rows)).unwrap();
    let training = plan(Base::VoxrGgufWithVae(Path::new("base.gguf")), Binary::CpuOnly,
        Device::Cpu, Operation::Train {
            run: Finetune { manifest: Path::new("train.tsv"), kept_rows: 3, eval_rows, recipe },
            out: attempt.output(), activation_checkpointing: false, warm_start: None,
        }).unwrap().training.unwrap();
    (attempt, training, recipe)
}

fn started(lib: &Library, eval_rows: usize) -> (Attempt, Training, Recipe) {
    start_run(lib, eval_rows, "run")
}

use super::super::voxcpm_process::Artifact;
use std::io::Write;

fn produce(attempt: &mut Attempt, plan: &Training, artifact: Artifact, bytes: &[u8]) {
    let mut writer: ArtifactWriter<'_> = attempt.create_artifact(plan, artifact).unwrap();
    writer.write_all(bytes).unwrap();
    writer.finish().unwrap();
}

fn run(lib: &Library, eval_rows: usize) -> (Attempt, Training, Provenance) {
    named_run(lib, eval_rows, "run", false)
}

fn named_run(lib: &Library, eval_rows: usize, run_id: &str, independent: bool) -> (Attempt, Training, Provenance) {
    let first = fixture(true, false);
    let mut second = edit(&first, "v_proj,q_proj", "q_proj,v_proj");
    let end = second.len();
    second[end - 4..].copy_from_slice(&7f32.to_le_bytes());
    produce_run(lib, eval_rows, run_id, &first, &second, independent)
}

fn produce_run(lib: &Library, eval_rows: usize, run_id: &str, first: &[u8], second: &[u8], independent: bool)
    -> (Attempt, Training, Provenance)
{
    let (attempt, training, _) = start_run(lib, eval_rows, run_id);
    let primary = if eval_rows > 0 { first } else { second };
    let changed;
    let primary = if independent {
        changed = edit(primary, "\"lora_rank\":", "\"lora_rank\":        ");
        changed.as_slice()
    } else {
        primary
    };
    let active = context(run_id, eval_rows);
    let (attempt, record) = lib.produce(attempt, &training, &current(&active.profile), |mut producer| {
        assert_eq!(producer.context().run_id, run_id);
        assert!(producer.warm_start()?.is_none());
        for (artifact, bytes) in [(Artifact::Epoch(1), first), (Artifact::Epoch(2), second), (Artifact::Primary, primary)] {
            let mut writer = producer.writer(artifact)?;
            writer.write_all(bytes)?;
            writer.finish()?;
        }
        if eval_rows > 0 {
            producer.evaluation(&evaluation(1, 0.25))?;
            producer.evaluation(&evaluation(2, 0.5))?;
        }
        let tag = evidence(&producer, first, second, primary, (eval_rows > 0).then_some(1));
        producer.success(tag)
    }).unwrap();
    assert_eq!(record.epoch_sha256, [storage::digest(first), storage::digest(second)]);
    assert_eq!(record.primary_sha256, storage::digest(primary));
    (attempt, training, record)
}

fn objects(root: &Path) -> std::path::PathBuf {
    root.join("training/voxcpm2/adapters/objects")
}

fn record_path(root: &Path, adapter_id: &str) -> std::path::PathBuf {
    root.join("training/voxcpm2/adapters").join(format!("{}.json", &adapter_id[..64]))
}

fn current(profile: &Profile) -> Current<'_> {
    Current { profile, can_compare: true, can_render: false, can_warm_start: true }
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn reload_and_lock() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = library(tmp.path());
    let (attempt, plan, record) = run(&lib, 1);
    let active = current(&record.run.profile);
    assert!(lib.list(&active).unwrap().is_empty());
    let versions = lib.register(&attempt, &plan, &record, &active).unwrap();
    drop(attempt);
    let lib = library(&tmp.path().join(""));
    assert_eq!(lib.list(&active).unwrap().len(), 3);
    assert_eq!(versions[2].kind, Kind::Best);
    assert!(!versions[2].can_scale && !versions[2].can_render && versions[2].can_compare);
    let open = |i: usize| lib.open(&versions[i].adapter_id, active.profile).unwrap();
    let best = open(2);
    assert_eq!(best.provenance().1, 1);
    assert_eq!(best.provenance().0.dataset_sha256, record.dataset_sha256);
    assert!(best.warm_start(SMALL).is_err());
    assert!(best.verified(0.5).is_err());
    let verified = best.warm_start(FULL).unwrap();
    assert_eq!(fs::read(verified.path).unwrap(), fs::read(open(0).verified(1.).unwrap().path).unwrap());
    let (next_attempt, next_plan, next_record) = named_run(&lib, 0, "another-run", false);
    lib.register(&next_attempt, &next_plan, &next_record, &active).unwrap();
    assert_eq!(lib.list(&active).unwrap().len(), 6);
    assert_eq!(storage::digest(&fs::read(verified.path).unwrap()), record.epoch_sha256[0]);
    #[cfg(windows)]
    {
        assert_eq!(verified.path, open(0).verified(1.).unwrap().path);
        assert!(fs::write(verified.path, b"bad").is_err());
        assert!(fs::rename(verified.path, verified.path.with_extension("old")).is_err());
        let mut expected = record.epoch_sha256.clone();
        expected.extend(next_record.epoch_sha256.iter().cloned());
        expected.sort();
        expected.dedup();
        assert_eq!(fs::read_dir(verified.path.parent().unwrap()).unwrap().count(), expected.len());
    }
    let foreign = Profile { train_gguf_sha256: "c".repeat(64), ..record.profile.clone() };
    assert!(lib.open(&versions[0].adapter_id, &foreign).is_err());
    assert!(lib.list(&current(&foreign)).unwrap().iter().all(|v| !v.can_warm_start && !v.can_compare));
    for changed in [
        Profile { voxr_version: "test-2".into(), ..record.profile.clone() },
        Profile { voxr_archive_sha256: "e".repeat(64), ..record.profile.clone() },
    ] {
        assert!(lib.open(&versions[0].adapter_id, &changed).is_err());
        assert!(lib.list(&current(&changed)).unwrap().iter().all(|v| {
            !v.can_compare && !v.can_render && !v.can_warm_start && v.reason == Some("incompatible_profile")
        }));
    }
    assert!(lib.open("../bad:ads", active.profile).is_err());
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn rollback_and_tamper() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = library(tmp.path());
    let (attempt, plan, record) = run(&lib, 0);
    let active = current(&record.run.profile);
    let versions = lib.register(&attempt, &plan, &record, &active).unwrap();
    assert_eq!(versions[2].kind, Kind::Last);
    let id = &versions[2].adapter_id;
    let (other, next, mut bad) = run(&lib, 1);
    bad.best_epoch = Some(2);
    assert!(lib.register(&other, &next, &bad, &active).is_err());
    bad.best_epoch = Some(1);
    bad.epoch_sha256[1] = "c".repeat(64);
    assert!(lib.register(&other, &next, &bad, &active).is_err());
    assert_eq!(lib.list(&active).unwrap().len(), 3);
    assert_eq!(lib.open(id, active.profile).unwrap().provenance().1, 2);
    let dir = objects(tmp.path());
    let path = dir.join(format!("{}.safetensors", record.epoch_sha256[1]));
    let previous = fs::read(&path).unwrap();
    let replacement = fs::read(plan.epoch_path(1).unwrap()).unwrap();
    assert_eq!(previous.len(), replacement.len());
    fs::write(&path, replacement).unwrap();
    assert!(lib.open(id, active.profile).is_err());
    let reloaded = library(tmp.path());
    let listed = reloaded.list(&active).unwrap();
    assert_eq!(listed.len(), 3);
    for version in listed {
        if version.epoch == 2 {
            assert_eq!(version.reason, Some("invalid_weights"));
            assert!(!version.can_compare && !version.can_warm_start && !version.can_render);
        } else {
            assert!(version.can_compare && version.can_warm_start);
        }
    }
    fs::remove_file(&path).unwrap();
    assert!(lib.open(id, active.profile).is_err());
    assert_eq!(lib.list(&active).unwrap().iter().filter(|v| v.can_compare).count(), 1);
    fs::hard_link(plan.epoch_path(2).unwrap(), &path).unwrap();
    assert!(lib.open(id, active.profile).is_err());
    fs::remove_file(&path).unwrap();
    fs::write(&path, previous).unwrap();
    fs::write(record_path(tmp.path(), id), b"{}").unwrap();
    assert!(lib.open(&versions[0].adapter_id, active.profile).is_err());
    let (good, training, next_record) = named_run(&lib, 1, "retained", false);
    lib.register(&good, &training, &next_record, &active).unwrap();
    let listed = reloaded.list(&active).unwrap();
    assert_eq!(listed.iter().filter(|v| v.reason == Some("invalid_record")).count(), 3);
    assert_eq!(listed.iter().filter(|v| v.run_id == "retained" && v.can_compare).count(), 3);
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn primary_with_independent_header() {
    for eval_rows in [0, 1] {
        let tmp = tempfile::tempdir().unwrap();
        let lib = library(tmp.path());
        let (attempt, plan, mut record) = run(&lib, eval_rows);
        let original = fs::read(attempt.output()).unwrap();
        let primary = edit(&original, "\"lora_rank\":", "\"lora_rank\":        ");
        fs::write(attempt.output(), &primary).unwrap();
        let active = current(&record.run.profile);
        assert!(lib.register(&attempt, &plan, &record, &active).is_err());
        record.primary_sha256 = storage::digest(&primary);
        assert!(lib.register(&attempt, &plan, &record, &active).is_err());
        let (attempt, plan, record) = named_run(&lib, eval_rows, "distinct", true);
        let original = fs::read(plan.epoch_path(if eval_rows > 0 { 1 } else { 2 }).unwrap()).unwrap();
        let primary = fs::read(attempt.output()).unwrap();
        assert_ne!(primary, original);
        let versions = lib.register(&attempt, &plan, &record, &active).unwrap();
        let id = &versions[2].adapter_id;
        assert_eq!(fs::read_dir(objects(tmp.path())).unwrap().count(), 3);
        assert!(record_path(tmp.path(), id).is_file());
        let reloaded = library(tmp.path());
        let snapshot = reloaded.open(id, active.profile).unwrap();
        assert_eq!(fs::read(snapshot.verified(1.).unwrap().path).unwrap(), primary);
        let alias = &versions[versions[2].epoch as usize - 1].adapter_id;
        let epoch = reloaded.open(alias, active.profile).unwrap();
        assert_eq!(fs::read(epoch.verified(1.).unwrap().path).unwrap(), original);
    }
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn unregistered_directory_is_not_a_publication() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = library(tmp.path());
    let (attempt, plan, record) = run(&lib, 1);
    let active = current(&record.run.profile);
    let manifest = serde_json::to_vec(&record).unwrap();
    let id = storage::digest(&manifest);
    let dir = tmp.path().join("training/voxcpm2/adapters").join(&id);
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("record.json"), manifest).unwrap();
    for (index, sha) in record.epoch_sha256.iter().enumerate() {
        fs::copy(plan.epoch_path(index as u32 + 1).unwrap(), dir.join(format!("{sha}.safetensors"))).unwrap();
    }
    let reloaded = library(tmp.path());
    assert!(reloaded.list(&active).unwrap().is_empty());
    assert!(reloaded.open(&format!("{id}-best"), active.profile).is_err());
    lib.register(&attempt, &plan, &record, &active).unwrap();
    assert_eq!(reloaded.list(&active).unwrap().len(), 3);
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn incompatible_revision_is_isolated() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = library(tmp.path());
    let (attempt, plan, record) = run(&lib, 1);
    let active = current(&record.run.profile);
    let versions = lib.register(&attempt, &plan, &record, &active).unwrap();
    let id = &versions[0].adapter_id;
    let ledger = tmp.path().join("training/voxcpm2/publications");
    let mut previous = record.clone();
    previous.run.profile.voxr_revision = "previous".into();
    let manifest = serde_json::to_vec(&previous).unwrap();
    let old_id = storage::digest(&manifest);
    let mut receipt = manifest.clone();
    let tag = lib.test_tag(&receipt).unwrap();
    receipt.extend_from_slice(tag.to_hex().as_bytes());
    fs::write(record_path(tmp.path(), &old_id), manifest).unwrap();
    fs::write(ledger.join(lib.receipt_name(&old_id)), receipt).unwrap();
    fs::write(ledger.join(lib.receipt_name(&id[..64])), b"damaged").unwrap();
    let (other, training, next) = named_run(&lib, 0, "current", false);
    lib.register(&other, &training, &next, &active).unwrap();
    let listed = library(tmp.path()).list(&active).unwrap();
    assert_eq!(listed.len(), 6);
    assert_eq!(listed.iter().filter(|v| v.can_compare).count(), 3);
    assert_eq!(listed.iter().filter(|v| v.reason == Some("incompatible_profile")).count(), 3);
    assert!(lib.open(&format!("{old_id}-1"), &previous.profile).is_err());
}

#[cfg(windows)]
#[test]
fn snapshot_pins_data_root_ancestors() {
    let tmp = tempfile::tempdir().unwrap();
    let ancestor = tmp.path().join("ancestor");
    let root = ancestor.join("data");
    fs::create_dir_all(&root).unwrap();
    let lib = library(&root);
    let (attempt, plan, record) = run(&lib, 0);
    let versions = lib.register(&attempt, &plan, &record, &current(&record.run.profile)).unwrap();
    drop(attempt);
    let snapshot = lib.open(&versions[0].adapter_id, &record.profile).unwrap();
    let moved = tmp.path().join("moved");
    assert!(fs::rename(&ancestor, &moved).is_err());
    drop(snapshot);
    fs::rename(ancestor, moved).unwrap();
}

#[cfg(unix)]
#[test]
fn symlink_above_data_root_is_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    let real = tmp.path().join("real");
    fs::create_dir_all(real.join("data")).unwrap();
    let link = tmp.path().join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    assert!(library(&link.join("data")).begin().is_err());
    assert!(!real.join("data/training").exists());
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn foreign_receipt_and_weights_cannot_publish() {
    let source = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    let lib = library(source.path());
    let (attempt, plan, record) = run(&lib, 1);
    let active = current(&record.run.profile);
    let versions = lib.register(&attempt, &plan, &record, &active).unwrap();
    let id = &versions[0].adapter_id;
    let dir = objects(source.path());
    let to = Library::new(target.path(), [37; 32], [9; 16], PRODUCER_KEY);
    drop(to.begin().unwrap());
    let model = target.path().join("training/voxcpm2");
    let copy = model.join("adapters").join(dir.file_name().unwrap());
    fs::create_dir(&copy).unwrap();
    for entry in fs::read_dir(&dir).unwrap() {
        let entry = entry.unwrap();
        fs::copy(entry.path(), copy.join(entry.file_name())).unwrap();
    }
    let receipt = Path::new("training/voxcpm2/publications").join(lib.receipt_name(&id[..64]));
    fs::copy(source.path().join(&receipt), target.path().join(&receipt)).unwrap();
    fs::copy(record_path(source.path(), id), record_path(target.path(), id)).unwrap();
    fs::write(model.join(".library-id"), [8; 16]).unwrap();
    for foreign in [to, Library::new(source.path(), [38; 32], [8; 16], PRODUCER_KEY)] {
        assert!(foreign.list(&active).unwrap().is_empty());
        assert!(foreign.open(id, active.profile).is_err());
    }
    assert!(library(source.path()).open(id, active.profile).is_ok());
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn oversized_identifiers_are_rejected_before_expansion() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = library(tmp.path());
    let (attempt, plan, mut record) = run(&lib, 0);
    let active = current(&record.run.profile);
    record.run.run_id = "a".repeat(500_000);
    assert!(lib.register(&attempt, &plan, &record, &active).is_err());
    record.run.run_id = "run".into();
    record.run.profile.profile_id = "b".repeat(500_000);
    assert!(lib.register(&attempt, &plan, &record, &current(&record.run.profile)).is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn pinned_attempt_survives_ancestor_substitution() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("data");
    let moved = tmp.path().join("original");
    let other = tempfile::tempdir().unwrap();
    fs::create_dir(&root).unwrap();
    let lib = library(&root);
    let (attempt, _, _) = run(&lib, 0);
    fs::rename(&root, &moved).unwrap();
    std::os::unix::fs::symlink(other.path(), &root).unwrap();
    fs::write(attempt.output(), b"output").unwrap();
    assert!(lib.begin().is_err());
    drop(attempt);
    assert_eq!(fs::read_dir(other.path()).unwrap().count(), 0);
    assert_eq!(fs::read_dir(moved.join("training/voxcpm2/adapters")).unwrap().count(), 0);
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn identical_runs_share_objects_not_provenance() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = library(tmp.path());
    let (first, first_plan, record) = run(&lib, 1);
    let (second, second_plan, other) = produce_run(&lib, 1, "second",
        &fs::read(first_plan.epoch_path(1).unwrap()).unwrap(),
        &fs::read(first_plan.epoch_path(2).unwrap()).unwrap(), false);
    let active = current(&record.run.profile);
    let (a, b) = std::thread::scope(|scope| {
        let a = scope.spawn(|| lib.register(&first, &first_plan, &record, &active));
        let b = scope.spawn(|| lib.register(&second, &second_plan, &other, &active));
        (a.join().unwrap().unwrap(), b.join().unwrap().unwrap())
    });
    drop((first, second));
    let reloaded = library(&tmp.path().join(""));
    assert_eq!(reloaded.list(&active).unwrap().len(), 6);
    assert_eq!(fs::read_dir(objects(tmp.path())).unwrap().count(), 2);
    for (versions, expected) in [(a, record.run_id.as_str()), (b, other.run_id.as_str())] {
        for version in versions {
            let snapshot = reloaded.open(&version.adapter_id, active.profile).unwrap();
            assert_eq!(snapshot.provenance().0.run_id, expected);
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn replaced_attempt_is_not_registered_or_cleaned() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = library(tmp.path());
    let (attempt, plan, record) = run(&lib, 1);
    let active = current(&record.run.profile);
    let original = tmp.path().join("training/voxcpm2/adapters")
        .join(attempt.dir.file_name().unwrap());
    fs::rename(&original, original.with_extension("displaced")).unwrap();
    let replacement = original.join("output");
    fs::create_dir_all(&replacement).unwrap();
    let sentinel = replacement.join("adapter.safetensors");
    fs::write(&sentinel, b"not the attempt").unwrap();
    assert!(lib.register(&attempt, &plan, &record, &active).is_err());
    drop(attempt);
    assert_eq!(fs::read(sentinel).unwrap(), b"not the attempt");
    assert!(lib.list(&active).unwrap().is_empty());
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn first_validation_cannot_claim_another_output() {
    use super::super::voxcpm_process::Artifact;
    let tmp = tempfile::tempdir().unwrap();
    let lib = library(tmp.path());
    let (attempt, plan, _) = started(&lib, 0);
    let parent = tmp.path().join("training/voxcpm2/adapters").join(attempt.dir.file_name().unwrap());
    fs::rename(attempt.staging_dir(), parent.join("original")).unwrap();
    fs::create_dir(attempt.staging_dir()).unwrap();
    let path = parent.join("output/adapter.epoch1.safetensors");
    fs::write(&path, b"foreign").unwrap();
    assert!(attempt.observe(&plan, Artifact::Epoch(1), &fs::File::open(path).unwrap()).is_err());
    drop(attempt);
    assert_eq!(fs::read(parent.join("output/adapter.epoch1.safetensors")).unwrap(), b"foreign");
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn failed_run_cleans_planned_files_without_validation() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = library(tmp.path());
    for complete in [false, true] {
        let (mut attempt, plan, _) = started(&lib, 1);
        let parent = tmp.path().join("training/voxcpm2/adapters").join(attempt.dir.file_name().unwrap());
        attempt.create_artifact(&plan, Artifact::Epoch(1)).unwrap().write_all(b"partial").unwrap();
        if complete {
            produce(&mut attempt, &plan, Artifact::Epoch(2), b"epoch");
            produce(&mut attempt, &plan, Artifact::Primary, b"primary");
        }
        drop(attempt);
        assert!(!parent.exists());
    }
    assert!(fs::read_dir(tmp.path().join("training/voxcpm2/publications")).unwrap()
        .all(|e| e.unwrap().file_name() == ".gate"));
}

#[cfg(target_os = "linux")]
#[test]
fn exchanged_directory_before_spawn_cancels() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = library(tmp.path());
    let mut attempt = lib.begin().unwrap();
    fs::create_dir(attempt.staging_dir()).unwrap();
    fs::rename(attempt.staging_dir(), attempt.staging_dir().with_extension("old")).unwrap();
    fs::create_dir(attempt.staging_dir()).unwrap();
    assert!(attempt.start(context("run", 1)).is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn exchanged_file_is_restored_not_unlinked() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("checkpoint");
    let displaced = tmp.path().join("displaced");
    fs::write(&path, b"owned").unwrap();
    let id = storage::identity(&fs::File::open(&path).unwrap()).unwrap();
    assert!(storage::retire_file(&path, id, || {
        fs::rename(&path, &displaced).unwrap();
        fs::write(&path, b"unrelated").unwrap();
    }).is_err());
    assert_eq!(fs::read(path).unwrap(), b"unrelated");
    assert_eq!(fs::read(displaced).unwrap(), b"owned");
}

#[cfg(target_os = "linux")]
#[test]
fn replacing_gate_cannot_bypass_root_lock() {
    let tmp = tempfile::tempdir().unwrap();
    let mut lib = library(tmp.path());
    let (attempt, plan, record) = run(&lib, 0);
    lib.before_publish = Some(|_, target, root| {
        let gate = target.with_file_name(".gate");
        fs::write(&gate, b"first")?;
        fs::rename(&gate, gate.with_extension("previous"))?;
        fs::write(&gate, b"second")?;
        assert!(matches!(fs::File::open(root)?.try_lock_shared(), Err(std::fs::TryLockError::WouldBlock)));
        Ok(())
    });
    lib.register(&attempt, &plan, &record, &current(&record.run.profile)).unwrap();
    assert_eq!(library(tmp.path()).list(&current(&record.run.profile)).unwrap().len(), 3);
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn cleanup_refuses_replaced_output_and_unowned_files() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = library(tmp.path());
    let (attempt, plan, record) = run(&lib, 1);
    let parent = tmp.path().join("training/voxcpm2/adapters").join(attempt.dir.file_name().unwrap());
    let runner = parent.join("output");
    let displaced = parent.join("displaced");
    // Windows permits moving each delete-shared checkpoint, but not renaming
    // its containing directory while the creation handles are open.
    #[cfg(windows)]
    let checkpoints = [plan.epoch_path(1).unwrap(), plan.epoch_path(2).unwrap(), plan.out.clone()];
    #[cfg(windows)]
    for path in &checkpoints {
        fs::rename(path, parent.join(path.file_name().unwrap())).unwrap();
    }
    fs::rename(&runner, &displaced).unwrap();
    #[cfg(windows)]
    for path in &checkpoints {
        let name = path.file_name().unwrap();
        fs::rename(parent.join(name), displaced.join(name)).unwrap();
    }
    fs::create_dir(&runner).unwrap();
    for name in ["adapter.safetensors", "adapter.epoch1.safetensors", "other.safetensors"] {
        fs::write(runner.join(name), b"not owned").unwrap();
    }
    assert!(lib.register(&attempt, &plan, &record, &current(&record.run.profile)).is_err());
    drop(attempt);
    for name in ["adapter.safetensors", "adapter.epoch1.safetensors", "other.safetensors"] {
        assert_eq!(fs::read(runner.join(name)).unwrap(), b"not owned");
    }
    for (index, sha) in record.epoch_sha256.iter().enumerate() {
        let path = displaced.join(format!("adapter.epoch{}.safetensors", index + 1));
        assert_eq!(&storage::digest(&fs::read(path).unwrap()), sha);
    }
    assert_eq!(storage::digest(&fs::read(displaced.join("adapter.safetensors")).unwrap()), record.primary_sha256);

    let (attempt, _, _) = run(&lib, 0);
    let runner = tmp.path().join("training/voxcpm2/adapters")
        .join(attempt.dir.file_name().unwrap()).join("output");
    fs::write(runner.join("other.safetensors"), b"sentinel").unwrap();
    fs::rename(attempt.output(), runner.join("saved")).unwrap();
    fs::write(attempt.output(), b"replacement").unwrap();
    drop(attempt);
    assert_eq!(fs::read(runner.join("other.safetensors")).unwrap(), b"sentinel");
    assert_eq!(fs::read(runner.join("adapter.safetensors")).unwrap(), b"replacement");
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn failed_publication_leaves_no_unique_objects() {
    let tmp = tempfile::tempdir().unwrap();
    let mut lib = library(tmp.path());
    let (attempt, plan, record) = run(&lib, 1);
    let active = current(&record.run.profile);
    let mut invalid = record.clone();
    invalid.primary_sha256 = "f".repeat(64);
    assert!(lib.register(&attempt, &plan, &invalid, &active).is_err());
    assert!(!objects(tmp.path()).exists());
    lib.before_publish = Some(|_, target, _root| {
        assert!(!target.exists());
        #[cfg(windows)]
        let gate = fs::File::open(target.parent().unwrap().join(".gate"))?;
        #[cfg(unix)]
        let gate = fs::File::open(_root)?;
        assert!(matches!(gate.try_lock_shared(), Err(std::fs::TryLockError::WouldBlock)));
        anyhow::bail!("injected verification failure")
    });
    let error = lib.register(&attempt, &plan, &record, &active).unwrap_err();
    assert_eq!(error.to_string(), "injected verification failure");
    assert_eq!(fs::read_dir(objects(tmp.path())).unwrap().count(), 0);
    let id = storage::digest(&serde_json::to_vec(&record).unwrap());
    assert!(!record_path(tmp.path(), &id).exists());
    assert!(lib.list(&active).unwrap().is_empty());
    assert!(lib.open(&format!("{id}-best"), active.profile).is_err());
    lib.before_publish = None;
    lib.register(&attempt, &plan, &record, &active).unwrap();
    assert_eq!(fs::read_dir(objects(tmp.path())).unwrap().count(), 2);
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn interrupted_receipt_rolls_back_and_retries() {
    let tmp = tempfile::tempdir().unwrap();
    let mut lib = library(tmp.path());
    let (attempt, plan, record) = run(&lib, 1);
    let active = current(&record.run.profile);
    let previous = lib.register(&attempt, &plan, &record, &active).unwrap();
    let mut forged = record.clone();
    forged.run.run_id = "retry".into();
    assert!(lib.register(&attempt, &plan, &forged, &active).is_err());
    let (attempt, plan, next) = named_run(&lib, 1, "retry", false);
    lib.before_commit = Some(|pending, _, _| {
        #[cfg(windows)]
        {
            assert!(fs::read(&pending.path).is_err());
            assert!(fs::write(&pending.path, b"mutation").is_err());
            assert!(fs::rename(&pending.path, pending.path.with_extension("replaced")).is_err());
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(pending.file.metadata()?.nlink(), 0);
        }
        pending.file.set_len(1)?;
        Ok(())
    });
    assert!(lib.register(&attempt, &plan, &next, &active).is_err());
    lib.before_commit = None;
    lib.before_publish = Some(|receipt, target, _| {
        assert!(!target.exists());
        receipt.set_len(1)?;
        Ok(())
    });
    let error = lib.register(&attempt, &plan, &next, &active).unwrap_err();
    assert!(error.to_string().contains("unsigned receipt"), "{error:#}");
    let reloaded = library(tmp.path());
    assert_eq!(reloaded.list(&active).unwrap().len(), 3);
    assert!(reloaded.open(&previous[0].adapter_id, active.profile).is_ok());
    reloaded.register(&attempt, &plan, &next, &active).unwrap();
    assert_eq!(reloaded.list(&active).unwrap().len(), 6);
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn earlier_weight_cannot_be_substituted_at_commit() {
    let tmp = tempfile::tempdir().unwrap();
    let mut lib = library(tmp.path());
    let (attempt, plan, record) = run(&lib, 1);
    let active = current(&record.run.profile);
    lib.before_commit = Some(|_, dir, run| {
        let path = dir.join(format!("{}.safetensors", run.epoch_sha256[0]));
        #[cfg(windows)]
        {
            assert!(fs::remove_file(&path).is_err());
            assert!(fs::write(&path, b"replaced").is_err());
        }
        #[cfg(target_os = "linux")]
        {
            fs::remove_file(&path)?;
            fs::write(&path, b"replaced")?;
        }
        Ok(())
    });
    let result = lib.register(&attempt, &plan, &record, &active);
    #[cfg(windows)]
    assert_eq!(result.unwrap().len(), 3);
    #[cfg(target_os = "linux")]
    {
        assert!(result.is_err());
        assert!(lib.list(&active).unwrap().is_empty());
        fs::remove_file(objects(tmp.path()).join(format!("{}.safetensors", record.epoch_sha256[0]))).unwrap();
        library(tmp.path()).register(&attempt, &plan, &record, &active).unwrap();
    }
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn runner_owns_only_the_directory_it_created() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = library(tmp.path());
    let mut attempt = lib.begin().unwrap();
    let parent = tmp.path().join("training/voxcpm2/adapters").join(attempt.dir.file_name().unwrap());
    fs::create_dir(attempt.staging_dir()).unwrap();
    assert!(attempt.start(context("run", 0)).is_err());
    drop(attempt);
    assert!(parent.join("output").is_dir());

    let mut attempt = lib.begin().unwrap();
    let parent = tmp.path().join("training/voxcpm2/adapters").join(attempt.dir.file_name().unwrap());
    attempt.start(context("cancelled", 0)).unwrap();
    drop(attempt);
    assert!(!parent.exists());
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn checkpoint_receipt_precedes_validation_and_cleanup() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = library(tmp.path());
    let bytes = fixture(true, false);
    for created in [false, true] {
        let (mut attempt, plan, _) = started(&lib, 1);
        let parent = tmp.path().join("training/voxcpm2/adapters").join(attempt.dir.file_name().unwrap());
        let path = plan.epoch_path(1).unwrap();
        if created {
            produce(&mut attempt, &plan, Artifact::Epoch(1), &bytes);
            fs::rename(&path, path.with_extension("saved")).unwrap();
        }
        fs::write(&path, &bytes).unwrap();
        assert!(attempt.create_artifact(&plan, Artifact::Epoch(1)).is_err());
        assert!(attempt.observe(&plan, Artifact::Epoch(1), &fs::File::open(&path).unwrap()).is_err());
        drop(attempt);
        assert_eq!(fs::read(parent.join("output/adapter.epoch1.safetensors")).unwrap(), bytes);
    }
    let (mut attempt, plan, _) = started(&lib, 1);
    produce(&mut attempt, &plan, Artifact::Epoch(1), &bytes);
    let path = plan.epoch_path(1).unwrap();
    fs::write(&path, edit(&bytes, "v_proj,q_proj", "q_proj,v_proj")).unwrap();
    assert!(attempt.observe(&plan, Artifact::Epoch(1), &fs::File::open(path).unwrap()).is_err());
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn completion_freezes_run_and_selection_before_first_publication() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = library(tmp.path());
    let (attempt, plan, record) = run(&lib, 1);
    let active = current(&record.profile);
    assert!(attempt.complete(&plan, Some(2)).is_err());
    for field in 0..4 {
        let mut other = record.clone();
        match field {
            0 => other.run.dataset_id.push('2'),
            1 => other.run.device_id = "cuda".into(),
            2 => other.run.seed += 1,
            _ => other.run.run_id.push('2'),
        }
        assert!(lib.register(&attempt, &plan, &other, &active).is_err());
    }
    assert!(lib.list(&active).unwrap().is_empty());
    lib.register(&attempt, &plan, &record, &active).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn descriptor_budget_is_checked_before_mkdir() {
    let tmp = tempfile::tempdir().unwrap();
    let attempt = library(tmp.path()).begin().unwrap();
    attempt.check_descriptor_budget(340, 32, 1024).unwrap();
    assert!(attempt.check_descriptor_budget(1024, 32, 1024).is_err());
    assert!(attempt.check_descriptor_budget(1, 1024, 1024).is_err());
    assert!(!attempt.staging_dir().exists());
}

#[cfg(target_os = "linux")]
#[test]
fn runner_path_does_not_follow_an_exchanged_output() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = library(tmp.path());
    let (mut attempt, plan, _) = started(&lib, 1);
    let original = attempt.dir.join("saved");
    fs::rename(attempt.staging_dir(), &original).unwrap();
    let other = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(other.path(), attempt.staging_dir()).unwrap();
    fs::write(&plan.out, b"pinned").unwrap();
    assert_eq!(fs::read(original.join("adapter.safetensors")).unwrap(), b"pinned");
    assert!(attempt.create_artifact(&plan, Artifact::Epoch(1)).is_err());
    drop(attempt);
    assert_eq!(fs::read_dir(other.path()).unwrap().count(), 0);
}

#[cfg(target_os = "linux")]
#[test]
fn final_window_tampering_prevents_publication() {
    let tmp = tempfile::tempdir().unwrap();
    let mut lib = library(tmp.path());
    let (attempt, plan, record) = run(&lib, 1);
    let active = current(&record.profile);
    lib.before_publish = Some(|_, _, root| {
        let path = fs::read_dir(objects(root))?.next().unwrap()?.path();
        fs::write(path, b"tampered")?;
        Ok(())
    });
    let error = lib.register(&attempt, &plan, &record, &active).unwrap_err();
    assert!(error.to_string().contains("weight store changed"));
    assert!(lib.list(&active).unwrap().is_empty());
    lib.before_publish = None;
    lib.register(&attempt, &plan, &record, &active).unwrap();
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn runner_callbacks_use_a_fresh_workspace_and_independent_evidence() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = library(tmp.path());
    let profile = context("run", 0).profile;
    let active = current(&profile);
    let original = fixture(true, false);
    let changed = edit(&original, "v_proj,q_proj", "q_proj,v_proj");
    for substitute in [true, false] {
        let (attempt, plan, _) = started(&lib, 0);
        let outcome = lib.produce(attempt, &plan, &active, |mut session| {
            let out = session.runner_output();
            let workspace = out.parent().unwrap();
            assert!(!workspace.exists());
            fs::create_dir(workspace)?;
            let tag = evidence(&session, &original, &original, &original, None);
            let first = workspace.join("adapter.epoch1.safetensors");
            let second = workspace.join("adapter.epoch2.safetensors");
            fs::write(&first, &original)?;
            if substitute {
                fs::write(&first, &changed)?;
            }
            fs::write(&second, &original)?;
            fs::write(&out, &original)?;
            for (kind, path) in [(Artifact::Epoch(1), &first), (Artifact::Epoch(2), &second), (Artifact::Primary, &out)] {
                session.capture(kind, &mut fs::File::open(path)?)?;
                fs::remove_file(path)?;
            }
            fs::remove_dir(workspace)?;
            session.success(tag)
        });
        if substitute {
            assert_eq!(outcome.err().unwrap().to_string(), "invalid producer evidence");
        } else {
            let (attempt, record) = outcome.unwrap();
            let committed = lib.register(&attempt, &plan, &record, &active).unwrap();
            assert!(committed.durability_error.is_none());
        }
    }
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn substituted_nonwinner_before_staging_cannot_be_authenticated() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = library(tmp.path());
    let profile = context("run", 0).profile;
    let original = fixture(true, false);
    let replacement = edit(&original, "v_proj,q_proj", "q_proj,v_proj");
    validate(&replacement, FULL).unwrap();
    for absent in [false, true] {
        let (attempt, plan, _) = started(&lib, 0);
        let result = lib.produce(attempt, &plan, &current(&profile), |mut session| {
            let tag = evidence(&session, &original, &original, &original, None);
            for artifact in [Artifact::Epoch(1), Artifact::Epoch(2), Artifact::Primary] {
                let mut writer = session.writer(artifact)?;
                writer.write_all(if artifact == Artifact::Epoch(1) { &replacement } else { &original })?;
                writer.finish()?;
            }
            session.success(if absent { [0; 32] } else { tag })
        });
        assert_eq!(result.err().unwrap().to_string(), "invalid producer evidence");
    }
    assert!(lib.list(&current(&profile)).unwrap().is_empty());
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn validation_cannot_adopt_a_different_native_epoch() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = library(tmp.path());
    let original = fixture(true, false);
    let replacement = edit(&original, "v_proj,q_proj", "q_proj,v_proj");
    for substitute in [false, true] {
        let (attempt, staging, _) = started(&lib, 0);
        let profile = context("run", 0).profile;
        let result = lib.produce(attempt, &staging, &current(&profile), |mut session| {
            for artifact in [Artifact::Epoch(1), Artifact::Epoch(2), Artifact::Primary] {
                let mut writer = session.writer(artifact)?;
                writer.write_all(&original)?;
                writer.finish()?;
            }
            let path = staging.epoch_path(1)?;
            if substitute {
                fs::rename(&path, path.with_extension("saved"))?;
                fs::write(&path, &original)?;
            } else {
                fs::write(&path, &replacement)?;
            }
            let tag = evidence(&session, &original, &original, &original, None);
            session.success(tag)
        });
        assert!(result.is_err());
        assert!(lib.list(&current(&profile)).unwrap().is_empty());
    }
}

fn evaluation(epoch: u32, total: f64) -> super::super::voxcpm_train::EvalMetric {
    serde_json::from_value(serde_json::json!({
        "record": "eval", "mode": "train", "epoch": epoch, "eval_rows": 1,
        "eval_seed": 0xE7A1_5EEDu64, "max_patches": 38, "device": "cpu", "weights_dense": false,
        "lambda_diff": 1., "lambda_stop": 1., "eval_diff": total, "eval_stop": 0., "eval_total": total
    })).unwrap()
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn identical_epochs_still_use_session_metrics() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = library(tmp.path());
    let bytes = fixture(true, false);
    let profile = context("run", 1).profile;
    let (attempt, staging, _) = started(&lib, 1);
    let (attempt, record) = lib.produce(attempt, &staging, &current(&profile), |mut producer| {
        for artifact in [Artifact::Epoch(1), Artifact::Epoch(2), Artifact::Primary] {
            let mut writer = producer.writer(artifact)?;
            writer.write_all(&bytes)?;
            writer.finish()?;
        }
        producer.evaluation(&evaluation(1, 1.))?;
        producer.evaluation(&evaluation(2, 0.25))?;
        let tag = evidence(&producer, &bytes, &bytes, &bytes, Some(2));
        producer.success(tag)
    }).unwrap();
    assert_eq!(record.best_epoch, Some(2));
    let mut forged = record.clone();
    forged.best_epoch = Some(1);
    assert!(lib.register(&attempt, &staging, &forged, &current(&profile)).is_err());
    assert_eq!(lib.register(&attempt, &staging, &record, &current(&profile)).unwrap()[2].epoch, 2);
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn late_failures_consume_attempt_and_success_cannot_cross_sessions() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = library(tmp.path());
    let bytes = fixture(true, false);
    let profile = context("run", 0).profile;
    for failure in ["cancelled", "final profile recheck failed"] {
        let (attempt, staging, _) = started(&lib, 0);
        let mut stolen: Option<Success> = None;
        let failed = lib.produce(attempt, &staging, &current(&profile), |mut producer| {
            for artifact in [Artifact::Epoch(1), Artifact::Epoch(2), Artifact::Primary] {
                let mut writer = producer.writer(artifact)?;
                writer.write_all(&bytes)?;
                writer.finish()?;
            }
            let tag = evidence(&producer, &bytes, &bytes, &bytes, None);
            stolen = Some(producer.success(tag)?);
            anyhow::bail!("{failure}")
        });
        assert_eq!(failed.err().unwrap().to_string(), failure);
        let (other, plan, _) = started(&lib, 0);
        let swapped = lib.produce(other, &plan, &current(&profile), |_| Ok(stolen.unwrap()));
        assert_eq!(swapped.err().unwrap().to_string(), "foreign completion");
        assert!(lib.list(&current(&profile)).unwrap().is_empty());
    }
}

#[test]
fn pure_validator_rejects_overflowing_payload_end() {
    let mut header = serde_json::json!({
        "__metadata__": {"lora_rank":"2","lora_alpha":"4","lora_targets":"v_proj,q_proj"}
    });
    let step = usize::MAX / 16;
    for index in 0..16 {
        header[format!("fake{index}")] = serde_json::json!({
            "dtype":"U8", "shape":[step], "data_offsets":[index * step, (index + 1) * step]
        });
    }
    let data = serde_json::to_vec(&header).unwrap();
    let mut bytes = (data.len() as u64).to_le_bytes().to_vec();
    bytes.extend(data);
    bytes.resize(bytes.len() + (2048 + 256) * 2 * 4, 0);
    assert!(small(&bytes).is_err());
}

#[test]
fn metadata_preflight_rejects_missing_offsets_and_factors() {
    let bytes = fixture(true, false);
    let header = |bytes: &[u8]| {
        let end = 8 + u64::from_le_bytes(bytes[..8].try_into().unwrap()) as usize;
        format::check_header(&bytes[8..end], FULL)
    };
    header(&bytes).unwrap();
    for field in ["data_offsets", "lora_rank", "lora_alpha", "lora_targets"] {
        assert!(header(&edit(&bytes, field, "absent")).is_err(), "{field}");
    }
}

#[cfg(windows)]
#[test]
fn initialization_uses_original_parent_for_directory_and_gate() {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;
    let tmp = tempfile::tempdir().unwrap();
    let parent = tmp.path().join("training");
    let original = tmp.path().join("original");
    fs::create_dir(&parent).unwrap();
    let pinned = fs::OpenOptions::new().read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(&parent).unwrap();
    fs::rename(&parent, &original).unwrap();
    fs::create_dir(&parent).unwrap();
    let model = storage::nt_leaf(&pinned, "voxcpm2".as_ref(), true, false, 3).unwrap();
    storage::nt_leaf(&model, ".gate".as_ref(), false, false, 3).unwrap();
    assert!(original.join("voxcpm2/.gate").is_file());
    assert_eq!(fs::read_dir(parent).unwrap().count(), 0);
}

#[cfg(windows)]
#[test]
fn concurrent_first_use_shares_initialized_directories() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = library(tmp.path());
    std::thread::scope(|scope| {
        let first = scope.spawn(|| lib.begin().unwrap());
        let second = scope.spawn(|| lib.begin().unwrap());
        assert_ne!(first.join().unwrap().dir, second.join().unwrap().dir);
    });
    assert!(lib.list(&current(&context("run", 0).profile)).unwrap().is_empty());
}

#[cfg(windows)]
#[test]
fn permanent_install_uses_pinned_parent_not_destination_ancestors() {
    let tmp = tempfile::tempdir().unwrap();
    let objects = tmp.path().join("objects");
    let other = tmp.path().join("unrelated");
    fs::create_dir(&objects).unwrap();
    fs::create_dir(&other).unwrap();
    let pending = storage::Pending::write(&objects, b"verified").unwrap();
    pending.install(&other.join("weights")).unwrap();
    assert_eq!(fs::read(objects.join("weights")).unwrap(), b"verified");
    assert_eq!(fs::read_dir(&other).unwrap().count(), 0);
    let collision = storage::Pending::write(&objects, b"second").unwrap();
    assert!(collision.install(&other.join("weights")).is_err());
    assert_eq!(fs::read(objects.join("weights")).unwrap(), b"verified");
}

#[cfg(windows)]
#[test]
fn checkpoint_creation_is_relative_to_the_open_directory() {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("output");
    let moved = tmp.path().join("original");
    fs::create_dir(&path).unwrap();
    // Allow the exchange explicitly so the test exercises the relative open
    // even though the normal guard denies directory renames.
    let directory = fs::OpenOptions::new().read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(&path).unwrap();
    fs::rename(&path, &moved).unwrap();
    fs::create_dir(&path).unwrap();
    let name = std::ffi::OsStr::new("adapter.safetensors");
    let mut file = storage::create_relative(&directory, name, false).unwrap();
    file.write_all(b"owned").unwrap();
    drop(file);
    assert_eq!(fs::read(moved.join(name)).unwrap(), b"owned");
    assert!(!path.join(name).exists());
}

#[cfg(windows)]
#[test]
fn empty_ledger_before_gate_creation_is_read_only() {
    let tmp = tempfile::tempdir().unwrap();
    let model = tmp.path().join("training/voxcpm2");
    fs::create_dir_all(model.join("adapters")).unwrap();
    let ledger = model.join("publications");
    fs::create_dir(&ledger).unwrap();
    let lib = library(tmp.path());
    assert!(lib.list(&current(&context("run", 0).profile)).unwrap().is_empty());
    assert_eq!(fs::read_dir(ledger).unwrap().count(), 0);
}

#[cfg(target_os = "linux")]
#[test]
fn offline_reclamation_preserves_foreign_quarantine_entries() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = library(tmp.path());
    drop(run(&lib, 1));
    let retired = tmp.path().join("training/voxcpm2/.retired");
    let foreign = retired.join(format!(".retired-0-{}", uuid::Uuid::new_v4()));
    fs::write(&foreign, b"").unwrap();
    assert_eq!(lib.reclaim_offline().unwrap(), 5);
    assert!(foreign.exists());
    assert_eq!(lib.reclaim_offline().unwrap(), 0);
}

#[test]
fn sparse_payload_with_impossible_header_is_rejected_before_allocation() {
    let rank = 512;
    let bytes = format::projections().iter().map(|(_, a, b)| (a + b) * rank * 4).sum::<usize>();
    let factors = Factors { rank: rank as u32, alpha: 2. };
    assert!(format::check_size(&2u64.to_le_bytes(), bytes + 10, factors).is_err());
    let mut padded = b"{}".to_vec();
    padded.resize(32768, b' ');
    assert!(format::check_header(&padded, factors).is_err());
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn preflight_accounts_for_manifest_overhead() {
    let tmp = tempfile::tempdir().unwrap();
    let mut attempt = library(tmp.path()).begin().unwrap();
    let mut run = context("run", 1);
    run.epochs = 15_650;
    assert_eq!(attempt.start(run).unwrap_err().to_string(), "oversized provenance");
    assert!(!attempt.staging_dir().exists());
}

#[cfg(target_os = "linux")]
#[test]
fn displaced_publication_tree_cannot_commit() {
    for relative in ["training/voxcpm2/publications", "training/voxcpm2/adapters", "training"] {
        let tmp = tempfile::tempdir().unwrap();
        let mut lib = library(tmp.path());
        let (attempt, plan, record) = run(&lib, 1);
        let active = current(&record.profile);
        fs::write(tmp.path().join("exchange"), relative).unwrap();
        lib.before_publish = Some(|_, _, root| {
            let dir = root.join(fs::read_to_string(root.join("exchange"))?);
            fs::rename(&dir, dir.with_extension("original"))?;
            fs::create_dir(dir)?;
            Ok(())
        });
        assert!(lib.register(&attempt, &plan, &record, &active).is_err());
        assert!(lib.list(&active).unwrap().is_empty());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn directory_retirement_preserves_an_exchanged_empty_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("output");
    fs::create_dir(&path).unwrap();
    let id = storage::identity(&fs::File::open(&path).unwrap()).unwrap();
    assert!(storage::retire_entry(&path, id, true, || {
        fs::rename(&path, path.with_extension("original")).unwrap();
        fs::create_dir(&path).unwrap();
    }).is_err());
    assert!(path.is_dir());
    assert_ne!(storage::identity(&fs::File::open(&path).unwrap()).unwrap(), id);
}

#[cfg(target_os = "linux")]
#[test]
fn provenance_name_and_pending_receipt_are_protected_through_commit() {
    let tmp = tempfile::tempdir().unwrap();
    let mut lib = library(tmp.path());
    let (attempt, plan, record) = run(&lib, 1);
    let active = current(&record.profile);
    lib.after_authentication = Some(|file| {
        assert!(file.set_len(0).is_err());
        Ok(())
    });
    lib.after_lookup = Some(|root| {
        let entry = fs::read_dir(objects(root).parent().unwrap())?
            .collect::<std::io::Result<Vec<_>>>()?.into_iter()
            .find(|e| e.path().extension().is_some_and(|ext| ext == "json")).unwrap().path();
        fs::rename(&entry, entry.with_extension("moved"))?;
        fs::write(&entry, b"replacement")?;
        Ok(())
    });
    assert!(lib.register(&attempt, &plan, &record, &active).is_err());
    let id = storage::digest(&serde_json::to_vec(&record).unwrap());
    assert_eq!(fs::read(record_path(tmp.path(), &id)).unwrap(), b"replacement");
    assert!(lib.list(&active).unwrap().is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn shared_quarantine_is_refused_before_retirement() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let quarantine = tmp.path().join(".retired");
    fs::create_dir(&quarantine).unwrap();
    fs::set_permissions(&quarantine, fs::Permissions::from_mode(0o777)).unwrap();
    let path = tmp.path().join("file");
    fs::write(&path, b"unchanged").unwrap();
    let id = storage::identity(&fs::File::open(&path).unwrap()).unwrap();
    assert!(storage::retire_file(&path, id, || {}).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"unchanged");
}

#[cfg(target_os = "linux")]
#[test]
fn exchanged_object_directory_never_borrows_the_displaced_leases() {
    let tmp = tempfile::tempdir().unwrap();
    let mut lib = library(tmp.path());
    let (attempt, plan, record) = run(&lib, 0);
    let active = current(&record.profile);
    lib.before_commit = Some(|_, dir, _| {
        let original = fs::read_link(dir)?;
        let displaced = original.with_extension("old");
        fs::rename(&original, &displaced)?;
        fs::create_dir(&original)?;
        for entry in fs::read_dir(displaced)? {
            let entry = entry?;
            fs::copy(entry.path(), original.join(entry.file_name()))?;
        }
        Ok(())
    });
    let error = lib.register(&attempt, &plan, &record, &active).unwrap_err();
    assert!(error.to_string().contains("directory exchanged"), "{error:#}");
    assert!(lib.list(&active).unwrap().is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn failed_preparation_is_invisible_even_when_quarantine_is_unavailable() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let mut lib = library(tmp.path());
    let (attempt, plan, record) = run(&lib, 0);
    let active = current(&record.profile);
    let quarantine = tmp.path().join("training/voxcpm2/.retired");
    lib.before_link = Some(|root| {
        fs::set_permissions(root.join("training/voxcpm2/.retired"), fs::Permissions::from_mode(0o777))?;
        fs::write(objects(root).join("other"), b"event")?;
        Ok(())
    });
    assert!(lib.register(&attempt, &plan, &record, &active).is_err());
    let reopened = library(tmp.path());
    assert!(reopened.list(&active).unwrap().is_empty());
    fs::set_permissions(quarantine, fs::Permissions::from_mode(0o700)).unwrap();
    reopened.register(&attempt, &plan, &record, &active).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn ledger_exchange_after_event_drain_rolls_back_displaced_link() {
    let tmp = tempfile::tempdir().unwrap();
    let mut lib = library(tmp.path());
    let (attempt, plan, record) = run(&lib, 1);
    let active = current(&record.profile);
    lib.before_link = Some(|root| {
        let ledger = root.join("training/voxcpm2/publications");
        fs::rename(&ledger, ledger.with_extension("displaced"))?;
        fs::create_dir(ledger)?;
        Ok(())
    });
    assert!(lib.register(&attempt, &plan, &record, &active).is_err());
    let displaced = tmp.path().join("training/voxcpm2/publications.displaced");
    assert_eq!(fs::read_dir(displaced).unwrap().count(), 0);
    assert!(lib.list(&active).unwrap().is_empty());
    lib.before_link = None;
    lib.register(&attempt, &plan, &record, &active).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn ledger_exchange_after_live_lookup_aborts_publication() {
    let tmp = tempfile::tempdir().unwrap();
    let mut lib = library(tmp.path());
    let (attempt, staging, record) = run(&lib, 1);
    let active = current(&record.profile);
    lib.after_lookup = Some(|root| {
        let ledger = root.join("training/voxcpm2/publications");
        fs::rename(&ledger, ledger.with_extension("old"))?;
        fs::create_dir(ledger)?;
        Ok(())
    });
    assert!(lib.register(&attempt, &staging, &record, &active).is_err());
    assert!(lib.list(&active).unwrap().is_empty());
    assert_eq!(fs::read_dir(tmp.path().join("training/voxcpm2/publications.old")).unwrap().count(), 0);
}

#[cfg(target_os = "linux")]
#[test]
fn quarantine_replacement_is_never_removed() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("owned");
    let quarantine = tmp.path().join(".retired");
    fs::write(&path, b"owned").unwrap();
    let id = storage::identity(&fs::File::open(&path).unwrap()).unwrap();
    storage::retire_file(&path, id, || {
        fs::rename(&quarantine, tmp.path().join("old")).unwrap();
        fs::create_dir(&quarantine).unwrap();
    }).unwrap();
    assert!(quarantine.is_dir());
    assert!(!path.exists());
}

#[cfg(target_os = "linux")]
#[test]
fn retained_writable_mapping_prevents_final_read_lease() {
    use std::os::fd::AsRawFd;
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("mapped");
    fs::write(&path, b"data").unwrap();
    let file = fs::OpenOptions::new().read(true).write(true).open(&path).unwrap();
    let reader = fs::File::open(&path).unwrap();
    // The mapping holds the writable file description even after close.
    let mapping = unsafe {
        libc::mmap(std::ptr::null_mut(), 4, libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED, file.as_raw_fd(), 0)
    };
    assert_ne!(mapping, libc::MAP_FAILED);
    drop(file);
    let result = storage::lease_read(&reader);
    assert_eq!(unsafe { libc::munmap(mapping, 4) }, 0);
    assert!(result.is_err());
    storage::lease_read(&reader).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn snapshot_checks_bytes_after_sealing() {
    use std::os::unix::fs::FileExt;
    let tmp = tempfile::tempdir().unwrap();
    let mut lib = library(tmp.path());
    let (attempt, plan, record) = run(&lib, 1);
    let active = current(&record.profile);
    let versions = lib.register(&attempt, &plan, &record, &active).unwrap();
    let id = &versions[0].adapter_id;
    lib.before_seal = Some(|file| {
        file.write_all_at(&17f32.to_le_bytes(), file.metadata()?.len() - 4)?;
        Ok(())
    });
    assert!(lib.open(id, active.profile).is_err());
    lib.before_seal = None;
    assert!(lib.open(id, active.profile).is_ok());
}

#[cfg(target_os = "linux")]
#[test]
fn mapped_weight_changes_are_detected_without_close_events() {
    use std::os::fd::AsRawFd;
    let tmp = tempfile::tempdir().unwrap();
    let mut lib = library(tmp.path());
    let (attempt, plan, record) = run(&lib, 1);
    let active = current(&record.profile);
    lib.before_publish = Some(|_, _, root| {
        let path = fs::read_dir(objects(root))?.next().unwrap()?.path();
        let file = fs::OpenOptions::new().read(true).write(true).open(path)?;
        // The file is nonempty; map only its first byte and release the mapping once.
        unsafe {
            let mapping = libc::mmap(std::ptr::null_mut(), 1, libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED, file.as_raw_fd(), 0);
            assert_ne!(mapping, libc::MAP_FAILED);
            drop(file);
            *mapping.cast::<u8>() ^= 1;
            assert_eq!(libc::munmap(mapping, 1), 0);
        }
        Ok(())
    });
    let error = lib.register(&attempt, &plan, &record, &active).unwrap_err();
    assert!(error.chain().count() > 1, "{error:#}");
    assert!(lib.list(&active).unwrap().is_empty());
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn completed_attempt_cannot_cross_producer_authorities() {
    let tmp = tempfile::tempdir().unwrap();
    let original = library(tmp.path());
    let rotated = Library::new(tmp.path(), [37; 32], [8; 16], [92; 32]);
    let (attempt, plan, record) = run(&original, 0);
    let active = current(&record.profile);
    assert!(rotated.register(&attempt, &plan, &record, &active).is_err());
    assert!(original.list(&active).unwrap().is_empty());
    original.register(&attempt, &plan, &record, &active).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn committed_sync_error_is_not_an_unpublished_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let mut lib = library(tmp.path());
    let (attempt, plan, record) = run(&lib, 0);
    let active = current(&record.profile);
    lib.after_link = Some(|_| anyhow::bail!("injected sync failure"));
    let committed = lib.register(&attempt, &plan, &record, &active).unwrap();
    assert_eq!(committed.durability_error.as_ref().unwrap().to_string(), "injected sync failure");
    assert!(lib.register(&attempt, &plan, &record, &active).is_err());
    let reopened = library(tmp.path());
    assert_eq!(reopened.list(&active).unwrap().len(), 3);
    reopened.open(&committed[0].adapter_id, active.profile).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn post_commit_receipt_exchange_never_moves_the_replacement() {
    for directory in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let mut lib = library(tmp.path());
        let (attempt, plan, record) = run(&lib, 0);
        let active = current(&record.profile);
        fs::write(tmp.path().join("kind"), [directory as u8]).unwrap();
        lib.after_link = Some(|root| {
            let ledger = root.join("training/voxcpm2/publications");
            let path = fs::read_dir(&ledger)?.next().unwrap()?.path();
            fs::rename(&path, ledger.join("saved"))?;
            if fs::read(root.join("kind"))? == [1] {
                fs::create_dir(path)?;
            } else {
                fs::write(path, b"unrelated")?;
            }
            Ok(())
        });
        let committed = lib.register(&attempt, &plan, &record, &active).unwrap();
        assert!(committed.durability_error.is_some());
        let name = lib.receipt_name(&committed[0].adapter_id[..64]);
        let path = tmp.path().join("training/voxcpm2/publications").join(name);
        if directory {
            assert!(path.is_dir());
        } else {
            assert_eq!(fs::read(path).unwrap(), b"unrelated");
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn receipt_install_has_no_replaceable_pending_name() {
    let tmp = tempfile::tempdir().unwrap();
    let mut lib = library(tmp.path());
    let (attempt, plan, record) = run(&lib, 0);
    let active = current(&record.profile);
    lib.before_link = Some(|root| {
        let ledger = root.join("training/voxcpm2/publications");
        assert_eq!(fs::read_dir(&ledger)?.count(), 0);
        fs::write(ledger.join(".pending-foreign"), b"replacement")?;
        Ok(())
    });
    let versions = lib.register(&attempt, &plan, &record, &active).unwrap();
    let reopened = library(tmp.path());
    assert_eq!(reopened.list(&active).unwrap().len(), 3);
    reopened.open(&versions[0].adapter_id, active.profile).unwrap();
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn two_writers() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = library(tmp.path());
    let (attempt, plan, record) = run(&lib, 1);
    let active = current(&record.run.profile);
    std::thread::scope(|scope| {
        let publish = || lib.register(&attempt, &plan, &record, &active);
        let a = scope.spawn(publish);
        let b = scope.spawn(publish);
        let first = a.join().unwrap();
        let second = b.join().unwrap();
        assert_ne!(first.is_ok(), second.is_ok(), "{first:?}, {second:?}");
    });
    assert_eq!(lib.list(&active).unwrap().len(), 3);
}
