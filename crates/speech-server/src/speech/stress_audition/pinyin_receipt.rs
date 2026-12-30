use super::*;

#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Receipt {
    pid: String,
    pub(in crate::speech) bid: String,
    pub(in crate::speech) take: u32,
    source_take: u32,
    start: usize,
    end: usize,
    literal: String,
    requested_pinyin: String,
    lexical_hint: Option<String>,
    source_digest: String,
    source_audio: String,
    audio: String,
    binding: String,
    assessment: Option<Hearing>,
}

impl std::fmt::Debug for Receipt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PrivateReceipt")
    }
}

#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Hearing {
    Uncertain {},
    Reading { pinyin: String },
    Clear {},
}

fn binding(take: &project::Take) -> String {
    let identity = json!([take.n,take.file,take.created,take.source,take.voice,take.engine,
        take.key,take.seed,take.text,take.spoken_text,take.spoken_lang,take.cut,take.bytes]);
    blake3::hash(identity.to_string().as_bytes()).to_hex().to_string()
}

impl Receipt {
    pub(super) fn new(snapshot: &Value, take: &project::Take, digest: blake3::Hash) -> Result<Self, String> {
        let s: mandarin::Selection = serde_json::from_value(snapshot["selection"].clone()).map_err(|_| "invalid_selection")?;
        let field = |key: &str| snapshot[key].as_str().ok_or("missing_contract");
        Ok(Self {
            pid: field("pid")?.into(), bid: field("bid")?.into(), take: take.n,
            source_take: serde_json::from_value(snapshot["take"].clone()).map_err(|_| "missing_source")?,
            start:s.start, end:s.end, literal:s.literal, requested_pinyin:s.pinyin,
            lexical_hint:snapshot["lexical_hint"].as_str().map(str::to_owned),
            source_digest:blake3::hash(field("source")?.as_bytes()).to_hex().to_string(),
            source_audio:field("audio")?.into(), audio:digest.to_hex().to_string(),
            binding:binding(take), assessment:None,
        })
    }

