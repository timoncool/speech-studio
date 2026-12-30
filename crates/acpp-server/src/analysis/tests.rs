use super::*;
use serde_json::json;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::thread;
use std::time::Instant;

#[derive(Debug)]
struct Request {
    path: String,
    fields: HashMap<String, String>,
    samples: Vec<f32>,
}

fn serve(replies: Vec<Value>, interrupt: Option<Arc<AtomicBool>>) -> (String, thread::JoinHandle<Vec<Request>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    listener.set_nonblocking(true).unwrap();
    let worker = thread::spawn(move || {
        let mut requests = Vec::new();
        let mut stalled = None;
        for reply in replies {
            let timeout = Duration::from_secs(5);
            let deadline = Instant::now() + timeout;
            let mut socket = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(e) => panic!("accept: {e}"),
                }
            };
            socket.set_nonblocking(false).unwrap();
            socket.set_read_timeout(Some(timeout)).unwrap();
            socket.set_write_timeout(Some(timeout)).unwrap();
            let mut reader = BufReader::new(&socket);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert!(line.starts_with("POST "));
            let path = line.split_whitespace().nth(1).unwrap().to_owned();
            let mut headers = HashMap::new();
            loop {
                line.clear();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                let (key, value) = line.split_once(':').unwrap();
                headers.insert(key.to_ascii_lowercase(), value.trim().to_owned());
            }
            let boundary = headers["content-type"].strip_prefix("multipart/form-data; boundary=").unwrap();
            let mut body = vec![0; headers["content-length"].parse().unwrap()];
            reader.read_exact(&mut body).unwrap();
            let mut parts = body.as_slice();
            let mut fields = HashMap::new();
            let mut samples = Vec::new();
            let marker = format!("--{boundary}");
            loop {
                parts = parts.strip_prefix(marker.as_bytes()).unwrap();
                if parts == b"--\r\n" {
                    break;
                }
                let end = parts.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
                let disposition = std::str::from_utf8(&parts[..end]).unwrap()
                    .strip_prefix("\r\nContent-Disposition: form-data; name=\"").unwrap();
                let (name, suffix) = disposition.split_once('"').unwrap();
                parts = &parts[end + 4..];
                let delimiter = format!("\r\n{marker}");
                let length = parts.windows(delimiter.len()).position(|w| w == delimiter.as_bytes()).unwrap();
                let data = &parts[..length];
                parts = &parts[length + 2..];
                if name == "file" {
                    assert!(suffix.contains("filename=") && suffix.contains("audio/wav"));
                    assert!(samples.is_empty());
                    let mut wav = hound::WavReader::new(data).unwrap();
                    assert_eq!(wav.spec(), hound::WavSpec {
                        channels: 1, sample_rate: 16000, bits_per_sample: 32, sample_format: hound::SampleFormat::Float,
                    });
                    samples = wav.samples::<f32>().collect::<Result<_, _>>().unwrap();
                    assert!(!samples.is_empty());
                    assert_eq!(data.len(), 44 + samples.len() * 4);
                } else {
                    assert!(fields.insert(name.to_owned(), std::str::from_utf8(data).unwrap().to_owned()).is_none());
                }
            }
            requests.push(Request { path, fields, samples });
            if reply.is_null() {
                stalled = Some(socket);
                interrupt.as_ref().unwrap().store(true, Ordering::SeqCst);
                continue;
            }
            let text = reply.to_string();
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len()).unwrap();
        }
        drop(stalled);
        requests
    });
    (base, worker)
}

#[test]
fn language_posts_only_the_head_and_checks_the_distinct_labels() {
    let answer = json!({"ranked":[{"language":"ru","probability":0.8},{"language":"uk","probability":0.2}]});
    let (base, worker) = serve(vec![answer], None);
    let client = Analysis::new(&base).unwrap();
    let cancel = AtomicBool::new(false);
    let mut pcm = vec![0.125; 480001];
    pcm[0] = -1.25;
    pcm[479999] = 0.12345678;
    let allowed = ["uk", "ru", "uk"];
    let result = client.language("lid", &pcm, &allowed, &cancel).unwrap();
    assert_eq!(result, [("ru".to_owned(), 0.8), ("uk".to_owned(), 0.2)]);
    let requests = worker.join().unwrap();
    let request = &requests[0];
    assert_eq!(request.path, "/v1/audio/language");
    assert_eq!(request.fields["model"], "lid");
    assert_eq!(request.fields["allowed"], json!(allowed).to_string());
    assert_eq!(request.samples, pcm[..480000]);
    assert_eq!(LABELS.split_ascii_whitespace().collect::<HashSet<_>>().len(), 107);
    assert!(matches!(client.language("lid", &pcm[..7999], &[], &cancel), Err(AcppError::Language(_))));
    pcm[0] = f32::NAN;
    assert!(matches!(client.language("lid", &pcm, &[], &cancel), Err(AcppError::Input { .. })));
    cancel.store(true, Ordering::SeqCst);
    assert!(matches!(client.language("lid", &pcm, &[], &cancel), Err(AcppError::Cancelled)));
}

