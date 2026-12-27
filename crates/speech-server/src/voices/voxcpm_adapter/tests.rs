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

fn run(lib: &Library, eval_rows: usize) -> (Attempt, Training, Provenance) {
    let attempt = lib.begin().unwrap();
    let recipe = Recipe { factors: FULL, epochs: 2, ..Recipe::default() };
    let training = plan(Base::VoxrGgufWithVae(Path::new("base.gguf")), Binary::CpuOnly,
        Device::Cpu, Operation::Train {
            run: Finetune { manifest: Path::new("train.tsv"), kept_rows: 3, eval_rows, recipe },
            out: attempt.output(), activation_checkpointing: false, warm_start: None,
        }).unwrap().training.unwrap();
    let first = fixture(true, false);
    let second = edit(&first, "v_proj,q_proj", "q_proj,v_proj");
    fs::write(training.epoch_path(1).unwrap(), &first).unwrap();
    fs::write(training.epoch_path(2).unwrap(), &second).unwrap();
    fs::write(attempt.output(), if eval_rows > 0 { &first } else { &second }).unwrap();
    let record = Provenance {
        profile: Profile { profile_id: "vox".into(), train_gguf_sha256: "a".repeat(64),
            voxr_revision: VOXR.into() },
        dataset_sha256: "b".repeat(64), dataset_id: "set".into(), revision: 2,
        run_id: "run".into(), attempt: 1, device_id: "cpu".into(),
        rank: FULL.rank, alpha: FULL.alpha, lr: recipe.lr, epochs: recipe.epochs,
        seed: recipe.seed, max_patches: recipe.max_patches, activation_checkpointing: false,
        warm_start_adapter_id: None, eval_rows, best_epoch: (eval_rows > 0).then_some(1),
        epoch_sha256: vec![storage::digest(&first), storage::digest(&second)],
    };
    (attempt, training, record)
}

fn current(profile: &Profile) -> Current<'_> {
    Current { profile, can_compare: true, can_render: false, can_warm_start: true }
}

#[test]
fn reload_and_lock() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = Library::new(tmp.path());
    let (attempt, plan, record) = run(&lib, 1);
    let active = current(&record.profile);
    assert!(lib.list(&active).unwrap().is_empty());
    let versions = lib.register(&attempt, &plan, &record, &active).unwrap();
    drop(attempt);
    let lib = Library::new(tmp.path());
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
        assert_eq!(fs::read_dir(verified.path.parent().unwrap()).unwrap().count(), 3);
    }
    let foreign = Profile { train_gguf_sha256: "c".repeat(64), ..record.profile.clone() };
    assert!(lib.open(&versions[0].adapter_id, &foreign).is_err());
    assert!(lib.list(&current(&foreign)).unwrap().iter().all(|v| !v.can_warm_start && !v.can_compare));
    assert!(lib.open("../bad:ads", active.profile).is_err());
}

#[test]
fn rollback_and_tamper() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = Library::new(tmp.path());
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
    let dir = tmp.path().join("training/voxcpm2/adapters").join(&id[..64]);
    let path = dir.join(format!("{}.safetensors", record.epoch_sha256[1]));
    let previous = fs::read(&path).unwrap();
    let replacement = fs::read(plan.epoch_path(1).unwrap()).unwrap();
    assert_eq!(previous.len(), replacement.len());
    fs::write(&path, replacement).unwrap();
    assert!(lib.open(id, active.profile).is_err());
    fs::remove_file(&path).unwrap();
    assert!(lib.open(id, active.profile).is_err());
    fs::hard_link(plan.epoch_path(2).unwrap(), &path).unwrap();
    assert!(lib.open(id, active.profile).is_err());
    fs::write(dir.join("record.json"), b"{}").unwrap();
    assert!(lib.open(&versions[0].adapter_id, active.profile).is_err());
}

#[test]
fn two_writers() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = Library::new(tmp.path());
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
