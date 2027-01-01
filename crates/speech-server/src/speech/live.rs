//! A block's audio while it is being voiced: the pieces the engine streams go to `GET /speech/live` (SSE).

use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use serde_json::{json, Value};
use tokio::sync::broadcast;

use super::say::{archive, played::Playback};
use crate::app::component_sessions::JobSnapshot;

static ALOUD_COMPONENTS: Mutex<Vec<std::sync::Weak<JobSnapshot>>> = Mutex::new(Vec::new());

fn channel() -> &'static broadcast::Sender<Value> {
    static TX: OnceLock<broadcast::Sender<Value>> = OnceLock::new();
    TX.get_or_init(|| broadcast::channel(1024).0)
}

/// The projects whose voicing the window plays aloud wherever it is, as it comes (an agent asked to say something).
fn aloud_set() -> &'static Mutex<std::collections::HashSet<String>> {
    static SET: OnceLock<Mutex<std::collections::HashSet<String>>> = OnceLock::new();
    SET.get_or_init(Default::default)
}

/// Plays `project`'s voicing aloud until the guard is dropped; refused when no window listens, there being nothing
/// to play it on.
pub fn aloud(project: &str) -> Result<Aloud, String> {
    if channel().receiver_count() == 0 {
        return Err(t!("speak-aloud-no-window"));
    }
    aloud_set().lock().unwrap_or_else(|p| p.into_inner()).insert(project.to_string());
    Ok(Aloud(project.to_string()))
}

pub struct Aloud(String);

impl Drop for Aloud {
    fn drop(&mut self) {
        aloud_set().lock().unwrap_or_else(|p| p.into_inner()).remove(&self.0);
    }
}

/// Whether a window listens to the voicing, and so can play it.
pub fn listening() -> bool {
    channel().receiver_count() > 0
}

/// The voice of what is said aloud is loading (its engine), or is ready (`None`): the window says so meanwhile.
pub fn voice_loading(engine: Option<&str>) {
    let _ = channel().send(json!({ "kind": "voice", "loading": engine, "aloud": true }));
}

/// The voice for speaking aloud was chosen (by an agent or another window): the windows show it.
pub fn voice_chosen() {
    let _ = channel().send(json!({ "kind": "chosen", "aloud": true }));
}

/// An agent changed the conversation's recogniser (`engine`, named `label`): the window shows it as chosen.
pub fn asr_switched(engine: &str, label: &str) {
    let _ = channel().send(json!({ "kind": "asr", "engine": engine, "label": label, "aloud": true }));
}

/// The window stops playing `project` now and drops what it queued.
pub fn silence(project: &str) {
    cut_airing(project);
    let _ = channel().send(json!({ "kind": "stop", "project": project, "aloud": true }));
}

/// How long the sound said aloud stays on record after it was heard: a whole conversation, whose metrics place the
/// studio's speech among the person's lines.
const AIRED_SECS: u64 = 6 * 3600;

/// When a block said aloud sounds from the window, as the server sent it: the window plays the pieces one after
/// another, so a piece sounds from the later of its sending and the end of the piece before it.
#[derive(Clone)]
pub struct Aired {
    pub project: String,
    pub block: String,
    pub from: Instant,
    pub to: Instant,
    /// The silence heard before this phrase because it was not ready: from the later of the end of the session's
    /// phrase before it and the arrival of its own text, to its first sound. None for a session's first phrase.
    pub wait_ms: Option<u64>,
}

#[derive(Default)]
struct Airing {
    blocks: Vec<Aired>,
    /// Where the sound the window has queued ends.
    until: Option<Instant>,
    /// How loud each piece sent to the window is (RMS of its samples) and when it sounds.
    levels: std::collections::VecDeque<(Instant, Instant, f32, String)>,
}

/// How long the loudness of the sound said aloud is kept.
const LEVEL_SECS: u64 = 30;

fn airing() -> std::sync::MutexGuard<'static, Airing> {
    static AIR: OnceLock<Mutex<Airing>> = OnceLock::new();
    AIR.get_or_init(|| Mutex::new(Airing::default())).lock().unwrap_or_else(|p| p.into_inner())
}

/// Root mean square of `samples`, summed in f64 so an hour of sound keeps its precision.
pub fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    (samples.iter().map(|s| (*s as f64) * (*s as f64)).sum::<f64>() / samples.len() as f64).sqrt() as f32
}

/// How loud the sound said aloud is from `from` to `to` (the loudest of its pieces then, as the window plays it now:
/// quieter while it is ducked), `tail` longer after each piece: a room sends the sound back a moment late. None when
/// nothing sounded then.
pub fn playback_level(from: Instant, to: Instant, tail: std::time::Duration) -> Option<f32> {
    let ducked = 10f32.powf(f32::from_bits(DUCKED_DB.load(Ordering::Relaxed)) / 20.0);
    playback_level_in(&airing(), from, to, tail, ducked)
}

fn playback_level_in(air: &Airing, from: Instant, to: Instant, tail: std::time::Duration, ducked: f32) -> Option<f32> {
    air.levels.iter().filter(|(a, z, _, _)| *a <= to && *z + tail >= from).map(|l| l.2 * ducked).reduce(f32::max)
}

/// `secs` more of `block`'s sound sent to the window to play now.
fn aired(project: &str, block: &str, secs: f64, level: f32) {
    let now = Instant::now();
    aired_at(&mut airing(), now, project, block, secs, level);
}

