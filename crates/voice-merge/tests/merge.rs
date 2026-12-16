use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;
use voice_merge::{execute_with_progress, Mode, Options, Stage};

const TARGET: &str = "body.layers.0.self_attn.q_proj.weight";
const PEFT: &str = "base_model.model.model.layers.0.self_attn.q_proj";

fn u32le(out: &mut Vec<u8>, n: u32) {
    out.extend(n.to_le_bytes());
}
fn u64le(out: &mut Vec<u8>, n: u64) {
    out.extend(n.to_le_bytes());
}
fn string(out: &mut Vec<u8>, s: &str) {
    u64le(out, s.len() as u64);
    out.extend(s.as_bytes());
}
fn align(out: &mut Vec<u8>) {
    while !out.len().is_multiple_of(32) {
        out.push(0);
    }
}

fn gguf(path: &Path, architecture: &str, adapter: bool, target: &str, bad: bool) {
    gguf_with_names(path, architecture, adapter, target, bad, None);
}

fn gguf_with_names(
    path: &Path,
    architecture: &str,
    adapter: bool,
    target: &str,
    bad: bool,
    names: Option<&[&str]>,
) {
    let mut header = b"GGUF".to_vec();
    u32le(&mut header, 3);
    u64le(&mut header, 2);
    u64le(
        &mut header,
        (if adapter { 4 } else { 3 })
            + names.is_some() as u64
            + u64::from(architecture == "audiocpp"),
    );
    for (key, value) in [
        ("general.architecture", architecture),
        ("general.type", if adapter { "adapter" } else { "model" }),
    ] {
        string(&mut header, key);
        u32le(&mut header, 8);
        string(&mut header, value);
    }
    if architecture == "audiocpp" {
        string(&mut header, "audiocpp.model_spec.family");
        u32le(&mut header, 8);
        string(&mut header, "higgs_audio_tts");
    }
    if adapter {
        string(&mut header, "adapter.type");
        u32le(&mut header, 8);
        string(&mut header, "lora");
        string(&mut header, "adapter.lora.alpha");
        u32le(&mut header, 6);
        u32le(&mut header, 2f32.to_bits());
    } else {
        string(&mut header, "custom.test");
        u32le(&mut header, 8);
        string(&mut header, "preserve this metadata");
    }
    if let Some(names) = names {
        string(&mut header, "audiocpp.tensor_names");
        u32le(&mut header, 9);
        u32le(&mut header, 8);
        u64le(&mut header, names.len() as u64);
        for name in names {
            string(&mut header, name);
        }
    }
    let entries: Vec<(String, Vec<u64>, u64, Vec<f32>)> = if adapter {
        vec![
            (format!("{target}.lora_a"), vec![3, 1], 0, vec![1., 2., 3.]),
            (
                format!("{target}.lora_b"),
                vec![1, 2],
                32,
                vec![4., if bad { f32::NAN } else { 5. }],
            ),
        ]
    } else {
        vec![
            (
                target.into(),
                vec![3, 2],
                0,
                vec![10., 11., 12., 13., 14., 15.],
            ),
            (
                "body.layers.0.other.weight".into(),
                vec![2, 2],
                32,
                vec![21., 22., 23., 24.],
            ),
        ]
    };
    let mut data = Vec::new();
    for (name, dims, offset, values) in entries {
        string(&mut header, &name);
        u32le(&mut header, dims.len() as u32);
        for dim in dims {
            u64le(&mut header, dim);
        }
        u32le(&mut header, 0);
        u64le(&mut header, offset);
        assert_eq!(data.len(), offset as usize);
        for value in values {
            data.extend(value.to_le_bytes());
        }
        if offset == 0 {
            align(&mut data);
        }
    }
    align(&mut header);
    header.extend(data);
    fs::write(path, header).unwrap();
}

fn peft(dir: &Path, wrong_shape: bool, nonfinite: bool) {
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join("adapter_config.json"), r#"{"peft_type":"LORA","r":1,"lora_alpha":2,"base_model_name_or_path":"multimodalart/higgs-audio-v3-tts-4b-transformers"}"#).unwrap();
    let b_rows = if wrong_shape { 1 } else { 2 };
    let header = format!(
        r#"{{"{PEFT}.lora_A.weight":{{"dtype":"F32","shape":[1,3],"data_offsets":[0,12]}},"{PEFT}.lora_B.weight":{{"dtype":"F32","shape":[{b_rows},1],"data_offsets":[12,{}]}}}}"#,
        12 + b_rows * 4
    );
    let mut bytes = Vec::new();
    u64le(&mut bytes, header.len() as u64);
    bytes.extend(header.as_bytes());
    for x in [1f32, 2., 3., 4.] {
        bytes.extend(x.to_le_bytes());
    }
    if b_rows == 2 {
        bytes.extend((if nonfinite { f32::INFINITY } else { 5f32 }).to_le_bytes());
    }
    fs::write(dir.join("adapter_model.safetensors"), bytes).unwrap();
}

