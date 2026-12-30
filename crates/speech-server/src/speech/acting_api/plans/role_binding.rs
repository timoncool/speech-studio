use super::{CharacterProfile, Performance, SpeechProject, Version};

pub(super) fn create(book: &mut SpeechProject, block_id: &str, speaker: &str) -> Result<String, String> {
    if speaker.trim().is_empty() || speaker.chars().any(char::is_control)
        || book.cast.get(speaker).is_none_or(|voice| voice.trim().is_empty())
        || book.performance.iter().flat_map(|d| d.characters.iter().flatten()).any(|r| r.speaker == speaker)
    {
        return Err("role_mismatch".into());
    }
    {
        let mut matches = book.blocks().filter(|b| b.id == block_id);
        let block = matches.next().ok_or("missing_block")?;
        if block_id.trim().is_empty() || matches.next().is_some() || block.hidden || block.text.trim().is_empty() {
            return Err("missing_block".into());
        }
        if block.speaker != speaker { return Err("role_mismatch".into()); }
    }
    let doc = book.performance.get_or_insert_with(|| Performance {
        schema: Version, characters: None, styles: None, samples: None, scenes: None,
        bindings: None, plans: None, takes: None,
    });
    let id = crate::speech::project::new_id();
    doc.characters.get_or_insert_with(Vec::new).push(CharacterProfile {
        id: id.clone(), speaker: speaker.into(), traits: Vec::new(), moods: Default::default(),
        default_style_rev: None, locks: Vec::new(), speech_lang: None,
        overrides: Default::default(), calibrations: Vec::new(),
    });
    book.validate_performance()?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{app, speech::{self, project}, AppState};
    use axum::http::{Method, StatusCode};
    use serde_json::{json, Value};
    use std::fs;
    use tower::ServiceExt;
    use uuid::Uuid;

    #[test]
    fn requires_a_visible_assigned_line_and_preserves_existing_profiles_and_bindings() {
        let mut book = project::from_text("Book", "Hello.\n\nHello.", "A");
        book.chapters[0].blocks[0].id = "one".into();
        book.chapters[0].blocks[1].speaker = "B".into();
        book.performance = Some(serde_json::from_value(json!({
            "schema":1,"characters":[{"id":"old","speaker":"B","traits":["quiet"],"moods":{},
                "locks":[],"overrides":{},"calibrations":[]}],
            "bindings":[{"schema":1,"blockId":"one","mode":"inherit"}]
        })).unwrap());
        let before = book.performance.clone();
        assert!(create(&mut book, "one", "A").is_err());
        book.cast.insert("A".into(), "shared".into());
        book.chapters[0].blocks[0].hidden = true;
        assert!(create(&mut book, "one", "A").is_err());
        book.chapters[0].blocks[0].hidden = false;
        book.chapters[0].blocks[0].text = " ".into();
        assert!(create(&mut book, "one", "A").is_err());
        assert_eq!(book.performance, before);
        book.chapters[0].blocks[0].text = "Hello.".into();
        create(&mut book, "one", "A").unwrap();
        book.performance.as_mut().unwrap().characters.as_mut().unwrap().pop();
        assert_eq!(book.performance, before);
    }

    #[tokio::test]
    async fn first_role_through_author_route() {
        if !crate::mcp::isolated_test("speech::acting_api::plans::role_binding::tests::first_role_through_author_route") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("acting.json"), br#"{"m1":true,"m2":false}"#).unwrap();
        let mut book = project::from_text("Book", "Hello.\n\nHello.", "A");
        book.chapters[0].blocks[0].id = "one".into();
        book.chapters[0].blocks[1].id = "two".into();
        book.chapters[0].blocks[1].speaker = "B".into();
        for speaker in ["A", "B"] { book.cast.insert(speaker.into(), "shared".into()); }
        speech::save(&workspace, "book", &book).unwrap();
        assert!(speech::load(&workspace, "book").unwrap().performance.is_none());
        let file = speech::project_path(&workspace, "book");
        let before = fs::read(&file).unwrap();
        app::service::record_port(8797);
        let router = crate::build_router(AppState::new(root.path()));
        let open = AppState::author_performance_request(8797, "book", "edit", None, Some(1), false).unwrap();
        let response = router.clone().oneshot(open).await.unwrap();
        let nonce = response.headers()["x-acting-nonce"].to_str().unwrap().to_owned();
        let decode = async |response: axum::response::Response| -> Value {
            assert_eq!(response.status(), StatusCode::OK);
            serde_json::from_slice(&axum::body::to_bytes(response.into_body(), 65536).await.unwrap()).unwrap()
        };
        assert!(decode(response).await["blocks"][0]["role_id"].is_null());
        let command = |rev: u64, block: &str, speaker: &str| json!({
            "expected_revision":rev,"request_id":Uuid::new_v4().to_string(),
            "action":{"create_role":{"block_id":block,"speaker":speaker,"confirmed":true}}
        });
        let post = |body: &Value| {
            let mut request = AppState::author_performance_request(8797, "book", "edit", Some(&nonce),
                body["expected_revision"].as_u64(), false).unwrap();
            *request.method_mut() = Method::POST;
            *request.uri_mut() = "/projects/book/performance/style-plan".parse().unwrap();
            request.headers_mut().insert("content-type", "application/json".parse().unwrap());
            *request.body_mut() = axum::body::Body::from(body.to_string());
            request
        };
        let first = command(1, "one", "A");
        let send = |body: &Value| router.clone().oneshot(post(body));
        let foreign_actor = app::RequestContext::new("agent".into(), None).run(send(&first)).await.unwrap();
        assert_eq!(foreign_actor.status(), StatusCode::FORBIDDEN);
        let mut foreign = post(&first);
        foreign.headers_mut().insert("x-acting-editor", "other".parse().unwrap());
        assert_eq!(router.clone().oneshot(foreign).await.unwrap().status(), StatusCode::FORBIDDEN);
        let mut agent = post(&first);
        agent.headers_mut().insert("x-speech-agent", "1".parse().unwrap());
        assert_eq!(router.clone().oneshot(agent).await.unwrap().status(), StatusCode::FORBIDDEN);
        let mut forged = command(1, "one", "A");
        forged["action"]["create_role"]["character_id"] = json!("fake");
        assert_eq!(send(&forged).await.unwrap().status(), StatusCode::BAD_REQUEST);
        let mut unconfirmed = command(1, "one", "A");
        unconfirmed["action"]["create_role"]["confirmed"] = json!(false);
        for invalid in [unconfirmed, command(1, "one", "B")] {
            assert_eq!(send(&invalid).await.unwrap().status(), StatusCode::CONFLICT);
        }
        assert_eq!(fs::read(&file).unwrap(), before);
        let a = decode(send(&first).await.unwrap()).await;
        assert_eq!(a["rev"], 2);
        assert_eq!(decode(send(&first).await.unwrap()).await, a);
        for invalid in [command(1, "two", "B"), command(2, "one", "A")] {
            assert_eq!(send(&invalid).await.unwrap().status(), StatusCode::CONFLICT);
        }
        let b = decode(send(&command(2, "two", "B")).await.unwrap()).await;
        assert_eq!(b["rev"], 3);
        assert_ne!(a["character_id"], b["character_id"]);
        let mut saved = speech::load(&workspace, "book").unwrap();
        assert_eq!(saved.cast, book.cast);
        let doc = saved.performance.as_ref().unwrap();
        assert_eq!(doc.characters.as_ref().unwrap().len(), 2);
        assert!(doc.bindings.is_none() && doc.samples.is_none() && doc.styles.is_none());
        saved.cast.insert("A".into(), "different".into());
        speech::save(&workspace, "book", &saved).unwrap();
        let discover = AppState::author_performance_request(8797, "book", "edit", Some(&nonce), Some(4), false).unwrap();
        let view = decode(router.oneshot(discover).await.unwrap()).await;
        assert_eq!(view["blocks"][0]["role_id"], a["character_id"]);
        assert_eq!(view["blocks"][1]["role_id"], b["character_id"]);
    }
}