fn aired_at(air: &mut Airing, now: Instant, project: &str, block: &str, secs: f64, level: f32) {
    let from = air.until.filter(|u| *u > now).unwrap_or(now);
    let to = from + std::time::Duration::from_secs_f64(secs.max(0.0));
    air.until = Some(to);
    while air.levels.front().is_some_and(|l| now.saturating_duration_since(l.1).as_secs() >= LEVEL_SECS) {
        air.levels.pop_front();
    }
    air.levels.push_back((from, to, level, project.to_string()));
    air.blocks.retain(|a| now.saturating_duration_since(a.to).as_secs() < AIRED_SECS);
    match air.blocks.iter_mut().rev().find(|a| a.block == block) {
        Some(a) => a.to = to,
        None => {
            let before = air.blocks.iter().filter(|a| a.project == project).map(|a| a.to).max();
            let arrived = crate::app::since_arrival(block).and_then(|ms| now.checked_sub(std::time::Duration::from_millis(ms)));
            let wait_ms = before.map(|end| from.saturating_duration_since(arrived.map_or(end, |t| t.max(end))).as_millis() as u64);
            air.blocks.push(Aired { project: project.into(), block: block.into(), from, to, wait_ms });
        }
    }
}

/// The silence heard before `block` because it was not ready (see `Aired::wait_ms`).
pub fn queue_wait_ms(block: &str) -> Option<u64> {
    airing().blocks.iter().rev().find(|a| a.block == block).and_then(|a| a.wait_ms)
}

/// The window dropped `project`'s sound: what it had queued does not sound, and is not heard back.
fn cut_airing(project: &str) {
    let now = Instant::now();
    let mut air = airing();
    for a in air.blocks.iter_mut().filter(|a| a.project == project) {
        a.to = a.to.min(now);
        a.from = a.from.min(a.to);
    }
    for l in air.levels.iter_mut().filter(|l| l.3 == project) {
        l.1 = l.1.min(now);
        l.0 = l.0.min(l.1);
    }
    let latest = air.blocks.iter().map(|a| a.to).max();
    air.until = latest.filter(|u| *u > now);
}

/// When the sound said aloud ends: None when nothing sounds now.
pub fn airing_until() -> Option<Instant> {
    airing().until.filter(|u| *u > Instant::now())
}

/// The window plays what is said aloud `db` quieter than its volume (0: as loud as set).
pub fn duck(db: f64) {
    DUCKED_DB.store((db as f32).to_bits(), Ordering::Relaxed);
    let _ = channel().send(json!({ "kind": "duck", "db": db, "aloud": true }));
}

/// How much quieter than sent the window plays what is said aloud now (`duck`), bits of an f32 in decibels.
static DUCKED_DB: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// The blocks said aloud lately with when each sounded, the earliest first.
pub fn aired_blocks() -> Vec<Aired> {
    let mut blocks = airing().blocks.clone();
    blocks.sort_by_key(|a| a.from);
    blocks
}

#[cfg(test)]
pub fn air_for_test(project: &str, block: &str, from: Instant, to: Instant) {
    let mut air = airing();
    air.blocks.push(Aired { project: project.into(), block: block.into(), from, to, wait_ms: None });
}

/// Sound as loud as `level` (RMS) said aloud from `from` to `to`, for tests.
#[cfg(test)]
pub fn level_for_test(from: Instant, to: Instant, level: f32) {
    airing().levels.push_back((from, to, level, String::new()));
}

/// The window plays as loud as set, for tests.
#[cfg(test)]
pub fn unduck_for_test() {
    DUCKED_DB.store(0f32.to_bits(), Ordering::Relaxed);
}

/// The windows that play what is said aloud, by connection, in the order they opened: only the first plays it, so a
/// second window does not sound the same phrase again a moment later.
fn players() -> &'static Mutex<std::collections::BTreeMap<u64, Option<String>>> {
    static SET: OnceLock<Mutex<std::collections::BTreeMap<u64, Option<String>>>> = OnceLock::new();
    SET.get_or_init(Default::default)
}

/// A window's connection while it plays aloud; leaving the set when the connection closes.
struct Player(u64);

impl Player {
    fn join(window: Option<String>) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        players().lock().unwrap_or_else(|p| p.into_inner()).insert(id, window);
        Player(id)
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        players().lock().unwrap_or_else(|p| p.into_inner()).remove(&self.0);
    }
}

/// The window that plays what is said aloud now.
fn player() -> Option<u64> {
    players().lock().unwrap_or_else(|p| p.into_inner()).first_key_value().map(|(&id, _)| id)
}

pub(super) fn with_player<T>(window: &str, confirm: impl FnOnce(u64) -> Option<T>) -> Option<T> {
    let players = players().lock().unwrap_or_else(|p| p.into_inner());
    let (&id, owner) = players.first_key_value()?;
    if owner.as_deref() != Some(window) {
        return None;
    }
    confirm(id)
}

/// Whether a window is there to play what is said aloud.
pub fn has_player() -> bool {
    player().is_some()
}

/// A window playing aloud while the guard lives, for tests.
#[cfg(test)]
pub fn player_for_test() -> impl Drop {
    Player::join(None)
}

fn is_aloud(project: &str) -> bool {
    aloud_set().lock().unwrap_or_else(|p| p.into_inner()).contains(project)
}

