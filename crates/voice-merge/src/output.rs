use crate::{
    adapter,
    gguf::{self, Model, Weight},
    math::{self, Mode},
    Pair,
};
use rayon::prelude::*;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, File},
    io::{self, BufReader, BufWriter, Read, Seek, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

pub struct Options {
    pub base: PathBuf,
    pub adapter: PathBuf,
    pub output: PathBuf,
    pub name: String,
    pub scale: f32,
    pub mode: Mode,
    pub overwrite: bool,
}
#[derive(Clone, Copy, Debug)]
pub enum Stage {
    Base,
    Adapter,
    Binding,
    Merge,
    Publish,
}

type Sidecars = BTreeMap<&'static str, Vec<u8>>;
fn sidecars(folder: &Path) -> Result<Sidecars, String> {
    let mut files = Sidecars::new();
    for name in [
        "config.json",
        "tokenizer.json",
        "tokenizer_config.json",
        "higgs_audio_v2_tokenizer_config.json",
        "chat_template.jinja",
    ] {
        let path = folder.join(name);
        let mut data = Vec::new();
        let fd = match File::open(&path) {
            Ok(f) => f,
            Err(e)
                if e.kind() == io::ErrorKind::NotFound
                    && name == "higgs_audio_v2_tokenizer_config.json" =>
            {
                continue
            }
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        fd.take((64 << 20) + 1)
            .read_to_end(&mut data)
            .map_err(|e| format!("{name}: {e}"))?;
        if data.len() > 64 << 20 {
            return Err(format!("{name}: exceeds 64 MiB"));
        }
        if name.ends_with(".json") {
            let json: serde_json::Value =
                serde_json::from_slice(&data).map_err(|e| format!("{name}: {e}"))?;
            if !json.is_object() {
                return Err(format!("{name}: expected JSON object"));
            }
            if name == "config.json" && json["model_type"] != "higgs_multimodal_qwen3" {
                return Err(format!(
                    "{name}: expected Higgs Audio v3, model_type={}",
                    json["model_type"]
                ));
            }
        }
        files.insert(name, data);
    }
    Ok(files)
}

struct Update<'a> {
    w: &'a Weight,
    pair: Pair,
    coefficient: f32,
}

fn bind(
    model: &Model,
    pairs: Vec<Pair>,
    scale: f32,
    converted: bool,
) -> Result<Vec<Update<'_>>, String> {
    let mut aliases = HashMap::new();
    for (i, w) in model.weights.iter().enumerate() {
        let Some(stem) = w.name.strip_suffix(".weight") else {
            continue;
        };
        let mut roots = vec![stem.to_owned()];
        let stem = if let Some((_, local)) = stem.split_once('/') {
            roots.push(local.to_owned());
            local
        } else {
            stem
        };
        if let Some(layer) = stem.strip_prefix("body.layers.") {
            roots.push(format!("model.layers.{layer}"));
        }
        for root in roots {
            for key in [root.clone(), root.replace('.', "_")] {
                aliases
                    .entry(key)
                    .and_modify(|v| {
                        if *v != Some(i) {
                            *v = None
                        }
                    })
                    .or_insert(Some(i));
            }
        }
    }
    let mut used = HashSet::new();
    let mut updates = Vec::new();
    for mut pair in pairs {
        let target = &pair.target;
        let name = target.strip_suffix(".weight").unwrap_or(target);
        let key = [
            "base_model.model.",
            "lora_unet_",
            "lora_transformer_",
            "lora_",
        ]
        .iter()
        .find_map(|prefix| name.strip_prefix(prefix))
        .unwrap_or(name);
        let index = match aliases.get(key) {
            Some(Some(i)) => *i,
            Some(None) => return Err(format!("ambiguous target {target}")),
            None => return Err(format!("unknown Higgs target {target}")),
        };
        let w = &model.weights[index];
        if !used.insert(index) {
            return Err(format!("{target}: multiple updates to {}", w.name));
        }
        if w.dims != [pair.a.cols, pair.b.rows] || pair.a.rows != pair.b.cols {
            return Err(format!(
                "{target}: expected GGML shape {:?}, received A[{},{}] B[{},{}]",
                w.dims, pair.a.rows, pair.a.cols, pair.b.rows, pair.b.cols
            ));
        }
        let r = pair.a.rows as f32;
        let coefficient = scale * (pair.alpha / if pair.rs { r.sqrt() } else { r });
        if !coefficient.is_finite() {
            return Err(format!("{target}: invalid LoRA coefficient"));
        }
        pair.target = w.name.clone();
        let pair = if converted {
            pair
        } else {
            gguf::convert(pair)?
        };
        updates.push(Update {
            w,
            pair,
            coefficient,
        });
    }
    updates.sort_unstable_by_key(|u| u.w.start);
    Ok(updates)
}

