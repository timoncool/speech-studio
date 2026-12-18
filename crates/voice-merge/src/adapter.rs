use crate::{Pair, Tensor};
use safetensors::{tensor::Dtype, SafeTensors};
use serde_json::Value;
use std::{collections::BTreeMap, fs, io::Read, path::Path};

pub fn read_limited(file: &fs::File, path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let size = file
        .metadata()
        .map_err(|e| format!("{}: {e}", path.display()))?
        .len();
    if size > limit {
        return Err(format!("{} exceeds size limit", path.display()));
    }
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.len() as u64 > limit {
        return Err(format!("{} exceeds size limit", path.display()));
    }
    Ok(bytes)
}

struct Config {
    rank: Option<usize>,
    alpha: Option<f32>,
    rs: bool,
}

fn number(v: &Value, field: &str) -> Result<f32, String> {
    let n = v.as_f64().ok_or_else(|| format!("invalid {field}"))? as f32;
    if !n.is_finite() {
        return Err(format!("non-finite {field}"));
    }
    Ok(n)
}

#[cfg(test)]
fn config(path: &Path, native: bool) -> Result<Config, String> {
    parse_config(path, native, &fs::read(path).map_err(|e| e.to_string())?)
}

fn parse_config(path: &Path, native: bool, bytes: &[u8]) -> Result<Config, String> {
    let mut root: Value =
        serde_json::from_slice(bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    let fields = root
        .as_object_mut()
        .ok_or("adapter configuration must be an object")?;
    if native {
        if let Some(nested) = fields.remove("lora_config") {
            for (key, value) in nested.as_object().ok_or("invalid lora_config")? {
                if fields.insert(key.clone(), value.clone()).is_some() {
                    return Err(format!("duplicate adapter setting {key}"));
                }
            }
        }
    }
    let known = [
        "r",
        "alpha",
        "lora_alpha",
        "use_rslora",
        "use_dora",
        "fan_in_fan_out",
        "use_qalora",
        "lora_bias",
        "peft_type",
        "bias",
        "rank_pattern",
        "alpha_pattern",
        "modules_to_save",
        "layers_to_transform",
        "layers_pattern",
        "target_parameters",
        "exclude_modules",
        "layer_replication",
        "loftq_config",
        "eva_config",
        "corda_config",
        "megatron_config",
        "trainable_token_indices",
        "init_lora_weights",
        "auto_mapping",
        "base_model_name_or_path",
        "revision",
        "task_type",
        "inference_mode",
        "target_modules",
        "lora_dropout",
        "megatron_core",
        "qalora_group_size",
        "rank",
        "alora_invocation_tokens",
        "arrow_config",
        "ensure_weight_tying",
        "lora_ga_config",
        "monteclora_config",
        "peft_version",
        "use_bdlora",
        "velora_config",
        "family",
        "model_type",
    ];
    for (key, value) in fields.iter() {
        let inert = value.is_null()
            || value.as_bool() == Some(false)
            || value.as_object().is_some_and(|v| v.is_empty())
            || value.as_array().is_some_and(|v| v.is_empty());
        if !known.contains(&key.as_str()) && !inert {
            return Err(format!("unsupported adapter setting {key}"));
        }
    }
    for key in [
        "use_dora",
        "fan_in_fan_out",
        "use_qalora",
        "lora_bias",
        "ensure_weight_tying",
    ] {
        if let Some(v) = fields.get(key) {
            if v.as_bool() != Some(false) {
                return Err(format!("unsupported adapter setting {key}"));
            }
        }
    }
    if let Some(v) = fields.get("peft_type") {
        if v.as_str() != Some("LORA") {
            return Err("only LORA peft_type is supported".into());
        }
    }
    if let Some(v) = fields.get("bias") {
        if v.as_str() != Some("none") {
            return Err("adapter bias updates are unsupported".into());
        }
    }
    for key in [
        "rank_pattern",
        "alpha_pattern",
        "modules_to_save",
        "layers_to_transform",
        "layers_pattern",
        "target_parameters",
        "exclude_modules",
        "layer_replication",
        "loftq_config",
        "eva_config",
        "corda_config",
        "megatron_config",
        "trainable_token_indices",
        "alora_invocation_tokens",
        "arrow_config",
        "lora_ga_config",
        "monteclora_config",
        "velora_config",
    ] {
        if let Some(v) = fields.get(key) {
            if !(v.is_null()
                || v.as_object().is_some_and(|x| x.is_empty())
                || v.as_array().is_some_and(|x| x.is_empty()))
            {
                return Err(format!("unsupported adapter setting {key}"));
            }
        }
    }
    if let Some(v) = fields.get("use_bdlora") {
        if !v.is_null() && v.as_bool() != Some(false) {
            return Err("unsupported adapter setting use_bdlora".into());
        }
    }
    for key in ["family", "model_type"] {
        if let Some(v) = fields.get(key).filter(|v| !v.is_null()) {
            let s = v.as_str().ok_or_else(|| format!("invalid {key}"))?;
            if !matches!(
                s.to_ascii_lowercase().as_str(),
                "higgs_tts"
                    | "higgs_audio_tts"
                    | "higgs_multimodal_qwen3"
                    | "higgs_audio_v3_tts"
                    | "higgs_audio_v3_tts_4b"
            ) {
                return Err(format!("unsupported {key} {s}"));
            }
        }
    }
    if let Some(class) = fields
        .get("auto_mapping")
        .and_then(|v| v.get("base_model_class"))
        .and_then(Value::as_str)
    {
        if class != "HiggsMultimodalQwen3ForConditionalGeneration" {
            return Err(format!("unsupported base model class {class}"));
        }
    }
    if let Some(v) = fields.get("base_model_name_or_path") {
        if !v.is_null() {
            let s = v.as_str().ok_or("invalid base_model_name_or_path")?;
            let local = s.is_empty()
                || s.contains('\\')
                || s.starts_with('/')
                || s.starts_with("./")
                || s.starts_with("../")
                || s.as_bytes().get(1) == Some(&b':');
            if !local && !s.eq_ignore_ascii_case("multimodalart/higgs-audio-v3-tts-4b-transformers")
            {
                return Err(format!("unsupported base model {s}"));
            }
        }
    }
    if let Some(v) = fields.get("init_lora_weights") {
        if !v.is_boolean() {
            return Err("unsupported init_lora_weights scheme".into());
        }
    }
    if fields.contains_key("r") && fields.contains_key("rank") {
        return Err("duplicate configured rank".into());
    }
    let rank = fields
        .get("r")
        .or_else(|| fields.get("rank"))
        .map(|v| {
            v.as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .filter(|&n| n > 0)
                .ok_or_else(|| "invalid configured rank".to_string())
        })
        .transpose()?;
    if fields.contains_key("alpha") && fields.contains_key("lora_alpha") {
        return Err("duplicate configured alpha".into());
    }
    let alpha = fields
        .get("alpha")
        .or_else(|| fields.get("lora_alpha"))
        .map(|v| number(v, "alpha"))
        .transpose()?;
    if rank.is_none() || alpha.is_none() {
        return Err("adapter configuration requires rank and alpha".into());
    }
    let rs = fields
        .get("use_rslora")
        .map(|v| v.as_bool().ok_or("invalid use_rslora"))
        .transpose()?
        .unwrap_or(false);
    Ok(Config { rank, alpha, rs })
}

#[cfg(test)]
fn tensors(path: &Path) -> Result<Vec<Tensor>, String> {
    read_tensors(path, &fs::File::open(path).map_err(|e| e.to_string())?)
}

fn read_tensors(path: &Path, file: &fs::File) -> Result<Vec<Tensor>, String> {
    let bytes = read_limited(file, path, 1 << 30)?;
    let file = SafeTensors::deserialize(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut out = Vec::new();
    for (name, view) in file.tensors() {
        let dtype = match view.dtype() {
            Dtype::F32 => 0,
            Dtype::F16 => 1,
            Dtype::BF16 => 30,
            other => return Err(format!("unsupported dtype {other:?} for {name}")),
        };
        let shape = view.shape();
        let (rows, cols) = match (name.ends_with(".alpha"), shape) {
            (true, [] | [1]) => (1, 1),
            (false, [r, c]) => (*r, *c),
            _ => return Err(format!("invalid tensor shape for {name}: {shape:?}")),
        };
        let data = crate::math::decode(view.data(), dtype).map_err(|e| format!("{name}: {e}"))?;
        out.push(Tensor {
            name,
            rows,
            cols,
            data,
        });
    }
    Ok(out)
}

fn group(tensors: Vec<Tensor>, cfg: Config) -> Result<Vec<Pair>, String> {
    #[derive(Default)]
    struct Factors {
        a: Option<Tensor>,
        b: Option<Tensor>,
        alpha: Option<f32>,
        format: Option<usize>,
    }
    let mut groups = BTreeMap::<String, Factors>::new();
    for t in tensors {
        let mut found = None;
        for (suffix, part, format) in [
            (".lora_A.default.weight", 0, 5),
            (".lora_B.default.weight", 1, 5),
            (".lora_A.weight", 0, 1),
            (".lora_B.weight", 1, 1),
            (".lora_A", 0, 2),
            (".lora_B", 1, 2),
            (".lora_down.weight", 0, 3),
            (".lora_up.weight", 1, 3),
            (".weight.lora_a", 0, 4),
            (".weight.lora_b", 1, 4),
            (".alpha", 2, 0),
        ] {
            if let Some(prefix) = t.name.strip_suffix(suffix) {
                let target = if format == 4 {
                    format!("{prefix}.weight")
                } else {
                    prefix.to_owned()
                };
                found = Some((target, part, format));
                break;
            }
        }
        let (target, part, format) =
            found.ok_or_else(|| format!("unsupported adapter tensor {}", t.name))?;
        if target.is_empty()
            || t.rows == 0
            || t.cols == 0
            || t.rows.checked_mul(t.cols) != Some(t.data.len())
            || t.data.iter().any(|x| !x.is_finite())
        {
            return Err(format!("invalid tensor {}", t.name));
        }
        let entry = groups.entry(target.clone()).or_default();
        if format != 0 {
            if entry.format.is_some_and(|f| f != format) {
                return Err(format!("mixed adapter formats for {target}"));
            }
            entry.format = Some(format);
        }
        let duplicate = match part {
            0 => entry.a.replace(t).is_some(),
            1 => entry.b.replace(t).is_some(),
            _ => {
                if t.data.len() != 1 {
                    return Err(format!("alpha must be scalar for {target}"));
                }
                entry.alpha.replace(t.data[0]).is_some()
            }
        };
        if duplicate {
            return Err(format!("duplicate adapter factor for {target}"));
        }
    }
    if groups.is_empty() {
        return Err("empty adapter".into());
    }
    let mut result = Vec::new();
    for (target, Factors { a, b, alpha, .. }) in groups {
        let a = a.ok_or_else(|| format!("missing A for {target}"))?;
        let b = b.ok_or_else(|| format!("missing B for {target}"))?;
        if a.rows != b.cols || cfg.rank.is_some_and(|r| r != a.rows) {
            return Err(format!("rank mismatch for {target}"));
        }
        let alpha = alpha
            .or(cfg.alpha)
            .ok_or_else(|| format!("missing alpha for {target}"))?;
        if !alpha.is_finite() {
            return Err(format!("invalid alpha for {target}"));
        }
        result.push(Pair {
            target,
            a,
            b,
            alpha,
            rs: cfg.rs,
        });
    }
    Ok(result)
}

pub fn pair(tensors: Vec<Tensor>, alpha: f32) -> Result<Vec<Pair>, String> {
    if !alpha.is_finite() {
        return Err("invalid alpha".into());
    }
    group(
        tensors,
        Config {
            rank: None,
            alpha: Some(alpha),
            rs: false,
        },
    )
}

pub fn files(path: &Path) -> Result<(std::path::PathBuf, std::path::PathBuf), String> {
    let file = if path.is_dir() {
        let peft = path.join("adapter_model.safetensors");
        let native = path.join("lora_weights.safetensors");
        match (peft.is_file(), native.is_file()) {
            (true, false) => peft,
            (false, true) => native,
            (true, true) => {
                return Err("ambiguous adapter directory; select a checkpoint file".into())
            }
            _ => {
                return Err("missing adapter_model.safetensors or lora_weights.safetensors".into())
            }
        }
    } else {
        path.to_path_buf()
    };
    let parent = file.parent().ok_or("adapter has no parent directory")?;
    let native = file
        .file_stem()
        .is_some_and(|s| s.eq_ignore_ascii_case("lora_weights"));
    let cfg_path = parent.join(if native {
        "lora_config.json"
    } else {
        "adapter_config.json"
    });
    Ok((file, cfg_path))
}

#[cfg(test)]
fn load(path: &Path) -> Result<Vec<Pair>, String> {
    let (file, cfg) = files(path)?;
    let bytes = if cfg.exists() {
        Some(fs::read(&cfg).map_err(|e| e.to_string())?)
    } else {
        None
    };
    load_open(
        &file,
        &fs::File::open(&file).map_err(|e| e.to_string())?,
        &cfg,
        bytes.as_deref(),
    )
}

pub fn load_open(
    file: &Path,
    weights: &fs::File,
    cfg_path: &Path,
    bytes: Option<&[u8]>,
) -> Result<Vec<Pair>, String> {
    let native = cfg_path.ends_with("lora_config.json");
    let cfg = if let Some(bytes) = bytes {
        parse_config(cfg_path, native, bytes).map_err(|e| format!("{}: {e}", cfg_path.display()))?
    } else if native {
        return Err("missing lora_config.json".into());
    } else {
        Config {
            rank: None,
            alpha: None,
            rs: false,
        }
    };
    group(read_tensors(file, weights)?, cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tensor(name: &str, rows: usize, cols: usize) -> Tensor {
        Tensor {
            name: name.into(),
            rows,
            cols,
            data: vec![1.0; rows * cols],
        }
    }

    #[test]
    fn pair_checks_rank_and_format() {
        let pairs = pair(
            vec![
                tensor("layer.weight.lora_a", 2, 3),
                tensor("layer.weight.lora_b", 4, 2),
            ],
            6.0,
        )
        .unwrap();
        assert_eq!(pairs[0].target, "layer.weight");
        assert_eq!(pairs[0].alpha, 6.0);
        assert!(pair(
            vec![tensor("x.lora_A", 2, 3), tensor("x.lora_B", 4, 3)],
            2.0
        )
        .is_err());
        assert!(pair(
            vec![
                tensor("x.lora_A.default.weight", 2, 3),
                tensor("x.lora_B.weight", 4, 2)
            ],
            2.0
        )
        .is_err());
        assert!(pair(vec![tensor("x.lora_A", 2, 3)], 2.0).is_err());
        assert!(pair(
            vec![
                tensor("x.lora_A", 2, 3),
                tensor("x.lora_B", 4, 2),
                tensor("extra", 1, 1)
            ],
            2.0
        )
        .is_err());
    }

    #[test]
    fn rejects_nonfinite_and_duplicate_factors() {
        let mut a = tensor("x.lora_A", 2, 3);
        a.data[0] = f32::NAN;
        assert!(pair(vec![a, tensor("x.lora_B", 4, 2)], 1.0).is_err());
        assert!(pair(
            vec![tensor("x.lora_A", 2, 3), tensor("x.lora_A", 2, 3)],
            1.0
        )
        .is_err());
    }

    #[test]
    fn scalar_alpha_and_rs_scaling() {
        let pairs = group(
            vec![
                tensor("x.lora_A.weight", 4, 3),
                tensor("x.lora_B.weight", 5, 4),
                tensor("x.alpha", 1, 1),
            ],
            Config {
                rank: Some(4),
                alpha: Some(8.0),
                rs: true,
            },
        )
        .unwrap();
        assert_eq!(pairs[0].alpha, 1.0);
        assert!(pairs[0].rs);
    }

    #[test]
    fn loads_safetensors_and_rejects_unsupported_config() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("adapter_model.safetensors");
        let header = r#"{"x.lora_A.weight":{"dtype":"F32","shape":[2,3],"data_offsets":[0,24]},"x.lora_B.weight":{"dtype":"F32","shape":[4,2],"data_offsets":[24,56]}}"#;
        let mut bytes = (header.len() as u64).to_le_bytes().to_vec();
        bytes.extend_from_slice(header.as_bytes());
        for _ in 0..14 {
            bytes.extend_from_slice(&1f32.to_le_bytes());
        }
        fs::write(&path, bytes).unwrap();
        let cfg = dir.path().join("adapter_config.json");
        fs::write(&cfg, r#"{"r":2,"lora_alpha":4,"use_dora":false}"#).unwrap();
        assert_eq!(load(dir.path()).unwrap()[0].alpha, 4.0);
        fs::write(&cfg, r#"{"r":2,"lora_alpha":4,"use_dora":true}"#).unwrap();
        assert!(load(&path).is_err());
        fs::write(&cfg, r#"{"r":3,"lora_alpha":4}"#).unwrap();
        assert!(load(&path).is_err());
        fs::write(&cfg, r#"{"r":2,"lora_alpha":4,"unknown_variant":true}"#).unwrap();
        assert!(load(&path).is_err());
    }

    #[test]
    fn modern_peft_metadata_and_native_configs() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config.json");
        let modern = r#"{
          "alora_invocation_tokens":null,"alpha_pattern":{},"arrow_config":null,
          "auto_mapping":{"base_model_class":"HiggsMultimodalQwen3ForConditionalGeneration",
            "parent_library":"transformers_modules.multimodalart"},
          "base_model_name_or_path":"multimodalart/higgs-audio-v3-tts-4b-transformers",
          "bias":"none","corda_config":null,"ensure_weight_tying":false,"eva_config":null,
          "exclude_modules":null,"fan_in_fan_out":false,"inference_mode":true,
          "init_lora_weights":true,"layer_replication":null,"layers_pattern":null,
          "layers_to_transform":null,"loftq_config":{},"lora_alpha":64,"lora_bias":false,
          "lora_dropout":0.05,"lora_ga_config":null,"megatron_config":null,
          "megatron_core":"megatron.core","modules_to_save":null,"monteclora_config":null,
          "peft_type":"LORA","peft_version":"0.20.0","qalora_group_size":16,
          "r":32,"rank_pattern":{},"revision":null,"target_modules":["q_proj"],
          "target_parameters":null,"task_type":null,"trainable_token_indices":null,
          "use_bdlora":null,"use_dora":false,"use_qalora":false,"use_rslora":true,
          "velora_config":null
        }"#;
        fs::write(&cfg, modern).unwrap();
        let c = config(&cfg, false).unwrap();
        assert_eq!(c.rank, Some(32));
        assert_eq!(c.alpha, Some(64.0));
        assert!(c.rs);
        for native in [
            r#"{"lora_config":{"r":2,"alpha":4}}"#,
            r#"{"rank":2,"lora_alpha":4}"#,
        ] {
            fs::write(&cfg, native).unwrap();
            let c = config(&cfg, true).unwrap();
            assert_eq!(c.rank, Some(2));
            assert_eq!(c.alpha, Some(4.0));
        }
        for invalid in [
            r#"{"r":2,"lora_alpha":4,"base_model_name_or_path":"other/model"}"#,
            r#"{"r":2,"lora_alpha":4,"family":"qwen_tts"}"#,
            r#"{"r":2,"lora_alpha":4,"use_dora":true}"#,
            r#"{"r":2,"lora_alpha":4,"new_feature":{"active":true}}"#,
        ] {
            fs::write(&cfg, invalid).unwrap();
            assert!(config(&cfg, false).is_err());
        }
        fs::write(
            &cfg,
            r#"{"r":2,"lora_alpha":4,"base_model_name_or_path":"C:/training/base"}"#,
        )
        .unwrap();
        assert!(config(&cfg, false).is_ok());
        fs::write(
            &cfg,
            r#"{"family":"voxcpm2","lora_config":{"r":2,"alpha":4}}"#,
        )
        .unwrap();
        assert!(config(&cfg, true).is_err());
    }

    #[test]
    fn rejects_scalar_factors_and_names_nonfinite_tensor() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("standalone.safetensors");
        let header = r#"{"x.lora_A":{"dtype":"F32","shape":[],"data_offsets":[0,4]}}"#;
        let mut bytes = (header.len() as u64).to_le_bytes().to_vec();
        bytes.extend_from_slice(header.as_bytes());
        bytes.extend_from_slice(&1f32.to_le_bytes());
        fs::write(&path, bytes).unwrap();
        assert!(tensors(&path).unwrap_err().contains("x.lora_A"));
        let header = r#"{"x.alpha":{"dtype":"F32","shape":[],"data_offsets":[0,4]}}"#;
        let mut bytes = (header.len() as u64).to_le_bytes().to_vec();
        bytes.extend_from_slice(header.as_bytes());
        bytes.extend_from_slice(&f32::NAN.to_le_bytes());
        fs::write(&path, bytes).unwrap();
        assert!(tensors(&path).unwrap_err().contains("x.alpha"));
    }
}
