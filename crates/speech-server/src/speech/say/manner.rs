use super::{archive, refuse, talk_voice_path, AppState, HeaderMap, IntoResponse, Json, Response, StatusCode, TalkVoice};
use crate::performance::types::{PerformanceSample, Purpose};
use crate::speech::{acting::style, roles, storage};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::Mutex};

static WRITE: Mutex<()> = Mutex::new(());

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Reference {
    id: String,
    rev: u32,
    purpose: Purpose,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Selection {
    role_id: String,
    character_id: String,
    style_rev: String,
    mood: Option<String>,
    samples: Vec<Reference>,
}

pub(super) fn present<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<Option<Selection>>, D::Error> {
    Option::deserialize(input).map(Some)
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Scope {
    window_id: String,
    project_id: String,
    revision: u64,
    role_id: String,
    character_id: String,
}

#[derive(Default, Serialize, Deserialize)]
struct Stored {
    #[serde(flatten)]
    voice: TalkVoice,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    manners: BTreeMap<String, (String, Selection)>,
}

impl Stored {
    fn load(st: &AppState) -> Result<Self, String> {
        match std::fs::read(talk_voice_path(&st.workspace)) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| e.to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.to_string()),
        }
    }

    fn save(&self, st: &AppState) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        crate::platform::fs::write_atomic(&talk_voice_path(&st.workspace), &bytes)
    }
}

pub(super) fn save_voice(st: &AppState, voice: &TalkVoice) -> Result<(), String> {
    let _lock = WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let mut stored = Stored::load(st)?;
    stored.voice = voice.clone();
    stored.voice.manner_scope = None;
    stored.save(st)
}

fn scope(st: &AppState) -> Result<Scope, &'static str> {
    let actor = crate::app::current_actor();
    let window = actor.strip_prefix("window:").ok_or("unavailable")?;
    let role_id = roles::current_id().ok_or("missing_contract")?;
    let (project_id, character_id) = roles::performance_link(&role_id).ok_or("missing_contract")?;
    if !crate::platform::workspace::is_pid(&project_id)
        || AppState::check_import(&st.workspace, &project_id).is_err()
        || archive::card(&st.workspace, &project_id).is_some()
    {
        return Err("unavailable");
    }
    let revision = crate::app::project_revision_at(&st.workspace.join(&project_id)).map_err(|_| "unavailable")?;
    Ok(Scope { window_id: window.to_owned(), project_id, revision, role_id, character_id })
}

fn available(dir: &std::path::Path, sample: &PerformanceSample) -> bool {
    if !sample.consent || sample.purpose != Purpose::Style || sample.check().is_err()
        || storage::check_sample_metadata(sample).is_err()
    {
        return false;
    }
    let Ok(op) = storage::operation_id(dir, sample) else { return false };
    matches!(dir.join(format!(".remove-{op}")).try_exists(), Ok(false))
        && dir.join(format!("performance-{op}.wav")).symlink_metadata().is_ok_and(|m| m.is_file() && m.len() > 0)
}