fn copy_until(
    input: &mut impl Read,
    out: &mut impl Write,
    mut cursor: u64,
    end: u64,
    advance: &mut impl FnMut(u64) -> io::Result<()>,
) -> io::Result<()> {
    while cursor < end {
        let n = (end - cursor).min(4 << 20);
        if io::copy(&mut input.take(n), out)? != n {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        cursor += n;
        advance(cursor)?;
    }
    Ok(())
}

fn merge(
    file: &mut File,
    length: u64,
    dest: &Path,
    updates: Vec<Update>,
    mode: Mode,
    mut advance: impl FnMut(u64) -> io::Result<()>,
) -> io::Result<()> {
    file.rewind()?;
    let mut input = BufReader::with_capacity(1 << 20, file);
    let mut out = BufWriter::with_capacity(1 << 20, File::create_new(dest)?);
    let workers = std::thread::available_parallelism()?.get().clamp(1, 8);
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(workers)
        .build()
        .map_err(io::Error::other)?;
    let mut cursor = 0;
    for Update {
        w,
        pair,
        coefficient,
    } in updates
    {
        if coefficient == 0.0 {
            continue;
        }
        copy_until(&mut input, &mut out, cursor, w.start, &mut advance)?;
        cursor = w.start;
        let stride = (w.bytes / pair.b.rows as u64) as usize;
        // Keep the cancellation interval bounded even for wide or high-rank layers.
        let batch = ((1 << 20) / stride).clamp(1, 256).min(pair.b.rows);
        let mut buffer = vec![0; stride * batch];
        for b in pair.b.data.chunks(pair.a.rows * batch) {
            let rows = &mut buffer[..stride * (b.len() / pair.a.rows)];
            input.read_exact(rows)?;
            pool.install(|| {
                rows.par_chunks_exact_mut(stride)
                    .zip_eq(b.par_chunks_exact(pair.a.rows))
                    .try_for_each(|(row, factors)| {
                        math::merge(row, w.kind, &pair.a.data, factors, coefficient, mode)
                    })
            })
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("{}: {e}", w.name)))?;
            out.write_all(rows)?;
            cursor += rows.len() as u64;
            advance(cursor)?;
        }
    }
    copy_until(&mut input, &mut out, cursor, length, &mut advance)?;
    out.flush()?;
    out.get_ref().sync_all()
}

#[derive(PartialEq)]
struct Stamp {
    handle: same_file::Handle,
    size: u64,
    modified: SystemTime,
}

fn stamp(path: &Path) -> io::Result<Stamp> {
    let handle = same_file::Handle::from_file(File::open(path)?)?;
    let meta = handle.as_file().metadata()?;
    Ok(Stamp {
        handle,
        size: meta.len(),
        modified: meta.modified()?,
    })
}

// Overwriting a folder would require two renames. Only replace its single model file,
// and only when all other files already match the new package.
fn destination(opts: &Options, filename: &str, sides: &Sidecars) -> io::Result<Option<Stamp>> {
    let dir = &opts.output;
    let meta = match fs::symlink_metadata(dir) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !opts.overwrite || !meta.file_type().is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "expected a new folder or --overwrite on a previously merged folder",
        ));
    }
    let real = dir.canonicalize()?;
    for input in [&opts.base, &opts.adapter] {
        if input.canonicalize()?.starts_with(&real) {
            return Err(io::Error::other("output contains an input"));
        }
    }
    let mut count = 0;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let key = name
            .to_str()
            .ok_or_else(|| io::Error::other("unexpected filename"))?;
        if !entry.file_type()?.is_file() || key != filename && !sides.contains_key(key) {
            return Err(io::Error::other(format!("unexpected output entry {key}")));
        }
        count += 1;
    }
    if count != sides.len() + 1 {
        return Err(io::Error::other("incomplete output folder"));
    }
    for (name, data) in sides {
        let path = dir.join(name);
        if path.metadata()?.len() != data.len() as u64 || fs::read(path)? != *data {
            return Err(io::Error::other(format!("different sidecar {name}")));
        }
    }
    stamp(&dir.join(filename)).map(Some)
}

/// The observer may abort before publication. Merge progress counts bytes of the base GGUF.
pub fn execute_with_progress(
    opts: &Options,
    progress: impl FnMut(Stage, usize, usize) -> Result<(), String>,
) -> Result<usize, (Stage, String)> {
    execute_guarded(opts, progress, || Ok(()))
}