struct Fixture {
    _dir: TempDir,
    base: PathBuf,
    out: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("base.gguf");
        let out = dir.path().join("out");
        gguf(&base, "higgs_tts", false, TARGET, false);
        fs::write(
            dir.path().join("config.json"),
            r#"{"model_type":"higgs_multimodal_qwen3"}"#,
        )
        .unwrap();
        fs::write(dir.path().join("tokenizer.json"), "{}").unwrap();
        fs::write(dir.path().join("tokenizer_config.json"), "{}").unwrap();
        fs::write(dir.path().join("chat_template.jinja"), "template").unwrap();
        Self {
            _dir: dir,
            base,
            out,
        }
    }
    fn run(&self, adapter: &Path, extra: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_voice-merge"))
            .args(["--family", "higgs_tts", "--base"])
            .arg(&self.base)
            .arg("--adapter")
            .arg(adapter)
            .arg("--output")
            .arg(&self.out)
            .args(["--name", "Demo"])
            .args(extra)
            .output()
            .unwrap()
    }
    fn options(&self) -> Options {
        let adapter = self._dir.path().join("peft");
        peft(&adapter, false, false);
        Options {
            base: self.base.clone(),
            adapter,
            output: self.out.clone(),
            name: "Demo".into(),
            scale: 1.,
            mode: Mode::DeltaF32,
            overwrite: false,
        }
    }
    fn merged(&self) -> PathBuf {
        self.out.join("merged-Demo.gguf")
    }
}
fn success(result: Output) {
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}
fn failure(result: Output) {
    assert!(
        !result.status.success(),
        "unexpected success: {}",
        String::from_utf8_lossy(&result.stdout)
    );
}

fn assert_merged(f: &Fixture) {
    let base = fs::read(&f.base).unwrap();
    let merged = fs::read(f.merged()).unwrap();
    assert_eq!(base.len(), merged.len());
    let start = base.len() - 48;
    assert_eq!(&base[..start], &merged[..start]);
    let actual: Vec<f32> = merged[start..start + 24]
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
        .collect();
    assert_eq!(actual, vec![18., 27., 36., 23., 34., 45.]);
    assert_eq!(&base[start + 24..], &merged[start + 24..]);
}

