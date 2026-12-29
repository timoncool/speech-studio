use super::*;
use crate::speech::acting_api::prosody_cancel::Pair;

fn shorten(pcm: &[f32], pause: &Value) -> Result<(Vec<f32>, usize), Response> {
    features::admit_native_pcm(pcm).map_err(|_| invalid("unsafe source"))?;
    let bounds = |name: &str| -> Result<[usize; 2], Response> {
        serde_json::from_value(pause[name].clone()).map_err(|_| invalid("unconfirmed pause"))
    };
    let [left, right] = bounds("between")?;
    let [a, b] = bounds("quiet")?;
    let margin = SR as usize / 50;
    if pause["suspected_inside_word"] != false || !pause["reason"].is_null()
        || left == 0 || right >= pcm.len() || a < left || b > right || b.saturating_sub(a) < 4 * margin
    {
        return Err(invalid("unsafe pause"));
    }
    let removed = (b - a) / 2;
    let cut = a + (b - a - removed) / 2;
    let fade = SR as usize / 200;
    let mut out = pcm[..cut].to_vec();
    for i in 0..fade {
        let k = cut - fade + i;
        let weight = (i + 1) as f32 / (fade + 1) as f32;
        out[k] = pcm[k] * (1.0 - weight) + pcm[k + removed] * weight;
    }
    out.extend_from_slice(&pcm[cut + removed..]);
    Ok((out, removed))
}

