use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Instant;

use super::{lib, preview_root, Preview, AUDIO_FILE, METADATA_FILE, PREVIEW_LIFETIME};
use crate::voices::api::REFERENCES;
use crate::voices::{snapshot::{self, VoiceSnapshot}, VoicePaths};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

type Tickets = HashMap<PathBuf, Arc<Ticket>>;
static TICKETS: LazyLock<Mutex<Tickets>> = LazyLock::new(Default::default);

fn gone() -> String {
    t!("voice-transfer-gone")
}

pub(super) struct Ticket {
    owner: String,
    expires: Instant,
    audio: blake3::Hash,
    metadata: blake3::Hash,
    legacy: Option<VoiceSnapshot>,
    pub(super) conversion: Option<super::conversion::Binding>,
    sampled: std::sync::atomic::AtomicBool,
    saved: Mutex<bool>,
}

impl Ticket {
    pub(super) fn new(sample: &Path, metadata: &[u8], legacy: Option<VoiceSnapshot>) -> Result<Self, String> {
        let audio = snapshot::sidecar_bytes(sample)?.ok_or_else(gone)?;
        Ok(Self {
            owner: crate::app::current_actor(),
            expires: Instant::now() + PREVIEW_LIFETIME,
            audio: blake3::hash(&audio),
            metadata: blake3::hash(metadata),
            legacy,
            conversion: None,
            sampled: Default::default(),
            saved: Mutex::new(false),
        })
    }

    fn read(&self, owner: &str, dir: &Path) -> Result<(Preview, Vec<u8>), String> {
        if owner.is_empty() || self.owner != owner || Instant::now() >= self.expires {
            return Err(gone());
        }
        let metadata = snapshot::sidecar_bytes(&dir.join(METADATA_FILE))?.ok_or_else(gone)?;
        let audio = snapshot::sidecar_bytes(&dir.join(AUDIO_FILE))?.ok_or_else(gone)?;
        if blake3::hash(&metadata) != self.metadata || blake3::hash(&audio) != self.audio {
            return Err(lib::CHANGED.into());
        }
        Ok((serde_json::from_slice(&metadata).map_err(|e| e.to_string())?, audio))
    }
}

pub(super) fn register(
    voices: &Path, dir: tempfile::TempDir, ticket: Ticket,
) -> Result<Value, String> {
    if let Some(source) = &ticket.legacy {
        if !snapshot::same_snapshot_in(voices, source)? {
            return Err(lib::CHANGED.into());
        }
    }
    let _locks = ticket.conversion.as_ref().map(|binding| binding.locks()).transpose()?;
    let path = dir.path().to_owned();
    let mut tickets = TICKETS.lock().map_err(|e| e.to_string())?;
    tickets.retain(|_, t| Instant::now() < t.expires);
    let result = super::commit(dir)?;
    tickets.insert(path, Arc::new(ticket));
    Ok(result)
}

