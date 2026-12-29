use super::*;
use axum::{body::{to_bytes, Body}, http::Request};
use std::fs;
use tower::ServiceExt;

fn selection(names: &[&str]) -> Selection {
    Selection { names: names.iter().map(|s| s.to_string()).collect(), expected_audio: None }
}

fn recording(dir: &Path, name: &str, samples: &[i16], channels: u16, rate: u32) {
    let spec = hound::WavSpec {
        channels, sample_rate: rate, bits_per_sample: 16, sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(dir.join(format!("{name}.wav")), spec).unwrap();
    for &sample in samples { writer.write_sample(sample).unwrap(); }
    writer.finalize().unwrap();
}

#[test]
fn full_frames_and_selection_order() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let mut samples = [1, 2].repeat(13 * 8000);
    for name in ["Z", "A", "B"] { recording(dir, name, &samples, 2, 8000); }
    for name in ["X", "Y"] { recording(dir, name, &[2, 1].repeat(13 * 8000), 2, 8000); }
    recording(dir, "sum", &[3, 0].repeat(13 * 8000), 2, 8000);
    recording(dir, "rate", &samples, 2, 16000);
    recording(dir, "mono", &samples, 1, 8000);
    *samples.last_mut().unwrap() = 3;
    recording(dir, "tail", &samples, 2, 8000);
    let names = selection(&["Z","X","sum","B","tail","rate","mono","Y","A"]);
    assert_eq!(compare(dir, names, &|| false, || {}).unwrap(), json!({
        "groups":[{"names":["Z","B","A"],"different":[]},{"names":["X","Y"],"different":[]}],
        "checked":9,"skipped":[]
    }));
}

#[test]
fn invalid_and_hidden_are_accounted_for() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    for name in ["pending","short","ok"] { recording(dir, name, &[1,2], 1, 8000); }
    fs::create_dir(dir.join(library::WORK)).unwrap();
    fs::write(dir.join(library::WORK).join("pending.pending"), b"private").unwrap();
    let path = dir.join("short.wav");
    let mut bytes = fs::read(&path).unwrap();
    bytes.pop();
    fs::write(path, bytes).unwrap();
    crate::audio::wavio::write_mono_f32(&dir.join("nan.wav"), &[f32::NAN], 8000).unwrap();
    fs::write(dir.join("absent.json"), b"{}").unwrap();
    let names = selection(&["ok","short","absent","pending","nan"]);
    assert_eq!(compare(dir, names, &|| false, || {}).unwrap(), json!({
        "checked":1,"groups":[],"skipped":[
            {"name":"short","reason":"invalid_audio"},{"name":"absent","reason":"unavailable"},
            {"name":"pending","reason":"unavailable"},{"name":"nan","reason":"invalid_audio"}
        ]
    }));
}

#[test]
fn same_size_and_time_replacement_including_parent_conflicts() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    for name in ["parent","child"] { recording(dir, name, &[1,2], 1, 8000); }
    fs::write(dir.join("child.json"), br#"{"variant_of":"parent"}"#).unwrap();
    for name in ["parent","child"] {
        let path = dir.join(format!("{name}.wav"));
        let modified = path.metadata().unwrap().modified().unwrap();
        let result = compare(dir, selection(&["child"]), &|| false, || {
            fs::rename(&path, dir.join(format!("{name}.old"))).unwrap();
            recording(dir, name, &[3,4], 1, 8000);
            File::options().write(true).open(&path).unwrap().set_modified(modified).unwrap();
        });
        assert!(matches!(result, Err(Changed)));
    }
}

#[test]
fn external_links_and_cancellation_do_not_publish_matches() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("voices");
    fs::create_dir(&dir).unwrap();
    recording(root.path(), "external", &[1,2], 1, 8000);
    fs::hard_link(root.path().join("external.wav"), dir.join("linked.wav")).unwrap();
    recording(&dir, "current", &[1,2], 1, 8000);
    let result = compare(&dir, selection(&["linked","current"]), &|| false, || {}).unwrap();
    assert_eq!(result["checked"], 1);
    assert_eq!(result["groups"], json!([]));
    assert_eq!(result["skipped"][0]["name"], "linked");
    let cancelled = std::cell::Cell::new(false);
    let result = compare(&dir, selection(&["current"]), &|| cancelled.get(), || cancelled.set(true));
    assert!(matches!(result, Err(Failure::Cancelled)));
}

