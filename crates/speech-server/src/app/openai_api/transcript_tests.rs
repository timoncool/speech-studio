use super::*;
use axum::body::to_bytes;

async fn check_formats(parsed: &Value, expected: &str) -> Value {
    let mut verbose = Value::Null;
    for format in ["text", "json", "verbose_json"] {
        let response = transcript_answer(format, "ja", parsed).ok().unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        match format {
            "text" => assert_eq!(bytes.as_ref(), expected.as_bytes()),
            "json" => assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), json!({"text": expected})),
            _ => {
                verbose = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(verbose["text"], expected);
            }
        }
    }
    verbose
}

#[tokio::test]
async fn line_boundaries_keep_untimed_speech_and_original_segment_ids() {
    let parsed = json!({"duration": 4.5, "lines": [
        {"text": "今天", "start": 0.25, "end": 1.5, "speaker": "A",
         "words": [{"text": "今天", "start": 0.5, "end": 1.25}]},
        {"text": "", "timing": "none"},
        {"text": "我用", "timing": "none"},
        {"text": "Python", "timing": "none"},
        {"text": "写代码", "start": 2.0, "end": 4.5, "speaker": "B"},
        {"text": "。", "timing": "none"}
    ]});
    let verbose = check_formats(&parsed, "今天我用 Python 写代码。").await;
    assert_eq!(verbose["duration"], 4.5);
    assert_eq!(verbose["language"], "ja");
    assert_eq!(verbose["segments"], json!([
        {"id": 0, "text": "今天", "start": 0.25, "end": 1.5, "speaker": "A"},
        {"id": 4, "text": "写代码", "start": 2.0, "end": 4.5, "speaker": "B"}
    ]));
    assert_eq!(verbose["words"], json!([{"word": "今天", "start": 0.5, "end": 1.25}]));
}

#[tokio::test]
async fn long_transcript_preserves_line_contents_and_mixed_script_boundaries() {
    let first = "Голос  \"А\"\n".repeat(10_000);
    let pieces = [first.as_str(), "New", "York", ",", "Привет", "мир", "!", "1945", "年", "の", "春", "。"];
    let lines: Vec<_> = pieces.iter().map(|text| json!({"text": text, "timing": "none"})).collect();
    let expected = format!("{first} New York, Привет мир! 1945年の春。");
    let verbose = check_formats(&json!({"lines": lines}), &expected).await;
    assert_eq!(verbose["segments"], json!([]));
    assert_eq!(verbose["words"], json!([]));
}

#[tokio::test]
async fn empty_speech_is_valid_but_invalid_lines_never_return_partial_text() {
    check_formats(&json!({"lines": []}), "").await;
    check_formats(&json!({"lines": [{"text": ""}, {"text": "  "}]}), "").await;
    for parsed in [json!({}), json!({"lines": {}}), json!({"lines": [{"text": "前"}, {}]}),
        json!({"lines": [{"text": "前"}, {"text": 42}, {"text": "後"}]})] {
        for format in ["text", "json", "verbose_json"] {
            let failure = transcript_answer(format, "ja", &parsed).err().unwrap();
            let response = error_response(&failure);
            assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
            let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["error"]["type"], "server_error");
        }
    }
}