#[cfg(test)]
pub(in crate::voices) use tests::trial as test_trial;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voices::ref_selection::tests::fixture;
    use std::fs;

    pub(in crate::voices) fn trial(p: &VoicePaths, reference: &str, mode: &str, seed: u64) -> String {
        let audio = crate::engines::tts_host::Synth {
            samples: vec![0.25; 16000], sr: 16000, seed, temperature: 0.7,
            seconds: 1.0, defects: vec![], flawed: None, reference_digest: None,
        };
        let recipe = json!({
            "reference_id":reference, "voice":"A", "source":"current",
            "generation":REFERENCES.reviewed(p, &crate::app::current_actor(), reference, |_, generation| Ok(generation.to_owned())).unwrap(),
            "revision":lib::voice_revision(&p.voices_dir, "A").unwrap(),
            "span":0..16000, "rate":16000, "mode":mode,
            "ref_text":(mode == "ref_text").then_some("Source"),
            "seed":seed, "params":crate::engines::tts_host::Params {
                seed, seed_mode: "fixed".into(), ..Default::default()
            },
            "engine":crate::engines::qwen_tts::ENGINE, "version":"1", "lang":"en",
            "automatic_stress":false, "engine_text":"Trial", "temperature":0.7
        });
        super::super::finish(&p.voices_dir, lib::VoiceCard::default(), "en", "Trial", audio,
            &|_| {}, Some(recipe), || Ok(())).unwrap()["id"].as_str().unwrap().into()
    }

    #[tokio::test]
    async fn original_and_trials_share_owner_and_only_a_mode_change_is_comparable() {
        let (tmp, p) = fixture();
        let owner = crate::app::current_actor();
        let reference = REFERENCES.prepare(&p, &owner, serde_json::from_value(json!({
            "name":"A","source":"current","span":{"start":0,"end":16000},"lang":"en","draft":"Source"
        })).unwrap()).unwrap()["reference_id"].as_str().unwrap().to_owned();
        let first = trial(&p, &reference, "timbre", 0);
        let second = trial(&p, &reference, "ref_text", 0);
        let path = tmp.path().join("listen.wav");
        for id in [&reference, &first, &second] {
            assert!(sample(&p, "other", id, &path).is_err());
            sample(&p, &owner, id, &path).unwrap();
            let request = axum::http::Request::get("/voices/transfer/sample")
                .header("Range", "bytes=2-5").body(axum::body::Body::empty()).unwrap();
            let response = crate::app::serve_file_range(&path, request, None).await;
            assert_eq!(response.status(), 206);
            assert_eq!(axum::body::to_bytes(response.into_body(), 4).await.unwrap(), &fs::read(&path).unwrap()[2..6]);
        }
        assert!(reveal(&p, &owner, [&first, &second]).is_err());
        sampled(&p, &owner, &first).unwrap();
        sampled(&p, &owner, &second).unwrap();
        let result = reveal(&p, &owner, [&first, &second]).unwrap();
        assert_eq!(result["comparable"], true);
        assert!(keep_selected(&p, &owner, &second, "New", None, Some((&reference, "stale"))).is_err());
        assert!(!tmp.path().join("New.wav").exists());
        assert!(result.get("wespeaker").is_none() && result.get("winner").is_none());
        for other in [trial(&p, &reference, "timbre", 0), trial(&p, &reference, "ref_text", 1)] {
            sampled(&p, &owner, &other).unwrap();
            assert_eq!(reveal(&p, &owner, [&first, &other]).unwrap()["comparable"], false);
        }
        fs::write(preview_root(&p.voices_dir).join(&first).join(AUDIO_FILE), b"changed").unwrap();
        assert!(sample(&p, &owner, &first, &path).is_err());
        let generation = REFERENCES.reviewed(&p, &owner, &reference, |_, value| Ok(value.to_owned())).unwrap();
        fs::write(tmp.path().join("A.txt"), "changed").unwrap();
        assert!(keep_selected(&p, &owner, &second, "New", None, Some((&reference, &generation))).is_err());
        assert!(!tmp.path().join("New.wav").exists());
    }

    #[tokio::test]
    async fn reveal_over_http_requires_two_live_samples_from_the_author_window() {
        use axum::{body::{Body, to_bytes}, http::{Request, StatusCode}};
        use tower::ServiceExt;

        let (tmp, p) = fixture();
        let mut state = crate::AppState::new(tmp.path());
        state.voices_dir = p.voices_dir.clone();
        state.models_root = p.models_root.clone();
        let router = crate::build_router(state);
        let send = |window: &str, agent: bool, body: Value| {
            let mut request = Request::post("/voices/transfer/reveal")
                .header("host", "localhost").header("origin", "http://localhost")
                .header("content-type", "application/json").header("x-speech-window", window);
            if agent {
                request = request.header("x-speech-agent", "1");
            }
            router.clone().oneshot(request.body(Body::from(body.to_string())).unwrap())
        };
        let owner = "window:main";
        let reference = REFERENCES.prepare(&p, owner, serde_json::from_value(json!({
            "name":"A","source":"current","span":{"start":0,"end":16000},"lang":"en","draft":"Source"
        })).unwrap()).unwrap()["reference_id"].as_str().unwrap().to_owned();
        let expiring = REFERENCES.prepare(&p, owner, serde_json::from_value(json!({
            "name":"A","source":"current","span":{"start":0,"end":16000},"lang":"en","draft":"Source"
        })).unwrap()).unwrap()["reference_id"].as_str().unwrap().to_owned();
        let [first, second, same, different, stale] = crate::app::RequestContext::new(owner.into(), None)
            .run(async {
                [trial(&p, &reference, "timbre", 0), trial(&p, &reference, "ref_text", 0),
                 trial(&p, &reference, "timbre", 0), trial(&p, &reference, "ref_text", 1),
                 trial(&p, &expiring, "ref_text", 0)]
            }).await;
        let pair = json!({"ids":[second, first]});
        assert_eq!(send("main", true, pair.clone()).await.unwrap().status(), StatusCode::FORBIDDEN);
        assert_eq!(send("main", false, json!({"ids":[first,first]})).await.unwrap().status(), StatusCode::BAD_REQUEST);
        assert_eq!(send("other", false, json!({"ids":[first,second],"owner":owner})).await.unwrap().status(), StatusCode::BAD_REQUEST);
        for id in [&first, &second, &same, &different, &stale] {
            let request = Request::get(format!("/voices/transfer/sample?id={id}"))
                .header("host", "localhost").header("origin", "http://localhost")
                .header("x-speech-window", "main").body(Body::empty()).unwrap();
            let response = router.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert!(!to_bytes(response.into_body(), 100_000).await.unwrap().is_empty());
            if id == &first {
                assert_eq!(send("main", false, pair.clone()).await.unwrap().status(), StatusCode::GONE);
            }
        }
        let denied = send("other", false, pair.clone()).await.unwrap();
        assert_eq!(denied.status(), StatusCode::GONE);
        let error: Value = serde_json::from_slice(&to_bytes(denied.into_body(), 8192).await.unwrap()).unwrap();
        assert_eq!(error["error"], "transfer_gone");
        for (left, mode, comparable) in [
            (&second, "ref_text", true), (&same, "timbre", false),
            (&different, "ref_text", false), (&stale, "ref_text", false),
        ] {
            let response = send("main", false, json!({"ids":[left,first]})).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()["cache-control"], "no-store");
            let value: Value = serde_json::from_slice(&to_bytes(response.into_body(), 8192).await.unwrap()).unwrap();
            assert_eq!(value, json!({"ids":[left,first],"modes":[mode,"timbre"],"comparable":comparable}));
        }
        REFERENCES.expire(&expiring);
        assert_eq!(send("main", false, json!({"ids":[first,stale]})).await.unwrap().status(), StatusCode::GONE);
        let root = preview_root(&p.voices_dir);
        {
            let mut tickets = TICKETS.lock().unwrap();
            Arc::get_mut(tickets.get_mut(&root.join(&same)).unwrap()).unwrap().expires = Instant::now();
        }
        assert_eq!(send("main", false, json!({"ids":[first,same]})).await.unwrap().status(), StatusCode::GONE);
        fs::write(root.join(&different).join(AUDIO_FILE), b"changed").unwrap();
        assert_eq!(send("main", false, json!({"ids":[first,different]})).await.unwrap().status(), StatusCode::GONE);
        fs::write(tmp.path().join("A.txt"), "changed").unwrap();
        assert_eq!(send("main", false, pair).await.unwrap().status(), StatusCode::GONE);
    }

    fn legacy(p: &VoicePaths, expired: bool) -> String {
        let root = preview_root(&p.voices_dir);
        fs::create_dir_all(&root).unwrap();
        let dir = tempfile::Builder::new().prefix("").rand_bytes(20).tempdir_in(root).unwrap();
        let path = dir.path().join(AUDIO_FILE);
        fs::copy(p.voices_dir.join("A.wav"), &path).unwrap();
        let metadata = serde_json::to_vec(&Preview {
            card: lib::VoiceCard::default(), text: "Chosen".into(), recipe: None,
        }).unwrap();
        fs::write(dir.path().join(METADATA_FILE), &metadata).unwrap();
        let source = snapshot::capture(p, "A", "current").unwrap();
        let mut ticket = Ticket::new(&path, &metadata, Some(source)).unwrap();
        if expired {
            ticket.expires = Instant::now();
        }
        register(&p.voices_dir, dir, ticket).unwrap()["id"].as_str().unwrap().into()
    }

    #[test]
    fn selected_ticket_is_single_use_and_rechecks_parent_name_and_bytes() {
        let (tmp, p) = fixture();
        let owner = crate::app::current_actor();
        let expired = legacy(&p, true);
        assert!(keep(&p, &owner, &expired, "New", None).is_err());
        let id = legacy(&p, false);
        assert!(keep(&p, "other", &id, "New", None).is_err());
        assert!(keep(&p, &owner, &id, "New", Some(("B", "soft"))).is_err());
        fs::write(tmp.path().join("Taken.lab"), "taken").unwrap();
        assert!(keep(&p, &owner, &id, "taken", None).is_err());
        keep(&p, &owner, &id, "New", Some(("A", "soft"))).unwrap();
        assert_eq!(lib::read_card(tmp.path(), "New").unwrap().variant_of, "A");
        assert!(keep(&p, &owner, &id, "Again", None).is_err());
        assert!(!tmp.path().join("Again.wav").exists());
        let id = legacy(&p, false);
        keep(&p, &owner, &id, "Separate", None).unwrap();
        assert!(lib::read_card(tmp.path(), "Separate").unwrap().variant_of.is_empty());
        let id = legacy(&p, false);
        fs::write(preview_root(tmp.path()).join(&id).join(METADATA_FILE), b"{}").unwrap();
        assert!(keep(&p, &owner, &id, "Changed", None).is_err());
        let id = legacy(&p, false);
        fs::write(tmp.path().join("A.wav"), b"other").unwrap();
        assert!(keep(&p, &owner, &id, "Changed", None).is_err());
    }
}

