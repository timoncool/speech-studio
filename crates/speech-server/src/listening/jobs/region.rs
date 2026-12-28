use crate::audio::{media, wavio};
use crate::engines::denoise;
use crate::jobs;
use crate::listening::{process::{preview::PreviewInfo, MAX_REV}, storage, ListenProject};
use hound::{SampleFormat, WavReader};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::Read;
use std::path::Path;

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Effect {
    Level,
    Denoise,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(in crate::listening) struct Region {
    start: f64,
    end: f64,
    effect: Effect,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gain_db: Option<f64>,
}

pub(in crate::listening) fn validate(rev: u64, start: f64, end: f64, regions: &mut [Region]) -> Result<(), String> {
    if rev > MAX_REV || !start.is_finite() || !end.is_finite() || start < 0.0 || start >= end || regions.is_empty() {
        return Err("invalid revision or selection".into());
    }
    regions.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut previous = start;
    for region in regions {
        if !region.start.is_finite() || !region.end.is_finite() || region.start < previous
            || region.end <= region.start || region.end > end
        {
            return Err("invalid or overlapping regions".into());
        }
        // Same limits as speech::project::Mix::GAIN_DB (private to Speech).
        match (&region.effect, region.gain_db) {
            (Effect::Level, Some(db)) if (-40.0..=24.0).contains(&db) => {}
            (Effect::Denoise, None) => {}
            _ => return Err("level requires -40..24 dB; denoise takes no gain".into()),
        }
        previous = region.end;
    }
    Ok(())
}

pub(in crate::listening) fn check_boundaries(project: &ListenProject, regions: &[Region]) -> Result<(), String> {
    for line in project.lines.iter().filter(|line| line.approx) {
        for word in &line.words {
            if regions.iter().any(|r| [r.start, r.end].iter().any(|edge| {
                (edge - word.start).abs() < 1e-9 || (edge - word.end).abs() < 1e-9
            })) {
                return Err("refine approximate word boundaries before processing".into());
            }
        }
    }
    Ok(())
}

struct Audio {
    rate: u32,
    channels: usize,
    samples: Vec<f32>,
}

impl Audio {
    fn read<R: Read>(mut reader: WavReader<R>) -> Result<Self, String> {
        let spec = reader.spec();
        let rate = spec.sample_rate;
        let channels = usize::from(spec.channels);
        if !(1..=2).contains(&channels) || !(8000..=192000).contains(&rate) || reader.duration() == 0 {
            return Err("unsupported WAV dimensions".into());
        }
        // Every signed PCM value up to 24 bits is exactly representable as normalized f32.
        let samples = match (spec.sample_format, spec.bits_per_sample) {
            (SampleFormat::Float, 32) => reader.samples::<f32>().collect::<Result<Vec<_>, _>>(),
            (SampleFormat::Int, bits @ (16 | 24)) => {
                let scale = (1u32 << (bits - 1)) as f32;
                reader.samples::<i32>().map(|v| v.map(|s| s as f32 / scale)).collect()
            }
            _ => return Err("expected PCM16, PCM24 or float32 WAV".into()),
        }.map_err(|e| e.to_string())?;
        if samples.len() != reader.duration() as usize * channels || samples.iter().any(|s| !s.is_finite() || s.abs() > 1.0) {
            return Err("invalid source samples".into());
        }
        Ok(Self { rate, channels, samples })
    }

    fn open(path: &Path) -> Result<Self, String> {
        Self::read(WavReader::open(path).map_err(|e| format!("expected lossless WAV: {e}"))?)
    }

    fn write(&self, path: &Path, first: usize, last: usize) -> Result<(), String> {
        let spec = hound::WavSpec {
            channels: self.channels as u16, sample_rate: self.rate,
            bits_per_sample: 32, sample_format: SampleFormat::Float,
        };
        let mut writer = hound::WavWriter::create(path, spec).map_err(|e| e.to_string())?;
        for chunk in self.samples[first * self.channels..last * self.channels].chunks(16384) {
            jobs::check_cancelled()?;
            for sample in chunk {
                writer.write_sample(*sample).map_err(|e| e.to_string())?;
            }
        }
        writer.finalize().map_err(|e| e.to_string())
    }
}

pub(in crate::listening) fn denoise(models: &Path, samples: &[f32], rate: u32, progress: &jobs::ProgressFn) -> Result<Vec<f32>, String> {
    if !denoise::model_path(models).is_file() {
        return Err(t!("denoise-missing"));
    }
    let work = tempfile::tempdir().map_err(|e| e.to_string())?;
    let input = work.path().join("context.wav");
    let clean = work.path().join("clean.wav");
    wavio::write_mono_f32(&input, samples, rate)?;
    denoise::denoise_file(models, &input, &clean, None, &|fraction| {
        progress(json!({"stage":"denoise","pct":(fraction * 100.0) as i64}));
    })?;
    jobs::check_cancelled()?;
    let native = if rate == denoise::SR {
        clean
    } else {
        let path = work.path().join("native.wav");
        media::extract_audio(&clean, &path, rate, 1)?;
        path
    };
    let (samples, actual) = wavio::read_mono_f32(&native)?;
    if actual != rate {
        return Err("denoise sample rate mismatch".into());
    }
    Ok(samples)
}

// Compare a bounded set of energetic samples in the padded input, not the edited join.
fn delay(input: &[f32], clean: &[f32], rate: u32) -> Result<usize, String> {
    let limit = rate as usize / 10;
    if clean.len().abs_diff(input.len()) > limit || clean.iter().any(|s| !s.is_finite()) {
        return Err("invalid denoise output".into());
    }
    let stride = input.len().div_ceil(2048);
    let mut probes = Vec::new();
    for (block, chunk) in input.chunks(stride).enumerate() {
        if let Some((offset, &sample)) = chunk.iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())) {
            if sample != 0.0 {
                probes.push((block * stride + offset, f64::from(sample)));
            }
        }
    }
    let mut best = (0, 0.0);
    for lag in 0..=limit {
        if lag % 128 == 0 {
            jobs::check_cancelled()?;
        }
        let mut dot = 0.0;
        let mut energy = 0.0;
        for &(index, sample) in &probes {
            if let Some(&value) = clean.get(index + lag) {
                let value = f64::from(value);
                dot += value * sample;
                energy += value * value;
            }
        }
        if energy > 0.0 && dot > best.1 * energy.sqrt() {
            best = (lag, dot / energy.sqrt());
        }
    }
    Ok(best.0)
}

