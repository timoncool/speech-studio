use super::slots::{Cancel, Check, Handler, Registration, Route, Session, Tts, Unit};
use super::Fields;
use crate::engines::acpp::AUDIO8;
use acpp_server::{Mode, SpeechRequest, VoiceRef};

pub(super) fn register() -> Vec<Registration> {
    vec![Registration {
        route: Route { engine: "audio.cpp", family: "audio8_tts", model: AUDIO8,
            task: "tts", mode: Mode::Streaming },
        unit: Unit::Builtin(AUDIO8),
        protocol: "audio8",
        abi: "gguf",
        verify: |row| {
            let package = super::synthesis::package(row, row["generation"].as_str().ok_or("identity_unknown")?)
                .map_err(|_| "package_incompatible")?;
            if package["release_id"] != row["release_id"] || package["files"] != row["files"]
                || package["files"][0]["missing"] == true
                || (!row["runningReleaseId"].is_null() && row["runningReleaseId"] != row["release_id"])
            {
                return Err("generation_changed");
            }
            Ok(())
        },
        handler: Handler::Tts(|snapshot, _| {
            snapshot.selection.checked(Some(AUDIO8))?;
            Ok(Box::new(Audio8))
        }),
    }]
}

struct Audio8;

impl Session<Tts> for Audio8 {
    fn process(&mut self, (mut request, fields): (SpeechRequest, Fields), cancelled: Cancel<'_>) -> Check<SpeechRequest> {
        if cancelled() { return Err("cancelled"); }
        if request.model != AUDIO8 { return Err("route_changed"); }
        if !matches!(&request.voice_ref, Some(VoiceRef::Path(path)) if !path.as_os_str().is_empty())
            || request.reference_text.as_ref().is_none_or(|text| text.trim().is_empty())
        {
            return Err("reference_text_required");
        }
        request.options = fields.into_iter().map(|(key, value)| (key, serde_json::json!(value))).collect();
        Ok(request)
    }
}
