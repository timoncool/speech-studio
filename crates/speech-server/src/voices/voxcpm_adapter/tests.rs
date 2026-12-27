use std::{fs, path::Path};
use safetensors::tensor::{serialize, Dtype, SafeTensors, TensorView};

use super::*;
use super::super::voxcpm_train::{plan, Base, Binary, Device, Finetune, Operation, Recipe, Training};

const SMALL: Factors = Factors { rank: 2, alpha: 4. };
const FULL: Factors = Factors { rank: 1, alpha: 2. };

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

fn library(root: &Path) -> Library {
    Library::new(root, [37; 32])
}

fn planned(lib: &Library, eval_rows: usize) -> (Attempt, Training, Recipe) {
    let attempt = lib.begin().unwrap();
    assert_eq!(attempt.output().parent(), Some(attempt.runner_dir()));
    assert!(attempt.runner_dir().is_absolute());
    assert!(!attempt.runner_dir().exists());
    let recipe = Recipe { factors: FULL, epochs: 2, ..Recipe::default() };
    let training = plan(Base::VoxrGgufWithVae(Path::new("base.gguf")), Binary::CpuOnly,
        Device::Cpu, Operation::Train {
            run: Finetune { manifest: Path::new("train.tsv"), kept_rows: 3, eval_rows, recipe },
            out: attempt.output(), activation_checkpointing: false, warm_start: None,
        }).unwrap().training.unwrap();
    (attempt, training, recipe)
}

fn started(lib: &Library, eval_rows: usize) -> (Attempt, Training, Recipe) {
    let (attempt, training, recipe) = planned(lib, eval_rows);
    {
        let cancelled = attempt.cancellation_check(&training, recipe.epochs, || false).unwrap();
        assert!(!cancelled());
        fs::create_dir(attempt.runner_dir()).unwrap();
        assert!(!cancelled());
    }
    (attempt, training, recipe)
}

fn run(lib: &Library, eval_rows: usize) -> (Attempt, Training, Provenance) {
    use super::super::voxcpm_process::Artifact;
    let (attempt, training, recipe) = started(lib, eval_rows);
    let first = fixture(true, false);
    let mut second = edit(&first, "v_proj,q_proj", "q_proj,v_proj");
    let end = second.len();
    second[end - 4..].copy_from_slice(&7f32.to_le_bytes());
    fs::write(training.epoch_path(1).unwrap(), &first).unwrap();
    fs::write(training.epoch_path(2).unwrap(), &second).unwrap();
    fs::write(attempt.output(), if eval_rows > 0 { &first } else { &second }).unwrap();
    for epoch in 1..=recipe.epochs {
        let file = fs::File::open(training.epoch_path(epoch).unwrap()).unwrap();
        attempt.observe(&training, Artifact::Epoch(epoch), &file).unwrap();
    }
    let primary = fs::File::open(attempt.output()).unwrap();
    attempt.observe(&training, Artifact::Primary, &primary).unwrap();
    let record = Provenance {
        profile: Profile { profile_id: "vox".into(), train_gguf_sha256: "a".repeat(64),
            voxr_revision: VOXR.into(), voxr_version: "test-1".into(),
            voxr_archive_sha256: "d".repeat(64) },
        dataset_sha256: "b".repeat(64), dataset_id: "set".into(), revision: 2,
        run_id: "run".into(), attempt: 1, device_id: "cpu".into(),
        rank: FULL.rank, alpha: FULL.alpha, lr: recipe.lr, epochs: recipe.epochs,
        seed: recipe.seed, max_patches: recipe.max_patches, activation_checkpointing: false,
        warm_start_adapter_id: None, eval_rows, best_epoch: (eval_rows > 0).then_some(1),
        epoch_sha256: vec![storage::digest(&first), storage::digest(&second)],
        primary_sha256: storage::digest(if eval_rows > 0 { &first } else { &second }),
    };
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

#[test]
fn reload_and_lock() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = library(tmp.path());
    let (attempt, plan, record) = run(&lib, 1);
    let active = current(&record.profile);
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
    let (next_attempt, next_plan, mut next_record) = run(&lib, 0);
    next_record.run_id = "another-run".into();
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

#[test]
fn rollback_and_tamper() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = library(tmp.path());
    let (attempt, plan, record) = run(&lib, 0);
    let active = current(&record.profile);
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
    let (good, training, mut next_record) = run(&lib, 1);
    next_record.run_id = "retained".into();
    lib.register(&good, &training, &next_record, &active).unwrap();
    let listed = reloaded.list(&active).unwrap();
    assert_eq!(listed.iter().filter(|v| v.reason == Some("invalid_record")).count(), 3);
    assert_eq!(listed.iter().filter(|v| v.run_id == "retained" && v.can_compare).count(), 3);
}

