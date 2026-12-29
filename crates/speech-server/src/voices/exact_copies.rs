use super::{library, snapshot::{self, VoiceSnapshot}};
use axum::{extract::State, http::StatusCode, response::{IntoResponse, Response}, Json};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{self, BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::Path,
    process::{Command, Stdio},
};

#[cfg(test)]
mod tests;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Selection {
    names: Vec<String>,
    #[serde(default, deserialize_with = "revisions")]
    expected_audio: Option<Vec<String>>,
}

fn revisions<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Vec<String>>, D::Error> {
    <Vec<String> as serde::Deserialize>::deserialize(d).map(Some)
}

pub(crate) async fn exact_copies(
    State(state): State<crate::AppState>,
    body: Result<Json<Selection>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let invalid = || (StatusCode::BAD_REQUEST, Json(json!({"error":"bad_request"}))).into_response();
    let Ok(Json(selection)) = body else { return invalid() };
    let mut unique = HashSet::new();
    if selection.names.is_empty()
        || selection.names.iter().any(|name| library::check_name(name).as_ref() != Ok(name) || !unique.insert(name))
        || selection.expected_audio.as_ref().is_some_and(|list| list.len() != selection.names.len())
    {
        return invalid();
    }
    let (cancel, _receiver) = tokio::sync::oneshot::channel::<()>();
    match tokio::task::spawn_blocking(move || {
        compare(&state.voices_dir, selection, &|| cancel.is_closed(), || {})
    }).await {
        Ok(Ok(result)) => Json(result).into_response(),
        Ok(Err(Failure::Changed)) => (
            StatusCode::CONFLICT, Json(json!({"error":"voice_source_changed"}))
        ).into_response(),
        _ => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error":"read_failed"}))).into_response(),
    }
}

#[derive(Debug)]
enum Failure {
    Changed,
    Cancelled,
    Skip(&'static str),
}
use Failure::{Changed, Skip};
const INVALID: Failure = Skip("invalid_audio");
const UNSUPPORTED: Failure = Skip("unsupported");
const READ: Failure = Skip("read_failed");

impl From<io::Error> for Failure {
    fn from(_: io::Error) -> Self { READ }
}

fn checkpoint(cancelled: &dyn Fn() -> bool) -> Result<(), Failure> {
    if cancelled() { Err(Failure::Cancelled) } else { Ok(()) }
}

#[derive(PartialEq, Eq, Hash)]
struct Format {
    rate: u32,
    channels: u16,
    bits: u16,
    float: bool,
}

fn wav(path: &Path, output: &mut File, cancelled: &dyn Fn() -> bool) -> Result<Format, Failure> {
    // Hound stops at the first data chunk. Reject incomplete containers and
    // multi-part audio rather than comparing a decodable prefix.
    let mut input = BufReader::new(File::open(path)?);
    let length = input.get_ref().metadata()?.len();
    let mut header = [0; 12];
    input.read_exact(&mut header).map_err(|_| INVALID)?;
    if &header[..4] != b"RIFF" || &header[8..] != b"WAVE"
        || u64::from(u32::from_le_bytes(header[4..8].try_into().unwrap())) + 8 != length {
        return Err(INVALID);
    }
    let mut position = 12;
    let mut data = false;
    while position < length {
        checkpoint(cancelled)?;
        input.seek(SeekFrom::Start(position))?;
        let mut chunk = [0; 8];
        input.read_exact(&mut chunk).map_err(|_| INVALID)?;
        let size = u64::from(u32::from_le_bytes(chunk[4..].try_into().unwrap()));
        if &chunk[..4] == b"data" {
            if data { return Err(UNSUPPORTED); }
            data = true;
        }
        position += 8 + size;
        if position > length { return Err(INVALID); }
        position += size % 2;
    }
    if !data { return Err(INVALID); }
    input.rewind()?;
    let mut reader = hound::WavReader::new(input).map_err(|_| INVALID)?;
    let spec = reader.spec();
    let format = Format {
        rate: spec.sample_rate, channels: spec.channels, bits: spec.bits_per_sample,
        float: spec.sample_format == hound::SampleFormat::Float,
    };
    if format.rate == 0 || format.channels == 0 || reader.len() == 0
        || reader.len() % u32::from(format.channels) != 0 {
        return Err(INVALID);
    }
    let mut writer = BufWriter::new(output);
    match spec.sample_format {
        hound::SampleFormat::Float if format.bits == 32 => {
            for (index, sample) in reader.samples::<f32>().enumerate() {
                if index % 8192 == 0 { checkpoint(cancelled)?; }
                writer.write_all(&sample.map_err(|_| INVALID)?.to_le_bytes())?;
            }
        }
        hound::SampleFormat::Int if matches!(format.bits, 8 | 16 | 24 | 32) => {
            for (index, sample) in reader.samples::<i32>().enumerate() {
                if index % 8192 == 0 { checkpoint(cancelled)?; }
                let value = sample.map_err(|_| INVALID)?;
                writer.write_all(&value.to_le_bytes()[..usize::from(format.bits / 8)])?;
            }
        }
        _ => return Err(UNSUPPORTED),
    }
    writer.flush()?;
    Ok(format)
}

fn run(command: &mut Command, output: &File, cancelled: &dyn Fn() -> bool) -> Result<(), Failure> {
    let errors = tempfile::tempfile()?;
    let mut child = command.stdin(Stdio::null()).stdout(output.try_clone()?).stderr(errors.try_clone()?)
        .spawn().map_err(|e| if e.kind() == io::ErrorKind::NotFound { UNSUPPORTED } else { READ })?;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return if status.success() && errors.metadata()?.len() == 0 {
                Ok(())
            } else { Err(INVALID) },
            Ok(None) if !cancelled() => std::thread::sleep(std::time::Duration::from_millis(20)),
            result => {
                let killed = child.kill();
                child.wait()?;
                killed?;
                result?;
                return Err(Failure::Cancelled);
            }
        }
    }
}