fn snapshot(st: &AppState, change: Option<&TalkVoice>) -> Result<Value, String> {
    let key = scope(st)?;
    if change.is_some_and(|v| v.manner_scope.as_ref() != Some(&key)) {
        return Err("stale_source".into());
    }
    let dir = st.workspace.join(&key.project_id);
    storage::with_writer(&st.workspace, &key.project_id, key.revision, |project| {
        project.validate_performance_pid(&key.project_id)?;
        let doc = project.performance.as_ref().ok_or("missing_contract")?;
        let profile = doc.characters.iter().flatten().find(|c| c.id == key.character_id).ok_or("missing_contract")?;
        let samples: Vec<_> = doc.samples.iter().flatten().filter(|s| s.purpose == Purpose::Style).collect();
        let validate = |selection: &Selection| -> Result<(), &'static str> {
            let binding = match &selection.mood {
                Some(id) => profile.moods.get(id),
                None => profile.default_style_rev.as_ref(),
            };
            if selection.role_id != key.role_id || selection.character_id != profile.id
                || binding != Some(&selection.style_rev) || style::revision(doc, &selection.style_rev).is_err()
            {
                return Err("stale_source");
            }
            let mut seen = std::collections::HashSet::new();
            for source in &selection.samples {
                let sample = samples.iter().find(|s| s.id == source.id && s.rev == source.rev).ok_or("stale_source")?;
                if !sample.consent { return Err("missing_consent"); }
                if !seen.insert(&source.id) || source.purpose != Purpose::Style || !available(&dir, sample) {
                    return Err("unavailable");
                }
            }
            Ok(())
        };
        let _lock = WRITE.lock().unwrap_or_else(|e| e.into_inner());
        let mut stored = Stored::load(st)?;
        if scope(st)? != key { return Err("stale_source".into()); }
        if let Some(request) = change {
            match request.manner.as_ref().ok_or("missing_contract")? {
                Some(selection) => {
                    validate(selection)?;
                    stored.manners.insert(key.role_id.clone(), (key.project_id.clone(), selection.clone()));
                }
                None => {
                    if stored.manners.get(&key.role_id).is_some_and(|(pid, previous)|
                        pid != &key.project_id || previous.character_id != key.character_id)
                    {
                        return Err("stale_source".into());
                    }
                    stored.manners.remove(&key.role_id);
                }
            }
            stored.save(st).map_err(|_| "save_failed")?;
        }
        let mut result = serde_json::to_value(&stored.voice).map_err(|e| e.to_string())?;
        result["manner"] = Value::Null;
        if let Some((pid, selection)) = stored.manners.get(&key.role_id) {
            if pid != &key.project_id {
                result["mannerReason"] = json!("stale_source");
            } else if let Err(reason) = validate(selection) {
                result["mannerReason"] = json!(reason);
            } else {
                result["manner"] = json!(selection);
            }
        }
        let styles: Vec<_> = profile.default_style_rev.iter().chain(profile.moods.values())
            .filter_map(|id| style::revision(doc, id).ok())
            .map(|s| json!({"id":s.id,"rev":s.rev,"purpose":s.purpose,"name":s.name})).collect();
        let sources: Vec<_> = samples.iter().map(|s| json!({
            "id":s.id,"rev":s.rev,"purpose":s.purpose,"storage":s.storage,"sampleLang":s.sample_lang,
            "availability":s.availability,"consent":s.consent,"available":available(&dir, s)
        })).collect();
        result["mannerScope"] = json!(key);
        result["savedRoleManners"] = json!({
            "profile":{"id":profile.id,"defaultStyleRev":profile.default_style_rev,"moods":profile.moods},
            "styles":styles,"samples":sources
        });
        Ok(result)
    })
}

pub(super) fn read(st: &AppState, voice: TalkVoice) -> Response {
    match snapshot(st, None) {
        Ok(reply) => Json(reply).into_response(),
        Err(error) => {
            let reason = if error == "missing_contract" { "missing_contract" } else { "unavailable" };
            Json(json!({"engine":voice.engine,"voice":voice.voice,"params":voice.params,
                "manner":null,"mannerReason":reason})).into_response()
        }
    }
}

pub(super) fn select(st: &AppState, headers: &HeaderMap, request: TalkVoice) -> Response {
    if !st.acting.current().m1 || crate::app::agent::by_agent(headers) {
        return refuse(StatusCode::FORBIDDEN, "unavailable", "unavailable");
    }
    match snapshot(st, Some(&request)) {
        Ok(reply) => {
            crate::speech::live::voice_chosen();
            Json(reply).into_response()
        }
        Err(error) => {
            let code = match error.as_str() {
                "missing_consent" => "missing_consent",
                "missing_contract" => "missing_contract",
                "stale_source" => "stale_source",
                "save_failed" => "save_failed",
                _ => "unavailable",
            };
            refuse(StatusCode::CONFLICT, code, code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absence_clear_and_revision_are_distinct() {
        let omitted: TalkVoice = serde_json::from_value(json!({"voice":"reader"})).unwrap();
        assert!(omitted.manner.is_none());
        let clear: TalkVoice = serde_json::from_value(json!({"manner":null})).unwrap();
        assert!(matches!(clear.manner, Some(None)));
        let mut choice = json!({"manner":{
            "roleId":"boss","characterId":"actor","styleRev":"soft@2","mood":null,
            "samples":[{"id":"one","purpose":"style"}]
        }});
        assert!(serde_json::from_value::<TalkVoice>(choice.clone()).is_err());
        choice["manner"]["samples"][0]["rev"] = json!(1);
        let request: TalkVoice = serde_json::from_value(choice.clone()).unwrap();
        assert!(matches!(request.manner, Some(Some(_))));
        choice["manner"]["samples"][0]["path"] = json!("private.wav");
        assert!(serde_json::from_value::<TalkVoice>(choice).is_err());
    }

    #[tokio::test]
    async fn disabled_mode_has_no_manner_and_refuses_writes() {
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let request: TalkVoice = serde_json::from_value(json!({"manner":null})).unwrap();
        assert_eq!(select(&state, &HeaderMap::new(), request).status(), StatusCode::FORBIDDEN);
        let response = crate::app::RequestContext::new("window:one".into(), None)
            .run(super::super::voice_get(axum::extract::State(state))).await;
        let body = axum::body::to_bytes(response.into_body(), 4096).await.unwrap();
        let voice: Value = serde_json::from_slice(&body).unwrap();
        assert!(voice.get("manner").is_none());
    }
}
