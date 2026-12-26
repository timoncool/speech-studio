use std::{io::Read, path::Path, sync::atomic::AtomicBool, time::Duration};

use acpp_server::{asset::Build, Mode, ModelEntry};
use serde_json::{json, Map, Value};

use super::{acpp, models};

pub(crate) fn weights(root: &Path) -> std::path::PathBuf {
    root.join(
        crate::setup::QWEN_AUDIO_JEV_FILE
            .dest_rel
            .trim_start_matches("models/"),
    )
}

pub(crate) fn configuration(root: &Path, streaming: bool) -> Result<(Build, ModelEntry), String> {
    let path = weights(root);
    if !path.is_file() {
        return Err(t!("audio-tools-missing", model = "Qwen-Audio-Jev Tiny"));
    }
    let selected = models::load_selection(root);
    let build = acpp::build_for(selected["audio_jev_backend"].as_str().unwrap_or("auto"))?;
    let context = selected["audio_jev_context"]
        .as_str()
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(2048);
    Ok((
        build,
        ModelEntry {
            id: "audio-jev".into(),
            family: "qwen_audio_jev".into(),
            path,
            task: "cls".into(),
            mode: if streaming {
                Mode::Streaming
            } else {
                Mode::Offline
            },
            load_options: Map::new(),
            session_options: Map::from_iter([(
                "qwen_audio_jev.context_size".into(),
                json!(context),
            )]),
            default_request_options: Map::new(),
            busy_timeout_ms: None,
            output_rate: None,
        },
    ))
}

pub(crate) fn request(wav: &Path, question: &str, options: Value, streaming: bool) -> Value {
    let mut request =
        json!({"model":"audio-jev","request":{"audio":wav,"text":question,"options":options}});
    if streaming {
        request["stream_format"] = json!("sse");
        request["include_artifacts"] = json!(true);
    }
    request
}

pub(crate) fn offline_answer(response: impl Read) -> Result<Value, String> {
    let answer: Value =
        serde_json::from_reader(response.take(32 * 1024 * 1024)).map_err(|e| e.to_string())?;
    if answer["custom_schema_output"]["data"]["answers"]
        .as_object()
        .is_none_or(|answers| answers.is_empty() || answers.values().any(|answer| !answer.is_object()))
    {
        return Err(t!("audio-tools-no-decision"));
    }
    Ok(answer)
}

pub(crate) fn with_offline<T>(
    repo: &Path,
    root: &Path,
    run: impl FnOnce(&dyn Fn(&Path, &str, Value) -> Result<Value, String>) -> Result<T, String>,
) -> Result<T, String> {
    let (build, model) = configuration(root, false)?;
    let ctl = crate::jobs::current();
    let local = AtomicBool::new(false);
    let cancel = ctl.as_ref().map_or(&local, |job| job.cancellation_flag());
    let _gate = acpp::one_at_a_time_or_cancel(acpp::backend_key(build.backend()), cancel)?;
    let server = acpp::start_audio_tool(repo, build, model)?;
    let tracked = crate::jobs::track_child(server.pid());
    let result = (|| {
        let base = acpp::loopback_base(&server)?;
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(480))
            .build()
            .map_err(|e| e.to_string())?;
        run(&|wav, question, options| {
            crate::jobs::check_cancelled()?;
            let response = client
                .post(format!("{base}/v1/tasks/run"))
                .json(&request(wav, question, options, false))
                .send()
                .and_then(|r| r.error_for_status())
                .map_err(|e| e.to_string());
            crate::jobs::check_cancelled()?;
            offline_answer(response?)
        })
    })();
    drop(server);
    drop(tracked);
    result
}

#[cfg(test)]
mod tests {
    use super::offline_answer;

    #[test]
    fn empty_or_malformed_decisions_cannot_be_reported_as_evaluated() {
        for answers in ["{}", "{\"q1\":null}", "[]"] {
            let body = format!(r#"{{"custom_schema_output":{{"data":{{"answers":{answers}}}}}}}"#);
            assert!(offline_answer(body.as_bytes()).is_err(), "{body}");
        }
        let body = br#"{"custom_schema_output":{"data":{"answers":{"q1":{"choice":"clear"}}}}}"#;
        assert!(offline_answer(body.as_slice()).is_ok());
    }
}