/// One block being voiced: its pieces in order, a restart when a defective take is said again, its end.
pub struct Phrase {
    pub(crate) conversion: Option<crate::engines::profiles::slots::ConversionStream>,
    project: String,
    block: String,
    started: Instant,
    stream: Mutex<Stream>,
    /// The voice it is said in (`voiced`), its gain in the window in dB, and what the engine gave of it so far, at its
    /// rate: measured when it ends, for the voice's next phrases.
    voice: Mutex<Option<(PathBuf, String)>>,
    gain_db: Mutex<f64>,
}

// A written pause advances the player but not the loudness meter. PauseGate can do the reverse.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub(crate) struct Mark {
    pub(crate) from: usize,
    heard: usize,
    first_ms: Option<u64>,
    heard_ms: Option<u64>,
}

#[derive(Default)]
struct Stream {
    components: Option<Arc<JobSnapshot>>,
    attempt: u64,
    playback: Option<Arc<Mutex<Playback>>>,
    ended: bool,
    from: usize,
    first_ms: Option<u64>,
    heard_ms: Option<u64>,
    gate: crate::audio::trim::PauseGate,
    heard: Vec<f32>,
    rate: u32,
}

fn next_attempt() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NativeBlock {
    pub reply: acpp_server::DuplexReply,
    pub attempt: u64,
}

impl NativeBlock {
    pub(super) fn start(reply: acpp_server::DuplexReply) -> Self {
        Self { reply, attempt: next_attempt() }
    }
}

#[derive(Debug)]
pub(crate) enum NativeOutput {
    Start,
    Text(String),
    Pcm48 { from: u64, samples: Vec<i16> },
    Cut { played: u64 },
    End { frames: u64 },
    ToolCall { call_id: String, name: String, arguments: String },
}

impl super::duplex::Native {
    pub(crate) fn check_guard(models: &Path) -> Result<(), String> {
        super::floor::allow_native(models)
    }

    pub(crate) fn window_subscription() -> broadcast::Receiver<Value> {
        channel().subscribe()
    }
}

#[derive(Default)]
pub(super) struct NativeQueue(std::collections::VecDeque<(NativeBlock, NativeOutput)>);

impl NativeQueue {
    pub(super) fn push(&mut self, block: &NativeBlock, output: NativeOutput) -> Result<(), String> {
        if self.0.len() >= 256 { return Err("playback_backpressure".into()); }
        self.0.push_back((block.clone(), output));
        Ok(())
    }

    pub(super) fn pop(&mut self) -> Option<(NativeBlock, NativeOutput)> {
        self.0.pop_front()
    }

    pub(super) fn cut(&mut self, block: &NativeBlock, played: u64) -> Result<(), String> {
        self.0.retain(|(id, _)| id != block);
        self.push(block, NativeOutput::Cut { played })
    }
}

impl Drop for Phrase {
    fn drop(&mut self) {
        self.end(false);
    }
}

impl Phrase {
    pub(crate) fn converted(project: &str, block: &str,
        conversion: crate::engines::profiles::slots::ConversionStream) -> Self {
        let mut phrase = Self::begin(project, block);
        phrase.conversion = Some(conversion);
        phrase
    }

    pub(crate) fn holds_devices(root: &Path, models: &Path) -> bool {
        ALOUD_COMPONENTS.lock().unwrap_or_else(|p| p.into_inner()).iter()
            .filter_map(std::sync::Weak::upgrade).any(|snapshot| snapshot.belongs_to(root, models))
    }

    pub fn begin(project: &str, block: &str) -> Self {
        let attempt = next_attempt();
        let components = crate::jobs::current_components().map(Arc::new);
        if let Some(snapshot) = components.as_ref().filter(|_| is_aloud(project)) {
            let mut active = ALOUD_COMPONENTS.lock().unwrap_or_else(|p| p.into_inner());
            active.retain(|entry| entry.strong_count() != 0);
            active.push(Arc::downgrade(snapshot));
        }
        let phrase = Self {
            conversion: None,
            project: project.into(),
            block: block.into(),
            started: Instant::now(),
            stream: Mutex::new(Stream { attempt, components, ..Default::default() }),
            voice: Mutex::new(None),
            gain_db: Mutex::new(0.0),
        };
        phrase.send("start", attempt, json!({}));
        phrase
    }

    /// The phrase is said in `voice` (an engine and a voice of it): it plays in the window as loud as the voice's
    /// phrases measured before it ask for (`stream_gain_db`), or as `usual` (the voice's takes' loudness, LUFS) says
    /// when none was; its own loudness and peak are kept for the next ones, beside the studio's `workspace`.
    pub fn voiced(&self, workspace: &Path, voice: &str, usual: Option<f64>) {
        if let Some(track) = archive::live_block(workspace, &self.project, &self.block) {
            let mut stream = self.stream();
            let current = player();
            track.lock().unwrap_or_else(|p| p.into_inner()).begin(stream.attempt, current);
            stream.playback = Some(track);
        }
        let level = voice_levels(workspace).get(voice).copied().or(usual.map(|lufs| VoiceLevel { lufs, peak_db: None }));
        *self.gain_db.lock().unwrap_or_else(|p| p.into_inner()) = level.map_or(0.0, stream_gain_db);
        *self.voice.lock().unwrap_or_else(|p| p.into_inner()) = Some((workspace.to_path_buf(), voice.to_string()));
    }

    fn send(&self, kind: &str, attempt: u64, extra: Value) -> Option<u64> {
        let tx = channel();
        if tx.receiver_count() == 0 {
            return None;
        }
        let aloud = is_aloud(&self.project);
        let current = player();
        let mut ev = json!({ "kind": kind, "project": self.project, "block": self.block, "aloud": aloud, "attempt": attempt });
        if aloud {
            ev["player"] = json!(current);
        }
        if let (Some(ev), Value::Object(extra)) = (ev.as_object_mut(), extra) {
            ev.extend(extra);
        }
        tx.send(ev).ok()?;
        current
    }

