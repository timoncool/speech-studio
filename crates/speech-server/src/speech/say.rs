//! Speech said aloud as it is written: an agent sends its text piece by piece while it writes it, each finished phrase
//! becomes a block of the session's project and is voiced at once (`aloud`), the window playing the sound as it comes.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Instant;

use axum::extract::{Path as AxPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};

use crate::app::refuse;
use crate::speech::project as sp;
use crate::voice_gate::Interim;
use crate::{AppState, jobs};
use super::SpeechPaths;

pub(super) mod archive;
mod manner;
pub(super) mod played;
mod reading;

#[cfg(not(test))]
use super::{jobs::warm, synthesis::enqueue};
#[cfg(test)]
use archive::tests::{warm, enqueue};

/// A phrase longer than this is said up to its last comma rather than waiting for its full stop.
const LONG_PHRASE: usize = 300;

struct Session {
    activity: Arc<archive::Activity>,
    reading: reading::Reading,
    buf: String,
    direction: String,
    /// Grows with every piece of text, so a later flush can tell no text came since.
    pieces: u64,
    /// The agent named no engine and no voice: each phrase takes the voice the person has chosen in Live by then.
    follows: bool,
    local_reading: Option<Value>,
}

/// A text stopped at the end of a phrase this long is taken as finished: an agent's last sentence has nothing after it.
const SETTLE_MS: u64 = 600;

/// The blocks a person's speaking cut off before they were said, and when.
static INTERRUPTED: LazyLock<Mutex<HashMap<String, std::time::Instant>>> = LazyLock::new(Default::default);

/// How long an interrupted block is still told as interrupted rather than waiting.
const INTERRUPTED_SECS: u64 = 3600;

static SESSIONS: LazyLock<Mutex<HashMap<String, Session>>> = LazyLock::new(Default::default);

/// What the studio said aloud lately: when, in which session, as which block and its text. A microphone hearing it back
/// is the studio's own voice, not a person, and a window may still be playing it after its session has ended.
static SAID: LazyLock<Mutex<Vec<(std::time::Instant, String, String, String)>>> = LazyLock::new(Default::default);

/// How long after its text came a session's phrase may still be playing in a window.
const ECHO_SECS: u64 = 30;

/// How long the text of a phrase said aloud is kept to tell its echo: a queue may sound it well after it came.
const SAID_KEEP_SECS: u64 = 120;

/// How far around the time the studio's phrase sounded a line heard may be its echo: the room sends it back a moment
/// late, and the recording's clock and the sound's agree only as closely as the window got the pieces.
const ECHO_SLACK: std::time::Duration = std::time::Duration::from_millis(1500);

/// Whether `heard`, said from `from` to `to`, is the studio's own speech coming back: it was heard while a phrase of the
/// studio sounded, and most of its words are that phrase's, in its order. A person repeating the studio's words after
/// it has finished is not its echo.
pub fn is_echo(heard: &str, from: std::time::Instant, to: std::time::Instant) -> bool {
    let words = crate::audio::qc::normalize(heard);
    if words.is_empty() {
        return false;
    }
    let texts: HashMap<String, String> = SAID.lock().unwrap_or_else(|p| p.into_inner()).iter().map(|(_, _, block, text)| (block.clone(), text.clone())).collect();
    let spoken: Vec<String> = super::live::aired_blocks()
        .into_iter()
        .filter(|a| a.from <= to + ECHO_SLACK && a.to + ECHO_SLACK >= from)
        .filter_map(|a| texts.get(&a.block).map(|t| crate::audio::qc::normalize(t)))
        .flatten()
        .collect();
    in_order(&words, &spoken) * 3 >= words.len() * 2
}

/// How many of `a`'s words `b` has in the same order (the longest common subsequence).
fn in_order(a: &[String], b: &[String]) -> usize {
    let mut row = vec![0usize; b.len() + 1];
    for x in a {
        let mut diagonal = 0;
        for (j, y) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = if x == y { diagonal + 1 } else { above.max(row[j]) };
            diagonal = above;
        }
    }
    row[b.len()]
}

/// Words a listener says without taking the floor (backchannels): heard alone, they do not stop the studio's speech.
const BACKCHANNEL: &[&str] = &[
    "угу", "ага", "ага-ага", "да", "ну", "мм", "ммм", "хм", "ок", "окей", "так", "mm", "mmm", "mhm", "hmm", "uh", "um", "huh", "uh-huh",
    "yeah", "yes", "ok", "okay", "right", "good", "ха", "хах", "хаха", "хе", "хи", "кхм", "кхе", "кх", "ha", "haha", "he", "hehe",
    "ahem",
];

/// Whether what the person is saying over the studio is a turn of their own, as voice agents tell it apart (Pipecat's
/// `min_words`, LiveKit's `min_words`): two words at least, and not only backchannels. A cough, a laugh or the studio's
/// own non-speech sounds come out of recognition as a word or none and do not cut its speech off.
pub fn takes_the_floor(heard: &str) -> bool {
    let words = crate::audio::qc::normalize(heard);
    words.len() >= 2 && !words.iter().all(|w| BACKCHANNEL.contains(&w.as_str()))
}

/// A person started talking: every session stops speaking, as people stop when interrupted, the ended ones whose
/// sound may still play included. Answers whether there was a session to stop.
pub fn interrupt(workspace: &std::path::Path, queue: &jobs::JobQueue) -> bool {
    // the open sessions, and the ended ones whose last phrases a window may still be playing
    let mut open: Vec<String> = sessions().iter_mut().map(|(sid, session)| {
        if session.reading.interrupt() {
            session.buf.clear();
            session.pieces += 1;
        }
        sid.clone()
    }).collect();
    {
        let said = SAID.lock().unwrap_or_else(|p| p.into_inner());
        for (_, sid, _, _) in said.iter().filter(|(at, _, _, _)| at.elapsed().as_secs() < ECHO_SECS) {
            if !open.contains(sid) {
                open.push(sid.clone());
            }
        }
    }
    let speaking = !open.is_empty();
    for sid in open.iter() {
        mark_cut_off(workspace, sid);
        crate::speech::jobs::unqueue(sid, None);
        crate::speech::live::silence(sid);
    }
    let jobs = queue.clone();
    tokio::spawn(async move {
        for sid in open {
            if let Some((job, crate::jobs::JobKind::Synth)) = jobs.active_for(&sid).await {
                let _ = jobs.cancel(&job).await;
            }
        }
    });
    speaking
}

/// The phrases of session `sid` cut off now: those not voiced yet and the one whose sound is still playing.
fn mark_cut_off(workspace: &std::path::Path, sid: &str) {
    let now = std::time::Instant::now();
    let sounding: std::collections::HashSet<String> = super::live::aired_blocks().into_iter().filter(|a| a.project == sid && a.to > now).map(|a| a.block).collect();
    let mut cut = INTERRUPTED.lock().unwrap_or_else(|p| p.into_inner());
    cut.retain(|_, at| at.elapsed().as_secs() < INTERRUPTED_SECS);
    match crate::speech::load(workspace, sid) {
        Ok(project) => cut.extend(project.blocks().filter(|b| (b.takes.is_empty() && b.error.is_none()) || sounding.contains(&b.id)).map(|b| (b.id.clone(), now))),
        Err(e) => tracing::warn!("say: the phrases cut off in {sid} are not marked: {e}"),
    }
}

/// Whether the studio is saying something aloud now or has phrases on their way to be said: said lately, not played
/// yet, not cut off, and still to sound — voiced and a window there to play it, or being voiced (no take and no error
/// yet, its session open or its voicing under way). A phrase that failed has nothing to sound.
fn speaking(workspace: &std::path::Path) -> bool {
    if super::live::airing_until().is_some() {
        return true;
    }
    if !super::live::has_player() {
        return false;
    }
    let aired: std::collections::HashSet<String> = super::live::aired_blocks().into_iter().map(|a| a.block).collect();
    let on_way: Vec<(String, String)> = {
        let cut = INTERRUPTED.lock().unwrap_or_else(|p| p.into_inner());
        SAID.lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .filter(|(at, _, block, _)| at.elapsed().as_secs() < ECHO_SECS && !aired.contains(block) && !cut.contains_key(block))
            .map(|(_, sid, block, _)| (sid.clone(), block.clone()))
            .collect()
    };
    let mut projects: HashMap<String, Option<sp::SpeechProject>> = HashMap::new();
    on_way.iter().any(|(sid, block)| {
        let project = projects.entry(sid.clone()).or_insert_with(|| crate::speech::load(workspace, sid).ok());
        project.as_ref().and_then(|p| p.blocks().find(|b| &b.id == block)).is_some_and(|b| {
            b.error.is_none() && (!b.takes.is_empty() || sessions().contains_key(sid) || crate::speech::jobs::voicing(sid))
        })
    })
}

/// Whether `sid` is a session said aloud, open or lately ended.
pub(super) fn is_session(sid: &str) -> bool {
    sessions().contains_key(sid) || SAID.lock().unwrap_or_else(|p| p.into_inner()).iter().any(|(_, s, _, _)| s == sid)
}

fn sessions() -> std::sync::MutexGuard<'static, HashMap<String, Session>> {
    SESSIONS.lock().unwrap_or_else(|p| p.into_inner())
}

/// The phrases of `buf` that are finished, taken out of it: up to a full stop, a question or an exclamation mark, an
/// ellipsis or a line break followed by more, a long phrase up to its last comma, and with `end` whatever is left.
pub fn cut(buf: &mut String, end: bool) -> Vec<String> {
    let mut out = Vec::new();
    loop {
        let chars: Vec<(usize, char)> = buf.char_indices().collect();
        let mut at = None;
        for (i, &(pos, c)) in chars.iter().enumerate() {
            let next = chars.get(i + 1).map(|&(_, n)| n);
            let stop = matches!(c, '。' | '！' | '？') || (matches!(c, '.' | '!' | '?' | '…') && next.is_some_and(|n| n.is_whitespace() || matches!(n, '"' | '»' | ')' | '”')));
            if c == '\n' || stop {
                let close = chars[i + 1..].iter().take_while(|&&(_, n)| matches!(n, '"' | '»' | ')' | '”')).count();
                at = Some(chars.get(i + 1 + close).map_or(buf.len(), |&(p, _)| p).max(pos + c.len_utf8()));
                break;
            }
        }
        if at.is_none() && buf.chars().count() > LONG_PHRASE {
            at = buf.rfind([',', ';', ':', '，', '；']).map(|p| p + buf[p..].chars().next().map_or(1, char::len_utf8));
        }
        let Some(at) = at else { break };
        let phrase = buf[..at].trim().to_string();
        buf.replace_range(..at, "");
        if !phrase.is_empty() {
            out.push(phrase);
        }
    }
    if end && !buf.trim().is_empty() {
        out.push(buf.trim().to_string());
        buf.clear();
    }
    out
}

/// Whether the text ends where a phrase does: its stop mark, maybe a closing quote, then nothing.
fn ends_a_phrase(buf: &str) -> bool {
    let t = buf.trim_end().trim_end_matches(['"', '»', ')', '”']);
    t.ends_with(['.', '!', '?', '…', '。', '！', '？'])
}

/// The voice the person chose for what agents say aloud (Live's sound window): engine, voice and sampling. An agent's
/// say_start takes each one it does not give itself.
#[derive(serde::Serialize, serde::Deserialize, Default, Clone)]
pub struct TalkVoice {
    #[serde(default)]
    pub engine: String,
    #[serde(default)]
    pub voice: Option<String>,
    #[serde(default)]
    pub params: Option<crate::engines::tts_host::Params>,
    #[serde(default, deserialize_with = "manner::present", skip_serializing_if = "Option::is_none")]
    manner: Option<Option<manner::Selection>>,
    #[serde(default, rename = "mannerScope", skip_serializing_if = "Option::is_none")]
    manner_scope: Option<manner::Scope>,
}