fn checked<T>(
    p: &VoicePaths, owner: &str, id: &str,
    action: impl FnOnce(&Ticket, &VoiceSnapshot, Preview, Vec<u8>) -> Result<T, String>,
) -> Result<T, String> {
    if !super::valid_id(id) {
        return Err(gone());
    }
    let dir = preview_root(&p.voices_dir).join(id);
    let ticket = TICKETS.lock().map_err(|e| e.to_string())?.get(&dir).cloned().ok_or_else(gone)?;
    let (preview, audio) = ticket.read(owner, &dir)?;
    if let Some(binding) = &ticket.conversion {
        let _locks = binding.locks()?;
        return action(&ticket, &binding.source, preview, audio);
    }
    if let Some(source) = &ticket.legacy {
        let _namespace = lib::namespace_access(&p.voices_dir)?;
        let _child = lib::read_lock(&p.voices_dir, &source.name)?;
        let _parent = source.parent.as_ref().map(|v| lib::read_lock(&p.voices_dir, &v.name)).transpose()?;
        if !snapshot::same_snapshot(p, source)? {
            return Err(lib::CHANGED.into());
        }
        return action(&ticket, source, preview, audio);
    }
    let recipe = preview.recipe.as_ref().ok_or_else(gone)?;
    let reference = recipe["reference_id"].as_str().ok_or_else(gone)?.to_owned();
    REFERENCES.reviewed(p, owner, &reference, |review, generation| {
        let recipe = preview.recipe.as_ref().ok_or_else(gone)?;
        if recipe["generation"] != generation || recipe["voice"] != review.voice.name || recipe["source"] != review.voice.source
            || recipe["revision"] != review.voice.revision || recipe["span"] != json!(review.span)
            || recipe["rate"] != review.rate
            || (recipe["mode"] == "ref_text" && recipe["ref_text"].as_str() != review.draft.or(review.inherited))
        {
            return Err(lib::CHANGED.into());
        }
        action(&ticket, review.voice, preview, audio)
    })
}