#[test]
fn mixed_k_quants_keep_layout_and_process_the_last_partial_batch() {
    let f = Fixture::new();
    let mut opts = f.options();
    let mut header = b"GGUF".to_vec();
    u32le(&mut header, 3);
    u64le(&mut header, 2);
    u64le(&mut header, 4);
    for (key, value) in [
        ("audiocpp.format", "tensor-archive"),
        ("audiocpp.policy", "higgs_tts"),
    ] {
        string(&mut header, key);
        u32le(&mut header, 8);
        string(&mut header, value);
    }
    string(&mut header, "audiocpp.tensor_names");
    u32le(&mut header, 9);
    u32le(&mut header, 8);
    u64le(&mut header, 2);
    string(&mut header, TARGET);
    string(&mut header, &TARGET.replace("q_proj", "k_proj"));
    string(&mut header, "audiocpp.tensor_ranks");
    u32le(&mut header, 9);
    u32le(&mut header, 5);
    u64le(&mut header, 2);
    u32le(&mut header, 2);
    u32le(&mut header, 2);

    let mut data = Vec::new();
    let mut adapter_header = serde_json::Map::new();
    let mut factors = Vec::new();
    let mut ranges = Vec::new();
    for (kind, stride, projection) in [(12, 144, "q_proj"), (14, 210, "k_proj")] {
        align(&mut data);
        let offset = data.len();
        string(&mut header, &format!("t{}", ranges.len()));
        u32le(&mut header, 2);
        u64le(&mut header, 256);
        u64le(&mut header, 257);
        u32le(&mut header, kind);
        u64le(&mut header, offset as u64);
        ranges.push((offset, stride));
        data.resize(offset + stride * 257, 0);
        for (factor, shape) in [("A", [1, 256]), ("B", [257, 1])] {
            let start = factors.len();
            for _ in 0..shape[0] * shape[1] {
                factors.extend(0.5f32.to_le_bytes());
            }
            let name = format!(
                "{}.lora_{factor}.weight",
                PEFT.replace("q_proj", projection)
            );
            adapter_header.insert(
                name,
                serde_json::json!({
                    "dtype": "F32", "shape": shape, "data_offsets": [start, factors.len()]
                }),
            );
        }
    }
    let json = serde_json::to_vec(&adapter_header).unwrap();
    let mut adapter = Vec::new();
    u64le(&mut adapter, json.len() as u64);
    adapter.extend(json);
    adapter.extend(factors);
    fs::write(opts.adapter.join("adapter_model.safetensors"), adapter).unwrap();
    align(&mut header);
    let base = [header.as_slice(), data.as_slice()].concat();
    for field in [
        "higgs_tts",
        "tensor-archive",
        "audiocpp.tensor_ranks",
        "audiocpp.tensor_names",
    ] {
        let mut damaged = base.clone();
        let pos = header
            .windows(field.len())
            .position(|b| b == field.as_bytes())
            .unwrap();
        damaged[pos] = b'X';
        fs::write(&f.base, &damaged).unwrap();
        let (stage, _) = execute_with_progress(&opts, |_, _, _| Ok(())).unwrap_err();
        assert!(matches!(stage, Stage::Base));
        assert!(!f.out.exists());
    }
    fs::write(&f.base, &base).unwrap();
    assert_eq!(execute_with_progress(&opts, |_, _, _| Ok(())).unwrap(), 2);
    let merged = fs::read(f.merged()).unwrap();
    assert_eq!(merged.len(), base.len());
    assert_eq!(&merged[..header.len()], &header);
    for (offset, stride) in ranges {
        let start = header.len() + offset;
        let first = &merged[start..start + stride];
        assert!(first.iter().any(|&b| b != 0));
        for row in merged[start..start + stride * 257].chunks_exact(stride) {
            assert_eq!(row, first);
        }
    }
    opts.scale = 0.0;
    opts.overwrite = true;
    execute_with_progress(&opts, |_, _, _| Ok(())).unwrap();
    assert_eq!(fs::read(f.merged()).unwrap(), base);
}

#[test]
fn cancellation_and_source_changes_do_not_publish() {
    let f = Fixture::new();
    let opts = f.options();
    let initial = fs::read_dir(f._dir.path()).unwrap().count();
    for at_publish in [false, true] {
        let mut last = 0;
        let (_, error) = execute_with_progress(&opts, |stage, done, total| {
            if matches!(stage, Stage::Merge) {
                assert!(last <= done && done <= total);
                last = done;
                if !at_publish && done > 0 && done < total {
                    return Err("cancelled".into());
                }
            }
            if at_publish && matches!(stage, Stage::Publish) {
                assert_eq!(last as u64, f.base.metadata().unwrap().len());
                return Err("cancelled".into());
            }
            Ok(())
        })
        .unwrap_err();
        assert_eq!(error, "cancelled");
        assert!(!f.out.exists());
        assert_eq!(fs::read_dir(f._dir.path()).unwrap().count(), initial);
    }
    let (_, error) = execute_with_progress(&opts, |stage, _, _| {
        if matches!(stage, Stage::Publish) {
            fs::write(opts.adapter.join("adapter_config.json"), "{}").unwrap();
        }
        Ok(())
    })
    .unwrap_err();
    assert!(error.contains("adapter changed"));
    assert!(!f.out.exists());
}

#[test]
fn matching_timestamps_do_not_authorize_replacement() {
    let f = Fixture::new();
    let mut opts = f.options();
    execute_with_progress(&opts, |_, _, _| Ok(())).unwrap();
    opts.overwrite = true;
    for path in [
        f.base.clone(),
        opts.adapter.join("adapter_model.safetensors"),
        opts.adapter.join("adapter_config.json"),
        f.merged(),
    ] {
        let original = fs::read(&path).unwrap();
        let mut replacement = original.clone();
        replacement[0] ^= 1;
        let stamp = path.metadata().unwrap().modified().unwrap();
        let result = execute_with_progress(&opts, |stage, _, _| {
            if matches!(stage, Stage::Publish) {
                let tmp = path.with_extension("replacement");
                fs::write(&tmp, &replacement).unwrap();
                fs::File::options()
                    .write(true)
                    .open(&tmp)
                    .unwrap()
                    .set_modified(stamp)
                    .unwrap();
                fs::rename(tmp, &path).unwrap();
            }
            Ok(())
        });
        assert!(result.is_err(), "{}", path.display());
        assert_eq!(fs::read(&path).unwrap(), replacement);
        fs::write(path, original).unwrap();
    }
    let result = voice_merge::execute_guarded(&opts, |_, _, _| Ok(()), || Err("cancelled".into()));
    assert_eq!(result.unwrap_err().1, "cancelled");
}