    fn stream(&self) -> std::sync::MutexGuard<'_, Stream> {
        self.stream.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub(crate) fn mark(&self) -> Mark {
        let stream = self.stream();
        Mark {
            from: stream.from, heard: stream.heard.len(),
            first_ms: stream.first_ms, heard_ms: stream.heard_ms,
        }
    }

    pub(crate) fn rewind(&self, mark: Mark) {
        let mut stream = self.stream();
        if stream.ended || self.is_aloud() {
            return;
        }
        let previous = stream.attempt;
        stream.attempt = next_attempt();
        if let Some(track) = &stream.playback {
            track.lock().unwrap_or_else(|p| p.into_inner()).rewind(previous, stream.attempt, mark.from);
        }
        stream.from = mark.from;
        stream.heard.truncate(mark.heard);
        stream.first_ms = mark.first_ms;
        stream.heard_ms = mark.heard_ms;
        self.send("rewind", stream.attempt, json!({ "from": mark.from }));
    }

    /// Mono samples at `sr`, as the engine decoded them.
    pub fn chunk(&self, samples: &[f32], sr: u32) {
        let mut stream = self.stream();
        if stream.ended || samples.is_empty() {
            return;
        }
        if stream.first_ms.is_none() {
            stream.first_ms = Some(self.started.elapsed().as_millis() as u64);
            stream.heard_ms = crate::app::since_arrival(&self.block);
        }
        if stream.rate == sr || stream.heard.is_empty() {
            stream.rate = sr;
            stream.heard.extend_from_slice(samples);
        }
        // a phrase said aloud is heard without the long pauses an engine leaves inside it, as an export is
        if self.is_aloud() {
            let kept = stream.gate.pass(samples, sr);
            self.play(&mut stream, &kept, sr);
        } else {
            self.play(&mut stream, samples, sr);
        }
    }

    fn play(&self, stream: &mut Stream, samples: &[f32], sr: u32) {
        if stream.ended || samples.is_empty() {
            return;
        }
        let from = stream.from;
        stream.from = from.checked_add(samples.len()).expect("Live sample position overflow");
        if channel().receiver_count() == 0 {
            return;
        }
        let gain_db = *self.gain_db.lock().unwrap_or_else(|p| p.into_inner());
        if self.is_aloud() && player().is_some() {
            aired(&self.project, &self.block, samples.len() as f64 / sr.max(1) as f64, rms(samples) * 10f32.powf(gain_db as f32 / 20.0));
        }
        let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let sent = self.send("chunk", stream.attempt, json!({ "from": from, "sr": sr, "data": base64::engine::general_purpose::STANDARD.encode(bytes), "gain_db": gain_db }));
        if let (Some(track), Some(player)) = (&stream.playback, sent) {
            track.lock().unwrap_or_else(|p| p.into_inner()).issued(stream.attempt, player, from, samples);
        }
    }

    /// Silence the block's text asks for between its pieces; it is not the block's first sound.
    pub fn pause(&self, ms: u32, sr: u32) {
        if ms > 0 {
            self.play(&mut self.stream(), &vec![0.0; (sr as u64 * ms as u64 / 1000) as usize], sr);
        }
    }

    /// The take was defective and is said again: what was played of it is dropped.
    pub fn restart(&self) {
        let mut stream = self.stream();
        if !stream.ended {
            let playback = stream.playback.take();
            let components = stream.components.take();
            *stream = Stream { attempt: next_attempt(), playback, components, ..Default::default() };
            if let Some(track) = &stream.playback {
                let current = player();
                track.lock().unwrap_or_else(|p| p.into_inner()).begin(stream.attempt, current);
            }
            self.send("restart", stream.attempt, json!({}));
        }
    }

    /// Whether the phrase is heard aloud as it comes (an agent speaking), not only in a project's player.
    pub fn is_aloud(&self) -> bool {
        is_aloud(&self.project)
    }

    /// Milliseconds from the start of the block to its first sound.
    pub fn first_ms(&self) -> Option<u64> {
        self.stream().first_ms
    }

    /// A phrase said aloud: milliseconds from its text arriving to its first sound.
    pub fn heard_ms(&self) -> Option<u64> {
        self.stream().heard_ms
    }

    /// The block's id.
    pub fn block(&self) -> &str {
        &self.block
    }

    pub fn end(&self, ok: bool) {
        if let Some(conversion) = &self.conversion { conversion.cancel(); }
        let mut stream = self.stream();
        if stream.ended {
            return;
        }
        stream.ended = true;
        let _components = stream.components.take();
        if let Some(track) = &stream.playback {
            track.lock().unwrap_or_else(|p| p.into_inner()).finish(stream.attempt, stream.from, ok);
        }
        let heard = std::mem::take(&mut stream.heard);
        let (attempt, first_ms, rate) = (stream.attempt, stream.first_ms, stream.rate);
        drop(stream);
        if ok {
            let voice = self.voice.lock().unwrap_or_else(|p| p.into_inner()).clone();
            if let (Some((workspace, voice)), Some(lufs)) = (voice, crate::audio::loudness::integrated_lufs(&heard, rate.max(1))) {
                let peak = heard.iter().fold(0.0f32, |m, v| m.max(v.abs()));
                let peak_db = (peak > 0.0).then(|| 20.0 * (peak as f64).log10());
                keep_voice_level(&workspace, &voice, VoiceLevel { lufs, peak_db });
            }
        }
        self.send("end", attempt, json!({ "ok": ok, "first_ms": first_ms }));
    }
}

