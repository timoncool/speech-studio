use super::*;
use serde_json::json;

const MODEL: &str = "база v.2/native model.gguf";
const MANIFEST: &str = "голос 1/пары.tsv";
const OUT: &str = "голос 1.v2/мой голос.safetensors";
const ADAPTER: &str = "запуск 1/мой голос.safetensors";
const TEXT: &str = "Голос «А» & --seed 999";
const REFERENCE: &str = "мой эталон.wav";

fn run() -> Finetune<'static> {
    Finetune { manifest: Path::new(MANIFEST), kept_rows: 2, eval_rows: 1, recipe: Recipe::default() }
}

fn adapter() -> VerifiedAdapter<'static> {
    VerifiedAdapter { path: Path::new(ADAPTER), factors: run().recipe.factors }
}

fn train(run: Finetune<'_>) -> Operation<'_> {
    Operation::Train { run, out: Path::new(OUT), activation_checkpointing: false, warm_start: None }
}

fn cpu(op: Operation<'_>) -> Result<Plan> {
    plan(Base::VoxrGgufWithVae(Path::new(MODEL)), Binary::CpuOnly, Device::Cpu, op)
}

fn assert_args(plan: &Plan, args: &[&str]) {
    assert_eq!(plan.args, args.iter().copied().map(OsString::from).collect::<Vec<_>>());
}

#[test]
fn defaults_and_files() {
    let plan = cpu(train(run())).unwrap();
    assert_eq!(plan.tool, Tool::VoxcpmFinetune);
    assert_args(&plan, &[
        "--gguf", MODEL, "--device", "cpu", "--manifest", MANIFEST,
        "--targets", "q_proj,v_proj", "--rank", "16", "--alpha", "32", "--lr", "0.0001",
        "--epochs", "3", "--seed", "0", "--max-patches", "38", "--eval-rows", "1",
        "--lambda-stop", "1", "--training-cfg-rate", "0.1", "--out", OUT,
    ]);
    let training = plan.training.unwrap();
    assert_eq!(training.primary, Primary::LowestEvalTotal);
    assert_eq!(training.out, Path::new(OUT));
    assert_eq!(training.epoch_path(1).unwrap(), Path::new("голос 1.v2/мой голос.epoch1.safetensors"));
    assert_eq!(training.epoch_path(3).unwrap(), Path::new("голос 1.v2/мой голос.epoch3.safetensors"));
    assert!(training.epoch_path(0).is_err());
    assert!(training.epoch_path(4).is_err());
}

#[test]
fn warm_start() {
    let run = Finetune { eval_rows: 0, ..run() };
    let start = |adapter| Operation::Train {
        run, out: Path::new("a.b/новый"), activation_checkpointing: false, warm_start: Some(adapter),
    };
    let base = Base::Checkpoint { directory: Path::new("веса 2"), audiovae: Path::new("веса 2/vae.pth") };
    let plan = plan(base, Binary::CudaEnabled, Device::Cpu, start(adapter())).unwrap();
    assert_args(&plan, &[
        "--ckpt", "веса 2", "--audiovae", "веса 2/vae.pth", "--device", "cpu", "--manifest", MANIFEST,
        "--targets", "q_proj,v_proj", "--rank", "16", "--alpha", "32", "--lr", "0.0001",
        "--epochs", "3", "--seed", "0", "--max-patches", "38", "--eval-rows", "0",
        "--lambda-stop", "1", "--training-cfg-rate", "0.1", "--lora", ADAPTER, "--out", "a.b/новый",
    ]);
    let training = plan.training.as_ref().unwrap();
    assert_eq!(training.primary, Primary::LastEpoch);
    assert_eq!(training.epoch_path(3).unwrap(), Path::new("a.b/новый.epoch3"));
    assert!(plan.parse_line(Stream::Stdout, &metric().to_string()).is_err());
    for factors in [Factors { rank: 8, alpha: 32.0 }, Factors { rank: 16, alpha: 16.0 }] {
        assert!(cpu(start(VerifiedAdapter { factors, ..adapter() })).is_err());
    }
    for path in ["", "a.b/новый", "a.b/новый.epoch2"] {
        assert!(cpu(start(VerifiedAdapter { path: Path::new(path), ..adapter() })).is_err());
    }
}

fn metric() -> serde_json::Value {
    json!({
        "record": "eval", "mode": "train", "epoch": 1, "source_format": "gguf",
        "model_path": MODEL, "config": "private.json", "audiovae": "hidden.pth",
        "manifest": MANIFEST, "device": "cpu", "weights_dense": false, "lora": ADAPTER,
        "eval_rows": 1, "eval_seed": 3886112493_u64, "max_patches": 38,
        "lambda_diff": 1.0, "lambda_stop": 1.0,
        "eval_diff": 1.25, "eval_stop": 0.1131408214569092, "eval_total": 1.3631408214569092
    })
}

#[test]
fn cuda_pilot() {
    let recipe = Recipe {
        factors: Factors { rank: 8, alpha: 16.0 }, epochs: 1, seed: 73, max_patches: 46, lr: 0.0001,
    };
    let op = Operation::Train {
        run: Finetune { kept_rows: 8, recipe, ..run() },
        out: Path::new(OUT), activation_checkpointing: true, warm_start: None,
    };
    let base = Base::VoxrGgufWithVae(Path::new(MODEL));
    assert!(plan(base, Binary::CpuOnly, Device::Cuda, op).is_err());
    let plan = plan(base, Binary::CudaEnabled, Device::Cuda, op).unwrap();
    assert_args(&plan, &[
        "--gguf", MODEL, "--device", "cuda", "--manifest", MANIFEST,
        "--targets", "q_proj,v_proj", "--rank", "8", "--alpha", "16", "--lr", "0.0001",
        "--epochs", "1", "--seed", "73", "--max-patches", "46", "--eval-rows", "1",
        "--lambda-stop", "1", "--training-cfg-rate", "0.1", "--out", OUT, "--checkpoint",
    ]);
    let row = "epoch 1/1 row 6/7: loss/diff 0.898968 loss/stop 0.044726 total 0.943695";
    assert_eq!(plan.parse_line(Stream::Stderr, row).unwrap(), Event::RowProcessed {
        epoch: 1, epochs: 1, row_index: 6, rows: 7, diff: 0.898968, stop: 0.044726, total: 0.943695,
    });
    let mut record = metric();
    record["max_patches"] = json!(46);
    record["device"] = json!("cuda");
    record["lora"] = json!(null);
    let Event::Eval(eval) = plan.parse_line(Stream::Stdout, &record.to_string()).unwrap() else {
        panic!("missing eval");
    };
    assert_eq!(eval.mode, Mode::Train);
    assert_eq!(eval.epoch, Some(1));
    assert_eq!(eval.eval_rows, 1);
    assert_eq!(eval.eval_seed, 3886112493);
    assert_eq!(eval.max_patches, 46);
    assert!(!eval.weights_dense);
    assert_eq!(eval.eval_total, 1.3631408214569092);
}

#[test]
fn eval_only() {
    let run = Finetune { eval_rows: 0, ..run() };
    let mut expected = vec![
        "--gguf", MODEL, "--device", "cpu", "--manifest", MANIFEST,
        "--targets", "q_proj,v_proj", "--rank", "16", "--alpha", "32", "--lr", "0.0001",
        "--epochs", "3", "--seed", "0", "--max-patches", "38", "--eval-rows", "0",
        "--lambda-stop", "1", "--training-cfg-rate", "0.1",
    ];
    let base = cpu(Operation::Eval { run, adapter: None }).unwrap();
    assert!(base.training.is_none());
    expected.push("--eval-only");
    assert_args(&base, &expected);
    let adapted = cpu(Operation::Eval { run, adapter: Some(adapter()) }).unwrap();
    expected.pop();
    expected.extend(["--lora", ADAPTER, "--eval-only"]);
    assert_args(&adapted, &expected);
    let mut record = metric();
    record["mode"] = json!("eval-only");
    record["epoch"] = json!(null);
    assert!(adapted.parse_line(Stream::Stdout, &record.to_string()).is_err());
    record["eval_rows"] = json!(2);
    let event = adapted.parse_line(Stream::Stdout, &record.to_string()).unwrap();
    assert!(matches!(event, Event::Eval(EvalMetric { epoch: None, eval_rows: 2, .. })));
    for private in [MODEL, MANIFEST, ADAPTER, "private.json", "hidden.pth"] {
        assert!(!format!("{event:?}").contains(private));
    }
    record.as_object_mut().unwrap().remove("epoch");
    assert!(adapted.parse_line(Stream::Stdout, &record.to_string()).is_err());
    let mut wrong = adapter();
    wrong.factors.rank = 4;
    assert!(cpu(Operation::Eval { run, adapter: Some(wrong) }).is_err());
    for kept_rows in [0, usize::MAX] {
        assert!(cpu(Operation::Eval { run: Finetune { kept_rows, ..run }, adapter: None }).is_err());
    }
}

#[test]
fn clone_aba() {
    let clone = |out: &'static str, adapter| Operation::Clone {
        text: TEXT, seed: 73, reference: Some(Path::new(REFERENCE)), out: Path::new(out), adapter,
    };
    let base = Base::VoxrGgufWithVae(Path::new(MODEL));
    for (out, adapter) in [("A 1.wav", None), ("Б.wav", Some(adapter())), ("A 2.wav", None)] {
        let op = clone(out, adapter);
        let plan = plan(base, Binary::CudaEnabled, Device::Cuda, op).unwrap();
        assert_eq!(plan.tool, Tool::VoxcpmClone);
        let mut expected = vec![
            "--gguf", MODEL, "--device", "cuda", "--text", TEXT, "--seed", "73",
            "--out", out, "--ref", REFERENCE,
        ];
        if adapter.is_some() {
            expected.extend(["--lora", ADAPTER, "--lora-rank", "16", "--lora-alpha", "32", "--lora-targets", "q_proj,v_proj"]);
        }
        assert_args(&plan, &expected);
        assert!(plan.training.is_none());
        assert_eq!(plan.parse_line(Stream::Stdout, &metric().to_string()).unwrap(), Event::Diagnostic);
    }
    let no_ref = Operation::Clone { text: TEXT, seed: 1, reference: None, out: Path::new("a.wav"), adapter: None };
    assert_args(&cpu(no_ref).unwrap(), &["--gguf", MODEL, "--device", "cpu", "--text", TEXT, "--seed", "1", "--out", "a.wav"]);
    for out in ["", MODEL, REFERENCE, ADAPTER] {
        assert!(cpu(clone(out, Some(adapter()))).is_err());
    }
    for text in [" ", "текст\0"] {
        let invalid = Operation::Clone { text, seed: 1, reference: None, out: Path::new("a.wav"), adapter: None };
        assert!(cpu(invalid).is_err());
    }
    let mut wrong = adapter();
    wrong.factors.alpha = f32::NAN;
    assert!(cpu(clone("a.wav", Some(wrong))).is_err());
}