impl TalkVoice {
    fn reading_route(&self) -> Value {
        json!({
            "engine": if self.engine.is_empty() { crate::engines::qwen_tts::ENGINE } else { self.engine.as_str() },
            "default_engine": self.engine.is_empty(),
            "voice": self.voice,
            "model_profile": self.params.as_ref().and_then(|p| p.model_profile.as_ref()),
        })
    }
}

fn talk_voice_path(workspace: &std::path::Path) -> std::path::PathBuf {
    workspace.join(".talk-voice.json")
}

fn talk_voice(workspace: &std::path::Path) -> Result<TalkVoice, String> {
    match std::fs::read(talk_voice_path(workspace)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(TalkVoice::default()),
        Err(e) => Err(e.to_string()),
    }
}

async fn check_profile(paths: &SpeechPaths, engine: &str, profile: &crate::engines::profiles::ProfileSelection)
    -> Result<(), String>
{
    let (root, library) = (paths.repo_root.clone(), paths.models_root.clone());
    let (engine, profile) = (engine.to_owned(), profile.clone());
    tokio::task::spawn_blocking(move || {
        crate::engines::profiles::synthesis::Session::capture(&root, &library, &engine, &profile).map(|_| ())
    }).await.map_err(|e| e.to_string())?
}

/// GET /speech/say/voice — the voice chosen for speaking aloud; empty fields: the studio's default.
pub async fn voice_get(State(st): State<AppState>) -> Response {
    match talk_voice(&st.workspace) {
        Ok(voice) if st.acting.current().m1 && crate::app::current_actor().starts_with("window:") => {
            match tokio::task::spawn_blocking(crate::app::carry(move || manner::read(&st, voice))).await {
                Ok(reply) => reply,
                Err(e) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "unavailable", e.to_string()),
            }
        }
        Ok(voice) => Json(voice).into_response(),
        Err(e) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "bad_params", e),
    }
}

/// POST /speech/say/voice {engine, voice?, params?} — choose the voice agents speak aloud with when they give none.
pub async fn voice_set(State(st): State<AppState>, headers: HeaderMap, Json(chosen): Json<TalkVoice>) -> Response {
    if chosen.manner.is_some() {
        return match tokio::task::spawn_blocking(crate::app::carry(move || manner::select(&st, &headers, chosen))).await {
            Ok(reply) => reply,
            Err(e) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "unavailable", e.to_string()),
        };
    }
    if !chosen.engine.is_empty() && crate::engines::get(&chosen.engine).is_none() {
        return refuse(StatusCode::BAD_REQUEST, "bad_engine", t!("speech-engine-unknown", engine = chosen.engine.clone()));
    }
    if let Some(p) = &chosen.params {
        if let Err(e) = p.checked_for(Some(&chosen.engine)) {
            return refuse(StatusCode::BAD_REQUEST, "bad_params", e);
        }
        if let Some(profile) = &p.model_profile {
            if let Err(e) = check_profile(&crate::speech::api::paths(&st), &chosen.engine, profile).await {
                return refuse(StatusCode::CONFLICT, "model_missing", e);
            }
        }
    }
    if let Err(e) = manner::save_voice(&st, &chosen) {
        return refuse(StatusCode::INTERNAL_SERVER_ERROR, "save_failed", e);
    }
    crate::speech::live::voice_chosen();
    // the voice the person picks in the window is the one heard, whatever voice an agent opened its session with
    if !crate::app::agent::by_agent(&headers) {
        for session in sessions().values_mut().filter(|s| s.local_reading.is_none()) {
            session.follows = true;
        }
    }
    // a conversation going on takes the new voice at its next phrase: the engine loads now, not in that phrase
    if !chosen.engine.is_empty() && sessions().values().any(|s| s.follows) {
        let (paths, engine, voice) = (crate::speech::api::paths(&st), chosen.engine.clone(), chosen.voice.clone());
        let profile = chosen.params.as_ref().and_then(|p| p.model_profile.clone());
        tokio::task::spawn_blocking(move || {
            crate::speech::live::voice_loading(Some(&engine));
            let loaded = match profile {
                Some(profile) => crate::engines::tts_host::warm_profile(&paths, &engine, &profile),
                None => warm(&paths, &engine, voice.as_deref(), "auto").map(|_| ()),
            };
            if let Err(e) = loaded {
                tracing::warn!("say: the new voice's engine was not warmed: {e}");
            }
            crate::speech::live::voice_loading(None);
        });
    }
    Json(chosen).into_response()
}

/// POST /speech/say {voice?, engine?, lang?, direction?, name?, reading?, local_reading?} — a session said aloud as its text comes; refused when no
/// window listens, there being nothing to play it on.
pub async fn start(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let reading = match reading::Reading::new(body.get("reading")) {
        Some(reading) => reading,
        None => return refuse(StatusCode::BAD_REQUEST, "bad_reading", "reading: literal | markdown".to_string()),
    };
    if !crate::speech::live::listening() {
        return refuse(StatusCode::CONFLICT, "no_window", t!("speak-aloud-no-window"));
    }
    let field = |n: &str| body.get(n).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
    let chosen = match talk_voice(&st.workspace) {
        Ok(voice) => voice,
        Err(e) => return refuse(StatusCode::CONFLICT, "bad_params", e),
    };
    let own_engine = field("engine");
    let engine = own_engine.clone().or_else(|| Some(chosen.engine.clone()).filter(|e| !e.is_empty())).unwrap_or_else(|| crate::engines::qwen_tts::ENGINE.to_string());
    let Some(manifest) = crate::engines::get(&engine) else {
        return refuse(StatusCode::BAD_REQUEST, "bad_engine", t!("speech-engine-unknown", engine = engine));
    };
    let local_reading = body.get("local_reading");
    if let Some(expected) = local_reading {
        if body.get("reading").is_none() || body.get("engine").is_some() || body.get("voice").is_some()
            || crate::engines::is_cloud(&engine) || *expected != chosen.reading_route()
        {
            return refuse(StatusCode::CONFLICT, "reading_voice_changed", "Local reading voice or model changed");
        }
        if let Some(params) = &chosen.params {
            if let Err(e) = params.checked_for(Some(&engine)) {
                return refuse(StatusCode::BAD_REQUEST, "bad_params", e);
            }
        }
    }
    let name = field("name").unwrap_or_else(|| t!("say-session-name", time = chrono::Local::now().format("%H:%M").to_string()));
    let mut project = sp::from_text(&name, "", &t!("speech-narrator"));
    project.chapters[0].blocks.clear();
    // the person's voice and sampling go with the person's engine: an agent naming another engine brings its own
    let theirs = own_engine.is_none() || own_engine.as_deref() == Some(chosen.engine.as_str());
    project.settings.voice = field("voice").or_else(|| if theirs { chosen.voice.clone() } else { None });
    project.settings.lang = field("lang").unwrap_or_else(|| "auto".into());
    project.settings.params.engine_defaults(&manifest);
    if let Some(p) = chosen.params.clone().filter(|_| theirs) {
        project.settings.params = p;
    }
    project.settings.engine = engine;
    let profile = project.settings.params.model_profile.clone();
    if let Some(selection) = &profile {
        if let Err(e) = check_profile(&crate::speech::api::paths(&st), &project.settings.engine, selection).await {
            return refuse(StatusCode::CONFLICT, "model_missing", e);
        }
    }
    project.settings.qc.asr_check = false;
    project.settings.qc.takes = 1;
    project.settings.qc.similarity = false;
    // a phrase said aloud is heard as it is made: no check after it, no second take of it
    project.settings.qc.heuristics = Vec::new();
    let pid = sp::new_id();
    let activity = match archive::create(&st.workspace, &pid, &project) {
        Ok(activity) => activity,
        Err(e) => return refuse(StatusCode::INTERNAL_SERVER_ERROR, "save_failed", e),
    };
    let follows = local_reading.is_none() && own_engine.is_none() && field("voice").is_none();
    sessions().insert(pid.clone(), Session {
        activity, reading, buf: String::new(), direction: field("direction").unwrap_or_default(),
        pieces: 0, follows, local_reading: local_reading.cloned(),
    });
    let (paths, engine, voice, lang) = (crate::speech::api::paths(&st), project.settings.engine.clone(), project.settings.voice.clone(), project.settings.lang.clone());
    tokio::task::spawn_blocking(move || {
        crate::speech::live::voice_loading(Some(&engine));
        let loaded = match profile {
            Some(profile) => crate::engines::tts_host::warm_profile(&paths, &engine, &profile),
            None => warm(&paths, &engine, voice.as_deref(), &lang).map(|_| ()),
        };
        if let Err(e) = loaded {
            tracing::warn!("say: the engine was not warmed before the first phrase: {e}");
        }
        crate::speech::live::voice_loading(None);
    });
    let mut reply = json!({ "session": pid, "engine": project.settings.engine, "voice": project.settings.voice });
    if local_reading.is_some() {
        reply["local_reading"] = Value::Bool(true);
    }
    Json(reply).into_response()
}

/// POST /speech/say/{session} {text, end?} — more of the text; each finished phrase is voiced at once, `end` says the
/// rest and closes the session.
pub async fn text(State(st): State<AppState>, AxPath(sid): AxPath<String>, Json(body): Json<Value>) -> Response {
    if hushed() {
        return refuse(StatusCode::CONFLICT, "hushed", t!("say-hushed"));
    }
    let piece = body.get("text").and_then(Value::as_str).unwrap_or_default();
    let end = body.get("end").and_then(Value::as_bool).unwrap_or(false);
    // A changed Live route can veto the append, but can never replace the pinned project settings.
    let local_reading = sessions().get(&sid).and_then(|session| session.local_reading.clone());
    if let Some(expected) = local_reading {
        match talk_voice(&st.workspace) {
            Ok(chosen) if chosen.reading_route() == expected => {}
            Ok(_) => return refuse(StatusCode::CONFLICT, "reading_voice_changed", "Local reading voice or model changed"),
            Err(e) => return refuse(StatusCode::CONFLICT, "bad_params", e),
        }
    }
    let (phrases, direction, pieces, follows, activity) = {
        let mut all = sessions();
        let Some(session) = all.get_mut(&sid) else {
            return refuse(StatusCode::NOT_FOUND, "no_session", t!("say-no-session", session = sid));
        };
        session.reading.push(piece, end, &mut session.buf);
        session.pieces += 1;
        let phrases = cut(&mut session.buf, end);
        let direction = session.direction.clone();
        let pieces = session.pieces;
        let follows = session.follows;
        let activity = session.activity.clone();
        if end {
            all.remove(&sid);
        }
        (phrases, direction, pieces, follows, activity)
    };
    if !end {
        let (paths2, queue2, sid2) = (super::api::paths(&st), st.jobs.clone(), sid.clone());
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(SETTLE_MS)).await;
            let settled = {
                let mut all = sessions();
                all.get_mut(&sid2).and_then(|s| s.settle(pieces))
            };
            if let Some((phrases, direction, follows, activity)) = settled {
                let reply = voice(paths2, queue2, sid2, phrases, direction, follows, &activity).await;
                if !reply.status().is_success() {
                    activity.failed();
                }
            }
        });
    }
    let reply = voice(super::api::paths(&st), st.jobs.clone(), sid.clone(), phrases, direction, follows, &activity).await;
    if !reply.status().is_success() {
        activity.failed();
    }
    if end {
        if let Err(e) = activity.close(&st.workspace, &sid, &st.jobs).await {
            return refuse(StatusCode::INTERNAL_SERVER_ERROR, "save_failed", e);
        }
    }
    reply
}