#[test]
fn library_checks_input_before_io() {
    let f = Fixture::new();
    let mut opts = f.options();
    for scale in [f32::NAN, f32::INFINITY, -2.01, 2.01] {
        opts.scale = scale;
        assert!(execute_with_progress(&opts, |_, _, _| panic!()).is_err());
    }
    opts.scale = 1.;
    opts.name = "../outside".into();
    assert!(execute_with_progress(&opts, |_, _, _| panic!()).is_err());
    assert!(!f.out.exists());
}

#[test]
fn peft_merges_and_respects_overwrite() {
    let f = Fixture::new();
    let adapter = f._dir.path().join("peft");
    peft(&adapter, false, false);
    success(f.run(&adapter, &[]));
    assert_merged(&f);
    let previous = fs::read(f.merged()).unwrap();
    failure(f.run(&adapter, &[]));
    assert_eq!(previous, fs::read(f.merged()).unwrap());
    success(f.run(
        &adapter,
        &["--overwrite", "--mode", "rankwise_f32", "--lang", "ru"],
    ));
    assert_merged(&f);
}

#[test]
fn gguf_adapter_merges() {
    let f = Fixture::new();
    let adapter = f._dir.path().join("adapter.gguf");
    gguf(&adapter, "higgs_tts", true, TARGET, false);
    success(f.run(&adapter, &["--mode", "rounded_bf16_delta"]));
    assert_merged(&f);
}

#[test]
fn failures_leave_no_output() {
    let f = Fixture::new();
    let adapter = f._dir.path().join("peft");
    for (shape, nonfinite) in [(true, false), (false, true)] {
        peft(&adapter, shape, nonfinite);
        failure(f.run(&adapter, &[]));
        assert!(!f.merged().exists());
    }
    let gg = f._dir.path().join("adapter.gguf");
    gguf(&gg, "wrong_family", true, TARGET, false);
    failure(f.run(&gg, &[]));
    assert!(!f.merged().exists());
    gguf(
        &gg,
        "higgs_tts",
        true,
        "body.layers.99.q_proj.weight",
        false,
    );
    failure(f.run(&gg, &[]));
    assert!(!f.merged().exists());
    gguf(&gg, "higgs_tts", true, TARGET, true);
    failure(f.run(&gg, &[]));
    assert!(!f.merged().exists());
    gguf(&f.base, "wrong_family", false, TARGET, false);
    gguf(&gg, "higgs_tts", true, TARGET, false);
    failure(f.run(&gg, &[]));
    assert!(!f.merged().exists());
    assert!(!f.out.exists());
}

#[test]
fn rejects_wrong_peft_base_and_invalid_cli_values() {
    let f = Fixture::new();
    let adapter = f._dir.path().join("peft");
    peft(&adapter, false, false);
    fs::write(
        adapter.join("adapter_config.json"),
        r#"{"peft_type":"LORA","r":1,"lora_alpha":2,"base_model_name_or_path":"other/model"}"#,
    )
    .unwrap();
    failure(f.run(&adapter, &[]));
    assert!(!f.out.exists());
    peft(&adapter, false, false);
    for extra in [
        ["--scale", "NaN"],
        ["--scale", "2.01"],
        ["--mode", "unknown"],
        ["--lang", "xx"],
    ] {
        failure(f.run(&adapter, &extra));
        assert!(!f.out.exists());
    }
    success(f.run(&adapter, &["--scale", "0"]));
    assert_eq!(fs::read(&f.base).unwrap(), fs::read(f.merged()).unwrap());
}