/// The commit guard arbitrates cancellation after validation, directly before the atomic rename.
pub fn execute_guarded(
    opts: &Options,
    mut progress: impl FnMut(Stage, usize, usize) -> Result<(), String>,
    commit: impl FnOnce() -> Result<(), String>,
) -> Result<usize, (Stage, String)> {
    if !crate::validate_name(&opts.name) {
        return Err((Stage::Publish, "invalid output name".into()));
    }
    if !(-2.0..=2.0).contains(&opts.scale) {
        return Err((
            Stage::Binding,
            "scale must be finite and between -2 and 2".into(),
        ));
    }
    let base_err = |e: io::Error| (Stage::Base, format!("{}: {e}", opts.base.display()));
    let output_err = |e: io::Error| (Stage::Publish, format!("{}: {e}", opts.output.display()));
    progress(Stage::Base, 0, 0).map_err(|e| (Stage::Base, e))?;
    let before = stamp(&opts.base).map_err(base_err)?;
    let mut file = before.handle.as_file().try_clone().map_err(base_err)?;
    let model = gguf::read(&mut file, false).map_err(base_err)?;
    let folder = opts
        .base
        .parent()
        .ok_or_else(|| base_err(io::Error::other("missing parent")))?;
    let sides =
        sidecars(folder).map_err(|e| (Stage::Base, format!("{}: {e}", folder.display())))?;
    let filename = format!("merged-{}.gguf", opts.name);
    let previous = destination(opts, &filename, &sides).map_err(output_err)?;
    progress(Stage::Adapter, 0, 0).map_err(|e| (Stage::Adapter, e))?;
    let path = &opts.adapter;
    let converted = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("gguf"))
        && !path.is_dir();
    let adapter_error = |e: String| (Stage::Adapter, format!("{}: {e}", path.display()));
    let snapshot = || -> Result<_, String> {
        let (file, cfg) = if converted {
            (path.clone(), PathBuf::new())
        } else {
            adapter::files(path)?
        };
        let weights = stamp(&file).map_err(|e| e.to_string())?;
        // Keep the exact bounded config bytes used for binding, even for same-file edits.
        let config = if !converted && cfg.try_exists().map_err(|e| e.to_string())? {
            let identity = stamp(&cfg).map_err(|e| e.to_string())?;
            let bytes = adapter::read_limited(identity.handle.as_file(), &cfg, 1024 * 1024)?;
            Some((identity, bytes))
        } else {
            None
        };
        Ok((file, weights, cfg, config))
    };
    let adapter_before = snapshot().map_err(adapter_error)?;
    let (file_path, weights, cfg, config) = &adapter_before;
    let pairs = if converted {
        weights
            .handle
            .as_file()
            .try_clone()
            .map_err(|e| e.to_string())
            .and_then(|mut f| gguf::lora(&mut f))
    } else {
        adapter::load_open(
            file_path,
            weights.handle.as_file(),
            cfg,
            config.as_ref().map(|(_, bytes)| bytes.as_slice()),
        )
    }
    .map_err(|e| (Stage::Adapter, format!("{}: {e}", path.display())))?;
    progress(Stage::Binding, 0, 0).map_err(|e| (Stage::Binding, e))?;
    let updates = bind(&model, pairs, opts.scale, converted)
        .map_err(|e| (Stage::Binding, format!("{}: {e}", path.display())))?;
    let count = updates.len();
    let parent = opts
        .output
        .parent()
        .ok_or_else(|| output_err(io::Error::other("missing parent")))?;
    fs::create_dir_all(parent).map_err(output_err)?;
    let stage = tempfile::tempdir_in(parent).map_err(output_err)?;
    let total =
        usize::try_from(model.length).map_err(|_| (Stage::Base, "model too large".into()))?;
    progress(Stage::Merge, 0, total).map_err(|e| (Stage::Merge, e))?;
    let part = stage.path().join("model.part");
    merge(&mut file, model.length, &part, updates, opts.mode, |done| {
        progress(Stage::Merge, done as usize, total).map_err(io::Error::other)
    })
    .map_err(|e| (Stage::Merge, e.to_string()))?;
    if previous.is_none() {
        for (name, data) in &sides {
            let mut f = File::create_new(stage.path().join(name)).map_err(output_err)?;
            f.write_all(data).map_err(output_err)?;
            f.sync_all().map_err(output_err)?;
        }
        fs::rename(&part, stage.path().join(&filename)).map_err(output_err)?;
    }
    progress(Stage::Publish, 0, 0).map_err(|e| (Stage::Publish, e))?;
    if before != stamp(&opts.base).map_err(base_err)?
        || sides != sidecars(folder).map_err(|e| (Stage::Base, e))?
    {
        return Err(base_err(io::Error::other("base changed during merge")));
    }
    if adapter_before != snapshot().map_err(adapter_error)? {
        return Err(adapter_error("adapter changed during merge".into()));
    }
    if previous != destination(opts, &filename, &sides).map_err(output_err)? {
        return Err(output_err(io::Error::other(
            "destination changed during merge",
        )));
    }
    commit().map_err(|e| (Stage::Publish, e))?;
    if previous.is_some() {
        fs::rename(part, opts.output.join(filename)).map_err(output_err)?;
    } else {
        fs::rename(stage.path(), &opts.output).map_err(output_err)?;
        let _ = stage.keep();
    }
    Ok(count)
}