#[test]
fn invalid_training() {
    let run = run();
    let recipe = run.recipe;
    let factors = recipe.factors;
    let reject = |recipe| assert!(cpu(train(Finetune { recipe, ..run })).is_err());
    reject(Recipe { factors: Factors { rank: 0, ..factors }, ..recipe });
    reject(Recipe { epochs: 0, ..recipe });
    reject(Recipe { max_patches: 0, ..recipe });
    reject(Recipe { seed: u64::MAX, ..recipe });
    for value in [0.0, -0.1, f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
        reject(Recipe { lr: value, ..recipe });
        reject(Recipe { factors: Factors { alpha: value as f32, ..factors }, ..recipe });
    }
    for (kept_rows, eval_rows) in [(0, 0), (2, 2), (2, 3), (usize::MAX, 0)] {
        assert!(cpu(train(Finetune { kept_rows, eval_rows, ..run })).is_err());
    }
    for path in ["", " ", "a\0b", OUT, "голос 1.v2/мой голос.epoch1.safetensors"] {
        assert!(cpu(train(Finetune { manifest: Path::new(path), ..run })).is_err());
    }
    for base in [
        Base::VoxrGgufWithVae(Path::new("")),
        Base::Checkpoint { directory: Path::new(""), audiovae: Path::new("vae") },
        Base::Checkpoint { directory: Path::new("weights"), audiovae: Path::new("") },
        Base::Checkpoint { directory: Path::new("weights"), audiovae: Path::new(OUT) },
    ] {
        assert!(plan(base, Binary::CpuOnly, Device::Cpu, train(run)).is_err());
    }
}

