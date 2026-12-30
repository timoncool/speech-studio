use super::{capture::Access, AppState, HeaderMap};
use crate::audio::{media::acting_process as codec, wavio};
use crate::speech::{acting::raw_take::Reader, api, jobs, project};

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Slice {
    block_id: String,
    role_id: String,
    take: u32,
    cut: [usize; 2],
}

impl Slice {
    pub(super) fn listen(
        self, state: &AppState, headers: &HeaderMap, pid: String, revision: u64,
    ) -> Result<Vec<u8>, String> {
        let access = Access::bind(state, headers, pid.clone(), revision, self.block_id, Some(self.role_id))?;
        access.check_block(state, headers, None)?;
        let paths = api::paths(state);
        let book = jobs::acting::read_book(&paths, &pid, revision)?;
        let (_, bid) = access.target();
        let (entry, _) = book.acting_history(bid, self.take)?;
        let take = book.blocks().find(|b| b.id == bid).and_then(|b| b.takes.iter().find(|t| t.n == self.take))
            .filter(|t| project::recording_file(&t.file)).ok_or("missing recording")?;
        let dir = jobs::takes_dir(&paths, &pid);
        let path = dir.join(&take.file);
        if !dir.symlink_metadata().is_ok_and(|m| m.is_dir())
            || !path.symlink_metadata().is_ok_and(|m| m.is_file() && (take.bytes == 0 || m.len() == take.bytes))
        {
            return Err("invalid recording".into());
        }
        let held = crate::voices::RenderInput::open(&path)?;
        if entry.evaluator_version == "candidate-qc-v1" {
            let digest = codec::content_digest(&path, || {
                access.verify(state, headers).map_err(codec::FlacError::Cancelled)
            }).map_err(|e| e.to_string())?;
            if !take.file.ends_with(&format!("-{}.flac", digest.to_hex())) {
                return Err("changed candidate audio".into());
            }
        }
        let reader = Reader { state, headers, access: &access, cancelled: &crate::jobs::cancelled };
        let native = reader.take(self.take, self.cut)?;
        held.verify(&path)?;
        access.check_block(state, headers, None)?;
        Ok(wavio::encode_wav(&native.pcm, native.rate as i32, 1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{app, speech::{package, storage}};
    use crate::speech::acting_api::{audition::audio_reply, NONCE};
    use axum::http::StatusCode;
    use serde_json::{json, Value};
    use std::{fs, io::{Cursor, Read, Write}};
    use tower::ServiceExt;
    use uuid::Uuid;

    #[tokio::test]
    async fn leased_history() {
        if !crate::mcp::isolated_test("speech::acting_api::reattest::tests::leased_history") {
            return;
        }
        let source = tempfile::tempdir().unwrap();
        let paths = crate::speech::SpeechPaths {
            repo_root: source.path().into(), workspace: source.path().join("workspace"),
            voices_dir: source.path().join("voices"), models_root: source.path().join("models"),
        };
        let ws = &paths.workspace;
        let (book, sample_wav, local) = storage::performance_tests::recording(ws, "book");
        let sample = &book.performance.as_ref().unwrap().samples.as_ref().unwrap()[0];
        storage::with_writer(ws, "book", 1, |_| {
            storage::save_samples(ws, "book", &book, &[(sample, &sample_wav)])
        }).unwrap();
        fs::create_dir_all(ws.join("book/takes")).unwrap();
        let pcm: Vec<_> = (0..24000).map(|i| 0.2 * (i as f32 * 0.1).sin()).collect();
        let wav = wavio::encode_wav(&pcm, 24000, 1);
        fs::write(ws.join("book/takes/one.wav"), &wav).unwrap();
        let (name, _) = package::pack(&paths, "book", true).unwrap();
        let ordinary = fs::read(ws.join("book/exports").join(name)).unwrap();
        fs::remove_file(local).unwrap();

        // Use the same detached assets in both import formats, without a save dialog.
        let mut archive = zip::ZipArchive::new(Cursor::new(&ordinary)).unwrap();
        let manifest: package::Manifest = serde_json::from_reader(archive.by_name("manifest.json").unwrap()).unwrap();
        let mut personal = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        for asset in &manifest.assets {
            let mut data = Vec::new();
            archive.by_name(&asset.path).unwrap().read_to_end(&mut data).unwrap();
            personal.start_file(asset.path.as_str(), options).unwrap();
            personal.write_all(&data).unwrap();
        }
        personal.start_file("personal.json", options).unwrap();
        serde_json::to_writer(&mut personal, &json!({"version":1,"audio":true,"assets":manifest.assets,
            "groups":{"notes":true,"samples":false,"transcripts":false}})).unwrap();
        let personal = personal.finish().unwrap().into_inner();
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("acting.json"), br#"{"m1":true,"m2":false}"#).unwrap();
        let state = AppState::new(root.path());
        let dest = api::paths(&state);
        app::service::record_port(8797);
        let router = crate::build_router(state.clone());
        let send = |request| router.clone().oneshot(request);
        let (mut local_book, sample_wav, _) = storage::performance_tests::recording(&workspace, "local");
        let mut neighbor = crate::speech::from_text("Other", "Next.", "A").chapters[0].blocks[0].clone();
        neighbor.speaker = "A".into();
        local_book.chapters[0].blocks.push(neighbor);
        let sample = &local_book.performance.as_ref().unwrap().samples.as_ref().unwrap()[0];
        storage::with_writer(&workspace, "local", 1, |_| {
            storage::save_samples(&workspace, "local", &local_book, &[(sample, &sample_wav)])
        }).unwrap();
        fs::create_dir_all(workspace.join("local/takes")).unwrap();
        fs::write(workspace.join("local/takes/one.wav"), &wav).unwrap();
        let open = AppState::author_performance_request(8797, "local", "edit", None, Some(2), false).unwrap();
        let opened = send(open).await.unwrap();
        let lease = opened.headers()[NONCE].to_str().unwrap();
        let slice = json!({"block_id":"b17","role_id":"a","take":1,"cut":[100,2500]});
        let listen = |rev| AppState::author_audition_request(8797, "local", "edit", lease, rev, "audio", slice.clone()).unwrap();
        let original = audio_reply(send(listen(2)).await.unwrap()).await.unwrap();
        let saved = storage::load(&workspace, "local").unwrap();
        let mut changed = saved.clone();
        changed.chapters[0].blocks[1].text = "Changed.".into();
        changed.chapters[0].blocks[0].voice = Some("replacement".into());
        storage::save(&workspace, "local", &changed).unwrap();
        assert!(!send(listen(2)).await.unwrap().status().is_success());
        assert_eq!(audio_reply(send(listen(3)).await.unwrap()).await.unwrap(), original);
        storage::save(&workspace, "local", &saved).unwrap();
        assert!(!send(listen(2)).await.unwrap().status().is_success());
        assert_eq!(audio_reply(send(listen(4)).await.unwrap()).await.unwrap(), original);
        let mut previous = None::<String>;
        for bytes in [&ordinary, &personal] {
            let (pid, _) = package::unpack(&dest, bytes).unwrap();
            let dir = workspace.join(&pid);
            let rev = app::project_revision_at(&dir).unwrap();
            let open = AppState::author_performance_request(8797, &pid, "edit", None, Some(rev), false).unwrap();
            let response = send(open).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let nonce = response.headers()[NONCE].to_str().unwrap();
            let post = |action, body: Value| {
                AppState::author_audition_request(8797, &pid, "edit", nonce, rev, action, body).unwrap()
            };
            for case in ["absent","editor","agent","spoof","context"] {
                let mut request = post("audio", slice.clone());
                match case {
                    "absent" => { request.headers_mut().remove(NONCE); }
                    "editor" => { request.headers_mut().insert("x-acting-editor", "two".parse().unwrap()); }
                    "agent" => { request.headers_mut().insert("x-speech-agent", "1".parse().unwrap()); }
                    "spoof" => { request.headers_mut().insert("x-speech-window", "live".parse().unwrap()); }
                    _ => (),
                }
                let actor = if case == "context" { "agent" } else { "studio" };
                let denied = app::RequestContext::new(actor.into(), None).run(send(request)).await.unwrap();
                assert_eq!(denied.status(), StatusCode::FORBIDDEN, "{case}");
            }
            if let Some(old) = previous.replace(nonce.to_owned()) {
                let stale = AppState::author_audition_request(8797, &pid, "edit", &old, rev, "audio", slice.clone()).unwrap();
                assert_eq!(send(stale).await.unwrap().status(), StatusCode::FORBIDDEN);
            }
            let answer = send(post("audio", slice.clone())).await.unwrap();
            assert_eq!(answer.headers()["cache-control"], "no-store");
            assert_eq!(audio_reply(answer).await.unwrap(), original);
            let id = Uuid::new_v4().to_string();
            let check = json!({"request_id":id,"take":1,"accepted_losses":[]});
            assert_eq!(send(post("recheck", check)).await.unwrap().status(), StatusCode::CONFLICT);
            let accept = json!({"request_id":id,"confirmation":Uuid::new_v4().to_string()});
            assert_eq!(send(post("accept", accept)).await.unwrap().status(), StatusCode::CONFLICT);
            assert_eq!(app::project_revision_at(&dir).unwrap(), rev);
            let close = AppState::author_performance_request(8797, &pid, "edit", Some(nonce), None, true).unwrap();
            assert_eq!(send(close).await.unwrap().status(), StatusCode::NO_CONTENT);
            assert_eq!(send(post("audio", slice.clone())).await.unwrap().status(), StatusCode::FORBIDDEN);
        }
    }
}