/// Kept private: neither an arbitrary sample ID nor a second window's vote
/// confers permission to commit this trial to the library.
pub(in crate::voices) fn review_audio(
    p: &VoicePaths, owner: &str, id: &str, reference: &str, generation: &str,
) -> Result<Vec<u8>, String> {
    checked(p, owner, id, |ticket, _, preview, bytes| {
        let binding = preview.recipe.as_ref().ok_or_else(gone)?;
        if binding["reference_id"] != reference || binding["generation"] != generation
            || *ticket.saved.lock().map_err(|_| gone())?
        {
            return Err(gone());
        }
        Ok(bytes)
    })
}

pub(in crate::voices) fn sampled(p: &VoicePaths, owner: &str, id: &str) -> Result<(), String> {
    if super::valid_id(id) {
        let tickets = TICKETS.lock().map_err(|e| e.to_string())?;
        if let Some(ticket) = tickets.get(&preview_root(&p.voices_dir).join(id)) {
            if ticket.owner == owner && ticket.legacy.is_none() {
                ticket.sampled.store(true, std::sync::atomic::Ordering::Release);
            }
        }
    }
    Ok(())
}

pub(in crate::voices) fn sample(p: &VoicePaths, owner: &str, id: &str, path: &Path) -> Result<(), String> {
    if super::valid_id(id) {
        checked(p, owner, id, |_, _, _, bytes| std::fs::write(path, bytes).map_err(|e| e.to_string()))
    } else if owner.starts_with("transfer:") {
        // Only the author reviews the original cut; the tool can get a generated trial.
        Err(gone())
    } else {
        REFERENCES.reviewed(p, owner, id, |review, _| {
            crate::audio::wavio::write_mono_f32(path, review.samples, review.rate)
        })
    }
}

#[cfg(test)]
fn keep(
    p: &VoicePaths, owner: &str, id: &str, name: &str, variant: Option<(&str, &str)>,
) -> Result<Value, String> {
    keep_selected(p, owner, id, name, variant, None)
}