#[test]
fn unrestricted_language_requires_all_labels_and_stops_during_a_read() {
    let ranked: Vec<_> = LABELS.split_ascii_whitespace()
        .map(|code| json!({"language":code,"probability":1.0 / 107.0})).collect();
    let cancel = Arc::new(AtomicBool::new(false));
    let (base, worker) = serve(vec![
        json!({"ranked":ranked}), json!({"ranked":[{"language":"en","probability":1.0}]}), Value::Null,
    ], Some(cancel.clone()));
    let client = Analysis::new(&base).unwrap();
    assert_eq!(client.language("lid", &[0.; 8000], &[], &cancel).unwrap().len(), 107);
    assert!(matches!(client.language("lid", &[0.; 8000], &[], &cancel), Err(AcppError::Protocol(_))));
    assert!(matches!(client.language("lid", &[0.; 8000], &[], &cancel), Err(AcppError::Cancelled)));
    assert_eq!(worker.join().unwrap()[0].fields["allowed"], "[]");
}

#[test]
fn language_rejects_bad_rankings_and_oversized_answers() {
    let ranking = |a: f64, code: &str, b: f64| json!({"ranked":[
        {"language":"ru","probability":a},{"language":code,"probability":b}
    ]});
    let replies = vec![
        ranking(0.7, "uk", 0.2), ranking(0.1, "uk", 0.9), ranking(0.9, "en", 0.1),
        ranking(0.5, "ru", 0.5), ranking(1.000000001, "uk", 0.0),
        json!({"ranked":[{"language":"ru","probability":1.0}]}),
        json!({"padding":"x".repeat(2048),"ranked":ranking(0.7, "uk", 0.3)["ranked"]}),
    ];
    let count = replies.len();
    let (base, worker) = serve(replies, None);
    let client = Analysis::new(&base).unwrap();
    for _ in 0..count {
        assert!(matches!(client.language("lid", &[0.; 8000], &["ru", "uk"], &AtomicBool::new(false)), Err(AcppError::Protocol(_))));
    }
    worker.join().unwrap();
}

fn frames(start: usize, valid: usize, probabilities: &[f32]) -> Value {
    json!({"sample_rate":16000,"hop_samples":512,"start_sample":start,"valid_samples":valid,"probabilities":probabilities})
}

#[test]
fn continuous_vad_tracks_unreported_samples_and_flushes_once() {
    let (base, worker) = serve(vec![
        frames(0, 0, &[]), frames(0, 512, &[0.0]), frames(512, 0, &[]), frames(512, 8, &[0.9]),
        frames(0, 519, &[0.1, 0.8]),
    ], None);
    let cancel = AtomicBool::new(false);
    let mut stream = VadStream::new(&base, "vad").unwrap();
    assert!(stream.push(&[], false, &cancel).unwrap().is_empty());
    assert!(stream.push(&[0.125; 500], false, &cancel).unwrap().is_empty());
    assert_eq!(stream.push(&[-0.25; 19], false, &cancel).unwrap(), [0.0]);
    assert!(stream.push(&[0.0], false, &cancel).unwrap().is_empty());
    assert_eq!(stream.push(&[], true, &cancel).unwrap(), [0.9]);
    assert!(stream.push(&[], true, &cancel).is_err());
    drop(stream);
    let mut next = VadStream::new(&base, "vad").unwrap();
    assert_eq!(next.push(&[0.; 519], true, &cancel).unwrap(), [0.1, 0.8]);
    let requests = worker.join().unwrap();
    for (i, request) in requests.iter().enumerate() {
        assert_eq!(request.path, "/v1/audio/vad");
        assert_eq!(request.fields["model"], "vad");
        assert_eq!(request.fields.get("reset").map(String::as_str), matches!(i, 0 | 4).then_some("true"));
        assert_eq!(request.fields.get("flush").map(String::as_str), (i >= 3).then_some("true"));
        assert_eq!(request.fields["stream_id"] == requests[0].fields["stream_id"], i < 4);
    }
    assert_eq!(requests[0].samples, vec![0.125; 500]);
    assert_eq!(requests[1].samples, vec![-0.25; 19]);
    assert!(requests[3].samples.is_empty());
}

#[test]
fn vad_cancels_after_failure_drop_or_interrupted_read() {
    for field in ["sample_rate", "hop_samples", "start_sample", "valid_samples", "probabilities", "range", "drop", "stall"] {
        let mut reply = frames(0, 512, &[0.5]);
        match field {
            "stall" => reply = Value::Null,
            "drop" => {}
            "range" => reply["probabilities"] = json!([1.000000001]),
            "probabilities" => reply[field] = json!([]),
            _ => reply[field] = json!(1),
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let (base, worker) = serve(vec![reply, json!({"cancelled":true})], Some(cancel.clone()));
        let mut stream = VadStream::new(&base, "vad").unwrap();
        let start = Instant::now();
        let result = stream.push(&[0.; 519], false, &cancel);
        match field {
            "stall" => {
                assert!(matches!(result, Err(AcppError::Cancelled)));
                assert!(start.elapsed() < Duration::from_secs(2));
            }
            "drop" => assert_eq!(result.unwrap(), [0.5]),
            _ => assert!(matches!(result, Err(AcppError::Protocol(_))), "{field}: {result:?}"),
        }
        if field != "drop" {
            assert!(stream.push(&[0.; 512], false, &AtomicBool::new(false)).is_err());
        }
        drop(stream);
        let requests = worker.join().unwrap();
        assert_eq!(requests[1].fields["cancel"], "true");
        assert_eq!(requests[1].fields["stream_id"], requests[0].fields["stream_id"]);
        assert!(requests[1].samples.is_empty());
    }
}