impl Session {
    fn settle(&mut self, pieces: u64) -> Option<(Vec<String>, String, bool, Arc<archive::Activity>)> {
        (self.pieces == pieces && ends_a_phrase(&self.buf))
            .then(|| (cut(&mut self.buf, true), self.direction.clone(), self.follows, self.activity.clone()))
    }
}

/// The chapter the spoken phrases go into: the project's first, or one made for a session whose project was cleared
/// whole while it spoke — the replacement leaves no chapter at all.
fn spoken_chapter(project: &mut sp::SpeechProject) -> &mut sp::Chapter {
    if project.chapters.is_empty() {
        project.chapters.push(sp::Chapter { id: sp::new_id(), ..Default::default() });
    }
    project.chapters.first_mut().expect("a chapter was just made")
}

/// Puts the phrases into the session's project and voices them aloud; a session that follows the person's choice takes
/// the voice chosen in Live now.
async fn voice(paths: SpeechPaths, queue: jobs::JobQueue, sid: String, phrases: Vec<String>, direction: String, follows: bool, activity: &Arc<archive::Activity>) -> Response {
    if phrases.is_empty() {
        return Json(json!({ "voicing": 0 })).into_response();
    }
    let chosen = match follows.then(|| talk_voice(&paths.workspace)).transpose() {
        Ok(voice) => voice.filter(|c| !c.engine.is_empty()),
        Err(e) => return refuse(StatusCode::CONFLICT, "bad_params", e),
    };
    let manifest = chosen.as_ref().and_then(|c| crate::engines::get(&c.engine));
    if let Some(c) = &chosen {
        if let Some(profile) = c.params.as_ref().and_then(|p| p.model_profile.as_ref()) {
            if let Err(e) = check_profile(&paths, &c.engine, profile).await {
                return refuse(StatusCode::CONFLICT, "model_missing", e);
            }
        }
    }
    let speaker = t!("speech-narrator");
    let added = crate::speech::edit(&paths.workspace, &sid, |project| {
        if let (Some(c), Some(m)) = (&chosen, &manifest) {
            let s = &mut project.settings;
            if s.engine != c.engine || s.voice != c.voice
                || s.params.model_profile.as_ref() != c.params.as_ref().and_then(|p| p.model_profile.as_ref())
            {
                s.engine = c.engine.clone();
                s.voice = c.voice.clone();
                s.params.model_profile = None;
                s.params.engine_defaults(m);
            }
            if let Some(p) = &c.params {
                s.params.clone_from(p);
            }
        }
        phrases
            .iter()
            .map(|phrase| {
                let id = sp::new_id();
                crate::app::arrived(&id);
                spoken_chapter(project).blocks.push(sp::Block { id: id.clone(), speaker: speaker.clone(), text: phrase.clone(), direction: direction.clone(), ..Default::default() });
                id
            })
            .collect::<Vec<String>>()
    });
    let ids = match added {
        Ok(ids) => ids,
        Err(e) => return refuse(StatusCode::INTERNAL_SERVER_ERROR, "save_failed", e),
    };
    activity.playback.register(&ids, &phrases);
    {
        let mut said = SAID.lock().unwrap_or_else(|p| p.into_inner());
        said.retain(|(at, _, _, _)| at.elapsed().as_secs() < SAID_KEEP_SECS);
        said.extend(ids.iter().zip(&phrases).map(|(id, p)| (std::time::Instant::now(), sid.clone(), id.clone(), p.clone())));
    }
    let started = enqueue(&paths, &queue, sid.clone(), json!({ "ids": ids, "aloud": true })).await;
    let (parts, body) = started.into_parts();
    let bytes = match axum::body::to_bytes(body, usize::MAX).await {
        Ok(bytes) => bytes,
        Err(e) => {
            mark_failed_phrases(&paths.workspace, &sid, &ids, |_| Some(e.to_string()));
            return refuse(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string());
        }
    };
    if !parts.status.is_success() {
        let error = match serde_json::from_slice::<Value>(&bytes) {
            Ok(reply) => reply["detail"].as_str().or_else(|| reply["error"].as_str())
                .map(str::to_owned).unwrap_or_else(|| parts.status.to_string()),
            Err(e) => format!("{}: {e}", parts.status),
        };
        mark_failed_phrases(&paths.workspace, &sid, &ids, |_| Some(error.clone()));
        return Response::from_parts(parts, axum::body::Body::from(bytes));
    }
    let job: Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(e) => {
            mark_failed_phrases(&paths.workspace, &sid, &ids, |_| Some(e.to_string()));
            return refuse(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string());
        }
    };
    if let Some(job_id) = job["job_id"].as_str().map(str::to_string) {
        tokio::spawn(failed_job_marks_phrases(paths.workspace, queue, sid, job_id, ids.clone(), activity.clone()));
    }
    Json(json!({ "voicing": ids.len(), "blocks": ids })).into_response()
}

async fn failed_job_marks_phrases(workspace: std::path::PathBuf, queue: jobs::JobQueue, sid: String, job_id: String, ids: Vec<String>, activity: Arc<archive::Activity>) {
    let end = loop {
        match queue.wait(&job_id, 300).await {
            Some(snap) if matches!(snap["status"].as_str(), Some("running" | "queued")) => continue,
            other => break other,
        }
    };
    match end.as_ref().and_then(|snap| snap["status"].as_str()) {
        Some("done") => {
            // One job can serve multiple submissions; a failed block belongs
            // only to the submission that queued it.
            let Some(failed) = end.as_ref().and_then(|snap| snap["result"]["failed"].as_array()) else { return };
            let errors: HashMap<_, _> = failed.iter().filter_map(|failure| {
                Some((failure["block"].as_str()?, failure["error"].as_str()?))
            }).collect();
            if ids.iter().any(|id| errors.contains_key(id.as_str())) {
                activity.failed();
                mark_failed_phrases(&workspace, &sid, &ids, |id| errors.get(id).map(|error| error.to_string()));
            }
            return;
        }
        Some("cancelled") => {
            activity.stopped();
            return;
        }
        Some("error") => activity.failed(),
        _ => {
            tracing::warn!("say: missing outcome for job {job_id} of {sid}");
            activity.failed();
        }
    }
    let error = end.and_then(|s| s["error"].as_str().map(str::to_string)).unwrap_or_else(|| t!("render-synth-thread-ended"));
    mark_failed_phrases(&workspace, &sid, &ids, |_| Some(error.clone()));
}

fn mark_failed_phrases(workspace: &std::path::Path, sid: &str, ids: &[String], reason: impl Fn(&str) -> Option<String>) {
    let marked = crate::speech::edit(workspace, sid, |project| {
        for id in ids {
            let Some(text) = reason(id) else { continue };
            if let Some(b) = project.block_mut(id).filter(|b| b.takes.is_empty() && b.error.is_none()) {
                b.error = Some(sp::BlockError { key: String::new(), text });
            }
        }
    });
    if let Err(e) = marked {
        tracing::error!("[ERROR] say: the failed phrases of {sid} were not marked: {e}");
    }
}

#[cfg(test)]
impl SpeechPaths {
    pub(crate) async fn assert_higgs_partial_failure(&self) {
        std::fs::create_dir_all(&self.workspace).unwrap();
        let sid = sp::new_id();
        let project = sp::from_lines("Session", "First.\nSecond.\nThird.", "Narrator");
        let ids = project.blocks().map(|b| b.id.clone()).collect::<Vec<_>>();
        let activity = archive::create(&self.workspace, &sid, &project).unwrap();
        let queue = jobs::JobQueue::new();
        let result = json!({"done": 1, "failed": [
            {"block": ids[0], "error": t!("render-model-changed")},
            {"block": ids[2], "error": "another submission"}
        ]});
        let job = queue.enqueue(jobs::JobMeta::new(jobs::JobKind::Synth, Some(&sid)),
            Box::new(move |_| Ok(result))).await.unwrap();
        failed_job_marks_phrases(self.workspace.clone(), queue, sid.clone(), job, ids[..2].to_vec(), activity).await;
        let project = crate::speech::load(&self.workspace, &sid).unwrap();
        let blocks = &project.chapters[0].blocks;
        assert_eq!(phrase_state(&blocks[0]), "failed");
        assert_eq!(blocks[0].error.as_ref().unwrap().text, t!("render-model-changed"));
        assert!(blocks[1].error.is_none() && blocks[2].error.is_none());
    }
}

/// DELETE /speech/say — every session stops speaking now, as when the person interrupts.
pub async fn stop_all(State(st): State<AppState>, headers: HeaderMap) -> Json<Value> {
    if !crate::app::agent::by_agent(&headers) {
        *HUSHED_AT.lock().unwrap_or_else(|p| p.into_inner()) = Some(heard_count());
    }
    super::floor::agent_decides("stop");
    Json(json!({ "stopped": interrupt(&st.workspace, &st.jobs) }))
}

/// DELETE /speech/say/{session} — stop now: what is queued is dropped, the phrase being voiced is cancelled, the window
/// stops its sound; the person speaking over the studio is told as stopped.
pub async fn stop(State(st): State<AppState>, AxPath(sid): AxPath<String>) -> Response {
    super::floor::agent_decides("stop");
    let session = sessions().remove(&sid);
    mark_cut_off(&st.workspace, &sid);
    crate::speech::jobs::unqueue(&sid, None);
    if let Some((job, crate::jobs::JobKind::Synth)) = st.jobs.active_for(&sid).await {
        let _ = st.jobs.cancel(&job).await;
    }
    crate::speech::live::silence(&sid);
    if let Some(session) = session {
        session.activity.stopped();
        if let Err(e) = session.activity.close(&st.workspace, &sid, &st.jobs).await {
            return refuse(StatusCode::INTERNAL_SERVER_ERROR, "save_failed", e);
        }
    }
    Json(json!({ "stopped": sid })).into_response()
}

/// GET /speech/say/{session}[?last=N] — what was said and how soon each phrase was heard, the silence heard before a
/// phrase that was not ready in time (`queue_wait_ms`), what waits, whether it is open; with `last`, only the last N
/// phrases.
pub async fn state(State(st): State<AppState>, AxPath(sid): AxPath<String>, axum::extract::Query(q): axum::extract::Query<HashMap<String, String>>) -> Response {
    let project = match crate::speech::load(&st.workspace, &sid) {
        Ok(p) => p,
        Err(e) => return refuse(StatusCode::NOT_FOUND, "no_project", e),
    };
    let pending = sessions().get(&sid).map(|s| s.buf.clone());
    let playback = match archive::playback_state(&st.workspace, &sid) {
        Ok(playback) => playback,
        Err(e) => return refuse(StatusCode::INTERNAL_SERVER_ERROR, "archive_failed", e),
    };
    let last = q.get("last").and_then(|n| n.parse::<usize>().ok()).unwrap_or(usize::MAX);
    let skip = project.blocks().count().saturating_sub(last);
    let phrases: Vec<Value> = project
        .blocks()
        .skip(skip)
        .map(|b| {
            let take = b.takes.iter().find(|t| Some(t.n) == b.active);
            let mut phrase = json!({ "id": b.id, "text": b.text, "state": phrase_state(b), "error": b.error.as_ref().map(|e| e.text.clone()), "first_ms": take.and_then(|t| t.first_ms), "heard_ms": take.and_then(|t| t.heard_ms), "queue_wait_ms": super::live::queue_wait_ms(&b.id), "seconds": take.map(|t| t.duration) });
            if let Some(played) = playback.as_ref().and_then(|session| session.state(b)) {
                phrase["played"] = played;
            }
            phrase
        })
        .collect();
    let waits: Vec<u64> = phrases.iter().filter_map(|p| p["queue_wait_ms"].as_u64()).collect();
    Json(json!({
        "session": sid, "open": pending.is_some(), "waiting_text": pending.unwrap_or_default(), "phrases": phrases,
        "queue_wait_ms": waits.iter().max(), "gaps_over_ms": GAP_MS, "gaps_over": waits.iter().filter(|w| **w > GAP_MS).count(),
    }))
    .into_response()
}