type Runner = fn(&mut Command, &File, &dyn Fn() -> bool) -> Result<(), Failure>;

fn decode(path: &Path, output: &mut File, cancelled: &dyn Fn() -> bool, execute: Runner) -> Result<Format, Failure> {
    let demuxer = match path.extension().and_then(|s| s.to_str()) {
        Some("mp3") => "mp3",
        Some("flac") => "flac",
        Some("m4a") => "mov",
        Some("ogg") => "ogg",
        _ => return Err(UNSUPPORTED),
    };
    let input = ["-v", "error", "-protocol_whitelist", "file", "-f", demuxer];
    let mut probe = dub_core::proc::host_command(if cfg!(windows) { "ffprobe.exe" } else { "ffprobe" });
    probe.args(input).args(["-select_streams", "a", "-show_entries",
        "frame=sample_fmt,channels,nb_samples:stream=sample_rate,channels,sample_fmt,bits_per_raw_sample",
        "-of", "compact", "-i"]).arg(path);
    let mut info = tempfile::tempfile()?;
    execute(&mut probe, &info, cancelled)?;
    info.rewind()?;
    let mut frames = 0u64;
    let mut layout = None;
    let mut stream = None;
    for line in BufReader::new(info).lines() {
        checkpoint(cancelled)?;
        let line = line?;
        let field = |key: &str| line.split('|').filter_map(|s| s.split_once('='))
            .find(|(k, _)| *k == key).map(|(_, v)| v).ok_or(INVALID);
        if !line.starts_with("frame|") && !line.starts_with("stream|") { continue; }
        let channels: u16 = field("channels")?.parse().map_err(|_| INVALID)?;
        let sample = field("sample_fmt")?.trim_end_matches('p').to_owned();
        if channels == 0 || *layout.get_or_insert((channels, sample.clone())) != (channels, sample) {
            return Err(UNSUPPORTED);
        }
        if line.starts_with("frame|") {
            let count: u64 = field("nb_samples")?.parse().map_err(|_| INVALID)?;
            frames = frames.checked_add(count).ok_or(INVALID)?;
        } else {
            if stream.is_some() { return Err(UNSUPPORTED); }
            let rate: u32 = field("sample_rate")?.parse().map_err(|_| INVALID)?;
            stream = Some((rate, field("bits_per_raw_sample")?.to_owned()));
        }
    }
    let (channels, sample) = layout.ok_or(INVALID)?;
    let (rate, raw) = stream.ok_or(INVALID)?;
    if rate == 0 || frames == 0 { return Err(INVALID); }
    let (codec, bits, float) = match (sample.as_str(), raw.as_str()) {
        ("s16", "16" | "N/A") => ("s16le", 16u16, false),
        ("s32", "24") => ("s24le", 24, false),
        ("s32", "32" | "N/A") => ("s32le", 32, false),
        ("flt", _) => ("f32le", 32, true),
        ("dbl", _) => ("f64le", 64, true),
        _ => return Err(UNSUPPORTED),
    };
    let mut decoder = dub_core::proc::host_command(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" });
    decoder.args(["-nostdin", "-xerror"]).args(input).arg("-i").arg(path)
        .args(["-map", "0:a:0", "-c:a"]).arg(format!("pcm_{codec}")).args(["-f", codec, "pipe:1"]);
    execute(&mut decoder, output, cancelled)?;
    let size = frames.checked_mul(u64::from(channels)).and_then(|v| v.checked_mul(u64::from(bits / 8)));
    if size != Some(output.metadata()?.len()) { return Err(INVALID); }
    Ok(Format { rate, channels, bits, float })
}

fn pcm(snapshot: &VoiceSnapshot, cancelled: &dyn Fn() -> bool) -> Result<(Format, [u8; 32], File), Failure> {
    let frozen = snapshot.freeze_audio().map_err(|e| if e == library::CHANGED { Changed } else { READ })?;
    let mut file = tempfile::tempfile()?;
    let decoded = if frozen.path.extension().is_some_and(|ext| ext == "wav") {
        wav(&frozen.path, &mut file, cancelled)
    } else {
        decode(&frozen.path, &mut file, cancelled, run)
    };
    frozen.verify().map_err(|_| Changed)?;
    let format = decoded?;
    file.rewind()?;
    let mut hash = blake3::Hasher::new();
    let mut buffer = [0; 32768];
    let mut remaining = file.metadata()?.len();
    while remaining > 0 {
        checkpoint(cancelled)?;
        let count = remaining.min(buffer.len() as u64) as usize;
        let bytes = &mut buffer[..count];
        file.read_exact(bytes)?;
        if format.float {
            let finite = match format.bits {
                32 => bytes.chunks_exact(4).all(|v| f32::from_le_bytes(v.try_into().unwrap()).is_finite()),
                64 => bytes.chunks_exact(8).all(|v| f64::from_le_bytes(v.try_into().unwrap()).is_finite()),
                _ => false,
            };
            if !finite { return Err(INVALID); }
        }
        hash.update(bytes);
        remaining -= count as u64;
    }
    Ok((format, *hash.finalize().as_bytes(), file))
}

fn equal(left: &mut File, right: &mut File, cancelled: &dyn Fn() -> bool) -> Result<bool, Failure> {
    let mut remaining = left.metadata()?.len();
    if remaining != right.metadata()?.len() { return Ok(false); }
    left.rewind()?;
    right.rewind()?;
    let mut a = [0; 32768];
    let mut b = [0; 32768];
    while remaining > 0 {
        checkpoint(cancelled)?;
        let count = remaining.min(a.len() as u64) as usize;
        left.read_exact(&mut a[..count])?;
        right.read_exact(&mut b[..count])?;
        if a[..count] != b[..count] { return Ok(false); }
        remaining -= count as u64;
    }
    Ok(true)
}

fn capture(dir: &Path, name: &str) -> Result<VoiceSnapshot, Failure> {
    for folder in [dir.to_owned(), dir.join(library::WORK)] {
        match folder.symlink_metadata() {
            Ok(meta) if meta.is_dir() => {
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
                    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                        return Err(Skip("unavailable"));
                    }
                }
            }
            Ok(_) => return Err(Skip("unavailable")),
            Err(e) if e.kind() == io::ErrorKind::NotFound && folder != dir => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(Skip("unavailable")),
            Err(_) => return Err(READ),
        }
    }
    if library::audio_path(dir, name).is_none() {
        return Err(Skip("unavailable"));
    }
    let _namespace = library::namespace_access(dir).map_err(|_| Skip("unavailable"))?;
    let _guard = library::read_lock(dir, name).map_err(|_| Skip("unavailable"))?;
    let _visible = library::published(dir, name).map_err(|_| Skip("unavailable"))?;
    snapshot::capture_in(dir, name, "current")
        .map_err(|e| if e == library::CHANGED { Skip("unavailable") } else { READ })
}

