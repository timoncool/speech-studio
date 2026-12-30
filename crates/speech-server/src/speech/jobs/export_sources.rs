use super::{selected_take, sp, Block, Cue, SelectedExport, Take};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;

#[derive(Default)]
struct Projector {
    references: HashMap<(&'static str, String), usize>,
}

fn hex(value: &str, len: usize) -> bool {
    value.len() == len && value.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Projector {
    fn source(&mut self, take: &Take, kept: bool) -> Value {
        use sp::{TakeOrigin, VoiceOrigin, WeightOrigin};
        let mut row = json!({"state":"unknown", "kept":kept});
        let Some(TakeOrigin::Rendered {
            app_version, engine, model, weights, manifest_revisions, voice, ..
        }) = &take.origin else {
            if matches!(take.origin, Some(TakeOrigin::Partial)) {
                row["state"] = json!("partial");
            }
            return row;
        };
        let mut complete = true;
        if app_version.split('.').count() == 3 && app_version.split('.').all(|n| {
            !n.is_empty() && n.len() <= 5 && n.bytes().all(|b| b.is_ascii_digit())
        }) {
            row["app_version"] = json!(app_version);
        } else {
            complete = false;
        }
        if let Some(entry) = crate::engines::get(engine).filter(|entry| entry.id == engine.as_str()) {
            row["engine"] = json!(entry.id);
            let allowed = if crate::engines::is_cloud(engine) {
                sp::TakeOrigin::cloud_model_id(model) && crate::integrations::cloud_voices::list(model).is_some()
            } else {
                (engine == "drama3" && model == engine) || model.split_once(':').is_some_and(|(id, quant)| {
                    id == entry.id && matches!(quant, "q8_0" | "q6_k" | "q4_k_m" | "Q8_0" | "Q4_K_M" | "int8")
                })
            };
            if allowed {
                row["model"] = json!(model);
            } else {
                complete = false;
            }
        } else {
            complete = false;
        }
        if !manifest_revisions.is_empty() && manifest_revisions.iter().all(|s| hex(s, 40)) {
            row["weights_version"] = json!(manifest_revisions.join(","));
        }
        match weights {
            WeightOrigin::Verified { sha256 } if !sha256.is_empty() && sha256.iter().all(|s| hex(s, 64)) => {
                row["weights_digest"] = json!(sha256.join(","));
            }
            WeightOrigin::NotApplicable if crate::engines::is_cloud(engine) => {}
            _ => complete = false,
        }
        let (kind, identity) = match voice {
            VoiceOrigin::Library { audio_revision, reference_revision, restrictions, .. } => {
                row["restriction"] = json!(restrictions);
                if matches!(restrictions, sp::Restrictions::Unknown) {
                    complete = false;
                }
                ("library", Some(format!("{audio_revision}:{reference_revision}")))
            }
            VoiceOrigin::OwnRef { audio_revision } => ("own_ref", Some(audio_revision.clone())),
            VoiceOrigin::Continuation { audio_revision } => ("continuation", Some(audio_revision.clone())),
            VoiceOrigin::Preset { id } => ("preset", Some(id.clone())),
            VoiceOrigin::Cloud { id } => ("cloud", id.clone()),
            VoiceOrigin::NoReference => ("no_reference", None),
            VoiceOrigin::Unknown => ("unknown", None),
        };
        row["voice_kind"] = json!(kind);
        if let Some(identity) = identity {
            let next = self.references.len() + 1;
            let id = self.references.entry((kind, identity)).or_insert(next);
            row["reference_id"] = json!(format!("ref-{id}"));
        } else if kind != "no_reference" {
            complete = false;
        }
        row["state"] = json!(if complete { "known" } else { "partial" });
        row
    }
}

#[derive(Default)]
struct Counts {
    rows: Vec<(Value, usize)>,
    positions: HashMap<String, usize>,
}

impl Counts {
    fn add(&mut self, row: Value) {
        let index = *self.positions.entry(row.to_string()).or_insert_with(|| {
            self.rows.push((row, 0));
            self.rows.len() - 1
        });
        self.rows[index].1 += 1;
    }

    fn finish(self) -> Vec<Value> {
        self.rows.into_iter().map(|(mut row, count)| {
            row["count"] = json!(count);
            row
        }).collect()
    }
}

pub(super) fn preview(selection: &SelectedExport<'_>) -> Result<Vec<Value>, String> {
    let excluded: HashSet<_> = selection.problems.iter().filter(|p| p["state"] != "duration")
        .filter_map(|p| p["block"].as_str()).collect();
    let mut counts = Counts::default();
    let mut projector = Projector::default();
    for block in &selection.blocks {
        if excluded.contains(block.id.as_str()) {
            continue;
        }
        let take = selected_take(block)?;
        if take.cut.is_some_and(|[a, z]| super::export_sample(a) >= super::export_sample(z)) {
            continue;
        }
        counts.add(projector.source(take, selection.kept.contains(block.id.as_str())));
    }
    Ok(counts.finish())
}

// Preserve sample membership across late part cuts without retaining another PCM mix.
pub(super) struct Signal(Vec<u64>);

impl Signal {
    pub(super) fn new(samples: &[f32]) -> Self {
        Self(samples.chunks(64).map(|chunk| {
            chunk.iter().enumerate().fold(0, |bits, (i, s)| bits | (u64::from(*s != 0.0) << i))
        }).collect())
    }

    fn intersects(&self, start: usize, end: usize) -> bool {
        if start >= end {
            return false;
        }
        (start / 64..=(end - 1) / 64).any(|i| {
            let left = start.saturating_sub(i * 64);
            let right = (end - i * 64).min(64);
            self.0[i] & (u64::MAX << left) & (u64::MAX >> (64 - right)) != 0
        })
    }
}

#[derive(Default)]
pub(super) struct Report {
    projector: Projector,
    counted: HashSet<String>,
    total: Counts,
    outputs: Vec<Value>,
}

impl Report {
    pub(super) fn output<'a>(
        &mut self, number: usize, blocks: impl Iterator<Item = &'a Block>, kept: &HashSet<&str>,
    ) -> Result<(), String> {
        let mut counts = Counts::default();
        for b in blocks {
            let row = self.projector.source(selected_take(b)?, kept.contains(b.id.as_str()));
            if self.counted.insert(b.id.clone()) {
                self.total.add(row.clone());
            }
            counts.add(row);
        }
        self.outputs.push(json!({"id":number, "sources":counts.finish()}));
        Ok(())
    }

    pub(super) fn part(
        &mut self, number: usize, (from, to): (usize, usize), blocks: &[&Block], cues: &[Cue], kept: &HashSet<&str>,
    ) -> Result<(), String> {
        if blocks.len() != cues.len() {
            return Err("source count differs from montage".into());
        }
        let audible = blocks.iter().zip(cues).filter_map(|(&block, cue)| {
            let start = from.saturating_sub(cue.at);
            let end = to.min(cue.signal_end).saturating_sub(cue.at);
            cue.signal.intersects(start, end).then_some(block)
        });
        self.output(number, audible, kept)
    }

    pub(super) fn write(self, dir: &Path, name: &str) -> Result<(), String> {
        let body = json!({"schema_version":1, "sources":self.total.finish(), "outputs":self.outputs});
        let bytes = serde_json::to_vec_pretty(&body).map_err(|e| e.to_string())?;
        std::fs::write(dir.join(name), bytes).map_err(|e| format!("{name}: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{build_mix, export::{book, options, PCM}, export_with, plan_with_sources, ExportOpts, ExportRequest};
    use std::fs;

    fn origin(engine: &str, revision: &str) -> sp::TakeOrigin {
        sp::TakeOrigin::Rendered {
            app_version: "1.2.3".into(), engine: engine.into(),
            model: if engine == "drama3" { engine.into() } else { format!("{engine}:q8_0") },
            weights: sp::WeightOrigin::Verified { sha256: vec!["a".repeat(64)] },
            manifest_revisions: vec!["b".repeat(40)],
            voice: sp::VoiceOrigin::Library {
                audio_revision: revision.repeat(64), reference_revision: "e".repeat(64),
                source_revision: None, restrictions: sp::Restrictions::DeclaredNonCommercial,
            },
            language: None, direction_digest: None, engine_speed: None,
            rates: vec![1.0], rate_chars: vec![], fit_stretch: 1.0,
        }
    }

    #[test]
    fn only_catalogue_values_and_anonymous_references_leave_the_project() {
        let mut unsafe_origin = origin("audio8", "c");
        if let sp::TakeOrigin::Rendered { app_version, model, weights, manifest_revisions, .. } = &mut unsafe_origin {
            *app_version = "1.SECRET".into();
            *model = "audio8:SECRET".into();
            *weights = sp::WeightOrigin::Verified { sha256: vec!["SECRET".into()] };
            manifest_revisions.push("SECRET".into());
        }
        let mut take = Take { origin: Some(unsafe_origin), ..Default::default() };
        let mut projector = Projector::default();
        let row = projector.source(&take, false);
        assert_eq!(row["state"], "partial");
        assert!(!row.to_string().contains("SECRET"));
        take.origin = Some(sp::TakeOrigin::Unverified { claim: Some(Box::new(origin("drama3", "c"))) });
        assert_eq!(projector.source(&take, true), json!({"state":"unknown","kept":true}));
    }

    #[test]
    fn approved_and_replaced_recordings_follow_parts_and_clip_publication() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(),
            "# First\nPrivateWords.\n\nAnother.\n# Second\nLegacy.\n\nPending.\n\nPartial.", &[3]);
        for (b, engine, revision) in [
            (0, "drama3", "c"), (1, "audio8", "d"),
        ] {
            let take = &mut project.chapters[0].blocks[b].takes[0];
            take.voice = "PrivateName".into();
            take.origin = Some(origin(engine, revision));
        }
        let first = &mut project.chapters[0].blocks[0];
        first.review = "approved".into();
        first.approved_take = Some(1);
        first.takes[0].key = "old".into();
        first.speaker = "NewRole".into();
        project.chapters[1].blocks[2].takes[0].origin = Some(sp::TakeOrigin::Partial);
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let dir = p.workspace.join(&pid).join("exports");
        for clips in [false, true] {
            let opts = ExportOpts { per_chapter: !clips, per_block: clips, allow_unvoiced: true, ..options() };
            let result = export_with(&p, &pid, &opts, &|_| {}, &PCM).unwrap();
            assert_eq!(result["skipped"], 1);
            let path = dir.join(result["sources_file"].as_str().unwrap());
            let raw = fs::read_to_string(&path).unwrap();
            for private in ["PrivateWords", "PrivateName", "NewRole", &"c".repeat(64), &"d".repeat(64)] {
                assert!(!raw.contains(private));
            }
            let data: Value = serde_json::from_str(&raw).unwrap();
            assert_eq!(data["schema_version"], 1);
            let rows = data["sources"].as_array().unwrap();
            assert_eq!(rows.len(), 4);
            assert_eq!(rows[0]["model"], "drama3");
            assert_eq!(rows[0]["state"], "known");
            assert_eq!(rows[0]["kept"], true);
            assert_eq!(rows[0]["restriction"], "declared_non_commercial");
            assert_eq!(rows[1]["model"], "audio8:q8_0");
            assert_ne!(rows[0]["reference_id"], rows[1]["reference_id"]);
            assert_eq!(rows[2]["state"], "unknown");
            assert_eq!(rows[3]["state"], "partial");
            assert_eq!(data["outputs"].as_array().unwrap().len(), if clips { 4 } else { 2 });
            assert_eq!(data["outputs"][0]["sources"].as_array().unwrap().len(), if clips { 1 } else { 2 });
            let sums = fs::read_to_string(dir.join(result["manifest"].as_str().unwrap())).unwrap();
            let hash = crate::setup::sha256_file(&path, &|| false).unwrap().unwrap();
            assert!(sums.contains(&format!("{hash}  {}\n", path.file_name().unwrap().to_str().unwrap())));
            let failed = super::super::ExportCodec { encode: |_, _, _, _, _, _| Err("synthetic failure".into()), ..PCM };
            assert!(export_with(&p, &pid, &opts, &|_| {}, &failed).is_err());
            assert_eq!(fs::read_to_string(path).unwrap(), raw);
        }
    }

    #[test]
    fn epub_reports_only_audible_selected_recordings_and_preserves_a_racing_report() {
        use super::super::{epub_overlay, takes_dir, SR};
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = epub_overlay::test_ready_project(
            root.path(), "Book", "# Outside\nOther.\n# Inside\nPrivateWords.\n\nHidden.\n\nSilent.\n\nLegacy.",
        );
        project.chapters[0].blocks[0].takes[0].origin = Some(origin("audio8", "a"));
        let blocks = &mut project.chapters[1].blocks;
        blocks[0].speaker = "PrivateRole".into();
        blocks[0].takes[0].voice = "PrivateVoice".into();
        blocks[0].takes[0].origin = Some(origin("drama3", "c"));
        blocks[0].takes[0].key = "old".into();
        blocks[1].hidden = true;
        blocks[1].takes[0].origin = Some(origin("audio8", "b"));
        let silent = &mut blocks[2].takes[0];
        silent.origin = Some(origin("audio8", "d"));
        let path = takes_dir(&p, &pid).join(&silent.file);
        crate::audio::wavio::write_mono_f32(&path, &vec![0.0; (silent.duration * SR as f64) as usize], SR).unwrap();
        silent.bytes = fs::metadata(path).unwrap().len();
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let opts = ExportOpts {
            format: "epub".into(), chapter: Some(project.chapters[1].id.clone()), ..options()
        };
        let result = epub_overlay::export(&p, &pid, &opts, &|_| {}).unwrap();
        let dir = p.workspace.join(&pid).join("exports");
        let file = result["file"].as_str().unwrap();
        let stem = file.strip_suffix(".epub").unwrap();
        assert!(crate::speech::naming::safe_file(file));
        assert_eq!(result["manifest"], format!("{stem}.sha256"));
        assert_eq!(result["sources_file"], format!("{stem}.sources.json"));
        let report = dir.join(result["sources_file"].as_str().unwrap());
        let raw = fs::read_to_string(&report).unwrap();
        for private in ["PrivateWords", "PrivateRole", "PrivateVoice", "audio8", &"c".repeat(64)] {
            assert!(!raw.contains(private) && !result.to_string().contains(private));
        }
        let data: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(data["schema_version"], 1);
        assert_eq!(data["outputs"], json!([{"id":1, "sources":data["sources"]}]));
        assert_eq!(data["sources"].as_array().unwrap().len(), 2);
        let known = &data["sources"][0];
        assert_eq!(known["model"], "drama3");
        assert_eq!(known["reference_id"], "ref-1");
        assert_eq!(known["kept"], true);
        assert_eq!(known["count"], 1);
        assert_eq!(data["sources"][1]["state"], "unknown");
        assert_eq!(data["sources"][1]["count"], 1);

        let foreign = dir.join(format!("{stem} (2).sources.json"));
        let collision = foreign.clone();
        let failure = epub_overlay::with_publication_hook(Some(std::sync::Arc::new(move |stage| {
            if stage == "between" {
                fs::write(&collision, b"foreign").unwrap();
            }
            Ok(())
        })), || epub_overlay::export(&p, &pid, &opts, &|_| {}));
        assert!(failure.is_err());
        assert_eq!(fs::read(&foreign).unwrap(), b"foreign");
        assert_eq!(fs::read_to_string(&report).unwrap(), raw);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 4);
        let manifest = dir.join(result["manifest"].as_str().unwrap());
        let verify = || epub_overlay::verify_manifest_pair(&p.workspace, &pid, &mut fs::File::open(&manifest).unwrap());
        verify().unwrap();
        fs::write(report, b"changed").unwrap();
        assert!(verify().is_err());
    }

    #[test]
    fn epub_montage_excludes_the_silent_region_after_an_interruption() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut project) = book(root.path(), "# Chapter\nFirst.\n\nSecond.", &[]);
        project.settings.timeline = true;
        let blocks = &mut project.chapters[0].blocks;
        blocks[0].start = Some(0.0);
        blocks[0].takes[0].origin = Some(origin("drama3", "c"));
        blocks[1].start = Some(0.25);
        blocks[1].cut_previous = true;
        for b in blocks {
            b.takes[0].qc = None;
            b.review = "approved".into();
            b.approved_take = Some(1);
        }
        let opts = ExportOpts { format: "epub".into(), ..options() };
        let work = tempfile::tempdir().unwrap();
        let (selection, _) = plan_with_sources(&p, &pid, &project, &opts, &ExportRequest::default(), Some(work.path())).unwrap();
        let (mix, cues) = build_mix(&p, &pid, &project, &selection.blocks, true, &opts, work.path(),
            &|_| {}, &mut Default::default(), PCM.decode, PCM.mix_tracks).unwrap();
        let mut report = Report::default();
        report.part(1, (super::super::SR as usize / 2, mix.len()), &selection.blocks, &cues, &selection.kept).unwrap();
        let rows = report.total.finish();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["state"], "unknown");
    }

    #[test]
    fn a_split_block_counts_once_and_same_name_different_recordings_do_not_merge() {
        let root = tempfile::tempdir().unwrap();
        let (_, _, mut project) = book(root.path(), "# One\nFirst.\n\nSecond.\n\nThird.", &[]);
        for (block, revision) in project.chapters[0].blocks.iter_mut().zip(["c", "c", "d"]) {
            block.takes[0].voice = "PrivateName".into();
            block.takes[0].origin = Some(origin("drama3", revision));
        }
        let mut report = Report::default();
        report.output(1, project.blocks().take(1), &HashSet::new()).unwrap();
        report.output(2, project.blocks(), &HashSet::new()).unwrap();
        let rows = report.total.finish();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["count"], 2);
        assert_eq!(rows[1]["count"], 1);
        assert_ne!(rows[0]["reference_id"], rows[1]["reference_id"]);
        assert_eq!(report.outputs[0]["sources"][0]["reference_id"], rows[0]["reference_id"]);
    }
}