/// What became of a phrase: failed (nothing of it sounds, a stop or not), interrupted, said or waiting.
fn phrase_state(b: &sp::Block) -> &'static str {
    let take = b.takes.iter().find(|t| Some(t.n) == b.active);
    if take.is_none() && b.error.is_some() {
        "failed"
    } else if INTERRUPTED.lock().unwrap_or_else(|p| p.into_inner()).contains_key(&b.id) {
        "interrupted"
    } else if take.is_some() {
        "said"
    } else {
        "waiting"
    }
}

/// A silence between two phrases longer than this is heard as the studio stopping mid-thought.
pub const GAP_MS: u64 = 300;

static LISTENING: Mutex<Option<(Instant, FloorWatch)>> = Mutex::new(None);
/// The person stopped the speech in a window, when this many phrases had been heard: what an agent says next waits for
/// the person's next phrase, said or typed.
static HUSHED_AT: Mutex<Option<usize>> = Mutex::new(None);

/// How many phrases the person has said or typed in the running conversation, the studio's own voice heard back left out.
fn heard_count() -> usize {
    person_lines(&crate::listening::recognition::state()).0.iter().filter(|l| l["echo"] != true).count()
}

/// Whether the person stopped the speech and has not spoken or typed since. Fewer phrases than then: the conversation
/// was started again, and a new one does not keep the old one's stop.
fn hushed() -> bool {
    let mut at = HUSHED_AT.lock().unwrap_or_else(|p| p.into_inner());
    match *at {
        Some(n) if heard_count() == n => true,
        Some(_) => {
            *at = None;
            false
        }
        None => false,
    }
}

pub async fn listen_start(State(st): State<AppState>, headers: HeaderMap, body: Option<Json<Value>>) -> Response {
    let body = body.map(|Json(v)| v).unwrap_or(Value::Null);
    let lang = body.get("lang").and_then(Value::as_str).unwrap_or("auto");
    use crate::engines::profiles::LiveProfile;
    use crate::listening::{process, recognition};
    let joining = crate::listening::recording().filter(|_| recognition::state()["running"] == true);
    if joining.is_none() && (crate::app::agent::by_agent(&headers) || body.get("generation").is_some()) {
        return refuse(StatusCode::CONFLICT, "mic_off", t!("say-mic-off"));
    }
    let engine = body.get("engine").and_then(Value::as_str).filter(|s| !s.is_empty());
    let profile = match body.get("live_profile").map(|v| serde_json::from_value::<LiveProfile>(v.clone())).transpose() {
        Ok(profile) if !(engine.is_some() && profile.as_ref().is_some_and(|p| p.asr.is_some())) => profile,
        _ => return refuse(StatusCode::BAD_REQUEST, "bad_live_profile", "bad_live_profile"),
    };
    if joining.is_none() && profile.as_ref().is_none_or(|p| p.asr.is_none()) {
        if let Err(e) = st.downloads.prepare_language(lang, engine.unwrap_or("")).await {
            return refuse(StatusCode::CONFLICT, "live_failed", e);
        }
    }
    let mut routes = Vec::new();
    if let Some(p) = &profile {
        if p.asr.is_some() || p.cleanup.as_deref().is_some_and(|id| id != "default")
            || p.turn.as_deref().is_some_and(|id| !matches!(id, "default" | "timer")) {
            let selection = match crate::engines::models::try_load_selection(&st.models_root) {
                Ok(value) => value,
                Err(_) => return refuse(StatusCode::CONFLICT, "invalid_selection", "invalid_selection"),
            };
            let mut caps = crate::components::capabilities::snapshot(&st, selection).await;
            match caps["routes"].take() {
                Value::Array(rows) if !rows.is_empty() => routes = rows,
                _ => return refuse(StatusCode::CONFLICT, "probe_failed", "probe_failed"),
            }
        }
        if joining.is_none() {
            if let Err(e) = process::validate_profile(&st.repo_root, &st.models_root, lang, p, &routes) {
                return refuse(StatusCode::CONFLICT, "bad_live_profile", e);
            }
        }
    }
    if body.get("generation").is_some_and(|v| !v.is_u64() || v != &process::active_profile()["generation"]) {
        return refuse(StatusCode::CONFLICT, "generation_changed", t!("listen-live-not-running"));
    }
    // the voice gate is armed while a Live conversation runs, when the person turned on the owner's-voice gate or set
    // a wake word; the live recogniser then keys each phrase on it
    let gate_cfg = crate::voice_gate::config(&st.models_root);
    // the echo guard `gate` keeps the studio from hearing itself by the owner's voice: the gate is armed for that too
    let guard = crate::speech::floor_settings::guard(&st.models_root);
    let owner_guard = guard == crate::speech::floor_settings::Guard::Gate;
    let gate_on = crate::voice_gate::live_gate_on(&st.models_root, owner_guard);
    let guarding = json!({
        "mode": guard.as_str(),
        "owner_gate": owner_guard && crate::voice_gate::enrolled(&st.models_root),
        "problem": (owner_guard && !crate::voice_gate::enrolled(&st.models_root)).then(|| t!("echo-guard-no-owner")),
    });
    // a print of an earlier version is not used: the gate the person turned on lets every phrase through, and they hear so
    let gate_problem = (gate_cfg.enabled && crate::voice_gate::stale(&st.models_root)).then(|| t!("voice-gate-stale"));
    if gate_problem.is_some() {
        tracing::warn!("voice gate: the owner's print is of an earlier version and is not used; every phrase passes");
    }
    // Smart Turn chosen and not here yet: it is downloaded, the pause ends phrases until it is
    let turn = match profile.as_ref().and_then(|p| p.turn.as_deref()) {
        Some("timer") => crate::speech::floor_settings::Turn::Timer,
        None | Some("default") => crate::speech::floor_settings::turn(&st.models_root),
        Some(_) => crate::speech::floor_settings::Turn::SmartTurn,
    };
    let turn_downloading = profile.as_ref().and_then(|p| p.turn.as_deref()).is_none_or(|id| id == "default")
        && (joining.is_none() || profile.as_ref().is_some_and(|p| p.turn.is_some()))
        && turn == crate::speech::floor_settings::Turn::SmartTurn && !crate::engines::acpp::smart_turn_gguf(&st.models_root).is_file();
    if turn_downloading {
        let root = st.repo_root.clone();
        std::thread::spawn(move || {
            if let Err(e) = crate::app::ensure_components(&root, &["smart-turn"], &|_| {}) {
                tracing::error!("[ERROR] live: Smart Turn was not downloaded, phrases end by the pause: {e}");
            }
        });
    }
    let turn_state = json!({ "mode": turn.as_str(), "downloading": turn_downloading, "note": turn_downloading.then(|| t!("live-turn-downloading")) });
    // the microphone is on already (the person turned it on): this conversation listens to it too, and a recogniser
    // named here hears its next phrase while the microphone goes on recording
    if let Some(pid) = joining {
        if engine.is_some() || profile.is_some() {
            let engine = engine.unwrap_or_default().to_owned();
            if !matches!(engine.as_str(), "" | "parakeet" | "nemotron" | "gigaam" | "whisper") {
                return refuse(StatusCode::BAD_REQUEST, "bad_engine", t!("listen-live-engine", engine = engine));
            }
            let (root, models, asked) = (st.repo_root.clone(), st.models_root.clone(), engine.clone());
            let session = pid.clone();
            let generation = body["generation"].as_u64();
            match tokio::task::spawn_blocking(move || process::configure(&root, &models, Some(&session), generation,
                (!asked.is_empty()).then_some(asked.as_str()), profile.unwrap_or_default(), &routes)).await {
                Ok(Ok(label)) if !engine.is_empty() => crate::speech::live::asr_switched(&engine, &label),
                Ok(Ok(_)) => {}
                Ok(Err(e)) => return refuse(StatusCode::CONFLICT, "asr_switch_failed", e),
                Err(e) => return refuse(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string()),
            }
        }
        if crate::listening::recording().as_deref() != Some(pid.as_str()) {
            return refuse(StatusCode::CONFLICT, "generation_changed", t!("listen-live-not-running"));
        }
        crate::voice_gate::arm_live(&st.models_root, owner_guard);
        watch_interruptions(st.workspace, st.models_root, st.jobs, false);
        let (asr, lang) = crate::listening::recognition::engine().unwrap_or_default();
        return Json(json!({ "pid": pid, "live": true, "joined": true, "asr": asr, "lang": lang, "gate": gate_on, "gate_problem": gate_problem, "echo_guard": guarding, "turn": turn_state, "live_profile": process::active_profile() })).into_response();
    }
    // the microphone is the person's: an agent listens to a conversation the person started and never turns it on
    if crate::app::agent::by_agent(&headers) {
        return refuse(StatusCode::CONFLICT, "mic_off", t!("say-mic-off"));
    }
    let initial = if profile.as_ref().and_then(|p| p.asr.as_deref()).is_some_and(|id|
        routes.iter().any(|row| row["route_id"] == id && row["family"] == "gigaam_asr" && row["engine"] == "audio.cpp"))
    { Some("gigaam") } else { engine };
    let started = crate::listening::http::record_start(State(st.clone()), HeaderMap::new(), Some(Json(json!({ "live": true, "lang": lang, "device": body.get("device"), "engine": initial })))).await;
    if !started.status().is_success() {
        return started;
    }
    *HUSHED_AT.lock().unwrap_or_else(|p| p.into_inner()) = None;
    super::floor::new_conversation();
    super::roles::new_conversation();
    crate::voice_gate::arm_live(&st.models_root, owner_guard);
    watch_interruptions(st.workspace.clone(), st.models_root.clone(), st.jobs.clone(), true);
    let (parts, body) = started.into_parts();
    match axum::body::to_bytes(body, usize::MAX).await.map_err(|e| e.to_string()).and_then(|b| serde_json::from_slice::<Value>(&b).map_err(|e| e.to_string())) {
        Ok(mut answer) => {
            if let Some(profile) = profile {
                let Some(pid) = answer["pid"].as_str() else {
                    return refuse(StatusCode::INTERNAL_SERVER_ERROR, "internal", t!("listen-live-not-running"));
                };
                let session = pid.to_owned();
                let (root, models) = (st.repo_root.clone(), st.models_root.clone());
                let applied = tokio::task::spawn_blocking(move ||
                    process::configure(&root, &models, Some(&session), None, None, profile, &routes)
                ).await.map_err(|e| e.to_string()).and_then(|r| r);
                if let Err(e) = applied {
                    if crate::listening::recording().as_deref() == Some(pid) {
                        let stopped = listen_stop(State(st)).await;
                        if !stopped.status().is_success() { return stopped; }
                    }
                    return refuse(StatusCode::CONFLICT, "bad_live_profile", e);
                }
            }
            answer["live_profile"] = process::active_profile();
            answer["gate_problem"] = json!(gate_problem);
            answer["turn"] = turn_state;
            (parts.status, Json(answer)).into_response()
        }
        Err(e) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "internal", e),
    }
}

/// A one-shot partial this long is already clearly a turn, not a cough or a stray word, and cuts the studio off at once.
const FLOOR_WORDS_STRONG: usize = 4;