/// The loudness the window brings a voice's stream up to, LUFS.
pub const STREAM_TARGET_LUFS: f64 = -16.0;
/// The most a voice's stream is raised, dB.
pub const STREAM_GAIN_MAX_DB: f64 = 12.0;

/// The gain in the window of a voice whose phrases measure `level`: up to `STREAM_TARGET_LUFS`, at most
/// `STREAM_GAIN_MAX_DB`, its peaks kept under `STREAM_PEAK_DB`, never down.
pub fn stream_gain_db(level: VoiceLevel) -> f64 {
    let room = level.peak_db.map_or(f64::INFINITY, |p| STREAM_PEAK_DB - p);
    (STREAM_TARGET_LUFS - level.lufs).min(STREAM_GAIN_MAX_DB).min(room).max(0.0)
}

/// The loudest a raised phrase's peak may come, dBFS.
pub const STREAM_PEAK_DB: f64 = -1.0;

const VOICE_LEVELS: &str = ".voice-levels.json";

/// The loudness of the phrases each voice said as they came (an engine and a voice of it), kept in the workspace.
fn voice_levels(workspace: &Path) -> std::collections::HashMap<String, VoiceLevel> {
    let path = workspace.join(VOICE_LEVELS);
    let read = match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice::<std::collections::HashMap<String, StoredLevel>>(&bytes).map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Default::default()),
        Err(e) => Err(e.to_string()),
    };
    match read {
        Ok(levels) => levels.into_iter().map(|(voice, level)| (voice, level.into())).collect(),
        Err(e) => {
            tracing::error!("[ERROR] {}: {e}", path.display());
            Default::default()
        }
    }
}

/// A voice's phrases measured: their loudness, LUFS, and their sample peak, dBFS (None: not measured).
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct VoiceLevel {
    pub lufs: f64,
    pub peak_db: Option<f64>,
}

/// A level as kept: an earlier version kept the loudness alone.
#[derive(serde::Deserialize)]
#[serde(untagged)]
enum StoredLevel {
    Level(VoiceLevel),
    Lufs(f64),
}

impl From<StoredLevel> for VoiceLevel {
    fn from(s: StoredLevel) -> Self {
        match s {
            StoredLevel::Level(l) => l,
            StoredLevel::Lufs(lufs) => VoiceLevel { lufs, peak_db: None },
        }
    }
}

/// A phrase of `voice` measured `now`: the voice's level follows it halfway, so one odd phrase does not swing it.
fn keep_voice_level(workspace: &Path, voice: &str, now: VoiceLevel) {
    static WRITE: Mutex<()> = Mutex::new(());
    let _one = WRITE.lock().unwrap_or_else(|p| p.into_inner());
    let mut levels = voice_levels(workspace);
    let level = match levels.get(voice) {
        Some(was) => VoiceLevel {
            lufs: (was.lufs + now.lufs) / 2.0,
            peak_db: match (was.peak_db, now.peak_db) {
                (Some(a), Some(b)) => Some((a + b) / 2.0),
                (a, b) => b.or(a),
            },
        },
        None => now,
    };
    levels.insert(voice.to_string(), level);
    let path = workspace.join(VOICE_LEVELS);
    if let Err(e) = serde_json::to_vec(&levels).map_err(|e| e.to_string()).and_then(|b| crate::platform::fs::write_atomic(&path, &b)) {
        tracing::error!("[ERROR] the loudness of voice {voice} is not kept in {}: {e}", path.display());
    }
}