    fn targets<'a>(&self, pid: &str, book: &'a project::SpeechProject) -> Option<(&'a project::Take, &'a project::Take)> {
        if pid != self.pid { return None; }
        let mut blocks = book.blocks().filter(|b| b.id == self.bid);
        let block = blocks.next()?;
        if blocks.next().is_some() || blake3::hash(block.text.as_bytes()).to_hex().as_str() != self.source_digest {
            return None;
        }
        let mut takes = block.takes.iter().filter(|t| t.n == self.take);
        let take = takes.next()?;
        let mut sources = block.takes.iter().filter(|t| t.n == self.source_take);
        let source = sources.next()?;
        if takes.next().is_some() || sources.next().is_some() || binding(take) != self.binding
            || !matches!(source.source.as_str(), "synth" | "multitake")
            || source.text != block.text || source.key != take.key || source.seed != take.seed
            || source.voice != take.voice || source.engine != take.engine
        {
            return None;
        }
        Some((take, source))
    }

    pub(in crate::speech) fn matches(&self, pid: &str, book: &project::SpeechProject) -> bool {
        self.targets(pid, book).is_some()
    }

    pub(in crate::speech) fn verify(&self, workspace: &std::path::Path, pid: &str, book: &project::SpeechProject) -> Result<(), String> {
        let (candidate, source) = self.targets(pid, book).ok_or("stale_receipt")?;
        let dir = workspace.join(pid).join("takes");
        if !dir.symlink_metadata().is_ok_and(|m| m.is_dir()) { return Err("stale_receipt".into()); }
        for (take, expected) in [(candidate, &self.audio), (source, &self.source_audio)] {
            let path = dir.join(&take.file);
            if !api::safe_file(&take.file) || take.file.contains(':')
                || !path.symlink_metadata().is_ok_and(|m| m.is_file() && m.len() == take.bytes)
            {
                return Err("stale_receipt".into());
            }
            let file = std::fs::File::open(path).map_err(|_| "stale_receipt")?;
            let digest = blake3::Hasher::new().update_reader(file).map_err(|_| "stale_receipt")?.finalize();
            if digest.to_hex().as_str() != expected.as_str() { return Err("stale_receipt".into()); }
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadReceipt { take: u32 }

#[derive(Deserialize)]
#[serde(tag = "assessment", rename_all = "snake_case", deny_unknown_fields)]
enum Assess {
    Clear { take: u32 },
    Uncertain { take: u32 },
    Reading { take: u32, pinyin: String },
}

#[test]
fn assessment_is_not_a_request_or_transport_claim() {
    for invalid in [
        json!({"take":2,"assessment":"reading"}),
        json!({"take":2,"assessment":"clear","pinyin":"xing2"}),
        json!({"take":2,"assessment":"uncertain","requested_pinyin":"xing2"}),
        json!({"take":2,"assessment":"confirmed"}),
    ] {
        assert!(serde_json::from_value::<Assess>(invalid).is_err());
    }
}

pub(crate) async fn personal(
    State(state): State<AppState>, Path((pid,bid)): Path<(String,String)>,
    Extension(Expected(rev)): Extension<Expected>, route: axum::extract::MatchedPath,
    headers: HeaderMap, body: Body,
) -> Response {
    if app::current_actor() != "window:main" || app::agent::by_agent(&headers) {
        return refuse(StatusCode::FORBIDDEN, "acting_window_only", "window");
    }
    let Some(rev) = rev else { return refuse(StatusCode::BAD_REQUEST, "invalid_revision", "revision") };
    let bad = || refuse(StatusCode::BAD_REQUEST, "bad_request", "body");
    let Ok(bytes) = body else { return bad() };
    if bytes.iter().find(|c| !c.is_ascii_whitespace()) != Some(&b'{') { return bad(); }
    let (number, action) = if route.as_str().ends_with("/pinyin-assess") {
        match serde_json::from_slice::<Assess>(&bytes) {
            Ok(Assess::Clear { take }) => (take, Some(Hearing::Clear {})),
            Ok(Assess::Uncertain { take }) => (take, Some(Hearing::Uncertain {})),
            Ok(Assess::Reading { take, pinyin }) => (take, Some(Hearing::Reading { pinyin })),
            Err(_) => return bad(),
        }
    } else {
        let Ok(ReadReceipt { take }) = serde_json::from_slice(&bytes) else { return bad() };
        (take, None)
    };
    if !crate::platform::workspace::is_pid(&pid) || bid.trim().is_empty() || number == 0 { return bad(); }
    let result = tokio::task::spawn_blocking(app::carry(move || {
        let workspace = &state.workspace;
        if archive::card(workspace, &pid).is_some() { return Err("stale_receipt".into()); }
        storage::with_write_snapshot(workspace, &pid, |snapshot| {
            app::with_exact_project_revision(rev, || {
                if app::project_revision_at(&workspace.join(&pid))? != rev { return Err(PROJECT_CHANGED.into()); }
                ipa_annotations::check_identity(workspace, &pid)?;
                let book = storage::load_snapshot(workspace, &pid, snapshot)?;
                let mut receipt = book.pinyin_receipts.iter().find(|r| r.bid == bid && r.take == number)
                    .ok_or("stale_receipt")?.clone();
                receipt.verify(workspace, &pid, &book)?;
                let mut revision = rev;
                if let Some(change) = action {
                    if let Hearing::Reading { pinyin } = &change {
                        let s = mandarin::Selection { start:0, end:1, literal:receipt.literal.clone(), pinyin:pinyin.clone() };
                        mandarin::wire(&receipt.literal, &receipt.literal, &s)?;
                    }
                    receipt.assessment = match change {
                        Hearing::Clear {} => None,
                        observation => Some(observation),
                    };
                    storage::save_receipt(workspace, &pid, &book, snapshot, receipt.clone())?;
                    revision = app::project_revision_at(&workspace.join(&pid))?;
                }
                Ok(json!({"rev":revision,"pinyin_receipt":receipt}))
            })
        })
    })).await;
    match result {
        Ok(Ok(reply)) => ([("cache-control","private, no-store")], Json(reply)).into_response(),
        Ok(Err(e)) if e.starts_with(PROJECT_CHANGED) => refuse(StatusCode::CONFLICT, PROJECT_CHANGED, "snapshot"),
        Ok(Err(e)) if e == "stale_receipt" => refuse(StatusCode::CONFLICT, "stale_receipt", "take"),
        Ok(Err(e)) if e == "invalid_pinyin" => refuse(StatusCode::UNPROCESSABLE_ENTITY, "invalid_pinyin", "reading"),
        _ => refuse(StatusCode::SERVICE_UNAVAILABLE, "project_unavailable", "project"),
    }
}