/// Whether a floor-taking phrase is confirmed ongoing speech rather than a brief cough or a one-off mis-recognition.
/// `base` is the word count when the phrase was first seen this turn (None on the first sighting). A short 2–3 word
/// phrase must GROW to count — a cough comes out as a short static partial that never grows and so is ignored — while a
/// phrase of `FLOOR_WORDS_STRONG` words or more is clearly a turn straight away.
fn floor_grew(base: Option<usize>, words: usize) -> bool {
    words >= FLOOR_WORDS_STRONG || matches!(base, Some(b) if words > b)
}

/// Whether `heard`, said over the studio word by word, raises an interruption: the rule the conversation's watch
/// applies to the growing partial (`takes_the_floor`, then `floor_grew` from the word count it was first seen at).
pub(super) fn would_take_floor(heard: &str) -> bool {
    let words = crate::audio::qc::normalize(heard);
    let mut base = None;
    for n in 1..=words.len() {
        if !takes_the_floor(&words[..n].join(" ")) {
            continue;
        }
        if floor_grew(base, n) {
            return true;
        }
        base.get_or_insert(n);
    }
    false
}

struct AgentSnapshot {
    state: Value,
    zero: Option<Instant>,
    interim: Interim,
}

impl AgentSnapshot {
    fn current() -> Self {
        use crate::listening::recognition;
        loop {
            let zero = recognition::heard_at(0.0);
            let interim = crate::voice_gate::interim();
            let state = recognition::state();
            // A wake, stop or restart between reads must not open an older snapshot.
            if zero == recognition::heard_at(0.0) && interim == crate::voice_gate::interim() {
                return Self::new(state, zero, interim);
            }
        }
    }

    fn new(state: Value, zero: Option<Instant>, interim: Interim) -> Self {
        let mut snapshot = Self { state, zero, interim };
        if snapshot.needs_final(&snapshot.state["partial"]) || snapshot.needs_final(&snapshot.state["draft"]) {
            snapshot.state["partial"] = Value::Null;
            snapshot.state["draft"] = Value::Null;
        }
        snapshot
    }

    fn needs_final(&self, phrase: &Value) -> bool {
        match self.interim {
            Interim::Open => false,
            Interim::Pending => true,
            Interim::Since(opened) => !phrase.is_null() && self.zero.zip(phrase["start"].as_f64())
                .is_none_or(|(zero, start)| start < opened.saturating_duration_since(zero).as_secs_f64()),
        }
    }

    fn lines(&self) -> &[Value] {
        self.state["lines"].as_array().map(Vec::as_slice).unwrap_or_default()
    }
}

#[derive(Default)]
struct FloorWatch {
    seen: usize,
    start: Option<f64>,
    base: Option<usize>,
    told: bool,
    // Finals are rounded to hundredths and can arrive a poll after their partial disappeared.
    early: Option<f64>,
}

impl FloorWatch {
    fn join(snapshot: &AgentSnapshot) -> Self {
        Self { seen: snapshot.lines().len(), ..Self::default() }
    }

    fn poll(&mut self, snapshot: &AgentSnapshot, mut raise: impl FnMut(&str, usize, Option<f64>)) {
        let state = &snapshot.state;
        let lines = snapshot.lines();
        if state["running"] != true || !state["error"].is_null() || lines.len() < self.seen {
            *self = Self::join(snapshot);
            return;
        }
        for line in &lines[self.seen..] {
            if line["typed"] == true {
                continue;
            }
            let start = line["start"].as_f64();
            let already_told = self.early.take().is_some_and(|early| Some(early) == start);
            if already_told || !snapshot.needs_final(line) || line["owner"] != true || line["echo"] == true {
                continue;
            }
            let text = line["text"].as_str().unwrap_or_default();
            let words = crate::audio::qc::normalize(text).len();
            if takes_the_floor(text) && floor_grew(None, words) {
                raise(text, words, start);
            }
        }
        self.seen = lines.len();
        let partial = &state["partial"];
        let text = partial["text"].as_str().unwrap_or_default();
        let start = partial["start"].as_f64();
        let now = Instant::now();
        let began = start.zip(snapshot.zero).map_or(now, |(s, zero)| zero + std::time::Duration::from_secs_f64(s.max(0.0)));
        if !takes_the_floor(text) || is_echo(text, began, now) {
            self.start = None;
            self.base = None;
            self.told = false;
            return;
        }
        if start != self.start {
            self.start = start;
            self.base = None;
            self.told = false;
        }
        let words = crate::audio::qc::normalize(text).len();
        let rounded = start.map(|s| (s * 100.0).round() / 100.0);
        if !self.told && (rounded.is_none() || rounded != self.early) && floor_grew(self.base, words) {
            self.told = true;
            self.early = rounded;
            raise(text, words, start);
        }
        self.base.get_or_insert(words);
    }
}

/// Each recording has its own clock. A sleeping watcher must not follow a quick restart into the next recording.
fn watch_interruptions(workspace: std::path::PathBuf, models_root: std::path::PathBuf, queue: jobs::JobQueue, reset: bool) {
    let mut listening = LISTENING.lock().unwrap_or_else(|p| p.into_inner());
    let snapshot = AgentSnapshot::current();
    let Some(zero) = snapshot.zero else { return };
    if let Some((current, watch)) = listening.as_mut() {
        if *current == zero {
            if reset {
                *watch = FloorWatch::join(&snapshot);
            }
            return;
        }
    }
    *listening = Some((zero, FloorWatch::join(&snapshot)));
    tokio::spawn(async move {
        loop {
            {
                let mut listening = LISTENING.lock().unwrap_or_else(|p| p.into_inner());
                let Some((_, watch)) = listening.as_mut().filter(|(current, _)| *current == zero) else { break };
                let snapshot = AgentSnapshot::current();
                if snapshot.zero != Some(zero) {
                    *listening = None;
                    break;
                }
                watch.poll(&snapshot, |text, words, start| {
                    if !speaking(&workspace) {
                        return;
                    }
                    let mode = super::floor::mode(&models_root);
                    let n = super::floor::raise(text, words, start, mode);
                    match mode {
                        super::floor::Mode::Always => {
                            interrupt(&workspace, &queue);
                        }
                        super::floor::Mode::Agent => {
                            let (w, q) = (workspace.clone(), queue.clone());
                            let wait = std::time::Duration::from_millis(super::floor::wait_ms(&models_root));
                            let ws = workspace.clone();
                            super::floor::hold(n, wait, move || speaking(&ws), move || {
                                interrupt(&w, &q);
                            });
                        }
                        super::floor::Mode::Never => {}
                    }
                });
            }
            tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        }
    });
}

/// POST /speech/listen/mute {muted | toggle} — the microphone muted or back on (toggle: the other way round); the
/// conversation and what was heard go on. An agent only mutes it: turning it back on is the person's.
pub async fn listen_mute(headers: HeaderMap, Json(body): Json<Value>) -> Response {
    let muted = match body.get("muted").and_then(Value::as_bool) {
        Some(m) => m,
        None if body.get("toggle").and_then(Value::as_bool) == Some(true) => !crate::listening::recognition::muted().unwrap_or(false),
        None => true,
    };
    if !muted && crate::app::agent::by_agent(&headers) {
        return refuse(StatusCode::FORBIDDEN, "mic_only_person", t!("mic-only-person"));
    }
    match crate::listening::recognition::mute(muted) {
        Ok(()) => Json(json!({ "muted": muted })).into_response(),
        Err(e) => refuse(StatusCode::CONFLICT, "not_listening", e),
    }
}

/// POST /speech/listen/text {text} — a phrase the person typed, given to the agent like one they said.
pub async fn listen_text(Json(body): Json<Value>) -> Response {
    let text = body.get("text").and_then(Value::as_str).map(str::trim).unwrap_or_default();
    if text.is_empty() {
        return refuse(StatusCode::BAD_REQUEST, "no_text", t!("say-no-text"));
    }
    match crate::listening::recognition::type_line(text) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => refuse(StatusCode::CONFLICT, "not_listening", e),
    }
}

/// The lines the agent gets from the recogniser's `state`, numbered from 1 in that list, and how many the voice gate held
/// back: every line but those the gate judged another voice (or heard before the wake word); what the person typed is
/// always theirs. The studio's own voice heard back stays in the list, marked `echo`. The list only grows, so a number
/// once given always names the same line.
pub(super) fn person_lines(state: &Value) -> (Vec<Value>, usize) {
    let all = state["lines"].as_array().map(Vec::as_slice).unwrap_or_default();
    let mut gated = 0;
    let mut lines = Vec::new();
    for l in all {
        if l["typed"] != true && l["owner"] == false {
            gated += 1;
            continue;
        }
        lines.push(json!({ "n": lines.len() + 1, "text": l["text"], "start": l["start"], "end": l["end"], "echo": l["echo"] == true, "typed": l["typed"] == true, "words": l["words"], "words_source": l["words_source"] }));
    }
    (lines, gated)
}