pub(in crate::voices) fn keep_selected(
    p: &VoicePaths, owner: &str, id: &str, name: &str, variant: Option<(&str, &str)>,
    binding: Option<(&str, &str)>,
) -> Result<Value, String> {
    checked(p, owner, id, |ticket, source, mut preview, audio| {
        if (ticket.conversion.is_some() && variant.is_some())
            || (preview.recipe.is_some() && !ticket.sampled.load(std::sync::atomic::Ordering::Acquire))
        {
            return Err(gone());
        }
        match (&preview.recipe, binding) {
            (None, None) => {}
            (Some(recipe), Some((reference, generation)))
                if recipe["reference_id"] == reference && recipe["generation"] == generation => {}
            _ => return Err(gone()),
        }
        let mut saved = ticket.saved.lock().map_err(|e| e.to_string())?;
        if *saved {
            return Err(gone());
        }
        if let Some((parent, label)) = variant {
            if parent != source.parent.as_ref().map_or(&source.name, |v| &v.name)
                || label.trim().is_empty() || label.chars().count() > 32 || label.chars().any(char::is_control)
            {
                return Err(t!("voice-ref-invalid"));
            }
            preview.card.variant_of = parent.into();
            preview.card.variant = label.trim().into();
        }
        let dir = preview_root(&p.voices_dir).join(id);
        let result = lib::save_transfer(&p.voices_dir, name, &preview.card, &preview.text, &audio,
            preview.recipe.is_some() && ticket.conversion.is_none(), source, || {
                if let Some(binding) = &ticket.conversion {
                    binding.verify()?;
                }
                ticket.read(owner, &dir).map(|_| ())
            }, || {
                if let Some(binding) = &ticket.conversion {
                    binding.verify()?;
                    ticket.read(owner, &dir)?;
                }
                Ok(())
            })?;
        *saved = true;
        Ok(result)
    })
}

pub(in crate::voices) fn reveal(p: &VoicePaths, owner: &str, ids: [&str; 2]) -> Result<Value, String> {
    if ids[0] == ids[1] {
        return Err(gone());
    }
    let load = |id: &str| checked(p, owner, id, |ticket, _, preview, _| {
        if ticket.conversion.is_some() || ticket.legacy.is_some()
            || !ticket.sampled.load(std::sync::atomic::Ordering::Acquire)
            || *ticket.saved.lock().map_err(|e| e.to_string())?
        {
            return Err(gone());
        }
        let recipe = preview.recipe.ok_or_else(gone)?;
        let engine = recipe["engine"].as_str().and_then(crate::engines::get).ok_or_else(gone)?;
        let params: crate::engines::tts_host::Params =
            serde_json::from_value(recipe["params"].clone()).map_err(|_| gone())?;
        if engine.clone != "ref_text" || !crate::engines::supports(&engine, &preview.card.lang)
            || (engine.ref_text_required && recipe["mode"] != "ref_text")
            || params.checked().is_err() || params.seed_mode != "fixed" || recipe["seed"].as_u64() != Some(params.seed)
            || recipe["params"] != json!(params) || recipe["lang"] != preview.card.lang
            || !recipe["temperature"].is_number() || !recipe["automatic_stress"].is_boolean()
            || ["version", "engine_text", "lang"].iter().any(|key| {
                recipe[*key].as_str().is_none_or(|value| value.trim().is_empty())
            })
        {
            return Err(gone());
        }
        Ok((preview.text, recipe, ticket.expires))
    });
    let (left_text, mut left, left_expiry) = load(ids[0])?;
    let (right_text, mut right, right_expiry) = load(ids[1])?;
    let mut measurements = Vec::new();
    let mut modes = Vec::new();
    for (id, recipe) in ids.into_iter().zip([&mut left, &mut right]) {
        let fields = recipe.as_object_mut().ok_or_else(gone)?;
        if let Some(score) = fields.remove("wespeaker").and_then(|v| v.as_f64()) {
            measurements.push(json!({"id":id, "score":score}));
        }
        let mode = fields.remove("mode").ok_or_else(gone)?;
        let transcript = fields.remove("ref_text").ok_or_else(gone)?;
        if !((mode == "timbre" && transcript.is_null())
            || (mode == "ref_text" && transcript.as_str().is_some_and(|s| !s.trim().is_empty())))
        {
            return Err(t!("voice-ref-invalid"));
        }
        modes.push(mode);
    }
    if Instant::now() >= left_expiry.min(right_expiry) {
        return Err(gone());
    }
    let comparable = modes[0] != modes[1] && left_text == right_text && left == right;
    let mut result = json!({"ids":ids, "modes":modes, "comparable":comparable});
    if !measurements.is_empty() {
        result["wespeaker"] = json!(measurements);
    }
    Ok(result)
}