#[test]
fn rows_and_diagnostics() {
    let plan = cpu(train(Finetune { kept_rows: 3, ..run() })).unwrap();
    let row = "epoch 1/3 row 0/2: loss/diff 0.123456 loss/stop 0.200000 total 0.323456";
    assert_eq!(plan.parse_line(Stream::Stderr, row).unwrap(), Event::RowProcessed {
        epoch: 1, epochs: 3, row_index: 0, rows: 2, diff: 0.123456, stop: 0.200000, total: 0.323456,
    });
    for line in [
        "epoch 1/3 mean loss/diff: 0.123456 mean loss/stop: 0.200000",
        "epoch 1/3 eval/diff 0.123456 eval/stop 0.200000 eval/total 0.323456 (1 eval row(s))",
        "saving epoch 1/3 adapters (4 tensor(s)) to private.safetensors ...",
        "best epoch: 1/3 (eval/total 0.323456) written to private.safetensors",
        "loading private.gguf ...",
        &metric().to_string(),
    ] {
        assert_eq!(plan.parse_line(Stream::Stderr, line).unwrap(), Event::Diagnostic);
    }
    assert_eq!(plan.parse_line(Stream::Stdout, row).unwrap(), Event::Diagnostic);
    for (from, to) in [
        ("1/3", "0/3"), ("1/3", "4/3"), ("1/3", "1/4"), ("0/2", "2/2"), ("0/2", "0/0"),
        ("0/2", "0/3"), ("0/2", "18446744073709551616/2"), ("0/2:", "0/2"),
        ("0.123456", "NaN"), ("0.200000", "Inf"), ("0.323456", "-inf"), ("total", "loss"),
    ] {
        assert!(plan.parse_line(Stream::Stderr, &row.replace(from, to)).is_err());
    }
}