/// GET /speech/live[?aloud=1] — every block voiced from now on, while it is voiced; a window that plays what is said
/// aloud asks with `aloud=1`, learns its number from the first event and plays an aloud phrase only when it is that
/// phrase's `player`. To confirm playback it also gives its x-speech-window ID as `window`.
pub async fn events(axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>) -> Response {
    let mut rx = channel().subscribe();
    let player = (q.get("aloud").map(String::as_str) == Some("1")).then(|| Player::join(q.get("window").cloned()));
    let stream = async_stream::stream! {
        let player = player;
        if let Some(p) = &player {
            yield Ok::<_, Infallible>(Event::default().data(json!({ "kind": "hello", "id": p.0 }).to_string()));
        }
        loop {
            match rx.recv().await {
                Ok(ev) => yield Ok::<_, Infallible>(Event::default().data(ev.to_string())),
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    yield Ok(Event::default().data(json!({ "kind": "lagged", "missed": n }).to_string()));
                }
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    };
    Sse::new(stream).keep_alive(KeepAlive::default()).into_response()
}

/// The window's one queue of sound and its windows are shared: the tests that queue sound into it, open windows or
/// read whether the studio speaks take turns.
#[cfg(test)]
pub static AIR_TEST: Mutex<()> = Mutex::new(());

/// Waits until the window's queue of sound has played out.
#[cfg(test)]
pub fn quiet_window() {
    while airing_until().is_some() {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_open_window_plays_what_is_said_aloud() {
        let _air = AIR_TEST.lock().unwrap_or_else(|p| p.into_inner());
        let first = Player::join(None);
        let second = Player::join(None);
        assert_eq!(player(), Some(first.0));
        drop(first);
        assert_eq!(player(), Some(second.0), "the next window plays once the first closes");
    }

    #[tokio::test]
    async fn playback_tracks_emitted_samples_through_pauses_rewind_restart_and_resume() {
        use crate::speech::say;
        use archive::tests::{forget_playback, lease_request_at, start, state, text};
        let _slot = crate::listening::recognition::TEST_SLOT.lock().unwrap_or_else(|p| p.into_inner());
        let _air = AIR_TEST.lock().unwrap_or_else(|p| p.into_inner());
        let root = tempfile::tempdir().unwrap();
        let st = crate::AppState::new(root.path());
        let mut rx = channel().subscribe();
        let _player = Player::join(Some("main".into()));
        let pid = start(&st).await;
        let words = "Записано сто двадцать три.";
        let batch = text(&st, &pid, &format!("{words} "), false).await;
        let id = batch["blocks"][0].as_str().unwrap();
        let lease = |body| lease_request_at(&st, &pid, "main", body);
        let key = lease(json!({"op":"acquire","kind":"player"})).await.1["lease"].as_str().unwrap().to_owned();
        let report = |attempt: u64, from: usize, to: usize, end: &str| lease(json!({
            "op":"played", "lease":key, "block":id, "attempt":attempt, "from":from, "to":to, "end":end,
        }));
        let phrase = Phrase::begin(&pid, id);
        phrase.voiced(&st.workspace, "test", None);
        let first = phrase.stream().attempt;
        let stopped = report(first, 0, 0, "interrupted").await;
        assert_eq!(stopped.1["played"], json!({"attempt":first,"frames":0,"status":"interrupted","prefix":""}));
        assert!(report(first, 0, 1, "progress").await.0.is_client_error());
        phrase.chunk(&[0.1; 2], 24_000);
        phrase.pause(10, 24_000);
        let mark = phrase.mark();
        assert_eq!(mark.from, 242);
        phrase.chunk(&[0.2; 8], 24_000);
        assert_eq!(report(first, 0, 250, "progress").await.1["played"]["frames"], 250);
        assert!(report(first, 250, 250, "finished").await.0.is_client_error());
        phrase.rewind(mark);
        let retry = phrase.stream().attempt;
        assert!(retry > first);
        assert_eq!(state(&st, &pid).await["phrases"][0]["played"],
            json!({"attempt":retry,"frames":242,"status":"partial","prefix":""}));
        assert!(report(first, 0, 250, "progress").await.0.is_client_error());
        assert!(report(retry, 242, 250, "progress").await.0.is_client_error());
        phrase.chunk(&[0.4; 3], 24_000);
        assert_eq!(report(retry, 242, 245, "progress").await.1["played"]["frames"], 245);
        phrase.restart();
        let restart = phrase.stream().attempt;
        assert!(restart > retry);
        assert!(report(retry, 242, 245, "progress").await.0.is_client_error());
        phrase.chunk(&[0.0; 5], 24_000);
        phrase.end(true);
        assert!(report(restart, 0, 5, "finished").await.0.is_client_error());
        assert_eq!(state(&st, &pid).await["phrases"][0]["played"],
            json!({"attempt":restart,"frames":0,"status":"unknown","prefix":""}));

        let late = Phrase::begin(&pid, id);
        late.voiced(&st.workspace, "test", None);
        late.chunk(&[0.2; 7], 24_000);
        late.end(true);
        let suffix = late.stream().attempt;
        assert_eq!(report(suffix, 3, 7, "finished").await.1["played"],
            json!({"attempt":suffix,"frames":0,"status":"partial","prefix":""}));
        let _aloud = aloud(&pid).unwrap();
        let spoken = Phrase::begin(&pid, id);
        spoken.voiced(&st.workspace, "test", None);
        let current = spoken.stream().attempt;
        spoken.chunk(&[0.3; 5], 24_000);
        spoken.chunk(&[0.0; 48_000], 24_000);
        spoken.chunk(&[0.4; 5], 24_000);
        spoken.end(true);
        let mut frames = 0;
        for event in std::iter::from_fn(|| rx.try_recv().ok()).filter(|ev| ev["attempt"] == current && ev["kind"] == "chunk") {
            assert_eq!(event["from"], frames);
            frames += base64::engine::general_purpose::STANDARD.decode(event["data"].as_str().unwrap()).unwrap().len() / 4;
        }
        assert!(frames > 10 && frames < 48_010);
        assert!(report(current, 0, 48_010, "finished").await.0.is_client_error());
        let mid = report(current, 0, 5, "interrupted").await;
        assert_eq!(mid.1["played"], json!({"attempt":current,"frames":5,"status":"interrupted","prefix":""}));
        assert!(!say::takes_the_floor("Кхм."));
        assert!(!say::takes_the_floor(""));
        assert!(report(current, 6, frames, "finished").await.0.is_client_error());
        let resumed = report(current, 5, frames, "progress").await;
        assert_eq!(resumed.1["played"]["status"], "partial");
        let done = report(current, frames, frames, "finished").await;
        assert_eq!(done.1["played"], json!({"attempt":current,"frames":frames,"status":"complete","prefix":words}));
        assert_eq!(report(current, frames, frames, "finished").await, done);
        let result = state(&st, &pid).await;
        assert_eq!(result["phrases"][0]["played"], done.1["played"]);
        assert_eq!(result["phrases"][0]["state"], "said");
        assert_eq!(result["phrases"].as_array().unwrap().len(), 1);
        crate::speech::edit(&st.workspace, &pid, |project| {
            project.block_mut(id).unwrap().text = "Посторонняя фраза.".into();
        }).unwrap();
        assert!(report(current, frames, frames, "finished").await.0.is_client_error());
        assert!(state(&st, &pid).await["phrases"][0].get("played").is_none());
        silence(&pid);
        assert!(lease(json!({"op":"release","lease":key})).await.0.is_success());
        text(&st, &pid, "", true).await;
        forget_playback(&st, &pid);
    }

    /// Sound the window dropped on a stop is not heard back: the half-duplex does not hold the microphone for it.
    #[test]
    fn a_dropped_queue_is_not_heard_back() {
        let _air = AIR_TEST.lock().unwrap_or_else(|p| p.into_inner());
        quiet_window();
        let p = "p-dropped";
        aired(p, "dr-1", 5.0, 0.2);
        let later = Instant::now() + std::time::Duration::from_secs(2);
        assert!(playback_level(later, later + std::time::Duration::from_millis(100), std::time::Duration::ZERO).is_some());
        silence(p);
        assert_eq!(playback_level(later, later + std::time::Duration::from_millis(100), std::time::Duration::ZERO), None);
    }

    /// A phrase not ready when the one before it ended is told by the silence heard
    /// before it; a phrase ready in time, the session's first and one whose own text came late wait nothing of the queue.
    #[test]
    fn the_silence_before_a_phrase_that_was_not_ready_is_measured() {
        let _air = AIR_TEST.lock().unwrap_or_else(|p| p.into_inner());
        quiet_window();
        let p = "p-queue-wait";
        crate::app::arrived("qw-1");
        aired(p, "qw-1", 0.05, 0.1);
        assert_eq!(queue_wait_ms("qw-1"), None, "the session's first phrase");
        crate::app::arrived("qw-2");
        aired(p, "qw-2", 0.05, 0.1);
        assert_eq!(queue_wait_ms("qw-2"), Some(0), "queued behind the first while it still played");
        crate::app::arrived("qw-3");
        std::thread::sleep(std::time::Duration::from_millis(250));
        aired(p, "qw-3", 0.05, 0.1);
        let wait = queue_wait_ms("qw-3").unwrap();
        // A busy host can oversleep. Compare with the actual gap between
        // scheduled phrases, not a wall-clock upper bound for thread::sleep.
        let blocks = aired_blocks();
        let second = blocks.iter().find(|a| a.block == "qw-2").unwrap();
        let third = blocks.iter().find(|a| a.block == "qw-3").unwrap();
        let gap = third.from.duration_since(second.to).as_millis() as u64;
        assert!(wait >= 120 && wait.abs_diff(gap) <= 1, "wait={wait}, scheduled gap={gap}");
        std::thread::sleep(std::time::Duration::from_millis(200));
        crate::app::arrived("qw-4");
        aired(p, "qw-4", 0.05, 0.1);
        assert!(queue_wait_ms("qw-4").unwrap() < 50, "its text came late, not the engine: {:?}", queue_wait_ms("qw-4"));
    }

    #[test]
    fn the_studio_s_sound_is_loud_while_it_plays_and_a_moment_after() {
        // Other streams can leave a louder echo in the global queue after quiet_window().
        let mut air = Airing::default();
        let now = Instant::now();
        let ms = std::time::Duration::from_millis;
        aired_at(&mut air, now, "p-level", "lv-1", 0.3, 0.2);
        let level = |a, b| playback_level_in(&air, now + ms(a), now + ms(b), ms(200), 1.0);
        assert_eq!(level(0, 100), Some(0.2));
        assert_eq!(level(450, 480), Some(0.2), "within the tail");
        assert_eq!(level(500, 500), Some(0.2), "last instant of the tail");
        assert_eq!(level(501, 502), None);
        assert_eq!(level(700, 800), None, "after the tail");
        aired_at(&mut air, now + ms(300), "another", "lv-2", 0.4, 0.4);
        assert_eq!(playback_level_in(&air, now + ms(450), now + ms(480), ms(200), 0.5), Some(0.2));
        assert!((rms(&[0.5, -0.5]) - 0.5).abs() < 1e-6);
    }

    #[tokio::test]
    async fn a_listener_gets_the_pieces_in_order_and_the_first_sound() {
        let mut rx = channel().subscribe();
        let phrase = Phrase::begin("p1", "b1");
        phrase.pause(10, 24_000);
        assert_eq!(phrase.first_ms(), None, "a pause is no first sound");
        phrase.chunk(&[0.5, -0.5], 24_000);
        phrase.restart();
        assert_eq!(phrase.first_ms(), None);
        let mut again = channel().subscribe();
        phrase.chunk(&[0.25], 24_000);
        phrase.end(true);
        phrase.chunk(&[0.7], 24_000);
        phrase.pause(2, 24_000);
        phrase.restart();
        phrase.end(false);
        // other tests run at the same time on the same channel: only this phrase's events count
        let kinds: Vec<String> = std::iter::from_fn(|| rx.try_recv().ok())
            .filter(|ev| ev["project"] == "p1")
            .map(|ev| ev["kind"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(kinds, ["start", "chunk", "chunk", "restart", "chunk", "end"]);
        assert!(phrase.first_ms().is_some());
        let ev = std::iter::from_fn(|| again.try_recv().ok()).find(|ev| ev["project"] == "p1").unwrap();
        let bytes = base64::engine::general_purpose::STANDARD.decode(ev["data"].as_str().unwrap()).unwrap();
        assert_eq!(f32::from_le_bytes(bytes[..4].try_into().unwrap()), 0.25);
        assert_eq!(ev["sr"], 24_000);
        assert_eq!(ev["from"], 0);
    }

    #[test]
    fn late_listener_and_retry_share_sample_positions_but_not_the_discarded_suffix() {
        let project = "live-suffix-project";
        let mut rx = channel().subscribe();
        let phrase = Phrase::begin(project, "suffix-block");
        let other = Phrase::begin(project, "suffix-neighbour");
        phrase.chunk(&[0.1, 0.2], 44_100);
        phrase.pause(10, 24_000);
        let mark = phrase.mark();
        assert_eq!((mark.from, mark.heard), (242, 2));
        let mut late = channel().subscribe();
        phrase.chunk(&[0.5; 7], 44_100);
        other.chunk(&[0.3; 3], 24_000);
        phrase.rewind(mark);
        assert_eq!(phrase.mark(), mark);
        phrase.chunk(&[-0.4], 44_100);
        assert_eq!(phrase.stream().heard, [0.1, 0.2, -0.4]);
        other.chunk(&[0.4], 24_000);
        other.end(true);
        phrase.restart();
        assert_eq!(phrase.mark(), Mark::default());
        phrase.chunk(&[0.8], 44_100);
        phrase.end(true);
        phrase.rewind(mark);
        let next = Phrase::begin(project, "suffix-block");
        next.chunk(&[0.6], 44_100);
        next.end(false);

        let collect = |rx: &mut broadcast::Receiver<Value>| {
            std::iter::from_fn(|| rx.try_recv().ok()).filter(|e| e["project"] == project).collect::<Vec<_>>()
        };
        let events = collect(&mut rx);
        let late = collect(&mut late);
        assert_eq!(late, events[4..]);
        assert_eq!(late[0]["from"], 242);
        let neighbour: Vec<_> = events.iter().filter(|e| e["block"] == "suffix-neighbour").collect();
        assert_eq!(neighbour.len(), 4);
        assert!(neighbour.iter().all(|e| e["attempt"] == neighbour[0]["attempt"]));
        assert_eq!(neighbour[2]["from"], 3);
        let mut generation = 0;
        let mut position = 0;
        let mut kinds = Vec::new();
        for event in events.iter().filter(|e| e["block"] == "suffix-block") {
            let attempt = event["attempt"].as_u64().unwrap();
            let kind = event["kind"].as_str().unwrap();
            kinds.push(kind);
            if matches!(kind, "start" | "restart" | "rewind") {
                assert!(attempt > generation);
                generation = attempt;
                position = if kind == "rewind" {
                    assert_eq!(event["from"], 242);
                    242
                } else { 0 };
            }
            assert_eq!(attempt, generation);
            if kind == "chunk" {
                assert_eq!(event["from"], position);
                position += base64::engine::general_purpose::STANDARD.decode(event["data"].as_str().unwrap()).unwrap().len() / 4;
            }
        }
        assert_eq!(kinds, ["start", "chunk", "chunk", "chunk", "rewind", "chunk", "restart", "chunk", "end", "start", "chunk", "end"]);
        assert_eq!(events.last().unwrap()["ok"], false);
    }

    /// A quiet voice's phrases measured −28 LUFS: its next phrase plays in the window 12 dB up; a loud one's (−13) as it
    /// is; a voice heard for the first time goes by its takes' loudness, or as it is without one.
    #[tokio::test]
    async fn a_quiet_voice_plays_up_to_the_stream_s_level_from_its_next_phrase() {
        let workspace = tempfile::tempdir().unwrap();
        let tone = |lufs: f64| {
            let x: Vec<f32> = (0..48_000).map(|i| 0.1 * (i as f32 * 2.0 * std::f32::consts::PI * 440.0 / 24_000.0).sin()).collect();
            let at = crate::audio::loudness::integrated_lufs(&x, 24_000).unwrap();
            let g = 10f32.powf(((lufs - at) / 20.0) as f32);
            x.into_iter().map(|v| v * g).collect::<Vec<f32>>()
        };
        let mut rx = channel().subscribe();
        let mut gain_of_next = |voice: &str, usual: Option<f64>| {
            let next = Phrase::begin("p-gain", "b-next");
            next.voiced(workspace.path(), voice, usual);
            next.chunk(&[0.1], 24_000);
            next.end(false);
            loop {
                let ev = rx.try_recv().unwrap();
                if ev["kind"] == "chunk" && ev["block"] == "b-next" {
                    return ev["gain_db"].as_f64().unwrap();
                }
            }
        };
        for (voice, lufs, spike) in [("higgs|quiet", -28.0, false), ("higgs|loud", -13.0, false), ("higgs|spiky", -28.0, true)] {
            let first = Phrase::begin("p-gain", "b-first");
            first.voiced(workspace.path(), voice, None);
            let mut x = tone(lufs);
            if spike {
                x[1_000] = 0.5;
            }
            first.chunk(&x, 24_000);
            first.end(true);
        }
        assert!((gain_of_next("higgs|quiet", None) - 12.0).abs() < 0.1);
        let spiky = gain_of_next("higgs|spiky", None);
        assert!((spiky - 5.02).abs() < 0.01, "a peak at -6.02 dBFS leaves 5.02 dB under -1 dBFS: {spiky}");
        assert_eq!(gain_of_next("higgs|loud", None), 0.0);
        assert!((gain_of_next("higgs|new", Some(-22.0)) - 6.0).abs() < 1e-9, "by its takes' loudness");
        assert_eq!(gain_of_next("higgs|unknown", None), 0.0);
    }
}