fn compare(
    dir: &Path, selection: Selection, cancelled: &dyn Fn() -> bool, before_verify: impl FnOnce(),
) -> Result<Value, Failure> {
    let mut snapshots = Vec::new();
    let mut inputs = Vec::new();
    for (index, name) in selection.names.iter().enumerate() {
        checkpoint(cancelled)?;
        match capture(dir, name) {
            Ok(snapshot) => {
                if selection.expected_audio.as_ref().is_some_and(|list| list[index] != snapshot.audio_revision) {
                    return Err(Changed);
                }
                inputs.push(Ok(snapshots.len()));
                snapshots.push(snapshot);
            }
            Err(error) => inputs.push(Err(error)),
        }
    }
    let mut skipped = Vec::new();
    let mut checked = 0;
    let mut buckets: HashMap<_, Vec<usize>> = HashMap::new();
    let mut groups: Vec<(File, Vec<usize>)> = Vec::new();
    for (name, input) in selection.names.iter().zip(inputs) {
        checkpoint(cancelled)?;
        let result = input.and_then(|id| {
            let (format, hash, mut file) = pcm(&snapshots[id], cancelled)?;
            let candidates = buckets.entry((format, hash)).or_default();
            for &candidate in candidates.iter() {
                let (reference, members) = &mut groups[candidate];
                if equal(reference, &mut file, cancelled)? {
                    members.push(id);
                    return Ok(());
                }
            }
            candidates.push(groups.len());
            groups.push((file, vec![id]));
            Ok(())
        });
        match result {
            Ok(()) => checked += 1,
            Err(Skip(reason)) => skipped.push(json!({"name":name,"reason":reason})),
            Err(error) => return Err(error),
        }
    }

    let mut matches = Vec::new();
    for (_, members) in groups {
        if members.len() < 2 { continue; }
        let first = &snapshots[members[0]];
        let card = &first.card;
        let names: Vec<_> = members.iter().map(|&i| &snapshots[i].name).collect();
        let mut different = Vec::new();
        let mut flag = |key: &'static str, differs: &dyn Fn(&VoiceSnapshot) -> bool| {
            if members[1..].iter().any(|&i| differs(&snapshots[i])) { different.push(key); }
        };
        flag("transcript", &|s| s.transcript != first.transcript);
        flag("source", &|s| s.card.source != card.source || s.card.source_revision != card.source_revision);
        flag("consent", &|s| s.card.consent != card.consent);
        flag("license", &|s| s.card.license != card.license);
        flag("variant", &|s| s.card.variant_of != card.variant_of || s.card.variant != card.variant);
        matches.push(json!({"names":names,"different":different}));
    }
    before_verify();
    if !snapshots.is_empty() {
        let _namespace = library::namespace_access(dir).map_err(|_| Changed)?;
        let mut guards = Vec::new();
        for snapshot in &snapshots {
            checkpoint(cancelled)?;
            for bundle in std::iter::once(&**snapshot).chain(snapshot.parent.iter()) {
                guards.push(library::read_lock(dir, &bundle.name).map_err(|_| Changed)?);
            }
            if !snapshot::same_snapshot_in(dir, snapshot).map_err(|_| Changed)? {
                return Err(Changed);
            }
        }
    }
    Ok(json!({"groups":matches,"checked":checked,"skipped":skipped}))
}