impl Inputs {
    pub(in crate::speech) fn gap_pair(
        &self, p: &SpeechPaths, pid: &str, bid: &str, revision: u64, fingerprint: &str,
        index: usize, check: impl Fn() -> Result<(), String>,
    ) -> Result<Pair, Response> {
        let project = cache(p, pid)?;
        let slot = project.lock().map_err(failed)?;
        let rows = &slot.as_ref().filter(|c| c.snapshot == self.snapshot).ok_or_else(stale)?.rows;
        let target = rows.iter().find(|r| r.id == bid).ok_or_else(stale)?;
        let measured = target.measured_pause.lock().map_err(failed)?.clone().ok_or_else(stale)?;
        let observation = &measured["observation"];
        if measured["revision"] != revision || observation["fingerprint"] != fingerprint
            || !target.audible() || target.end != target.rendered_end()
        {
            return Err(stale());
        }
        let pause = &observation["timing"]["pauses"][index];
        let context = 2 * SR as usize;
        let mut start = target.at;
        let mut end = target.end;
        for row in rows.iter().filter(|r| r.audible() && r.chapter == target.chapter) {
            start = start.min(row.at.max(target.at.saturating_sub(context)));
            end = end.max(row.end.min(target.end + context));
        }
        let work = tempfile::tempdir().map_err(failed)?;
        let mut windows = [(start, vec![0.0; end - start])];
        let mut source = Vec::new();
        check().map_err(failed)?;
        review_montage::mix_windows(p, pid, self, rows, work.path(), &mut windows, |row, samples| {
            check()?;
            if row.chapter != target.chapter {
                samples.clear();
            } else if row.take.is_none() || row.status == "modified" {
                return Err("unverified context".into());
            } else if row.id == bid {
                source = std::mem::take(samples);
            } else if row.at < target.end && row.rendered_end().min(row.end + SR as usize * 30 / 1000) > target.at {
                return Err("overlapping context".into());
            }
            Ok(())
        }).map_err(|_| stale())?;
        let mut hash = blake3::Hasher::new();
        for sample in &source { hash.update(&sample.to_le_bytes()); }
        let dictionary = crate::text::pron_dict::compiled_with_global(&p.repo_root, &self.project.dictionary)
            .map_err(failed)?.content_key();
        if measured["source"] != digest(&json!([hash.finalize().to_hex().to_string(),dictionary])) {
            return Err(stale());
        }
        let (short, removed) = shorten(&source, pause)?;
        let lead = target.at - start;
        // Only the target ends earlier. The bed, including the next take, stays on the export clock.
        let encode = |samples: &[f32]| {
            let mut mix = windows[0].1.clone();
            for (dst, sample) in mix[lead..].iter_mut().zip(samples) { *dst += sample; }
            features::admit_native_pcm(&mix).map_err(|_| invalid("unsafe mix"))?;
            Ok::<_, Response>(crate::audio::wavio::encode_wav(&mix, SR as i32, 1))
        };
        let mut audio = [encode(&source)?, encode(&short)?];
        let swap = uuid::Uuid::new_v4().as_bytes()[0] & 1 != 0;
        if swap { audio.swap(0, 1); }
        Ok(Pair { audio, reveal: json!({
            "original":if swap { "b" } else { "a" }, "removed_samples":removed,
            "pause_index":index, "lead_in":lead, "observation":observation
        }) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::{to_bytes, Body}, http::{header, Method}};
    use tower::ServiceExt;

    fn timing(pcm: &[f32]) -> Value {
        let audio = AudioSlice { hash: digest(&json!("fixture")), format:"pcm_f32le_mono".into(),
            sample_rate:SR, from:0, to:pcm.len() as u32 };
        let sound = crate::audio::flags::measure(pcm, SR, false, false);
        let analysis = features::analyze(pcm, SR).unwrap();
        prosody_qc::timing(&analysis, &audio, pcm, &sound, "en",
            &[[0,4800],[9600,14400],[31200,36000]], &[false,false]).unwrap()
    }

    #[test]
    fn no_substitution_for_ambiguous_or_protected_gap() {
        let mut pcm = vec![0.2; 36000];
        pcm[4800..9600].fill(0.0);
        pcm[14400..31200].fill(0.0);
        pcm[21600..22800].fill(0.1);
        let result = timing(&pcm);
        assert!(shorten(&pcm, &result["pauses"][0]).is_ok());
        assert!(shorten(&pcm, &result["pauses"][1]).is_err());
        let mut protected = result["pauses"][0].clone();
        protected["suspected_inside_word"] = json!(true);
        assert!(shorten(&pcm, &protected).is_err());
        pcm[300] = -1.0;
        assert!(shorten(&pcm, &result["pauses"][0]).is_err());
    }

    #[tokio::test]
    async fn leased_gap_pair() {
        if !crate::mcp::isolated_test("speech::director_review::prosody::preview::tests::leased_gap_pair") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::write(workspace.join("acting.json"), br#"{"m1":true,"m2":false}"#).unwrap();
        let state = AppState::new(root.path());
        let p = paths(&state);
        let pid = "book";
        let mut book = review_montage::fixture(&p, pid, 3);
        book.settings.tidy_pauses = false;
        book.settings.pause_same_ms = 300;
        let block = &mut book.chapters[0].blocks[1];
        let bid = block.id.clone();
        block.takes[0].duration = 1.5;
        let mut pcm = vec![0.2; 36000];
        pcm[4800..9600].fill(0.0);
        pcm[9600..14400].fill(-0.3);
        pcm[14400..31200].fill(0.0);
        pcm[31200..].fill(0.4);
        let take = jobs::takes_dir(&p, pid).join("1.wav");
        std::fs::write(&take, crate::audio::wavio::encode_wav(&pcm, SR as i32, 1)).unwrap();
        crate::speech::save(&workspace, pid, &book).unwrap();
        let sums = || [take.clone(), crate::speech::project_path(&workspace, pid)]
            .map(|path| blake3::hash(&std::fs::read(path).unwrap()));
        let before = sums();
        let report = analyze(&p, pid, Review { ids:Some(vec![bid.clone()]), chapter:None, threshold_pct:20.0 }, None).unwrap();
        let rev = report["revision"].as_u64().unwrap();
        let mut observation = report["blocks"][0]["prosody"].clone();
        let mut placer = jobs::Placer::new(&book, SR);
        let clips: Vec<_> = book.blocks().map(|b| jobs::render_block(&p, pid, root.path(), &mut placer, b).unwrap()).collect();
        let source = &clips[1].samples;
        observation["timing"] = timing(source);
        let fingerprint = digest(&observation);
        observation["fingerprint"] = json!(fingerprint);
        let mut hash = blake3::Hasher::new();
        for sample in source { hash.update(&sample.to_le_bytes()); }
        let dictionary = crate::text::pron_dict::compiled_with_global(&p.repo_root, &book.dictionary).unwrap().content_key();
        let slot = cache(&p, pid).unwrap();
        remember(&slot.lock().unwrap().as_ref().unwrap().rows[1], &report["revision"], &observation,
            digest(&json!([hash.finalize().to_hex().to_string(),dictionary]))).unwrap();
        let api = crate::build_router(state);
        let open = AppState::author_performance_request(8797, pid, "one", None, None, false).unwrap();
        let response = api.clone().oneshot(open).await.unwrap();
        let nonce = response.headers()["x-acting-nonce"].to_str().unwrap();
        let post = |token: Option<&str>, id: &str, action: &str| {
            let mut req = AppState::author_performance_request(8797, pid, "one", token, Some(rev), false).unwrap();
            *req.uri_mut() = format!("/projects/{pid}/blocks/{bid}/performance/prosody").parse().unwrap();
            *req.method_mut() = Method::POST;
            req.headers_mut().insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
            let mut body = json!({"request_id":id,"action":action});
            if action == "prepare" {
                body["snapshot"] = report["snapshot"].clone();
                body["fingerprint"] = json!(fingerprint);
                body["pause_index"] = json!(1);
            } else if matches!(action, "a" | "b") {
                body["action"] = json!("audio");
                body["side"] = json!(action);
            }
            *req.body_mut() = Body::from(body.to_string());
            req
        };
        for close in [false,true] {
            let id = uuid::Uuid::new_v4().to_string();
            let request = |action| post(Some(nonce), &id, action);
            let mut agent = request("prepare");
            agent.headers_mut().insert("x-speech-agent", "1".parse().unwrap());
            let mut forged = request("prepare");
            forged.headers_mut().insert("x-speech-window", "other".parse().unwrap());
            for req in [agent, forged, post(None, &id, "prepare")] {
                assert_eq!(api.clone().oneshot(req).await.unwrap().status(), StatusCode::FORBIDDEN);
            }
            let fetch = |action| {
                let router = api.clone();
                let req = request(action);
                async move {
                    let res = router.oneshot(req).await.unwrap();
                    assert_eq!(res.status(), StatusCode::OK);
                    assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
                    to_bytes(res.into_body(), usize::MAX).await.unwrap()
                }
            };
            let blind: Value = serde_json::from_slice(&fetch("prepare").await).unwrap();
            assert_eq!(blind, json!({"request_id":id,"sides":["a","b"]}));
            let a = fetch("a").await;
            let b = fetch("b").await;
            let reveal: Value = serde_json::from_slice(&fetch("reveal").await).unwrap();
            let (original, short) = if reveal["original"] == "a" { (a,b) } else { (b,a) };
            assert_eq!(reveal["removed_samples"], 8400);
            let mut expected = vec![0.0; clips[2].at + clips[2].samples.len()];
            for clip in &clips {
                expected[clip.at..clip.at + clip.samples.len()].copy_from_slice(&clip.samples);
            }
            let encode = |samples: &[f32]| crate::audio::wavio::encode_wav(samples, SR as i32, 1);
            assert_eq!(original.as_ref(), encode(&expected).as_slice());
            let at = clips[1].at;
            expected.copy_within(at+27000..at+36000, at+18600);
            expected[at+27600..at+36000].fill(0.0);
            assert_eq!(short.as_ref(), encode(&expected).as_slice());
            let stop = if close {
                AppState::author_performance_request(8797, pid, "one", Some(nonce), None, true).unwrap()
            } else { request("cancel") };
            assert_eq!(api.clone().oneshot(stop).await.unwrap().status(), StatusCode::NO_CONTENT);
            assert!(!api.clone().oneshot(request("a")).await.unwrap().status().is_success());
            assert_eq!(sums(), before);
        }
    }
}
