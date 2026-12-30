use super::*;
use serde_json::json;

impl Input {
    pub(in crate::speech) fn diagnose(&self, p: &SpeechPaths) -> Value {
        self.diagnostic(tts_host::fixture_build(&p.models_root, self.mode))
    }

    pub(super) fn diagnostic(&self, build: Result<tts_host::FixtureBuild, String>) -> Value {
        let expected = match (&build, self.mode) {
            (Err(_), Mode::Compat) => None,
            _ => Some(self.expected()),
        };
        json!({
            "id": self.id, "mode": self.mode, "source": self.source, "engine_text": self.engine_text,
            "expected_effective_text": expected, "available": build.is_ok(),
            "dll_sha256": build.as_ref().ok().map(|b| &b.digest),
            "reason": build.err(), "delivery": null, "quality": null,
        })
    }
}

pub(crate) struct Permit {
    input: Input,
    build: tts_host::FixtureBuild,
    params: tts_host::Params,
    pub(in crate::speech) voice_revision: String,
    binding: String,
}

impl Permit {
    pub(in crate::speech) fn issue(
        p: &SpeechPaths, pid: &str, book: &SpeechProject, b: &Block, n: u32, spoken: Option<&str>,
    ) -> Result<Option<Self>, String> {
        if book.settings.drama_ipa_mode.is_none() { return Ok(None); }
        if n != 1 || spoken.is_some() || !b.takes.is_empty() || crate::jobs::current().is_none() {
            return Err(INVALID.into());
        }
        let (input, _) = prepared(p, book, b)?;
        let voice = book.settings.voice.as_deref().ok_or("drama_needs_voice")?;
        let build = tts_host::fixture_build(&p.models_root, input.mode)?;
        let voice_revision = crate::voices::VoiceGeneration::read(&p.voices_dir, voice)?
            .ok_or("drama_needs_voice")?.signature();
        let permit = Self {
            input, build, params: book.settings.params.clone(), voice_revision,
            binding: super::super::drama_ipa_provenance::binding(pid, book, b)?,
        };
        permit.check_saved(p, pid, b)?;
        Ok(Some(permit))
    }

    pub(in crate::speech) fn check_saved(&self, p: &SpeechPaths, pid: &str, b: &Block) -> Result<(), String> {
        let saved = storage::load(&p.workspace, pid)?;
        drama_ipa_receipt::reopen(p, pid, &saved)?;
        let row = saved.blocks().find(|row| row.id == b.id).ok_or(INVALID)?;
        let (current, _) = prepared(p, &saved, row)?;
        if current != self.input || !row.takes.is_empty()
            || super::super::drama_ipa_provenance::binding(pid, &saved, row)? != self.binding
            || !saved.blocks().any(|row| row == b)
        {
            return Err(INVALID.into());
        }
        Ok(())
    }

    pub(crate) fn build(&self) -> &tts_host::FixtureBuild { &self.build }
    pub(in crate::speech) fn input(&self) -> &Input { &self.input }

    pub(crate) fn check_request(&self, req: &tts_host::Request) -> Result<(), String> {
        if req.text != self.input.engine_text || req.lang != "ru" || req.instruct.is_some()
            || req.preset.is_some() || req.ref_wav.is_none() || req.ref_text.is_none_or(|t| t.trim().is_empty())
            || req.params != &self.params || req.pace != 1.0
        {
            return Err(INVALID.into());
        }
        Ok(())
    }
}