#[test]
fn invalid_eval() {
    let plan = cpu(train(run())).unwrap();
    for (key, value) in [
        ("record", json!("other")), ("mode", json!("eval-only")), ("epoch", json!(null)),
        ("epoch", json!(0)), ("epoch", json!(4)), ("epoch", json!(1.5)), ("eval_rows", json!(0)),
        ("eval_rows", json!(2)), ("eval_seed", json!(0)), ("max_patches", json!(0)),
        ("device", json!("cuda")), ("weights_dense", json!(true)), ("lambda_stop", json!(2.0)),
        ("lambda_diff", json!("1")), ("eval_total", json!(null)), ("eval_diff", json!("NaN")),
        ("eval_stop", json!(-1)), ("device", json!(MODEL)),
    ] {
        let mut record = metric();
        record[key] = value;
        let err = plan.parse_line(Stream::Stdout, &record.to_string()).unwrap_err();
        assert!(!format!("{err:?}").contains(MODEL));
    }
    for line in ["{", "{}", r#"{"record":"eval"}"#, r#"{"eval_diff":NaN}"#] {
        assert!(plan.parse_line(Stream::Stdout, line).is_err());
    }
    assert!(plan.parse_line(Stream::Stdout, &metric().to_string().replace("1.25", "1e999")).is_err());
}