pub(in crate::listening) fn render(
    input: &Path, output: &Path, project: &ListenProject, info: &mut PreviewInfo, regions: &mut [Region],
    mut clean: impl FnMut(&[f32], u32) -> Result<Vec<f32>, String>,
) -> Result<Vec<Value>, String> {
    let source = Audio::open(input)?;
    let channels = source.channels;
    let rate = source.rate;
    let frames = source.samples.len() / channels;
    let frame = |t: f64| (t * f64::from(rate)).round() as usize;
    let time = |i: usize| i as f64 / f64::from(rate);
    let (first, last) = (frame(info.start), frame(info.end));
    if info.end > time(frames) || first >= last || last > frames {
        return Err("range exceeds source or rounds to zero".into());
    }
    info.start = time(first);
    info.end = time(last);
    info.rate = rate;
    info.frames = (last - first) as u32;
    let mut selected = Audio { channels, rate, samples: source.samples[first * channels..last * channels].to_vec() };
    let mut warnings = Vec::new();
    for (index, region) in regions.iter_mut().enumerate() {
        jobs::check_cancelled()?;
        let (start, end) = (frame(region.start), frame(region.end));
        if start >= end {
            return Err("region rounds to zero frames".into());
        }
        region.start = time(start);
        region.end = time(end);
        let speech = project.lines.iter().any(|line| line.words.iter().any(|word| word.start < region.end && word.end > region.start));
        if speech {
            warnings.push(json!({"index":index,"code":"speech"}));
        } else if source.samples[start * channels..end * channels].iter().any(|s| s.abs() >= 0.001) {
            warnings.push(json!({"index":index,"code":"energy_without_words"}));
        }
        let count = end - start;
        let fade = (rate as usize / 200).min(count / 2);
        let gain = region.gain_db.map(|db| 10f32.powf(db as f32 / 20.0));
        for channel in 0..channels {
            let sample = |i: usize| source.samples[i * channels + channel];
            let filtered = if region.effect == Effect::Denoise {
                let pad = rate as usize / 4;
                let mut context = vec![0.0; count + pad * 2];
                for i in start.saturating_sub(pad)..(end + pad).min(frames) {
                    context[i + pad - start] = sample(i);
                }
                let filtered = clean(&context, rate)?;
                let offset = pad + delay(&context, &filtered, rate)?;
                Some(filtered.get(offset..offset + count).ok_or("short denoise output")?.to_vec())
            } else {
                None
            };
            for i in 0..count {
                let dry = sample(start + i);
                let wet = match &filtered {
                    Some(samples) => samples[i],
                    None => dry * gain.ok_or("missing level gain")?,
                };
                let edge = i.min(count - 1 - i);
                let weight = if edge >= fade { 1.0 } else {
                    let phase = (edge + 1) as f32 / (fade + 1) as f32;
                    0.5 - 0.5 * (std::f32::consts::PI * phase).cos()
                };
                let value = if weight == 1.0 { wet } else { dry + weight * (wet - dry) };
                if !value.is_finite() || value.abs() > 1.0 {
                    return Err("region would clip".into());
                }
                selected.samples[(start - first + i) * channels + channel] = value;
            }
        }
    }
    check_boundaries(project, regions)?;
    selected.write(output, 0, last - first)?;
    Ok(warnings)
}