/// GET /speech/listen/next?after=N&seconds=S — the person's lines after the first N, waiting up to S seconds (at most 55)
/// for one; `heard` is how many lines there are to get, so the next call asks after it. With `draft_after=K` it also
/// answers as soon as the phrase being said gives a draft numbered above K (`draft`: what it says so far at a short pause).
pub async fn listen_next(axum::extract::Query(q): axum::extract::Query<HashMap<String, String>>) -> Json<Value> {
    let after: usize = q.get("after").and_then(|v| v.parse().ok()).unwrap_or(0);
    let seconds: u64 = q.get("seconds").and_then(|v| v.parse().ok()).unwrap_or(30).min(55);
    let draft_after: Option<u64> = q.get("draft_after").and_then(|v| v.parse().ok());
    let until = std::time::Instant::now() + std::time::Duration::from_secs(seconds);
    let zero = crate::listening::recognition::heard_at(0.0);
    loop {
        let snapshot = AgentSnapshot::current();
        if snapshot.zero != zero {
            return Json(json!({ "lines": [], "heard": 0, "gated": 0, "partial": null, "draft": null, "listening": false, "error": null }));
        }
        if let Some(reply) = snapshot.reply(after, draft_after, until) {
            return Json(reply);
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

impl AgentSnapshot {
    fn reply(&self, after: usize, draft_after: Option<u64>, until: Instant) -> Option<Value> {
        let state = &self.state;
        let (lines, gated) = person_lines(state);
        let heard = lines.len();
        // word timings are voice_lines' to give: a turn of the conversation needs the words only
        let fresh: Vec<Value> = lines
            .into_iter()
            .skip(after)
            .map(|mut l| {
                if let Some(o) = l.as_object_mut() {
                    o.remove("words");
                }
                l
            })
            .collect();
        let running = state["running"].as_bool().unwrap_or(false);
        // a recogniser that broke hears nothing more: the agent learns it now, not after the wait
        let broken = !state["error"].is_null();
        let new_draft = draft_after.is_some_and(|k| state["draft"]["n"].as_u64().is_some_and(|n| n > k));
        if !fresh.is_empty() || new_draft || !running || broken || Instant::now() >= until {
            return Some(json!({ "lines": fresh, "heard": heard, "gated": gated, "partial": state["partial"], "draft": state["draft"], "listening": running, "error": state["error"] }));
        }
        None
    }
}

/// DELETE /speech/listen — the microphone off; the conversation's recording and what was heard stay a Listening project.
/// An agent may turn it off too: only turning it on is the person's.
pub async fn listen_stop(State(st): State<AppState>) -> Response {
    *LISTENING.lock().unwrap_or_else(|p| p.into_inner()) = None;
    let stopped = crate::listening::http::record_stop(State(st)).await;
    // finish() checks the last audio before dropping recognition, even when saving the project later fails.
    crate::voice_gate::disarm_live();
    if !stopped.status().is_success() {
        return stopped;
    }
    // the recording is a Listening project now: its id and how much was heard, not the whole project
    let made: Value = match axum::body::to_bytes(stopped.into_body(), usize::MAX).await.map_err(|e| e.to_string()).and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string())) {
        Ok(v) => v,
        Err(e) => return refuse(StatusCode::INTERNAL_SERVER_ERROR, "internal", e),
    };
    Json(json!({ "pid": made["pid"], "lines": made["project"]["lines"].as_array().map_or(0, Vec::len) })).into_response()
}

/// What the microphone does now, for the window's indicator: on or not, for what (live, listening, voice, test), for
/// how many seconds, and whether the conversation is muted.
pub fn mic_state() -> Value {
    mic_state_for(None)
}

fn mic_state_for(owner: Option<(&std::path::Path, &str)>) -> Value {
    let Some((test, on_for, session)) = crate::voices::record::capture_state(owner) else {
        return json!({ "on": false });
    };
    let listening = crate::listening::recording().is_some();
    let what = if listening && LISTENING.lock().unwrap_or_else(|p| p.into_inner()).is_some() {
        "live"
    } else if listening {
        "listening"
    } else if test {
        "test"
    } else {
        "voice"
    };
    let (asr, lang) = crate::listening::recognition::engine().unzip();
    let mut state = json!({ "on": true, "what": what, "seconds": on_for.as_secs(), "muted": crate::listening::recognition::muted().unwrap_or(false), "asr": asr, "lang": lang });
    if let ("voice", Some(id)) = (what, session) {
        state["session_id"] = json!(id);
    }
    state
}

/// GET /mic/state — see `mic_state`.
pub async fn mic_state_route(State(st): State<AppState>, headers: HeaderMap) -> impl IntoResponse {
    let actor = crate::app::current_actor();
    let owner = (!crate::app::agent::by_agent(&headers)).then_some((st.voices_dir.as_path(), actor.as_str()));
    ([(axum::http::header::CACHE_CONTROL, "private, no-store")], Json(mic_state_for(owner)))
}

/// The microphone stays on with no window of the studio open this long at most: nobody would see it is on.
const NO_WINDOW_SECS: u32 = 5;
static GUARDED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// While the microphone is on, turns it off once no window of the studio has been open for `NO_WINDOW_SECS`.
pub fn guard_mic(workspace: std::path::PathBuf) {
    if GUARDED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    tokio::spawn(async move {
        let mut gone = 0;
        while crate::voices::record::in_use().is_some() {
            gone = if crate::speech::live::listening() { 0 } else { gone + 1 };
            if gone >= NO_WINDOW_SECS {
                tracing::warn!("no window of the studio is open: the microphone is turned off");
                *LISTENING.lock().unwrap_or_else(|p| p.into_inner()) = None;
                if crate::listening::recording().is_some() {
                    let _ = crate::listening::stop_recording(&workspace).await;
                    crate::voice_gate::disarm_live();
                } else {
                    let _ = tokio::task::spawn_blocking(crate::voices::record::stop).await;
                }
                break;
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
        GUARDED.store(false, std::sync::atomic::Ordering::Relaxed);
        if crate::voices::record::in_use().is_some() {
            guard_mic(workspace);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    async fn ok(response: Response) -> Value {
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    async fn send(st: &AppState, sid: &str, piece: &str, end: bool) -> Value {
        ok(text(State(st.clone()), AxPath(sid.into()), Json(json!({"text":piece,"end":end}))).await).await
    }

    #[tokio::test]
    async fn local_answer_rejects_route_changes_before_start_and_before_text() {
        let _floor = crate::speech::FLOOR_SLOT.lock().await;
        let _slot = crate::listening::recognition::TEST_SLOT.lock().unwrap_or_else(|p| p.into_inner());
        let _air = crate::speech::live::AIR_TEST.lock().unwrap_or_else(|p| p.into_inner());
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let _window = crate::speech::live::events(axum::extract::Query(HashMap::new())).await;
        let local = TalkVoice {
            engine: crate::engines::qwen_tts::ENGINE.into(), voice: Some("reader".into()), ..Default::default()
        };
        let cloud = TalkVoice { engine: "openrouter".into(), ..local.clone() };
        let request = json!({"reading":"markdown", "local_reading":local.reading_route()});
        for choice in [
            TalkVoice { engine: String::new(), ..local.clone() },
            TalkVoice { voice: Some("other".into()), ..local.clone() },
            cloud.clone(),
        ] {
            ok(voice_set(State(st.clone()), HeaderMap::new(), Json(choice)).await).await;
            assert_eq!(start(State(st.clone()), Json(request.clone())).await.status(), StatusCode::CONFLICT);
        }
        let paid = json!({"reading":"literal", "local_reading":cloud.reading_route()});
        assert_eq!(start(State(st.clone()), Json(paid)).await.status(), StatusCode::CONFLICT);
        ok(voice_set(State(st.clone()), HeaderMap::new(), Json(local.clone())).await).await;
        for invalid in [
            json!({"engine":"openrouter"}),
            json!({"voice":"other"}),
            json!({"local_reading":null}),
        ] {
            let mut body = request.clone();
            body.as_object_mut().unwrap().extend(invalid.as_object().unwrap().clone());
            assert_eq!(start(State(st.clone()), Json(body)).await.status(), StatusCode::CONFLICT);
        }
        let mut changed = request.clone();
        changed["local_reading"]["model_profile"] = json!({"route_id":"other"});
        assert_eq!(start(State(st.clone()), Json(changed)).await.status(), StatusCode::CONFLICT);
        let opened = ok(start(State(st.clone()), Json(request.clone())).await).await;
        assert_eq!(opened["local_reading"], true);
        let sid = opened["session"].as_str().unwrap();
        ok(voice_set(State(st.clone()), HeaderMap::new(), Json(cloud)).await).await;
        assert!(!sessions()[sid].follows);
        let piece = json!({"text":"Private answer.", "end":true});
        let rejected = text(State(st.clone()), AxPath(sid.into()), Json(piece.clone())).await;
        assert_eq!(rejected.status(), StatusCode::CONFLICT);
        let project = crate::speech::load(&st.workspace, sid).unwrap();
        assert_eq!(project.settings.engine, local.engine);
        assert_eq!(project.blocks().count(), 0);
        assert_eq!(sessions()[sid].pieces, 0);
        ok(stop(State(st.clone()), AxPath(sid.into())).await).await;
        ok(voice_set(State(st.clone()), HeaderMap::new(), Json(local)).await).await;
        assert_eq!(text(State(st.clone()), AxPath(sid.into()), Json(piece)).await.status(), StatusCode::NOT_FOUND);
        let opened = ok(start(State(st.clone()), Json(request)).await).await;
        let sid = opened["session"].as_str().unwrap();
        assert_eq!(send(&st, sid, "**Answer**", true).await["voicing"], 1);
        let project = crate::speech::load(&st.workspace, sid).unwrap();
        assert_eq!(project.settings.voice.as_deref(), Some("reader"));
        assert_eq!(project.blocks().next().unwrap().text, "Answer");
        SAID.lock().unwrap().retain(|(_, id, _, _)| id != sid);
    }

    #[tokio::test]
    async fn sampling_changes_between_phrases_keep_the_voice_direction_and_first_take() {
        let _floor = crate::speech::FLOOR_SLOT.lock().await;
        let _slot = crate::listening::recognition::TEST_SLOT.lock().unwrap_or_else(|p| p.into_inner());
        let _air = crate::speech::live::AIR_TEST.lock().unwrap_or_else(|p| p.into_inner());
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let _window = crate::speech::live::events(axum::extract::Query(HashMap::new())).await;
        let mut choice: TalkVoice = serde_json::from_value(json!({
            "engine": crate::engines::qwen_tts::ENGINE, "voice": "reader", "params": {"temperature": 0.7}
        })).unwrap();
        let saved = ok(voice_set(State(st.clone()), HeaderMap::new(), Json(choice.clone())).await).await;
        assert_eq!(ok(voice_get(State(st.clone())).await).await, saved);
        let opened = ok(start(State(st.clone()), Json(json!({"direction":"softly"}))).await).await;
        let sid = opened["session"].as_str().unwrap();
        assert_eq!(send(&st, sid, "One. ", false).await["voicing"], 1);
        let first = crate::speech::load(&st.workspace, sid).unwrap();
        assert_eq!(first.settings.params.temperature, 0.7);
        let takes = json!(first.chapters[0].blocks[0].takes);
        assert_eq!(takes.as_array().unwrap().len(), 1);
        choice.params.as_mut().unwrap().temperature = 0.9;
        ok(voice_set(State(st.clone()), HeaderMap::new(), Json(choice)).await).await;
        assert_eq!(send(&st, sid, "Two.", true).await["voicing"], 1);
        let project = crate::speech::load(&st.workspace, sid).unwrap();
        assert_eq!(project.settings.params.temperature, 0.9);
        assert_eq!(project.settings.voice.as_deref(), Some("reader"));
        let blocks = &project.chapters[0].blocks;
        assert_eq!(json!(blocks[0].takes), takes);
        assert_eq!(blocks[1].text, "Two.");
        assert_eq!(blocks[1].direction, "softly");
        assert!(project.performance.is_none());
        SAID.lock().unwrap().retain(|(_, id, _, _)| id != sid);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn failed_voice_save_keeps_the_previous_choice() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let path = talk_voice_path(&st.workspace);
        let old = br#"{"voice":"reader"}"#;
        std::fs::write(&path, old).unwrap();
        let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
        let reply = voice_set(State(st), HeaderMap::new(), Json(TalkVoice::default())).await;
        assert_eq!(reply.status(), StatusCode::INTERNAL_SERVER_ERROR);
        drop(lock);
        assert_eq!(std::fs::read(path).unwrap().as_slice(), old);
    }

    #[tokio::test]
    async fn reading_is_validated_before_creation_and_is_local_to_each_stream() {
        let _floor = crate::speech::FLOOR_SLOT.lock().await;
        let _slot = crate::listening::recognition::TEST_SLOT.lock().unwrap_or_else(|p| p.into_inner());
        let _air = crate::speech::live::AIR_TEST.lock().unwrap_or_else(|p| p.into_inner());
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let _window = crate::speech::live::events(axum::extract::Query(HashMap::new())).await;
        for mode in [json!("other"), json!(" markdown "), json!(null), json!(false), json!(1), json!([]), json!({})] {
            let response = start(State(st.clone()), Json(json!({"reading":mode}))).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        }
        assert_eq!(std::fs::read_dir(&st.workspace).unwrap().count(), 0);
        let mut ids = Vec::new();
        for body in [json!({"reading":"markdown"}), json!({}), json!({"reading":"literal"}), json!({"reading":"markdown"})] {
            let reply = ok(start(State(st.clone()), Json(body)).await).await;
            ids.push(reply["session"].as_str().unwrap().to_owned());
        }
        let sid = &ids[0];
        assert_eq!(send(&st, sid, "Вступление\n\n[Ссылка](https://private.", false).await["voicing"], 1);
        {
            let mut all = sessions();
            let session = all.get_mut(sid).unwrap();
            let pieces = session.pieces;
            assert!(session.settle(pieces).is_none());
        }
        let snapshot = ok(state(State(st.clone()), AxPath(sid.clone()), axum::extract::Query(HashMap::new())).await).await;
        assert_eq!(snapshot["waiting_text"], "");
        assert_eq!(snapshot["phrases"][0]["text"], "Вступление");
        assert!(!snapshot.to_string().contains("private"));
        for literal in &ids[1..3] {
            assert_eq!(send(&st, literal, "# **Привет**  ", false).await["voicing"], 0);
            assert_eq!(send(&st, literal, "мир!", true).await["voicing"], 1);
            let project = crate::speech::load(&st.workspace, literal).unwrap();
            assert_eq!(project.blocks().next().unwrap().text, "# **Привет**  мир!");
        }
        let stopped = &ids[3];
        assert_eq!(send(&st, stopped, "```\nкод.", false).await["voicing"], 0);
        ok(stop(State(st.clone()), AxPath(stopped.clone())).await).await;
        let late = text(State(st.clone()), AxPath(stopped.clone()), Json(json!({"text":"ещё","end":true}))).await;
        assert_eq!(late.status(), StatusCode::NOT_FOUND);
        assert_eq!(send(&st, sid, "invalid)\n\n```\nкод.", false).await["voicing"], 1);
        assert!(interrupt(&st.workspace, &st.jobs));
        assert_eq!(send(&st, sid, "секрет.\n\n", true).await["voicing"], 0);
        let project = crate::speech::load(&st.workspace, sid).unwrap();
        assert_eq!(project.blocks().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["Вступление", "Ссылка"]);
        SAID.lock().unwrap().retain(|(_, id, _, _)| !ids.contains(id));
    }

    #[test]
    fn finished_phrases_are_cut_and_the_rest_waits() {
        let mut buf = "Привет! Это первая фраза. А это ещё не".to_string();
        assert_eq!(cut(&mut buf, false), ["Привет!", "Это первая фраза."]);
        assert_eq!(buf, " А это ещё не");
        buf.push_str(" кончилась");
        assert!(cut(&mut buf, false).is_empty());
        assert_eq!(cut(&mut buf, true), ["А это ещё не кончилась"]);
        assert!(buf.is_empty());
    }

    #[test]
    fn a_phrase_spoken_after_the_project_was_cleared_gets_a_chapter() {
        let mut project = sp::SpeechProject::default();
        let chapter = spoken_chapter(&mut project);
        assert_eq!(chapter.id.len(), 10, "the made chapter is named like the others");
        chapter.blocks.push(sp::Block { id: "b1".into(), text: "Привет.".into(), ..Default::default() });
        assert_eq!(spoken_chapter(&mut project).blocks.len(), 1, "the next phrase goes into the same chapter");
        assert_eq!(project.chapters.len(), 1);
    }

    #[test]
    fn a_cough_a_laugh_or_a_backchannel_does_not_cut_the_studio_off() {
        assert!(!takes_the_floor("Mm."));
        assert!(!takes_the_floor("Good."));
        assert!(!takes_the_floor("Ха"));
        assert!(!takes_the_floor("угу, ага"));
        assert!(!takes_the_floor("Ха-ха-ха!"));
        assert!(!takes_the_floor("Кхм, кхм."));
        assert!(!takes_the_floor(""));
        assert!(takes_the_floor("подожди, стоп"));
        assert!(takes_the_floor("Что случилось?"));
    }

    #[test]
    fn a_short_floor_taking_phrase_must_grow_to_cut_the_studio_off() {
        // a cough recognised as two static words never grows, so it does not interrupt — the bug the person hit
        assert!(!floor_grew(None, 2)); // first sighting of a short phrase: wait and see
        assert!(!floor_grew(Some(2), 2)); // still two words a poll later: a cough, left alone
        assert!(!floor_grew(Some(3), 3)); // three static words: still not confirmed
        assert!(floor_grew(Some(2), 3)); // it grew: the person is speaking over the studio
        assert!(floor_grew(None, FLOOR_WORDS_STRONG)); // a long phrase in one shot is clearly a turn at once
    }

    #[tokio::test]
    async fn an_agent_mutes_the_microphone_but_never_turns_it_back_on() {
        let _slot = crate::listening::recognition::TEST_SLOT.lock().unwrap_or_else(|p| p.into_inner());
        let mut agent = HeaderMap::new();
        agent.insert("x-speech-agent", "1".parse().unwrap());
        let unmute = listen_mute(agent.clone(), Json(json!({ "muted": false }))).await;
        assert_eq!(unmute.status(), StatusCode::FORBIDDEN);
        let mute = listen_mute(agent, Json(json!({ "muted": true }))).await;
        assert_eq!(mute.status(), StatusCode::CONFLICT, "muting is allowed: refused only because no conversation runs");
        assert_eq!(mic_state(), json!({ "on": false }));
    }

    #[test]
    fn a_number_with_a_dot_and_a_long_phrase_without_a_stop() {
        let mut buf = "Встреча в 10.30 у входа. Дальше".to_string();
        assert_eq!(cut(&mut buf, false), ["Встреча в 10.30 у входа."]);
        let mut whole = format!("{}, и ещё немного", "слово ".repeat(25));
        assert!(cut(&mut whole, false).is_empty(), "a sentence of 150 characters waits for its stop and is said whole");
        let mut long = format!("{}, и ещё немного", "слово ".repeat(60));
        let said = cut(&mut long, false);
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].ends_with(','));
        assert_eq!(long.trim(), "и ещё немного");
    }

    #[test]
    fn the_studio_hearing_its_own_phrase_is_echo_and_a_person_is_not() {
        let now = Instant::now();
        let ago = |s: u64| now - Duration::from_secs(s);
        SAID.lock().unwrap().push((ago(12), "s-castle".into(), "b-castle".into(), "Старинный замок построили в тысяча восемьсот восемьдесят седьмом году.".into()));
        super::super::live::air_for_test("s-castle", "b-castle", ago(10), ago(5));
        assert!(is_echo("замок построили в тысяча восемьсот", ago(9), ago(6)), "heard while the phrase sounded, in its words");
        assert!(!is_echo("подожди, а кто его построил", ago(9), ago(6)), "the person speaking over the phrase");
        assert!(!is_echo("замок построили в тысяча восемьсот", ago(1), now), "the person repeating the studio's words after it");
        assert!(!is_echo("", ago(9), ago(6)));
    }

    /// Lines heard in a conversation whose second 0 was a minute ago, while the studio said a phrase from its 20th to
    /// its 26th second.
    fn eight_phrases(now: Instant) -> Instant {
        let zero = now - Duration::from_secs(60);
        SAID.lock().unwrap().push((zero + Duration::from_secs(19), "s-eight".into(), "b-eight".into(), "Сегодня мы поговорим о том, как устроен голосовой тренажёр.".into()));
        super::super::live::air_for_test("s-eight", "b-eight", zero + Duration::from_secs(20), zero + Duration::from_secs(26));
        crate::listening::recognition::conversation_for_test(
            zero,
            &[
                (1.0, 3.0, "Привет, как дела", false, true),
                (4.0, 6.0, "Расскажи про тренажёр", false, true),
                (21.0, 24.0, "мы поговорим о том как устроен голосовой тренажёр", false, true),
                (22.0, 24.5, "подожди, а сколько это стоит", false, true),
                (30.0, 32.0, "Как устроен голосовой тренажёр", false, true),
                (33.0, 35.0, "это телевизор за стеной", false, false),
                (36.0, 38.0, "да, понятно", false, true),
                (39.0, 41.0, "А что дальше", false, true),
                (41.0, 41.0, "напечатал вопрос", true, true),
            ],
        );
        zero
    }

    async fn next(after: usize) -> Value {
        let q = HashMap::from([("after".to_string(), after.to_string()), ("seconds".to_string(), "0".to_string())]);
        listen_next(axum::extract::Query(q)).await.0
    }

    #[tokio::test]
    async fn a_waiting_poll_cannot_follow_a_restart_between_ticks() {
        use crate::listening::recognition;
        let _slot = recognition::TEST_SLOT.lock().unwrap_or_else(|p| p.into_inner());
        let zero = Instant::now() - Duration::from_secs(30);
        recognition::conversation_for_test(zero, &[]);
        let waiting = listen_next(axum::extract::Query(HashMap::from([("seconds".into(), "2".into()), ("draft_after".into(), "0".into())])));
        tokio::pin!(waiting);
        tokio::select! {
            biased;
            _ = &mut waiting => panic!("the first conversation has nothing to return yet"),
            _ = std::future::ready(()) => {}
        }
        recognition::end_for_test();
        recognition::conversation_for_test(zero + Duration::from_secs(20), &[(1.0, 2.0, "новый разговор", false, true)]);
        let stopped = waiting.await.0;
        let current = next(0).await;
        recognition::end_for_test();
        assert_eq!(stopped, json!({ "lines": [], "heard": 0, "gated": 0, "partial": null, "draft": null, "listening": false, "error": null }));
        assert_eq!(current["listening"], true);
        assert_eq!(current["heard"], 1);
        assert_eq!(current["lines"][0]["text"], "новый разговор");
    }

    fn unverified() -> Value {
        json!({
            "running": true, "lines": [], "error": null,
            "partial": { "start": 2.0, "text": "маркер четыре чужих слова", "segments": [{"start": 2.1, "end": 2.4}] },
            "draft": { "start": 2.0, "text": "маркер четыре чужих слова", "n": 2 }
        })
    }

    #[test]
    fn protected_interims_neither_release_a_poll_nor_reach_the_floor() {
        let zero = Instant::now() - Duration::from_secs(10);
        let later = Instant::now() + Duration::from_secs(30);
        for policy in [Interim::Pending, Interim::Since(zero + Duration::from_secs(3))] {
            let snapshot = AgentSnapshot::new(unverified(), Some(zero), policy);
            assert!(snapshot.reply(0, Some(0), later).is_none());
            let mut watch = FloorWatch::join(&snapshot);
            for extra in [json!({}), json!({"running": false}), json!({"error": "asr"}), json!({"lines": [{"typed": true, "text": "вопрос"}]})] {
                let mut state = unverified();
                state.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
                let snapshot = AgentSnapshot::new(state, Some(zero), policy);
                let until = if extra == json!({}) { Instant::now() } else { later };
                let reply = snapshot.reply(0, Some(0), until).unwrap();
                assert_eq!(reply["partial"], Value::Null);
                assert_eq!(reply["draft"], Value::Null);
                assert!(!reply.to_string().contains("маркер"));
                watch.poll(&snapshot, |_, _, _| panic!("unverified turn"));
                assert!(watch.base.is_none() && !watch.told);
            }
        }
    }

    #[test]
    fn only_a_new_accepted_voice_final_takes_the_floor_once() {
        let zero = Instant::now() - Duration::from_secs(30);
        let mut state = unverified();
        state["lines"] = json!([{"start": 0.0, "text": "старая фраза до подключения", "owner": true}]);
        let snapshot = AgentSnapshot::new(state.clone(), Some(zero), Interim::Pending);
        let mut watch = FloorWatch::join(&snapshot);
        watch.poll(&snapshot, |_, _, _| panic!("history or partial"));
        state["partial"] = Value::Null;
        state["draft"] = Value::Null;
        state["lines"].as_array_mut().unwrap().extend([
            json!({"start": 2.0, "text": "маркер четыре чужих слова", "owner": false}),
            json!({"start": 4.0, "text": "фраза которую человек напечатал", "typed": true, "owner": false}),
            json!({"start": 5.0, "text": "студия услышала свою фразу", "echo": true, "owner": true}),
            json!({"start": 6.0, "text": "кхм кхм", "owner": true}),
            json!({"start": 7.0, "text": "короткий шум", "owner": true}),
        ]);
        let snapshot = AgentSnapshot::new(state.clone(), Some(zero), Interim::Pending);
        watch.poll(&snapshot, |_, _, _| panic!("not an interruption"));
        let reply = snapshot.reply(1, Some(0), Instant::now()).unwrap();
        assert_eq!(reply["gated"], 1);
        assert_eq!(reply["heard"], 5);
        assert_eq!(reply["lines"][0]["typed"], true);
        assert_eq!(reply["lines"][1]["echo"], true);
        assert!(!reply.to_string().contains("маркер"));

        state["lines"].as_array_mut().unwrap().push(json!({"start": 9.0, "text": "расскажи мне про озеро", "owner": true}));
        for policy in [Interim::Pending, Interim::Since(zero + Duration::from_secs(11))] {
            let accepted = AgentSnapshot::new(state.clone(), Some(zero), policy);
            let mut raised = Vec::new();
            for _ in 0..2 {
                watch.poll(&accepted, |text, words, start| raised.push((text.to_string(), words, start)));
            }
            assert_eq!(raised, [("расскажи мне про озеро".to_string(), 4, Some(9.0))]);
            watch = FloorWatch::join(&snapshot);
        }
        state["running"] = json!(false);
        watch.poll(&AgentSnapshot::new(state, Some(zero), Interim::Pending), |_, _, _| panic!("stopped"));
    }

    #[test]
    fn protection_and_restarting_reset_growth_even_at_the_same_start() {
        let zero = Instant::now() - Duration::from_secs(10);
        let mut state = unverified();
        state["partial"]["text"] = json!("подожди немного");
        let short = AgentSnapshot::new(state.clone(), Some(zero), Interim::Open);
        let mut watch = FloorWatch::join(&short);
        watch.poll(&short, |_, _, _| panic!("first sighting"));
        assert_eq!(watch.base, Some(2));
        watch.poll(&AgentSnapshot::new(unverified(), Some(zero), Interim::Pending), |_, _, _| panic!("hidden growth"));
        assert!(watch.base.is_none() && !watch.told);
        state["partial"]["text"] = json!("подожди немного пожалуйста");
        let held = AgentSnapshot::new(state.clone(), Some(zero), Interim::Since(zero + Duration::from_secs(3)));
        watch.poll(&held, |_, _, _| panic!("old turn after opening"));
        assert!(held.reply(0, Some(0), Instant::now() + Duration::from_secs(30)).is_none());
        let restarted = AgentSnapshot::new(state, Some(zero + Duration::from_secs(5)), Interim::Open);
        let mut watch = FloorWatch::join(&restarted);
        watch.poll(&restarted, |_, _, _| panic!("growth from an earlier conversation"));
        assert_eq!(watch.base, Some(3));
    }

    #[test]
    fn open_draft_and_growing_partial_are_early_but_do_not_repeat() {
        let zero = Instant::now() - Duration::from_secs(10);
        let later = Instant::now() + Duration::from_secs(30);
        for policy in [Interim::Open, Interim::Since(zero + Duration::from_secs(1))] {
            let mut state = unverified();
            state["partial"]["text"] = json!("погоди минутку");
            let snapshot = AgentSnapshot::new(state.clone(), Some(zero), policy);
            let reply = snapshot.reply(0, Some(1), later).unwrap();
            assert_eq!(reply["draft"], state["draft"]);
            assert_eq!(reply["partial"], state["partial"]);
            assert!(snapshot.reply(0, Some(2), later).is_none());
            let mut watch = FloorWatch::join(&snapshot);
            watch.poll(&snapshot, |_, _, _| panic!("short static partial"));
            state["partial"]["text"] = json!("погоди минутку пожалуйста");
            let growing = AgentSnapshot::new(state.clone(), Some(zero), policy);
            let mut raised = 0;
            watch.poll(&growing, |_, words, _| {
                assert_eq!(words, 3);
                raised += 1;
            });
            assert_eq!(raised, 1);
            watch.poll(&growing, |_, _, _| panic!("repeated partial"));
            state["partial"] = Value::Null;
            state["draft"] = Value::Null;
            watch.poll(&AgentSnapshot::new(state.clone(), Some(zero), policy), |_, _, _| panic!("pause"));
            assert!(watch.base.is_none() && !watch.told);
            let mut resumed = state.clone();
            resumed["partial"] = json!({"start":2.0,"text":"погоди ещё минутку пожалуйста"});
            watch.poll(&AgentSnapshot::new(resumed, Some(zero), policy), |_, _, _| panic!("repeated after switch"));
            state["lines"] = json!([{"start": 2.0, "text": "погоди ещё минутку пожалуйста", "owner": true}]);
            watch.poll(&AgentSnapshot::new(state, Some(zero), policy), |_, _, _| panic!("repeated final"));
        }
    }

    #[tokio::test]
    async fn every_line_heard_reaches_the_agent_and_echo_is_a_mark_not_a_gap() {
        let _slot = crate::listening::recognition::TEST_SLOT.lock().unwrap_or_else(|p| p.into_inner());
        eight_phrases(Instant::now());
        let all = next(0).await;
        let lines = all["lines"].as_array().unwrap();
        assert_eq!(all["heard"], lines.len(), "heard counts the lines there are to get: {all}");
        assert_eq!(lines.len(), 8, "every line but the one the voice gate held back: {all}");
        assert_eq!(all["gated"], 1);
        let numbers: Vec<u64> = lines.iter().map(|l| l["n"].as_u64().unwrap()).collect();
        assert_eq!(numbers, (1..=8).collect::<Vec<u64>>());
        let echo: Vec<bool> = lines.iter().map(|l| l["echo"] == true).collect();
        assert_eq!(echo, [false, false, true, false, false, false, false, false], "only the studio's phrase heard back while it sounded: {all}");
        assert_eq!(lines[4]["text"], "Как устроен голосовой тренажёр", "the person repeating the studio's words after it is the person");
        assert_eq!(lines[7]["typed"], true);
        for after in 0..=8 {
            let got = next(after).await;
            assert_eq!(got["heard"], 8);
            assert_eq!(got["lines"].as_array().unwrap().len(), 8 - after, "after {after}: {got}");
        }
        crate::listening::recognition::end_for_test();
    }

    #[tokio::test]
    async fn a_stop_in_the_window_holds_until_the_person_speaks_and_ends_with_the_conversation() {
        let _slot = crate::listening::recognition::TEST_SLOT.lock().unwrap_or_else(|p| p.into_inner());
        let zero = eight_phrases(Instant::now());
        assert_eq!(heard_count(), 7, "the person's lines, the studio's echo left out");
        *HUSHED_AT.lock().unwrap() = Some(heard_count());
        assert!(hushed(), "the person stopped the speech and said nothing since");
        // the microphone turned off and on: a new conversation, nothing heard in it yet
        crate::listening::recognition::conversation_for_test(zero, &[]);
        assert!(!hushed(), "a new conversation does not keep the old one's stop");
        assert_eq!(*HUSHED_AT.lock().unwrap(), None);
        *HUSHED_AT.lock().unwrap() = Some(heard_count());
        crate::listening::recognition::conversation_for_test(zero, &[(1.0, 2.0, "дальше", false, true)]);
        assert!(!hushed(), "the person's next phrase lets the agent speak");
        crate::listening::recognition::end_for_test();
    }

    /// A stop cuts off the phrase whose sound still plays (voiced already) and the ones not voiced yet; the
    /// phrase heard to its end stays said.
    #[test]
    fn a_stop_marks_the_phrase_still_sounding_as_interrupted() {
        let dir = tempfile::tempdir().unwrap();
        let mut project = sp::from_text("talk", "", "n");
        project.chapters[0].blocks = ["Первая фраза.", "Вторая фраза.", "Третья фраза."].iter().map(|t| sp::Block { id: sp::new_id(), text: t.to_string(), ..Default::default() }).collect();
        let ids: Vec<String> = project.blocks().map(|b| b.id.clone()).collect();
        assert_eq!(ids.len(), 3, "{ids:?}");
        for id in &ids[..2] {
            let b = project.block_mut(id).unwrap();
            b.takes.push(sp::Take { n: 1, ..Default::default() });
            b.active = Some(1);
        }
        let sid = sp::new_id();
        crate::speech::save(dir.path(), &sid, &project).unwrap();
        let now = Instant::now();
        super::super::live::air_for_test(&sid, &ids[0], now - Duration::from_secs(9), now - Duration::from_secs(4));
        super::super::live::air_for_test(&sid, &ids[1], now - Duration::from_secs(4), now + Duration::from_secs(6));
        mark_cut_off(dir.path(), &sid);
        let cut = INTERRUPTED.lock().unwrap();
        assert!(!cut.contains_key(&ids[0]), "heard to its end");
        assert!(cut.contains_key(&ids[1]), "its sound was still playing");
        assert!(cut.contains_key(&ids[2]), "not voiced yet");
    }

    /// A phrase whose voicing failed has nothing to sound: a stop does not mark it interrupted, and it is told failed.
    #[test]
    fn a_failed_phrase_stays_failed_after_a_stop() {
        let dir = tempfile::tempdir().unwrap();
        let mut project = sp::from_text("talk", "", "n");
        let failed = sp::Block { id: sp::new_id(), text: "Не вышло.".into(), error: Some(sp::BlockError { key: "k".into(), text: "engine fell".into() }), ..Default::default() };
        let waiting = sp::Block { id: sp::new_id(), text: "Ещё не озвучена.".into(), ..Default::default() };
        project.chapters[0].blocks = vec![failed.clone(), waiting.clone()];
        let sid = sp::new_id();
        crate::speech::save(dir.path(), &sid, &project).unwrap();
        mark_cut_off(dir.path(), &sid);
        assert!(!INTERRUPTED.lock().unwrap().contains_key(&failed.id), "nothing of it sounds or will");
        assert!(INTERRUPTED.lock().unwrap().contains_key(&waiting.id));
        INTERRUPTED.lock().unwrap().insert(failed.id.clone(), Instant::now());
        assert_eq!(phrase_state(&failed), "failed", "failed is told before interrupted");
        assert_eq!(phrase_state(&waiting), "interrupted");
    }

    /// The studio is not «speaking» because of a phrase that failed or that no window is there to play: no false turn,
    /// ducking or automatic stop in the silence.
    #[test]
    fn a_failed_phrase_or_no_window_is_not_speech_on_its_way() {
        let _air = super::super::live::AIR_TEST.lock().unwrap_or_else(|p| p.into_inner());
        super::super::live::quiet_window();
        let dir = tempfile::tempdir().unwrap();
        let mut project = sp::from_text("talk", "", "n");
        let failed = sp::Block { id: sp::new_id(), text: "Не вышло.".into(), error: Some(sp::BlockError { key: "k".into(), text: "engine fell".into() }), ..Default::default() };
        project.chapters[0].blocks = vec![failed.clone()];
        let sid = sp::new_id();
        crate::speech::save(dir.path(), &sid, &project).unwrap();
        SAID.lock().unwrap().push((Instant::now(), sid.clone(), failed.id.clone(), failed.text.clone()));
        let window = super::super::live::player_for_test();
        assert!(!speaking(dir.path()), "a failed phrase is not on its way");
        let mut voiced = sp::Block { id: sp::new_id(), text: "Готова.".into(), ..Default::default() };
        voiced.takes.push(sp::Take { n: 1, ..Default::default() });
        voiced.active = Some(1);
        project.chapters[0].blocks.push(voiced.clone());
        crate::speech::save(dir.path(), &sid, &project).unwrap();
        SAID.lock().unwrap().push((Instant::now(), sid.clone(), voiced.id.clone(), voiced.text.clone()));
        assert!(speaking(dir.path()), "a voiced phrase the window has not played yet is on its way");
        drop(window);
        assert!(!speaking(dir.path()), "no window to play it");
        SAID.lock().unwrap().retain(|(_, s, _, _)| *s != sid);
    }

    #[test]
    fn chinese_phrases_end_at_their_own_marks() {
        let mut buf = "你好。今天天气很好！".to_string();
        assert_eq!(cut(&mut buf, false), ["你好。", "今天天气很好！"]);
    }

    #[test]
    fn a_quote_closing_the_phrase_stays_with_it() {
        let mut buf = "Он сказал: «Иду!» Потом ушёл".to_string();
        assert_eq!(cut(&mut buf, false), ["Он сказал: «Иду!»"]);
    }
}