#[test]
fn decoder_preserves_native_input_and_rejects_partial_output() {
    fn process(command: &mut Command, mut out: &File, _: &dyn Fn() -> bool) -> Result<(), Failure> {
        let args: Vec<_> = command.get_args().map(|s| s.to_str().unwrap()).collect();
        assert!(args.windows(2).any(|pair| pair == ["-protocol_whitelist","file"]));
        assert!(args.windows(2).any(|pair| pair == ["-f","flac"]));
        assert!(!args.contains(&"-ar") && !args.contains(&"-ac"));
        if args.contains(&"-show_entries") {
            writeln!(out, "frame|sample_fmt=s32|channels=2|nb_samples=2")?;
            writeln!(out, "stream|sample_rate=44100|channels=2|sample_fmt=s32|bits_per_raw_sample=24")?;
        } else {
            assert!(args.contains(&"pcm_s24le"));
            out.write_all(&[0; 6])?;
        }
        Ok(())
    }
    let mut file = tempfile::tempfile().unwrap();
    let result = decode(Path::new("sample.flac"), &mut file, &|| false, process);
    assert!(matches!(result, Err(Skip("invalid_audio"))));
}

#[tokio::test]
async fn router_and_mcp_return_only_safe_flags() {
    if !crate::mcp::isolated_test("voices::exact_copies::tests::router_and_mcp_return_only_safe_flags") {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let state = crate::AppState::new(root.path());
    let dir = &state.voices_dir;
    fs::create_dir_all(dir).unwrap();
    recording(dir, "A(1)", &[1,2], 1, 8000);
    let mut bytes = fs::read(dir.join("A(1).wav")).unwrap();
    bytes.splice(12..12, *b"JUNK\x04\0\0\0test");
    let size = bytes.len() as u32 - 8;
    bytes[4..8].copy_from_slice(&size.to_le_bytes());
    fs::write(dir.join("B.wav"), &bytes).unwrap();
    let card = br#"{"source":"private","consent":"private","license":"private","variant_of":"A(1)","variant":"private"}"#;
    fs::write(dir.join("B.json"), card).unwrap();
    fs::write(dir.join("B.txt"), b"private transcript").unwrap();
    let revisions = ["B","A(1)"].map(|name| library::audio_revision(&dir.join(format!("{name}.wav"))).unwrap());
    let api = crate::app::build_router(state.clone());
    let request = |path: &str, value: Value, status: StatusCode| {
        let req = Request::post(path).header("host","localhost").header("content-type","application/json")
            .body(Body::from(value.to_string())).unwrap();
        let api = api.clone();
        async move {
            let response = api.oneshot(req).await.unwrap();
            assert_eq!(response.status(), status);
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            serde_json::from_slice::<Value>(&body).unwrap()
        }
    };
    let path = "/voices/exact-copies";
    for body in [json!({"names":[]}),json!({"names":["B","B"]}),json!({"names":["../B"]}),
        json!({"names":["B"],"expected_audio":[]})] {
        request(path, body, StatusCode::BAD_REQUEST).await;
    }
    let conflict = request(path, json!({"names":["B"],"expected_audio":[revisions[1]]}), StatusCode::CONFLICT).await;
    assert_eq!(conflict["error"], "voice_source_changed");
    let one = request(path, json!({"names":["B"]}), StatusCode::OK).await;
    assert_eq!(one, json!({"checked":1,"groups":[],"skipped":[]}));
    let rest = request(path, json!({"names":["B","A(1)"],"expected_audio":revisions}), StatusCode::OK).await;
    assert_eq!(rest, json!({"checked":2,"skipped":[],"groups":[{"names":["B","A(1)"],
        "different":["transcript","source","consent","license","variant"]}]}));
    let rpc = |method: &str, params: Value| request("/mcp",
        json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}), StatusCode::OK);
    let list = rpc("tools/list", json!({})).await;
    let tool = list["result"]["tools"].as_array().unwrap().iter()
        .find(|v| v["name"] == "voices_exact_copies").unwrap();
    assert_eq!(tool["inputSchema"]["properties"].as_object().unwrap().len(), 1);
    for (key, value) in [("readOnlyHint",true),("idempotentHint",true),("destructiveHint",false),("openWorldHint",false)] {
        assert_eq!(tool["annotations"][key], value);
    }
    let reply = rpc("tools/call", json!({"name":"voices_exact_copies",
        "arguments":{"names":["B","A(1)"],"expected_audio":[]}})).await;
    assert_eq!(reply["result"]["structuredContent"], rest);
    let serialized = reply.to_string();
    assert!(!serialized.contains("private") && !serialized.contains(&revisions[0]));
    assert_eq!(fs::read(dir.join("B.wav")).unwrap(), bytes);
    assert_eq!(fs::read(dir.join("B.json")).unwrap(), card);
    assert_eq!(fs::read(dir.join("B.txt")).unwrap(), b"private transcript");
}