pub(in crate::listening) fn keep(
    root: &Path, mut project: ListenProject, input: &Path, track: &[u8], info: &PreviewInfo,
    verify: impl FnOnce() -> Result<(), String>,
) -> Result<Value, String> {
    let mut source = Audio::open(input)?;
    let preview = Audio::read(WavReader::new(track).map_err(|e| e.to_string())?)?;
    let first = (info.start * f64::from(info.rate)).round() as usize * source.channels;
    if source.channels != preview.channels || source.rate != info.rate || preview.rate != info.rate
        || preview.samples.len() != info.frames as usize * source.channels
    {
        return Err("preview dimensions mismatch".into());
    }
    source.samples.get_mut(first..first + preview.samples.len()).ok_or("preview exceeds source")?
        .copy_from_slice(&preview.samples);
    let id = crate::platform::ids::new_id();
    let staging = tempfile::Builder::new().prefix(".region-").tempdir_in(root).map_err(|e| e.to_string())?;
    let dir = staging.path().join(&id);
    std::fs::create_dir(&dir).map_err(|e| e.to_string())?;
    project.source = "source.wav".into();
    project.key.clear();
    project.created = crate::platform::time::unix_seconds();
    project.speaker_marks_pid.clear();
    project.bind_marks(&id)?;
    source.write(&dir.join(&project.source), 0, source.samples.len() / source.channels)?;
    project.validate()?;
    verify()?;
    let mut published = Ok(());
    let target = root.join(&id);
    jobs::current().ok_or("region keep requires a job")?.commit_preview(|| {
        published = std::fs::rename(&dir, &target).map_err(|e| e.to_string()).and_then(|_| {
            storage::save_exact(root, &id, 0, &project).map_err(|error| {
                match std::fs::rename(&target, &dir) {
                    Ok(()) => error,
                    Err(rollback) => format!("{error}; region rollback: {rollback}"),
                }
            })
        });
    })?;
    published?;
    Ok(json!({"project_id":id}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listening::process::preview;
    use axum::body::{to_bytes, Body};
    use axum::http::{Request, StatusCode};
    use std::fs;
    use tower::ServiceExt;

    const PID: &str = "recording1";
    const WINDOW: &str = "f54c9bb0-6389-4dc0-bc1f-282ab37d334a";
    const ORIGIN: &str = "http://tauri.localhost";
    const RATE: u32 = 8000;

    fn fixture(root: &Path) -> (ListenProject, u64) {
        let mut project = ListenProject::new("Interview", "original.wav", "microphone");
        project.duration = 1.0;
        project.recognition_generation = 3;
        project.key = "file-key".into();
        project.reference = "test".into();
        project.speakers = [("a".into(), "Анна".into()), ("b".into(), "Lee".into())].into();
        project.lines = serde_json::from_value(json!([{
            "id":"l7","speaker":"a","text":"Анна","start":0.5,"end":0.625,
            "flag":"credit","evidence":"mix","hidden":true,
            "words":[{"text":"Анна","start":0.5,"end":0.625,"cut":true}]
        }])).unwrap();
        project.speaker_marks = serde_json::from_value(json!([{
            "generation":3,"line_id":"l7","word_index":0,"start":0.5,"end":0.625,
            "kind":"together","other_speaker":"b"
        }])).unwrap();
        project.bind_marks(PID).unwrap();
        storage::save(root, PID, &project).unwrap();
        let spec = hound::WavSpec { channels: 2, sample_rate: RATE, bits_per_sample: 16, sample_format: SampleFormat::Int };
        let mut wav = hound::WavWriter::create(root.join(PID).join("original.wav"), spec).unwrap();
        for frame in 0..8000 {
            let value: i16 = match frame {
                1100..=1450 => if frame % 80 < 40 { 2400 } else { -2400 },
                2000..=2500 => frame as i16 % 97,
                3000..=3499 => 14000,
                4000..=4999 => 200,
                6000 => 25000,
                _ => 1000,
            };
            wav.write_sample(value).unwrap();
            wav.write_sample(-value / 2).unwrap();
        }
        wav.finalize().unwrap();
        storage::snapshot(root, PID).unwrap()
    }

    async fn post(router: &axum::Router, body: &Value, windows: &[&str], origins: &[&str], agent: bool, status: StatusCode) -> Value {
        let mut request = Request::post(format!("/listen/{PID}/process"))
            .header("host", "127.0.0.1:8797").header("content-type", "application/json");
        for &window in windows {
            request = request.header("x-speech-window", window);
        }
        for &origin in origins {
            request = request.header("origin", origin);
        }
        if agent {
            request = request.header("x-speech-agent", "1");
        }
        let response = router.clone().oneshot(request.body(Body::from(body.to_string())).unwrap()).await.unwrap();
        let (parts, bytes) = response.into_parts();
        let bytes = to_bytes(bytes, usize::MAX).await.unwrap();
        assert_eq!(parts.status, status, "{bytes:?}");
        serde_json::from_slice(&bytes).unwrap()
    }

    async fn submit(router: &axum::Router, state: &crate::AppState, body: &Value) -> Value {
        let started = post(router, body, &[WINDOW], &[ORIGIN], false, StatusCode::OK).await;
        let id = started["job_id"].as_str().unwrap();
        assert_eq!(started, json!({"job_id":id}));
        let done = state.jobs.wait(id, 10).await.unwrap();
        assert_eq!(done["status"], "done", "{done}");
        done["result"].clone()
    }

    fn tree(root: &Path) -> std::collections::BTreeMap<std::path::PathBuf, Vec<u8>> {
        let mut files = std::collections::BTreeMap::new();
        for item in fs::read_dir(root).unwrap() {
            let path = item.unwrap().path();
            if path.is_dir() {
                files.extend(tree(&path));
                files.insert(path, Vec::new());
            } else {
                files.insert(path.clone(), fs::read(path).unwrap());
            }
        }
        files
    }

    #[tokio::test]
    async fn window_keep_requires_local_owner_before_enqueue() {
        if !crate::mcp::isolated_test("listening::jobs::region::tests::window_keep_requires_local_owner_before_enqueue") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let ws = &state.workspace;
        let before = fixture(ws);
        let rev = before.1;
        let router = crate::app::build_router(state.clone());
        let stale = json!({"operation":"isolate_speech","model":"roformer","rev":rev + 1,"start":0.0,"end":1.0});
        post(&router, &stale, &[], &["https://example.com"], true, StatusCode::CONFLICT).await;
        let regions = json!([
            {"start":0.125,"end":0.1875,"effect":"level","gain_db":-6.0},
            {"start":0.375,"end":0.4375,"effect":"level","gain_db":-12.0},
            {"start":0.5,"end":0.625,"effect":"level","gain_db":12.0},
            {"start":0.749875,"end":0.75025,"effect":"level","gain_db":-6.0}
        ]);
        let request = json!({"operation":"region_preview","rev":rev,"start":0.0625,"end":0.875,"regions":regions});
        let result = submit(&router, &state, &request).await;
        assert_eq!(result["regions"], regions);
        assert_eq!(result["tracks"], json!([{"index":0,"frames":6500}]));
        assert_eq!(result["warnings"][0]["code"], "energy_without_words");
        assert_eq!(result["warnings"][2]["code"], "speech");
        let id = result["preview_id"].as_str().unwrap();
        let keep = json!({"operation":"region_keep","rev":rev,"preview_id":id});
        let snapshot = tree(ws);
        let count = state.jobs.list(None).await.len();
        assert_eq!(count, 1);
        for (windows, origins, agent) in [
            (vec![WINDOW], vec![ORIGIN], true),
            (vec![WINDOW], vec![], false),
            (vec![WINDOW], vec!["https://example.com"], false),
            (vec![], vec![ORIGIN], false),
            (vec![WINDOW, WINDOW], vec![ORIGIN], false),
            (vec![WINDOW], vec![ORIGIN, ORIGIN], false),
            (vec!["one"], vec![ORIGIN], false),
            (vec!["b016b65a-5882-4f37-a5cd-b61d422e25fb"], vec![ORIGIN], false),
        ] {
            let denied = post(&router, &keep, &windows, &origins, agent, StatusCode::FORBIDDEN).await;
            assert!(denied.get("job_id").is_none());
            assert_eq!(state.jobs.list(None).await.len(), count);
            assert_eq!(tree(ws), snapshot);
            assert_eq!(storage::snapshot(ws, PID).unwrap(), before);
            assert!(preview::resolve(ws, PID, id, rev).is_ok());
        }
        for (key, value, status) in [
            ("rev", json!(rev + 1), StatusCode::CONFLICT),
            ("preview_id", json!("00000000000000000000000000000000"), StatusCode::GONE),
            ("start", json!(0.25), StatusCode::BAD_REQUEST),
            ("path", json!("other.wav"), StatusCode::BAD_REQUEST),
        ] {
            let mut invalid = keep.clone();
            invalid[key] = value;
            post(&router, &invalid, &[WINDOW], &[ORIGIN], false, status).await;
        }
        let get = Request::get(format!("/listen/{PID}/process/{id}/0"))
            .header("host", "127.0.0.1:8797").body(Body::empty()).unwrap();
        let response = router.clone().oneshot(get).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let track = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let heard = Audio::read(WavReader::new(track.as_ref()).unwrap()).unwrap();
        let kept = submit(&router, &state, &keep).await;
        assert_eq!(state.jobs.list(None).await.len(), count + 1);
        let copy = kept["project_id"].as_str().unwrap();
        assert_ne!(copy, PID);
        let mut expected = before.0.clone();
        expected.source = "source.wav".into();
        expected.speaker_marks_pid = copy.into();
        expected.key.clear();
        let reopened = storage::load(ws, copy).unwrap();
        expected.created = reopened.created;
        assert_eq!(reopened, expected);
        assert_eq!(storage::snapshot(ws, PID).unwrap(), before);
        assert_eq!(fs::read_dir(ws).unwrap().filter(|item| item.as_ref().unwrap().path().join("project.json").is_file()).count(), 2);
        let input = ws.join(PID).join("original.wav");
        assert_eq!(fs::read(&input).unwrap(), snapshot[&input]);
        let original = Audio::open(&input).unwrap();
        let edited = Audio::open(&ws.join(copy).join("source.wav")).unwrap();
        assert_eq!((edited.rate, edited.channels, edited.samples.len()), (RATE, 2, 16000));
        assert_eq!(edited.samples[1000..14000], heard.samples);
        for frame in 0..8000 {
            for channel in 0..2 {
                let i = frame * 2 + channel;
                let dry = original.samples[i];
                let wet = edited.samples[i];
                match frame {
                    1000..=1499 | 3000..=3499 | 5999..=6001 => assert!(wet.abs() < dry.abs()),
                    4000..=4999 => assert!(wet.abs() > dry.abs()),
                    _ => assert_eq!(wet.to_bits(), dry.to_bits(), "{frame}:{channel}"),
                }
            }
        }
        assert!((edited.samples[2400] / original.samples[2400] - 10f32.powf(-0.3)).abs() < 1e-6);
        assert!(edited.samples[2000] > edited.samples[2002]);
        assert_eq!(edited.samples[11998], edited.samples[12002]);
        let mut replacement = fs::read(&input).unwrap();
        *replacement.last_mut().unwrap() ^= 1;
        fs::write(input, replacement).unwrap();
        post(&router, &keep, &[WINDOW], &[ORIGIN], false, StatusCode::CONFLICT).await;
        assert_eq!(state.jobs.list(None).await.len(), count + 1);
    }

    #[test]
    fn rejects_inexact_overlapping_and_unsafe_selections() {
        let root = tempfile::tempdir().unwrap();
        let (mut project, rev) = fixture(root.path());
        let mut regions = [
            Region { start: 0.5, end: 0.625, effect: Effect::Level, gain_db: Some(24.0) },
            Region { start: 0.625, end: 0.8, effect: Effect::Denoise, gain_db: None },
        ];
        validate(rev, 0.5, 0.8, &mut regions).unwrap();
        project.lines[0].approx = true;
        assert!(check_boundaries(&project, &regions).is_err());
        regions[0].start = 0.501;
        regions[0].end = 0.624;
        regions[1].start = 0.626;
        check_boundaries(&project, &regions).unwrap();
        for gain in [None, Some(-40.01), Some(24.01), Some(f64::NAN)] {
            regions[0].gain_db = gain;
            assert!(validate(rev, 0.5, 0.8, &mut regions).is_err());
        }
        regions[0].gain_db = Some(-40.0);
        for start in [0.62, 0.81, f64::INFINITY] {
            regions[1].start = start;
            assert!(validate(rev, 0.5, 0.8, &mut regions).is_err());
        }
        assert!(validate(rev, 0.5, 0.8, &mut []).is_err());
        assert!(validate(rev, 0.5, f64::NAN, &mut regions).is_err());
    }

    fn selection(rev: u64) -> PreviewInfo {
        PreviewInfo {
            operation: "region_preview".into(), project_id: PID.into(), rev, start: 0.0, end: 1.0,
            rate: RATE, frames: RATE, expires_at_ms: 0,
        }
    }

    #[test]
    fn delayed_denoise_restores_native_frames_and_second_failure_publishes_nothing() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let (project, rev) = fixture(ws);
        let input = ws.join(PID).join("original.wav");
        let output = ws.join("preview.wav");
        let mut loud = [Region { start: 0.375, end: 0.4375, effect: Effect::Level, gain_db: Some(24.0) }];
        let clipped = render(&input, &output, &project, &mut selection(rev), &mut loud, |_, _| panic!("unexpected denoise"));
        assert_eq!(clipped.unwrap_err(), "region would clip");
        assert!(!output.exists());
        let mut regions = [
            Region { start: 0.125, end: 0.25, effect: Effect::Denoise, gain_db: None },
            Region { start: 0.75, end: 0.875, effect: Effect::Denoise, gain_db: None },
        ];
        let mut calls = 0;
        let err = render(&input, &output, &project, &mut selection(rev), &mut regions, |samples, _| {
            calls += 1;
            if calls == 3 { Err("second".into()) } else { Ok(samples.to_vec()) }
        });
        assert_eq!(err.unwrap_err(), "second");
        assert!(!output.exists());
        let progress: jobs::ProgressFn = std::sync::Arc::new(|_| {});
        let error = render(&input, &output, &project, &mut selection(rev), &mut regions,
            |samples, rate| denoise(ws, samples, rate, &progress)).unwrap_err();
        assert_eq!(error, t!("denoise-missing"));
        assert!(!output.exists());
        render(&input, &output, &project, &mut selection(rev), &mut regions, |samples, rate| {
            assert_eq!((samples.len(), rate), (5000, RATE));
            let mut delayed = vec![0.0; 37];
            delayed.extend(samples.iter().map(|value| value * 0.5));
            delayed.truncate(samples.len());
            Ok(delayed)
        }).unwrap();
        let original = Audio::open(&input).unwrap();
        let edited = Audio::open(&output).unwrap();
        assert_eq!((edited.rate, edited.channels, edited.samples.len()), (RATE, 2, 16000));
        for i in 0..16000 {
            match i / 2 {
                1040..=1959 | 6040..=6959 => assert_eq!(edited.samples[i], original.samples[i] * 0.5),
                1000..=1999 | 6000..=6999 => {}
                _ => assert_eq!(edited.samples[i].to_bits(), original.samples[i].to_bits()),
            }
        }
    }

    #[tokio::test]
    async fn cancel_before_commit_only_removes_own_staging() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path().to_owned();
        let (project, rev) = fixture(&ws);
        let before = tree(&ws);
        let queue = jobs::JobQueue::new();
        let (ready, staged) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let meta = jobs::JobMeta::new(jobs::JobKind::Separate, Some(PID));
        let job = queue.enqueue(meta, Box::new(move |_| {
            let input = ws.join(PID).join("original.wav");
            let track = fs::read(&input).unwrap();
            keep(&ws, project, &input, &track, &selection(rev), || {
                ready.send(()).unwrap();
                wait.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
                Ok(())
            })
        })).await.unwrap();
        staged.await.unwrap();
        queue.cancel(&job).await.unwrap();
        release.send(()).unwrap();
        let result = queue.wait(&job, 10).await.unwrap();
        assert_eq!(result["status"], "cancelled", "{result}");
        assert!(result["result"].is_null());
        assert_eq!(tree(root.path()), before);
    }
}
