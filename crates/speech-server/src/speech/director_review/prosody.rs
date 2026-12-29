use super::*;
use crate::performance::{features, prosody_qc, types::AudioSlice};
use crate::speech::jobs::{self, director_timing};

mod preview;

fn remember(row: &Row, revision: &Value, observation: &Value, source: String) -> Result<(), Response> {
    *row.measured_pause.lock().map_err(failed)? =
        observation["timing"]["pauses"].is_array().then(|| json!({
            "revision":revision, "observation":observation, "source":source
        }));
    Ok(())
}

fn speech_edges(row: &Row, pcm: &[f32], sound: &crate::audio::flags::Features) -> Result<[usize; 2], features::Missing> {
    if row.status == "modified" || row.take.is_none() { return Err(features::Missing::Unverified); }
    features::admit_native_pcm(pcm)?;
    if sound.speech_end_s <= sound.speech_start_s { return Err(features::Missing::Silence); }
    let frame = |seconds: f64| row.at + (seconds * SR as f64).round() as usize;
    Ok([frame(sound.speech_start_s), frame(sound.speech_end_s)])
}

pub(super) fn attach(
    p: &SpeechPaths, pid: &str, input: &Inputs, rows: &[Row], selected: &[bool], report: &mut Value,
) -> Result<(), Response> {
    let book = &input.project;
    let revision = report["revision"].clone();
    let mut audio_hashes = vec![String::new(); rows.len()];
    let work = tempfile::tempdir().map_err(failed)?;
    let mut placer = jobs::Placer::new(book, SR);
    let mut output = report["blocks"].as_array_mut().expect("review blocks").iter_mut();
    let dictionary = crate::text::pron_dict::compiled_with_global(&p.repo_root, &book.dictionary)
        .map_err(failed)?.content_key();
    let mut adjacent = vec![[None, None]; rows.len()];
    let mut needed = selected.to_vec();
    let mut previous: Option<usize> = None;
    for (i, row) in rows.iter().enumerate().filter(|(_, row)| row.audible()) {
        if let Some(j) = previous.filter(|&j| rows[j].chapter == row.chapter) {
            adjacent[i][0] = Some(j);
            adjacent[j][1] = Some(i);
            needed[i] |= selected[j];
            needed[j] |= selected[i];
        }
        previous = Some(i);
    }
    let mut edges = vec![Err(features::Missing::Unverified); rows.len()];
    for (i, (row, block)) in rows.iter().zip(book.blocks()).enumerate() {
        let target = selected[i].then(|| output.next().expect("selected block"));
        if !row.audible() {
            if let Some(target) = target { target["prosody"] = json!({"reason":"no_audio"}); }
            continue;
        }
        let take = block.takes.iter().find(|t| Some(t.n) == block.active).ok_or_else(stale)?;
        if !needed[i] {
            placer.place(block, take.fit_lead, row.rendered_end() - row.at);
            continue;
        };
        let clip = jobs::render_block(p, pid, work.path(), &mut placer, block).map_err(failed)?;
        if clip.at != row.at || clip.at + clip.samples.len() != row.rendered_end() { return Err(stale()); }
        let pcm = &clip.samples[..row.end - row.at];
        let sound = crate::audio::flags::measure(pcm, SR, false, false);
        edges[i] = speech_edges(row, pcm, &sound);
        let Some(target) = target else { continue };
        let binding = book.performance.iter().flat_map(|doc| doc.bindings.iter().flatten())
            .find(|binding| binding.block_id == block.id);
        let mut hash = blake3::Hasher::new();
        for sample in pcm { hash.update(&sample.to_le_bytes()); }
        let audio_hash = hash.finalize().to_hex().to_string();
        audio_hashes[i] = audio_hash.clone();
        let mut observation = json!({"kind":"observation","version":features::VERSION,
            "take_fingerprint":row.fingerprint,
            "sample_rate":SR,"start":row.at,"end":row.end});
        if row.take.is_none() || row.status == "modified" {
            observation["reason"] = json!("unverified_take");
        } else {
            match features::analyze_until(pcm, SR, || crate::jobs::check_cancelled().is_err()) {
                Err(reason) => observation["reason"] = json!(reason),
                Ok(analysis) => {
                    observation["melody"] = prosody_qc::melody(&analysis, &row.lang);
                    observation["rhythm"] = match analysis.rhythm_preview(&[]) {
                        Ok(r) => {
                            let frame = |seconds: f64| (seconds * SR as f64).round() as usize;
                            let quiet: Vec<_> = sound.quiet.iter().map(|&(a,b)| [frame(a),frame(b)]).collect();
                            json!({"inner_fraction":r.inner_fraction,"pauses":r.pauses,
                                "unconfirmed_quiet_samples":quiet})
                        }
                        Err(reason) => json!({"reason":reason}),
                    };
                    let audio = AudioSlice { hash:audio_hash.clone(), format:"pcm_f32le_mono".into(),
                        sample_rate:SR, from:0, to:pcm.len() as u32 };
                    observation["timing"] = if analysis.active_samples == 0 {
                        json!({"reason":features::Missing::Silence})
                    } else if pcm.len() > 24 * SR as usize {
                        json!({"reason":features::Missing::TooLong})
                    } else {
                        match director_timing::measure(p, book, block, &row.lang, pcm, work.path()) {
                            Ok(t) => match prosody_qc::timing(&analysis, &audio, pcm, &sound, &row.lang, &t.words, &t.protected) {
                                Ok(result) => result,
                                Err(reason) => json!({"reason":reason}),
                            },
                            Err(reason) => json!({"reason":reason}),
                        }
                    };
                }
            }
        }
        crate::jobs::check_cancelled().map_err(failed)?;
        observation["fingerprint"] = json!(digest(&json!([observation,audio_hash,binding,dictionary])));
        target["prosody"] = observation;
    }
    let indices = (0..rows.len()).filter(|&i| selected[i]);
    for (i, block) in indices.zip(report["blocks"].as_array_mut().expect("review blocks")) {
        let observation = &mut block["prosody"];
        if !rows[i].audible() { continue; }
        for (name, neighbor) in ["previous", "next"].into_iter().zip(adjacent[i]) {
            let Some(j) = neighbor else { observation[name] = Value::Null; continue };
            let (a, b) = (i.min(j), i.max(j));
            let (left, right) = (&rows[a], &rows[b]);
            let gap = if left.rendered_end() > left.end {
                Err(features::Missing::Boundary)
            } else {
                edges[a].and_then(|l| edges[b].map(|r| r[0] as i64 - l[1] as i64))
            };
            observation[name] = json!({"id":rows[j].id,"take":rows[j].take,"fingerprint":rows[j].fingerprint,
                "samples":[left.end,right.at],"gap_samples":right.at as i64 - left.end as i64,
                "speech_gap_samples":gap.ok(),"reason":gap.err(),"cut_previous":right.cut_previous});
        }
        let fingerprint = digest(observation);
        observation["fingerprint"] = json!(fingerprint);
        remember(&rows[i], &revision, observation, digest(&json!([audio_hashes[i],dictionary])))?;
    }
    if dictionary != crate::text::pron_dict::compiled_with_global(&p.repo_root, &book.dictionary)
        .map_err(failed)?.content_key() { return Err(stale()); }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_take_tracks_both_actual_neighbors_and_chapter_end() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { workspace:root.path().join("workspace"), repo_root:root.path().into(),
            models_root:root.path().join("models"), voices_dir:root.path().join("voices") };
        let pid = project::new_id();
        let mut book = review_montage::fixture(&p, &pid, 4);
        let blocks = &mut book.chapters[0].blocks;
        blocks[1].hidden = true;
        blocks[2].takes[0].cut = Some([0.1,0.8]);
        let ids = [0,2,3].map(|i| blocks[i].id.clone());
        crate::speech::save(&p.workspace, &pid, &book).unwrap();
        let review = |index: usize| {
            let body = Review { chapter:None, ids:Some(vec![ids[index].clone()]), threshold_pct:20.0 };
            analyze(&p, &pid, body, None).unwrap()["blocks"][0]["prosody"].clone()
        };
        let middle = review(1);
        assert_eq!(middle["previous"]["id"], ids[0]);
        assert_eq!(middle["next"]["id"], ids[2]);
        assert_eq!(middle["end"].as_u64().unwrap() - middle["start"].as_u64().unwrap(), 16800);
        assert!(review(2)["next"].is_null());
        let path = jobs::takes_dir(&p, &pid).join("0.wav");
        let length = std::fs::metadata(&path).unwrap().len();
        std::fs::write(&path, crate::audio::wavio::encode_wav(&vec![0.3; SR as usize], SR as i32, 1)).unwrap();
        assert_eq!(std::fs::metadata(path).unwrap().len(), length);
        assert_ne!(middle["fingerprint"], review(1)["fingerprint"]);
    }
}
