use crate::{
    app::{enqueue_error, AppState},
    jobs,
};
use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::{Component, Path, PathBuf};
use voice_merge::{Mode, Options, Stage};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MergeRequest {
    quant: String,
    adapter: PathBuf,
    name: String,
    scale: f64,
    mode: String,
}

fn device_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || ["COM", "LPT"].iter().any(|prefix| {
            stem.strip_prefix(*prefix).is_some_and(|suffix| {
                matches!(
                    suffix,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        })
}

#[cfg(windows)]
fn local_drive(path: &Path) -> bool {
    use std::path::Prefix;
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    let Prefix::Disk(letter) = prefix.kind() else {
        return false;
    };
    let root: Vec<u16> = format!("{}:\\", letter as char).encode_utf16().chain(Some(0)).collect();
    // Reject mapped network drives as well as UNC and device namespaces.
    let kind = unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(root.as_ptr()) };
    matches!(kind, 2 | 3 | 6)
}

#[cfg(not(windows))]
fn local_drive(_: &Path) -> bool {
    true
}

fn reparse(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

fn local_path(path: &Path) -> Result<(), String> {
    if !path.is_absolute() || !local_drive(path) {
        return Err(t!("higgs-merge-local-path"));
    }
    for part in path.components() {
        match part {
            Component::ParentDir | Component::CurDir => return Err(t!("higgs-merge-relative-path")),
            Component::Normal(name) => {
                let name = name.to_string_lossy();
                if name.contains(':') || name.ends_with(['.', ' ']) || device_name(&name) {
                    return Err(t!("higgs-merge-device-path"));
                }
            }
            _ => {}
        }
    }
    // Inspect each parent before touching descendants through a possible junction.
    for ancestor in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        match std::fs::symlink_metadata(ancestor) {
            Ok(meta) if reparse(&meta) => {
                return Err(format!("{} is a symbolic link or reparse point", ancestor.display()))
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", ancestor.display())),
        }
    }
    Ok(())
}

fn prepare(root: &Path, req: &MergeRequest) -> Result<Options, String> {
    if !matches!(req.quant.as_str(), "q8_0" | "q6_k" | "q4_k_m") {
        return Err(t!("higgs-merge-invalid-quant"));
    }
    if !voice_merge::validate_name(&req.name) {
        return Err(t!("higgs-merge-invalid-name"));
    }
    if !req.scale.is_finite() || !(-2.0..=2.0).contains(&req.scale) {
        return Err(t!("higgs-merge-invalid-scale"));
    }
    let mode = match req.mode.as_str() {
        "delta_f32" => Mode::DeltaF32,
        "rankwise_f32" => Mode::RankwiseF32,
        "rounded_bf16_delta" => Mode::RoundedBf16Delta,
        _ => return Err(t!("higgs-merge-invalid-mode")),
    };
    let location = crate::model_storage::link_target(root);
    let physical = location.as_deref().unwrap_or(root);
    if location.is_some()
        && (!physical.ends_with("models") || !physical.parent().is_some_and(|p| crate::model_storage::home_in(p) == p))
    {
        return Err(t!("higgs-merge-local-path"));
    }
    let adapter = match req.adapter.strip_prefix(root) {
        Ok(relative) => physical.join(relative),
        Err(_) => req.adapter.clone(),
    };
    let base_dir = physical.join(format!("higgs-{}", req.quant));
    let base = base_dir.join(format!("{}.gguf", req.quant));
    let parent = physical.join("higgs-custom");
    let output = parent.join(&req.name);
    for path in [&base, &adapter, &parent, &output] {
        local_path(path)?;
    }
    for name in [
        "config.json",
        "tokenizer.json",
        "tokenizer_config.json",
        "chat_template.jinja",
        "higgs_audio_v2_tokenizer_config.json",
    ] {
        local_path(&base_dir.join(name))?;
    }
    let adapter_folder = if adapter.is_dir() {
        adapter.as_path()
    } else {
        adapter.parent().ok_or("adapter has no parent")?
    };
    for name in [
        "adapter_model.safetensors",
        "lora_weights.safetensors",
        "adapter_config.json",
        "lora_config.json",
    ] {
        local_path(&adapter_folder.join(name))?;
    }
    std::fs::File::open(&base).map_err(|e| format!("{}: {e}", base.display()))?;
    let adapter_meta = std::fs::metadata(&adapter).map_err(|e| format!("{}: {e}", adapter.display()))?;
    if adapter_meta.is_dir() {
        std::fs::read_dir(&adapter).map_err(|e| format!("{}: {e}", adapter.display()))?;
    } else if adapter_meta.is_file()
        && adapter
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("safetensors") || e.eq_ignore_ascii_case("gguf"))
    {
        std::fs::File::open(&adapter).map_err(|e| format!("{}: {e}", adapter.display()))?;
    } else {
        return Err(t!("higgs-merge-adapter-path"));
    }
    match std::fs::symlink_metadata(&output) {
        Ok(_) => return Err(t!("higgs-merge-name-taken", name = req.name.clone())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{}: {e}", output.display())),
    }
    Ok(Options {
        base,
        adapter,
        output,
        name: req.name.clone(),
        scale: req.scale as f32,
        mode,
        overwrite: false,
    })
}

fn stage_info(stage: Stage) -> (&'static str, String) {
    match stage {
        Stage::Base => ("base", t!("higgs-merge-base")),
        Stage::Adapter => ("adapter", t!("higgs-merge-adapter")),
        Stage::Binding => ("binding", t!("higgs-merge-binding")),
        Stage::Merge => ("merge", t!("higgs-merge-merge")),
        Stage::Publish => ("publish", t!("higgs-merge-publish")),
    }
}

fn run_merge(root: PathBuf, req: MergeRequest, progress: jobs::ProgressFn) -> Result<Value, String> {
    jobs::check_cancelled()?;
    let _location = crate::model_storage::MODEL_LOCATION
        .try_read()
        .map_err(|_| t!("higgs-merge-storage-busy"))?;
    let opts = prepare(&root, &req).map_err(|detail| t!("higgs-merge-invalid", detail = detail))?;
    let parent = opts
        .output
        .parent()
        .ok_or_else(|| t!("higgs-merge-invalid", detail = "missing output parent".to_string()))?;
    match std::fs::create_dir(parent) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && parent.is_dir() => {}
        Err(e) => return Err(t!("higgs-merge-invalid", detail = format!("{}: {e}", parent.display()))),
    }
    local_path(parent).map_err(|detail| t!("higgs-merge-invalid", detail = detail))?;
    let mut last = None;
    let mut sent_at = std::time::Instant::now();
    let result = voice_merge::execute_guarded(&opts, |stage, done, total| {
        jobs::check_cancelled()?;
        if matches!(stage, Stage::Publish) {
            let current = prepare(&root, &req).map_err(|detail| t!("higgs-merge-invalid", detail = detail))?;
            if current.output != opts.output {
                return Err(t!("higgs-merge-storage-busy"));
            }
            jobs::check_cancelled()?;
        }
        let (stage, msg) = stage_info(stage);
        let pct = if stage == "publish" {
            100
        } else if total == 0 {
            0
        } else {
            ((done as u128 * 100) / total as u128).min(100) as u64
        };
        if last != Some((stage, pct)) || sent_at.elapsed() >= std::time::Duration::from_millis(250) {
            progress(
                json!({ "type": "progress", "stage": stage, "msg": msg, "pct": pct, "done": done, "total": total }),
            );
            last = Some((stage, pct));
            sent_at = std::time::Instant::now();
        }
        Ok(())
    }, || jobs::current().map_or(Ok(()), |ctl| ctl.begin_commit()));
    match result {
        // Keep the selected path valid when Studio moves its models back.
        Ok(tensors) => Ok(json!({ "path": root.join("higgs-custom").join(&req.name), "tensors": tensors })),
        Err(_) if jobs::cancelled() => Err(jobs::CANCELLED.to_string()),
        Err((stage, detail)) => {
            let (_, msg) = stage_info(stage);
            Err(t!("higgs-merge-failed", stage = msg, detail = detail))
        }
    }
}

pub(super) async fn merge(State(st): State<AppState>, Json(req): Json<MergeRequest>) -> Response {
    let root = st.models_root.clone();
    let check = tokio::task::spawn_blocking(move || prepare(&root, &req).map(|_| (root, req))).await;
    let (root, req) = match check {
        Ok(Ok(input)) => input,
        Ok(Err(detail)) => {
            return (StatusCode::BAD_REQUEST, t!("higgs-merge-invalid", detail = detail)).into_response()
        }
        Err(error) => return (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
    };
    let job: jobs::JobFn = Box::new(move |progress| run_merge(root, req, progress));
    match st
        .jobs
        .enqueue(jobs::JobMeta::new(jobs::JobKind::HiggsMerge, None), job)
        .await
    {
        Ok(job_id) => Json(json!({ "job_id": job_id })).into_response(),
        Err(error) => enqueue_error(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(adapter: PathBuf) -> MergeRequest {
        MergeRequest {
            quant: "q8_0".into(),
            adapter,
            name: "Demo".into(),
            scale: 1.0,
            mode: "delta_f32".into(),
        }
    }

    fn tiny_gguf(path: &Path, adapter: bool) {
        fn string(buf: &mut Vec<u8>, value: &str) {
            buf.extend((value.len() as u64).to_le_bytes());
            buf.extend(value.as_bytes());
        }
        fn align(buf: &mut Vec<u8>) {
            buf.resize(buf.len().next_multiple_of(32), 0);
        }
        let mut buf = b"GGUF".to_vec();
        buf.extend(3u32.to_le_bytes());
        buf.extend((if adapter { 2u64 } else { 1u64 }).to_le_bytes());
        buf.extend((if adapter { 4u64 } else { 1u64 }).to_le_bytes());
        string(&mut buf, "general.architecture");
        buf.extend(8u32.to_le_bytes());
        string(&mut buf, "higgs_tts");
        if adapter {
            for (key, value) in [("general.type", "adapter"), ("adapter.type", "lora")] {
                string(&mut buf, key);
                buf.extend(8u32.to_le_bytes());
                string(&mut buf, value);
            }
            string(&mut buf, "adapter.lora.alpha");
            buf.extend(6u32.to_le_bytes());
            buf.extend(1f32.to_le_bytes());
            for (suffix, dims, offset) in [("a", [2u64, 1], 0u64), ("b", [1u64, 2], 32u64)] {
                string(&mut buf, &format!("body.layers.0.q_proj.weight.lora_{suffix}"));
                buf.extend(2u32.to_le_bytes());
                for d in dims {
                    buf.extend(d.to_le_bytes());
                }
                buf.extend(0u32.to_le_bytes());
                buf.extend(offset.to_le_bytes());
            }
            align(&mut buf);
            for _ in 0..2 {
                buf.extend(1f32.to_le_bytes());
                buf.extend(1f32.to_le_bytes());
                align(&mut buf);
            }
        } else {
            string(&mut buf, "body.layers.0.q_proj.weight");
            buf.extend(2u32.to_le_bytes());
            buf.extend(2u64.to_le_bytes());
            buf.extend(2u64.to_le_bytes());
            buf.extend(0u32.to_le_bytes());
            buf.extend(0u64.to_le_bytes());
            align(&mut buf);
            for _ in 0..4 {
                buf.extend(1f32.to_le_bytes());
            }
        }
        std::fs::write(path, buf).unwrap();
    }

    async fn terminal(queue: &jobs::JobQueue, id: &str) -> Value {
        // A long poll can expire while the staged model is being flushed to disk.
        for _ in 0..10 {
            let snapshot = queue.wait(id, 30).await.unwrap();
            if !matches!(snapshot["status"].as_str(), Some("running" | "queued")) {
                return snapshot;
            }
        }
        panic!("Higgs merge did not reach a terminal state");
    }

    #[tokio::test]
    async fn merge_queue_publishes_and_cancels_without_leaving_output() {
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            mpsc, Arc, Mutex,
        };
        use std::time::Duration;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let base_dir = root.join("higgs-q8_0");
        std::fs::create_dir(&base_dir).unwrap();
        let base = base_dir.join("q8_0.gguf");
        tiny_gguf(&base, false);
        for name in ["tokenizer.json", "tokenizer_config.json"] {
            std::fs::write(base_dir.join(name), b"{}").unwrap();
        }
        std::fs::write(
            base_dir.join("config.json"),
            br#"{"model_type":"higgs_multimodal_qwen3"}"#,
        )
        .unwrap();
        std::fs::write(base_dir.join("chat_template.jinja"), b"template").unwrap();
        let adapter = root.join("adapter.gguf");
        tiny_gguf(&adapter, true);
        let queue = jobs::JobQueue::new();
        let events = Arc::new(Mutex::new(Vec::new()));
        let capture = events.clone();
        let job_root = root.clone();
        let req = request(adapter.clone());
        let id = queue
            .enqueue(
                jobs::JobMeta::new(jobs::JobKind::HiggsMerge, None),
                Box::new(move |progress| {
                    let record: jobs::ProgressFn = Arc::new(move |event| {
                        capture.lock().unwrap().push(event.clone());
                        progress(event);
                    });
                    run_merge(job_root, req, record)
                }),
            )
            .await
            .unwrap();
        let done = terminal(&queue, &id).await;
        assert_eq!(done["status"], "done", "{done}");
        assert_eq!(done["result"]["tensors"], 1);
        let output = root.join("higgs-custom").join("Demo");
        assert_eq!(done["result"]["path"], output.to_string_lossy().as_ref());
        assert_ne!(
            std::fs::read(output.join("merged-Demo.gguf")).unwrap(),
            std::fs::read(&base).unwrap()
        );
        assert!(!root.join("active.json").exists());
        let recorded = events.lock().unwrap();
        for stage in ["base", "adapter", "binding", "merge", "publish"] {
            assert!(recorded.iter().any(|e| e["stage"] == stage), "{stage}: {recorded:?}");
        }
        assert!(recorded
            .iter()
            .any(|e| e["stage"] == "merge" && e["total"].as_u64().unwrap_or(0) > 0));
        drop(recorded);

        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Mutex::new(release_rx);
        let seen = AtomicBool::new(false);
        let mut req = request(adapter);
        req.name = "Cancelled".into();
        let job_root = root.clone();
        let id = queue
            .enqueue(
                jobs::JobMeta::new(jobs::JobKind::HiggsMerge, None),
                Box::new(move |progress| {
                    let pause: jobs::ProgressFn = Arc::new(move |event| {
                        let merging = event["stage"] == "merge";
                        progress(event);
                        if merging && !seen.swap(true, Ordering::SeqCst) {
                            started_tx.send(()).unwrap();
                            release_rx
                                .lock()
                                .unwrap()
                                .recv_timeout(Duration::from_secs(30))
                                .unwrap();
                        }
                    });
                    run_merge(job_root, req, pause)
                }),
            )
            .await
            .unwrap();
        tokio::task::spawn_blocking(move || started_rx.recv_timeout(Duration::from_secs(30)))
            .await
            .unwrap()
            .unwrap();
        assert!(crate::model_storage::MODEL_LOCATION.try_write().is_err());
        assert_eq!(queue.cancel(&id).await.unwrap()["status"], "cancelling");
        release_tx.send(()).unwrap();
        let cancelled = terminal(&queue, &id).await;
        assert_eq!(cancelled["status"], "cancelled", "{cancelled}");
        assert!(!root.join("higgs-custom/Cancelled").exists());
        assert!(!root.join("active.json").exists());
    }

    #[test]
    fn moved_storage_keeps_a_stable_selection_path() {
        use crate::model_storage::{check_place, move_back, move_out};
        use std::sync::{atomic::AtomicBool, Arc};

        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("studio");
        let root = repo.join("models");
        let base = root.join("higgs-q8_0");
        std::fs::create_dir_all(&base).unwrap();
        tiny_gguf(&base.join("q8_0.gguf"), false);
        tiny_gguf(&root.join("voice.gguf"), true);
        std::fs::write(base.join("config.json"), br#"{"model_type":"higgs_multimodal_qwen3"}"#).unwrap();
        for name in ["tokenizer.json", "tokenizer_config.json", "chat_template.jinja"] {
            std::fs::write(base.join(name), "{}").unwrap();
        }
        let home = check_place(&repo, &tmp.path().join("new location")).unwrap();
        let cancel = AtomicBool::new(false);
        move_out(&repo, &home, &cancel, &mut |_| {}).unwrap();
        let result = run_merge(root.clone(), request(root.join("voice.gguf")), Arc::new(|_| {}));
        let expected = root.join("higgs-custom").join("Demo");
        let published = expected.join("merged-Demo.gguf").is_file();
        move_back(&repo, &cancel, &mut |_| {}).unwrap();
        assert_eq!(result.unwrap()["path"], expected.to_string_lossy().as_ref());
        assert!(published && expected.join("merged-Demo.gguf").is_file());
    }

    #[test]
    fn validates_inputs_and_never_overwrites() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let base = root.join("higgs-q8_0");
        std::fs::create_dir(&base).unwrap();
        std::fs::write(base.join("q8_0.gguf"), b"base").unwrap();
        let adapter = root.join("adapter.safetensors");
        std::fs::write(&adapter, b"adapter").unwrap();
        let mut req = request(adapter);
        assert_eq!(prepare(root, &req).unwrap().output, root.join("higgs-custom/Demo"));
        req.name = "../escape".into();
        assert!(prepare(root, &req).is_err());
        req.name = "CON".into();
        assert!(prepare(root, &req).is_err());
        req.name = "Demo".into();
        req.scale = 2.1;
        assert!(prepare(root, &req).is_err());
        req.scale = 1.0;
        req.mode = "unknown".into();
        assert!(prepare(root, &req).is_err());
        req.mode = "delta_f32".into();
        std::fs::create_dir_all(root.join("higgs-custom/Demo")).unwrap();
        let err = prepare(root, &req).err().expect("existing model must be preserved");
        assert_eq!(err, t!("higgs-merge-name-taken", name = req.name.clone()));
    }

    #[test]
    fn rejects_extra_output_and_non_local_paths() {
        assert!(serde_json::from_value::<MergeRequest>(json!({
            "quant": "q8_0", "adapter": "x", "name": "Demo", "scale": 1, "mode": "delta_f32", "output": "elsewhere"
        }))
        .is_err());
        assert!(local_path(Path::new("relative")).is_err());
        #[cfg(windows)]
        for path in [
            r"\\server\share\x",
            r"\\?\C:\x",
            r"\\.\NUL",
            r"C:\x\..\y",
            r"C:\NUL.txt",
        ] {
            assert!(local_path(Path::new(path)).is_err(), "{path}");
        }
    }
}