#[test]
fn primary_with_independent_header() {
    for eval_rows in [0, 1] {
        let tmp = tempfile::tempdir().unwrap();
        let lib = library(tmp.path());
        let (attempt, plan, mut record) = run(&lib, eval_rows);
        let original = fs::read(attempt.output()).unwrap();
        let primary = edit(&original, "\"lora_rank\":", "\"lora_rank\":        ");
        fs::write(attempt.output(), &primary).unwrap();
        let active = current(&record.profile);
        assert!(lib.register(&attempt, &plan, &record, &active).is_err());
        record.primary_sha256 = storage::digest(&primary);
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

#[test]
fn unregistered_directory_is_not_a_publication() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = library(tmp.path());
    let (attempt, plan, record) = run(&lib, 1);
    let active = current(&record.profile);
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

#[test]
fn incompatible_revision_is_isolated() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = library(tmp.path());
    let (attempt, plan, record) = run(&lib, 1);
    let active = current(&record.profile);
    let versions = lib.register(&attempt, &plan, &record, &active).unwrap();
    let id = &versions[0].adapter_id;
    let ledger = tmp.path().join("training/voxcpm2/publications");
    let mut previous = record.clone();
    previous.profile.voxr_revision = "previous".into();
    let manifest = serde_json::to_vec(&previous).unwrap();
    let old_id = storage::digest(&manifest);
    let mut receipt = manifest.clone();
    let tag = lib.test_tag(&receipt).unwrap();
    receipt.extend_from_slice(tag.to_hex().as_bytes());
    fs::write(record_path(tmp.path(), &old_id), manifest).unwrap();
    fs::write(ledger.join(&old_id), receipt).unwrap();
    fs::write(ledger.join(&id[..64]), b"damaged").unwrap();
    let (other, training, mut next) = run(&lib, 0);
    next.run_id = "current".into();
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
    let versions = lib.register(&attempt, &plan, &record, &current(&record.profile)).unwrap();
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

#[test]
fn foreign_receipt_and_weights_cannot_publish() {
    let source = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    let lib = library(source.path());
    let (attempt, plan, record) = run(&lib, 1);
    let active = current(&record.profile);
    let versions = lib.register(&attempt, &plan, &record, &active).unwrap();
    let id = &versions[0].adapter_id;
    let dir = objects(source.path());
    let to = library(target.path());
    drop(to.begin().unwrap());
    let model = target.path().join("training/voxcpm2");
    let copy = model.join("adapters").join(dir.file_name().unwrap());
    fs::create_dir(&copy).unwrap();
    for entry in fs::read_dir(&dir).unwrap() {
        let entry = entry.unwrap();
        fs::copy(entry.path(), copy.join(entry.file_name())).unwrap();
    }
    let receipt = Path::new("training/voxcpm2/publications").join(&id[..64]);
    fs::copy(source.path().join(&receipt), target.path().join(&receipt)).unwrap();
    fs::copy(record_path(source.path(), id), record_path(target.path(), id)).unwrap();
    for foreign in [to, Library::new(source.path(), [38; 32])] {
        assert!(foreign.list(&active).unwrap().is_empty());
        assert!(foreign.open(id, active.profile).is_err());
    }
    assert!(library(source.path()).open(id, active.profile).is_ok());
}

#[test]
fn oversized_identifiers_are_rejected_before_expansion() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = library(tmp.path());
    let (attempt, plan, mut record) = run(&lib, 0);
    let active = current(&record.profile);
    record.run_id = "a".repeat(500_000);
    assert!(lib.register(&attempt, &plan, &record, &active).is_err());
    record.run_id = "run".into();
    record.profile.profile_id = "b".repeat(500_000);
    assert!(lib.register(&attempt, &plan, &record, &current(&record.profile)).is_err());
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

#[test]
fn identical_runs_share_objects_not_provenance() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = library(tmp.path());
    let (first, first_plan, record) = run(&lib, 1);
    let (second, second_plan, _) = run(&lib, 1);
    let mut other = record.clone();
    other.run_id = "second".into();
    for epoch in 1..=2 {
        fs::write(second_plan.epoch_path(epoch).unwrap(), fs::read(first_plan.epoch_path(epoch).unwrap()).unwrap()).unwrap();
    }
    fs::write(second.output(), fs::read(first.output()).unwrap()).unwrap();
    let active = current(&record.profile);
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
    let active = current(&record.profile);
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

#[test]
fn first_validation_cannot_claim_another_output() {
    use super::super::voxcpm_process::Artifact;
    let tmp = tempfile::tempdir().unwrap();
    let lib = library(tmp.path());
    let (attempt, plan, _) = started(&lib, 0);
    let parent = tmp.path().join("training/voxcpm2/adapters").join(attempt.dir.file_name().unwrap());
    fs::rename(attempt.runner_dir(), parent.join("original")).unwrap();
    fs::create_dir(attempt.runner_dir()).unwrap();
    let path = plan.epoch_path(1).unwrap();
    fs::write(&path, b"foreign").unwrap();
    assert!(attempt.observe(&plan, Artifact::Epoch(1), &fs::File::open(path).unwrap()).is_err());
    drop(attempt);
    assert_eq!(fs::read(parent.join("output/adapter.epoch1.safetensors")).unwrap(), b"foreign");
}

#[test]
fn failed_run_cleans_planned_files_without_validation() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = library(tmp.path());
    for complete in [false, true] {
        let (attempt, plan, _) = started(&lib, 1);
        let parent = tmp.path().join("training/voxcpm2/adapters").join(attempt.dir.file_name().unwrap());
        fs::write(plan.epoch_path(1).unwrap(), b"partial").unwrap();
        if complete {
            fs::write(plan.epoch_path(2).unwrap(), b"epoch").unwrap();
            fs::write(attempt.output(), b"primary").unwrap();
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
    let (attempt, plan, recipe) = planned(&lib, 1);
    let cancelled = attempt.cancellation_check(&plan, recipe.epochs, || false).unwrap();
    fs::create_dir(attempt.runner_dir()).unwrap();
    fs::rename(attempt.runner_dir(), attempt.runner_dir().with_extension("old")).unwrap();
    fs::create_dir(attempt.runner_dir()).unwrap();
    assert!(cancelled());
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
    lib.register(&attempt, &plan, &record, &current(&record.profile)).unwrap();
    assert_eq!(library(tmp.path()).list(&current(&record.profile)).unwrap().len(), 3);
}

#[test]
fn cleanup_refuses_replaced_output_and_unowned_files() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = library(tmp.path());
    let (attempt, plan, record) = run(&lib, 1);
    let parent = tmp.path().join("training/voxcpm2/adapters").join(attempt.dir.file_name().unwrap());
    let runner = parent.join("output");
    fs::rename(&runner, parent.join("displaced")).unwrap();
    fs::create_dir(&runner).unwrap();
    for name in ["adapter.safetensors", "adapter.epoch1.safetensors", "other.safetensors"] {
        fs::write(runner.join(name), b"not owned").unwrap();
    }
    assert!(lib.register(&attempt, &plan, &record, &current(&record.profile)).is_err());
    drop(attempt);
    for name in ["adapter.safetensors", "adapter.epoch1.safetensors", "other.safetensors"] {
        assert_eq!(fs::read(runner.join(name)).unwrap(), b"not owned");
    }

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

#[test]
fn failed_publication_leaves_no_unique_objects() {
    let tmp = tempfile::tempdir().unwrap();
    let mut lib = library(tmp.path());
    let (attempt, plan, record) = run(&lib, 1);
    let active = current(&record.profile);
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

#[test]
fn interrupted_receipt_rolls_back_and_retries() {
    let tmp = tempfile::tempdir().unwrap();
    let mut lib = library(tmp.path());
    let (attempt, plan, record) = run(&lib, 1);
    let active = current(&record.profile);
    let previous = lib.register(&attempt, &plan, &record, &active).unwrap();
    let mut next = record.clone();
    next.run_id = "retry".into();
    lib.before_commit = Some(|pending, _, _| {
        #[cfg(windows)]
        {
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

#[test]
fn earlier_weight_cannot_be_substituted_at_commit() {
    let tmp = tempfile::tempdir().unwrap();
    let mut lib = library(tmp.path());
    let (attempt, plan, record) = run(&lib, 1);
    let active = current(&record.profile);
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

#[test]
fn two_writers() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = library(tmp.path());
    let (attempt, plan, record) = run(&lib, 1);
    let active = current(&record.profile);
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