#[test]
fn failed_overwrite_preserves_published_model() {
    let f = Fixture::new();
    let adapter = f._dir.path().join("peft");
    peft(&adapter, false, false);
    success(f.run(&adapter, &[]));
    let previous = fs::read(f.merged()).unwrap();
    let mut base = fs::read(&f.base).unwrap();
    let data_start = base.len() - 48;
    base[data_start + 12..data_start + 16].copy_from_slice(&f32::NAN.to_le_bytes());
    fs::write(&f.base, base).unwrap();
    let result = f.run(&adapter, &["--overwrite"]);
    assert!(!result.status.success());
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("Merging weights"), "{stderr}");
    assert_eq!(previous, fs::read(f.merged()).unwrap());
    assert_eq!(fs::read_dir(&f.out).unwrap().count(), 5);
}

#[test]
fn extra_output_file_prevents_overwrite() {
    let f = Fixture::new();
    let adapter = f._dir.path().join("peft");
    peft(&adapter, false, false);
    success(f.run(&adapter, &[]));
    let previous = fs::read(f.merged()).unwrap();
    let extra = f.out.join("user-file.txt");
    fs::write(&extra, b"keep me").unwrap();
    failure(f.run(&adapter, &["--overwrite"]));
    assert_eq!(previous, fs::read(f.merged()).unwrap());
    assert_eq!(fs::read(extra).unwrap(), b"keep me");
}

#[test]
fn audio_cpp_names_and_required_sidecars() {
    let f = Fixture::new();
    gguf_with_names(
        &f.base,
        "audiocpp",
        false,
        "t0",
        false,
        Some(&[TARGET, "other.weight"]),
    );
    let adapter = f._dir.path().join("peft");
    peft(&adapter, false, false);
    fs::remove_file(f._dir.path().join("tokenizer_config.json")).unwrap();
    failure(f.run(&adapter, &[]));
    assert!(!f.out.exists());
    fs::write(f._dir.path().join("tokenizer_config.json"), "{}").unwrap();
    success(f.run(&adapter, &[]));
    assert_merged(&f);
    assert_eq!(
        fs::read(f.out.join("chat_template.jinja")).unwrap(),
        b"template"
    );
}

#[test]
fn rejects_malformed_logical_name_mapping() {
    let f = Fixture::new();
    let adapter = f._dir.path().join("adapter.gguf");
    gguf_with_names(&adapter, "higgs_tts", true, TARGET, false, Some(&["one"]));
    failure(f.run(&adapter, &[]));
    assert!(!f.out.exists());
    gguf_with_names(
        &adapter,
        "higgs_tts",
        true,
        TARGET,
        false,
        Some(&["duplicate.weight.lora_a", "duplicate.weight.lora_a"]),
    );
    failure(f.run(&adapter, &[]));
    assert!(!f.out.exists());
}

#[test]
fn native_and_kohya_adapters_merge() {
    for native in [true, false] {
        let f = Fixture::new();
        let dir = f._dir.path().join("adapter");
        fs::create_dir(&dir).unwrap();
        let (a, b, alpha) = if native {
            (format!("{PEFT}.lora_A"), format!("{PEFT}.lora_B"), None)
        } else {
            let prefix = "lora_transformer_body_layers_0_self_attn_q_proj";
            (
                format!("{prefix}.lora_down.weight"),
                format!("{prefix}.lora_up.weight"),
                Some(format!("{prefix}.alpha")),
            )
        };
        let mut header = serde_json::json!({});
        header[a.as_str()] =
            serde_json::json!({"dtype":"F32", "shape":[1,3], "data_offsets":[0,12]});
        header[b.as_str()] =
            serde_json::json!({"dtype":"F32", "shape":[2,1], "data_offsets":[12,20]});
        if let Some(alpha) = &alpha {
            header[alpha.as_str()] =
                serde_json::json!({"dtype":"F32", "shape":[], "data_offsets":[20,24]});
        }
        let header = serde_json::to_vec(&header).unwrap();
        let mut bytes = Vec::new();
        u64le(&mut bytes, header.len() as u64);
        bytes.extend(header);
        for x in [1f32, 2., 3., 4., 5.] {
            bytes.extend(x.to_le_bytes());
        }
        if alpha.is_some() {
            bytes.extend(2f32.to_le_bytes());
        }
        let name = if native {
            fs::write(
                dir.join("lora_config.json"),
                r#"{"lora_config":{"r":1,"alpha":2}}"#,
            )
            .unwrap();
            "lora_weights.safetensors"
        } else {
            "adapter_model.safetensors"
        };
        fs::write(dir.join(name), bytes).unwrap();
        success(f.run(&dir, &[]));
        assert_merged(&f);
    }
}
