use super::*;

fn fixture() -> Scenario {
    Scenario {
        config: Manifest { release_id: "local".into(), correction_ms: 200, end_ms: 500 },
        prompt: vec![1000; 1600],
        correction: vec![1200; 1600],
    }
}

fn marks() -> Trace {
    let window = |input, received, played, end_frame, resumed| Window {
        input, received, played, length: 10.0, end_frame, voiced: true, resumed,
    };
    Trace {
        accepted: (0..50).map(|n| f64::from(n * 10 + 1)).collect(),
        windows: vec![
            window(1600, 140.0, 190.0, 480, false),
            window(3360, 212.0, 230.0, 960, false),
            window(4960, 320.0, 360.0, 480, true),
        ],
        confirmed: [960, 480],
        final_before_eof: true,
        yielded: Some(245.0),
        cut: Some(260.0),
        calls: 1,
        tool: Some((285.0, 295.0, true)),
        ..Trace::default()
    }
}

#[test]
fn paired_packets_change_only_the_correction() {
    let set = fixture();
    for at in (0..8000).step_by(160) {
        assert_eq!(set.packet(at, true) != set.packet(at, false), (3200..4800).contains(&at));
    }
    assert!(!voiced(set.packet(3200, false)));
}

#[test]
fn opening_and_prebuffer_do_not_count() {
    let mut trace = marks();
    trace.windows[0].input = 0;
    assert_eq!(measure(&fixture(), &trace, true)["overlapping_voiced_ms"], Err("no_confirmed_preamble"));
    let mut trace = marks();
    trace.windows[1].input = 3200;
    assert_eq!(measure(&fixture(), &trace, true)["overlapping_voiced_ms"], Ok(0.0));
    trace.windows[1].input = 3360;
    trace.windows[1].received = 190.0;
    assert_eq!(measure(&fixture(), &trace, true)["overlapping_voiced_ms"], Ok(0.0));
}

#[test]
fn silence_is_not_overlap() {
    let mut trace = marks();
    trace.windows[1].voiced = voiced(&[0; 480]);
    assert_eq!(measure(&fixture(), &trace, true)["overlapping_voiced_ms"], Ok(0.0));
    let mut set = fixture();
    set.correction[320..480].fill(0);
    assert_eq!(measure(&set, &marks(), true)["overlapping_voiced_ms"], Ok(0.0));
}

#[test]
fn eof_and_unplayed_audio_are_not_proof() {
    let mut trace = marks();
    trace.final_before_eof = false;
    assert_eq!(measure(&fixture(), &trace, true)["overlapping_voiced_ms"], Err("incomplete_or_eof"));
    trace.final_before_eof = true;
    trace.confirmed = [480, 0];
    let row = measure(&fixture(), &trace, true);
    assert_eq!(row["overlapping_voiced_ms"], Err("unconfirmed_playback"));
    assert_eq!(row["yield_to_reply_ms"], Err("no_resumed_audio"));
}

#[test]
fn confirmed_overlap_and_resumed_reply() {
    let row = measure(&fixture(), &marks(), true);
    assert_eq!(row["capture_to_accept_ms"], Ok(1.0));
    assert_eq!(row["accept_to_output_ms"], Ok(139.0));
    assert_eq!(row["capture_to_played_ms"], Ok(190.0));
    assert_eq!(row["overlapping_voiced_ms"], Ok(10.0));
    assert_eq!(row["yield_to_cut_ms"], Ok(15.0));
    assert_eq!(row["yield_to_reply_ms"], Ok(115.0));
    assert_eq!(row["tool_to_played_ms"], Ok(65.0));
}

#[test]
fn loss_and_growing_queue_exclude_evidence() {
    let mut trace = marks();
    trace.lost = 1;
    assert_eq!(measure(&fixture(), &trace, true)["overlapping_voiced_ms"], Err("input_loss"));
    trace.lost = 0;
    trace.growing = true;
    assert_eq!(measure(&fixture(), &trace, true)["overlapping_voiced_ms"], Err("queue_backlog"));
}

#[test]
fn missing_receipt_empty_and_repeated_calls() {
    let mut trace = marks();
    trace.tool = None;
    assert_eq!(measure(&fixture(), &trace, true)["tool_ack_ms"], Err("no_tool_ack"));
    let args = r#"{"left":2,"right":3}"#;
    assert_eq!(tool("bench_sum", args, "one", 1).unwrap(), r#"{"sum":5}"#);
    assert!(tool("bench_sum", args, "two", 2).is_err());
    assert!(tool("bench_sum", "{}", "one", 1).is_err());
    assert!(tool("bench_sum", args, "", 1).is_err());
    assert!(tool("other", args, "one", 1).is_err());
}

#[test]
fn empty_and_path_bearing_sets_fail_before_backend() {
    let root = tempfile::tempdir().unwrap();
    let run = || super::super::live_bench(root.path(), "duplex", 1);
    assert!(run().unwrap_err().contains("duplex_fixture"));
    let dir = root.path().join("bench/duplex");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("manifest.json");
    for invalid in [json!([]), json!({"release_id":"local","correction_ms":200,"end_ms":500,"path":"../other"})] {
        std::fs::write(&file, invalid.to_string()).unwrap();
        assert_eq!(run().unwrap_err(), "duplex_invalid_manifest");
    }
    std::fs::write(&file, r#"{"release_id":"local","correction_ms":200,"end_ms":500}"#).unwrap();
    let spec = hound::WavSpec { channels: 1, sample_rate: 16000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
    for name in ["prompt.wav", "correction.wav"] {
        let mut writer = hound::WavWriter::create(dir.join(name), spec).unwrap();
        for _ in 0..1600 { writer.write_sample(1000i16).unwrap(); }
        writer.finalize().unwrap();
    }
    assert_eq!(scenario(root.path()).unwrap().correction.len(), 1600);
}

#[test]
fn small_n_keeps_missing_separate_from_zero() {
    let row = summary("wait_ms", [Ok(0.0), Err("lost")].into_iter());
    assert_eq!(row["n"], 1);
    assert_eq!(row["p50"], 0.0);
    assert_eq!(row["p95"], 0.0);
    assert_eq!(row["small_n"], true);
    assert_eq!(row["missing"]["lost"], 1);
    let empty = summary("wait_ms", [Err("lost")].into_iter());
    assert_eq!(empty["n"], 0);
    assert!(empty["p95"].is_null());
}
