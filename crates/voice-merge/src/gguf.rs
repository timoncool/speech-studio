use crate::{adapter, math, Pair, Tensor};
use std::collections::{HashMap, HashSet};
use std::io::{self, BufReader, Cursor, Read, Seek, SeekFrom};

const LIMIT: u64 = 64 << 20;
const MAX_TENSORS: u64 = 100_000;
const MAX_FACTORS: u64 = 1 << 30;

#[derive(Debug)]
pub struct Weight {
    pub name: String,
    pub dims: Vec<usize>,
    pub kind: u32,
    pub start: u64,
    pub bytes: u64,
}

#[derive(Debug)]
pub struct Model {
    pub weights: Vec<Weight>,
    pub length: u64,
    alpha: Option<f32>,
}

fn invalid(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}
fn u32le(r: &mut impl Read) -> io::Result<u32> {
    let mut b = [0; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}
fn u64le(r: &mut impl Read) -> io::Result<u64> {
    let mut b = [0; 8];
    r.read_exact(&mut b)?;
    Ok(u64::from_le_bytes(b))
}
fn string(r: &mut impl Read) -> io::Result<String> {
    let len = u64le(r)?;
    if len > 1 << 20 {
        return Err(invalid("oversized GGUF string"));
    }
    let mut bytes = vec![0; len as usize];
    r.read_exact(&mut bytes)?;
    let s = String::from_utf8(bytes).map_err(|e| invalid(e.to_string()))?;
    if s.contains('\0') {
        return Err(invalid("NUL in GGUF string"));
    }
    Ok(s)
}
fn skip(r: &mut impl Read, kind: u32, n: u64) -> io::Result<()> {
    let size = match kind {
        0 | 1 | 7 => 1,
        2 | 3 => 2,
        4..=6 => 4,
        10..=12 => 8,
        8 => {
            for _ in 0..n {
                string(r)?;
            }
            return Ok(());
        }
        _ => return Err(invalid(format!("unsupported metadata type {kind}"))),
    };
    let len = n
        .checked_mul(size)
        .ok_or_else(|| invalid("metadata overflow"))?;
    if io::copy(&mut r.take(len), &mut io::sink())? != len {
        return Err(invalid("truncated GGUF metadata"));
    }
    Ok(())
}

fn tensor_bytes(name: &str, dims: &[usize], kind: u32) -> io::Result<u64> {
    let (block, size) = math::block_layout(kind)
        .ok_or_else(|| invalid(format!("{name}: unsupported GGML type {kind}")))?;
    if !dims[0].is_multiple_of(block) {
        return Err(invalid(format!("{name}: invalid block width")));
    }
    dims.iter()
        .skip(1)
        .try_fold((dims[0] / block) as u64, |n, &v| n.checked_mul(v as u64))
        .and_then(|n| n.checked_mul(size as u64))
        .ok_or_else(|| invalid(format!("{name}: size overflow")))
}

pub fn read(file: &mut (impl Read + Seek), is_adapter: bool) -> io::Result<Model> {
    let length = file.seek(SeekFrom::End(0))?;
    file.rewind()?;
    let mut r = BufReader::new(file).take(LIMIT);
    if u32le(&mut r)? != u32::from_le_bytes(*b"GGUF") || u32le(&mut r)? != 3 {
        return Err(invalid("expected GGUF v3 (little endian)"));
    }
    let count = u64le(&mut r)?;
    let n_kv = u64le(&mut r)?;
    if count == 0 || count > MAX_TENSORS || n_kv > MAX_TENSORS {
        return Err(invalid("invalid GGUF tensor or metadata count"));
    }
    let mut alignment = 32u64;
    let mut keys = HashSet::new();
    let mut fields = HashMap::new();
    let mut names = Vec::new();
    let mut ranks = Vec::new();
    let mut shapes = Vec::new();
    let mut alpha = None;
    for _ in 0..n_kv {
        let key = string(&mut r)?;
        if !keys.insert(key.clone()) {
            return Err(invalid(format!("duplicate metadata {key}")));
        }
        let kind = u32le(&mut r)?;
        match (key.as_str(), kind) {
            (
                "general.architecture"
                | "audiocpp.model_spec.family"
                | "audiocpp.format"
                | "audiocpp.policy"
                | "general.type"
                | "adapter.type",
                8,
            ) => {
                fields.insert(key, string(&mut r)?);
            }
            ("adapter.lora.alpha", 6) => {
                alpha = Some(f32::from_bits(u32le(&mut r)?));
            }
            ("general.alignment", 4) => {
                alignment = u32le(&mut r)? as u64;
                if !alignment.is_power_of_two() || alignment > 65536 {
                    return Err(invalid("invalid general.alignment"));
                }
            }
            ("split.count", 2) => {
                let mut b = [0; 2];
                r.read_exact(&mut b)?;
                if u16::from_le_bytes(b) != 1 {
                    return Err(invalid("split GGUF is unsupported"));
                }
            }
            ("audiocpp.tensor_names", 9) => {
                if u32le(&mut r)? != 8 || u64le(&mut r)? != count {
                    return Err(invalid(key));
                }
                for _ in 0..count {
                    names.push(string(&mut r)?);
                }
            }
            ("audiocpp.tensor_ranks", 9) => {
                if u32le(&mut r)? != 5 || u64le(&mut r)? != count {
                    return Err(invalid(key));
                }
                for _ in 0..count {
                    ranks.push(u32le(&mut r)? as usize);
                }
            }
            ("audiocpp.tensor_shapes", 9) => {
                if u32le(&mut r)? != 11 {
                    return Err(invalid(key));
                }
                let n = u64le(&mut r)?;
                if n > count * 4 {
                    return Err(invalid(key));
                }
                for _ in 0..n {
                    shapes.push(u64le(&mut r)?);
                }
            }
            (
                "general.architecture"
                | "audiocpp.model_spec.family"
                | "audiocpp.format"
                | "audiocpp.policy"
                | "adapter.type"
                | "general.type"
                | "adapter.lora.alpha"
                | "general.alignment"
                | "split.count"
                | "audiocpp.tensor_names"
                | "audiocpp.tensor_ranks"
                | "audiocpp.tensor_shapes",
                _,
            ) => return Err(invalid(format!("invalid type of {key}"))),
            (_, 9) => {
                let t = u32le(&mut r)?;
                let n = u64le(&mut r)?;
                skip(&mut r, t, n)?;
            }
            _ => skip(&mut r, kind, 1)?,
        }
    }
    let field = |key: &str| fields.get(key).map(String::as_str);
    let arch = field("general.architecture");
    let family = field("audiocpp.model_spec.family");
    let higgs = |s: &str| matches!(s, "higgs_tts" | "higgs_audio_tts");
    // The distributed Q6_K base predates general.architecture. Its archive policy
    // identifies the family, and both parallel arrays describe the physical t0…tN tensors.
    let policy = field("audiocpp.policy");
    let archive = !is_adapter
        && arch.is_none()
        && field("audiocpp.format") == Some("tensor-archive")
        && policy == Some("higgs_tts")
        && !names.is_empty()
        && !ranks.is_empty();
    if family.is_some_and(|s| !higgs(s))
        || policy.is_some_and(|s| !higgs(s))
        || !(archive || arch.is_some_and(higgs) || arch == Some("audiocpp") && family.is_some())
    {
        return Err(invalid(format!(
            "expected Higgs Audio v3, general.architecture={arch:?}, family={family:?}, policy={policy:?}"
        )));
    }
    if is_adapter {
        if field("general.type") != Some("adapter")
            || field("adapter.type") != Some("lora")
            || !alpha.is_some_and(f32::is_finite)
        {
            return Err(invalid("expected GGUF LoRA with adapter.lora.alpha"));
        }
    } else if !matches!(field("general.type"), None | Some("model"))
        || field("adapter.type").is_some()
        || alpha.is_some()
    {
        return Err(invalid("base must be a standalone model"));
    }
    let mut physical = HashSet::new();
    let mut logical = HashSet::new();
    let mut weights = Vec::new();
    let mut shape_cursor = 0usize;
    let mut end = 0;
    let pad = |x: u64| {
        x.checked_add(alignment - 1)
            .map(|v| v & !(alignment - 1))
            .ok_or_else(|| invalid("offset overflow"))
    };
    for i in 0..count as usize {
        let id = string(&mut r)?;
        if id.is_empty() || id.len() >= 64 || !physical.insert(id.clone()) {
            return Err(invalid(format!("invalid or duplicate GGUF name {id}")));
        }
        let name = names.get(i).cloned().unwrap_or(id);
        if name.is_empty() || !logical.insert(name.clone()) {
            return Err(invalid(format!("invalid or duplicate tensor {name}")));
        }
        let rank = u32le(&mut r)? as usize;
        if !(1..=4).contains(&rank) {
            return Err(invalid(format!("{name}: invalid rank {rank}")));
        }
        let mut dims = Vec::new();
        for _ in 0..rank {
            let n = u64le(&mut r)?;
            if !(1..=i32::MAX as u64).contains(&n) {
                return Err(invalid(format!("{name}: invalid dimension {n}")));
            }
            dims.push(n as usize);
        }
        let real_rank = ranks.get(i).copied().unwrap_or(rank);
        if real_rank > 4 || dims.iter().skip(real_rank).any(|&n| n != 1) {
            return Err(invalid(format!("{name}: inconsistent tensor rank")));
        }
        let kind = u32le(&mut r)?;
        let start = u64le(&mut r)?;
        let bytes = tensor_bytes(&name, &dims, kind)?;
        if start != pad(end)? {
            return Err(invalid(format!("{name}: bad GGUF offset {start}")));
        }
        end = start
            .checked_add(bytes)
            .ok_or_else(|| invalid("tensor extent overflow"))?;
        dims.resize(real_rank, 1);
        if keys.contains("audiocpp.tensor_shapes")
            && (ranks.is_empty()
                || dims.iter().rev().any(|&d| {
                    shape_cursor += 1;
                    shapes.get(shape_cursor - 1) != Some(&(d as u64))
                }))
        {
            return Err(invalid(format!("{name}: inconsistent tensor shape")));
        }
        weights.push(Weight {
            name,
            dims,
            kind,
            start,
            bytes,
        });
    }
    let data = pad(LIMIT - r.limit())?;
    if shapes.len() != shape_cursor
        || length
            .checked_sub(data)
            .is_none_or(|n| n < end || n > pad(end).unwrap_or(end))
    {
        return Err(invalid("invalid GGUF tensor shapes or file length"));
    }
    for w in &mut weights {
        w.start += data;
    }
    Ok(Model {
        weights,
        length,
        alpha,
    })
}

pub fn lora(file: &mut (impl Read + Seek)) -> Result<Vec<Pair>, String> {
    let model = read(file, true).map_err(|e| e.to_string())?;
    let mut tensors = Vec::new();
    if model.length > MAX_FACTORS {
        return Err("GGUF adapter exceeds 1 GiB".into());
    }
    for w in model.weights {
        let [cols, rows] = w.dims[..] else {
            return Err(format!("{}: expected matrix", w.name));
        };
        if !matches!(w.kind, 0 | 1 | 30)
            || !w.name.ends_with(".weight.lora_a") && !w.name.ends_with(".weight.lora_b")
        {
            return Err(format!(
                "unsupported LoRA tensor {} (type {})",
                w.name, w.kind
            ));
        }
        file.seek(SeekFrom::Start(w.start))
            .map_err(|e| e.to_string())?;
        let mut raw = vec![0; w.bytes as usize];
        file.read_exact(&mut raw).map_err(|e| e.to_string())?;
        let data = math::decode(&raw, w.kind).map_err(|e| format!("{}: {e}", w.name))?;
        tensors.push(Tensor {
            name: w.name,
            rows,
            cols,
            data,
        });
    }
    adapter::pair(tensors, model.alpha.ok_or("missing adapter.lora.alpha")?)
}

// GGUF has a single global alpha. A separate in-memory record per target preserves
// Kohya's per-module alpha and keeps the intermediate bounded by one pair.
pub fn convert(pair: Pair) -> Result<Pair, String> {
    fn string(buf: &mut Vec<u8>, value: &str) {
        buf.extend((value.len() as u64).to_le_bytes());
        buf.extend(value.as_bytes());
    }
    fn align(buf: &mut Vec<u8>) {
        buf.resize(buf.len().next_multiple_of(32), 0);
    }
    let mut buf = b"GGUF".to_vec();
    buf.extend(3u32.to_le_bytes());
    buf.extend(2u64.to_le_bytes());
    let names = [
        format!("{}.lora_a", pair.target),
        format!("{}.lora_b", pair.target),
    ];
    let mapped = names.iter().any(|name| name.len() >= 64);
    buf.extend((4 + u64::from(mapped)).to_le_bytes());
    for (k, v) in [
        ("general.architecture", "higgs_tts"),
        ("general.type", "adapter"),
        ("adapter.type", "lora"),
    ] {
        string(&mut buf, k);
        buf.extend(8u32.to_le_bytes());
        string(&mut buf, v);
    }
    string(&mut buf, "adapter.lora.alpha");
    buf.extend(6u32.to_le_bytes());
    buf.extend(pair.alpha.to_le_bytes());
    if mapped {
        string(&mut buf, "audiocpp.tensor_names");
        buf.extend(9u32.to_le_bytes());
        buf.extend(8u32.to_le_bytes());
        buf.extend(2u64.to_le_bytes());
        for name in &names {
            string(&mut buf, name);
        }
    }
    let mut offset = 0u64;
    for (i, t) in [&pair.a, &pair.b].iter().enumerate() {
        string(&mut buf, if mapped { ["t0", "t1"][i] } else { &names[i] });
        buf.extend(2u32.to_le_bytes());
        buf.extend((t.cols as u64).to_le_bytes());
        buf.extend((t.rows as u64).to_le_bytes());
        buf.extend(0u32.to_le_bytes());
        buf.extend(offset.to_le_bytes());
        offset += (t.data.len() as u64 * 4).next_multiple_of(32);
    }
    if offset > MAX_FACTORS {
        return Err(format!("{}: converted GGUF exceeds 1 GiB", pair.target));
    }
    align(&mut buf);
    buf.reserve(offset as usize);
    for tensor in [pair.a, pair.b] {
        for value in tensor.data {
            buf.extend(value.to_le_bytes());
        }
        align(&mut buf);
    }
    let mut normalized = lora(&mut Cursor::new(buf))?
        .pop()
        .ok_or("missing converted pair")?;
    normalized.rs = pair.rs;
    Ok(normalized)
}
