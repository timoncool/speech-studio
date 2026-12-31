use super::*;
use std::cell::Cell;
use std::fs;
use std::rc::Rc;

pub(super) type Reply = Box<dyn Fn(&tts_host::Request<'_>) -> Result<tts_host::Synth, String>>;
type Dispatch = Box<dyn FnOnce(&str) -> Reply>;
thread_local! {
    pub(super) static DISPATCH: Cell<Option<Dispatch>> = const { Cell::new(None) };
}

fn fixture(root: &Path) -> (SpeechPaths, String, SpeechProject) {
    let p = SpeechPaths {
        repo_root: root.into(), workspace: root.join("workspace"),
        voices_dir: root.join("voices"), models_root: root.join("models"),
    };
    fs::create_dir_all(speech_engines::voxcpm::dir(&p.models_root)).unwrap();
    fs::write(speech_engines::voxcpm::gguf(&p.models_root), b"GGUFone").unwrap();
    fs::write(p.models_root.join("active.json"), r#"{"tts_backend":"cpu"}"#).unwrap();
    fs::create_dir_all(&p.voices_dir).unwrap();
    for name in ["Anna", "Ben"] {
        let path = p.voices_dir.join(format!("{name}.wav"));
        crate::audio::wavio::write_mono_f32(&path, &vec![0.1; 24000], SR).unwrap();
    }
    fs::write(p.voices_dir.join("Ben.txt"), "Reference").unwrap();
    let pid = sp::new_id();
    let mut project = sp::from_text("Book", "З+амок стоял.\n\nHello.", "Narrator");
    project.settings.engine = VOXCPM.into();
    project.settings.lang = "ru".into();
    project.settings.auto_stress = false;
    project.settings.normalize = false;
    project.settings.voice = Some("Anna".into());
    let second = &mut project.chapters[0].blocks[1];
    second.lang = "en".into();
    second.voice = Some("Ben".into());
    crate::speech::save(&p.workspace, &pid, &project).unwrap();
    (p, pid, project)
}

fn respond(p: &SpeechPaths, check: impl Fn(&tts_host::Request<'_>) -> Result<(), String> + 'static) {
    let source = voxcpm_source(&p.models_root).unwrap();
    let path = p.repo_root.join("reply.wav");
    crate::audio::wavio::write_mono_f32(&path, &vec![0.2; 9600], 48_000).unwrap();
    DISPATCH.set(Some(Box::new(move |key| {
        assert_eq!(key, source.key);
        Box::new(move |request| {
            check(request)?;
            let (samples, sr) = crate::audio::wavio::read_mono_f32(&path)?;
            assert_eq!(sr, 48_000);
            Ok(tts_host::Synth {
                samples, sr: sr as i32, seed: 17, temperature: 0.0, seconds: 0.1,
                defects: Vec::new(), flawed: None, reference_digest: None,
            })
        })
    })));
}

#[cfg(any(windows, target_os = "linux"))]
#[tokio::test]
async fn native_cancel_or_edit_after_output_never_publishes() {
    let (root, _state, driver, choice) = crate::voices::voxcpm_apply::tests::setup().await;
    let (p, pid, mut project) = fixture(root.path());
    let id = project.chapters[0].blocks[0].id.clone();
    project.settings.params.voxcpm_adapter = choice;
    crate::speech::save(&p.workspace, &pid, &project).unwrap();
    *driver.after_output.lock().unwrap() = Some(Box::new(|| Err(crate::voices::voxcpm_process::Error::Cancelled)));
    let render = || voice_block(&p, &pid, &id, 1, "synth", &|_| panic!("unexpected publication"));
    assert_eq!(render().unwrap_err(), crate::jobs::CANCELLED);
    let workspace = p.workspace.clone();
    let book = pid.clone();
    *driver.after_output.lock().unwrap() = Some(Box::new(move || {
        crate::speech::edit(&workspace, &book, |fresh| {
            fresh.settings.params.voxcpm_adapter = crate::voices::voxcpm_apply::Choice::Off {};
        }).unwrap();
        Ok(())
    }));
    if let Ok(numbers) = render() { assert!(numbers.is_empty()); }
    assert_eq!(driver.calls.lock().unwrap().len(), 2);
    let saved = crate::speech::load(&p.workspace, &pid).unwrap();
    assert!(saved.chapters[0].blocks[0].takes.is_empty());
}

#[cfg(any(windows, target_os = "linux"))]
#[tokio::test]
async fn native_preview_render_and_off_after_reload() {
    let (root, state, driver, choice) = crate::voices::voxcpm_apply::tests::setup().await;
    let (p, pid, mut project) = fixture(root.path());
    assert_eq!(state.models_root, p.models_root);
    let original = keys_cached(&p, &project);
    let mut previous = project.clone();
    project.settings.params.voxcpm_adapter = choice;
    project.settings.params.seed_mode = "fixed".into();
    project.settings.params.seed = 27;
    let parsed = crate::speech::api::parse_put(serde_json::to_value(&project).unwrap()).unwrap();
    crate::speech::api::apply_put(&p, parsed, &mut previous).unwrap();
    crate::speech::save(&p.workspace, &pid, &previous).unwrap();
    let project = crate::speech::load(&p.workspace, &pid).unwrap();
    let b = &project.chapters[0].blocks[1];
    fs::remove_file(speech_engines::voxcpm::gguf(&p.models_root)).unwrap();
    let before = keys_cached(&p, &project);
    assert!(!before[&b.id].starts_with('!'));
    assert_ne!(before[&b.id], original[&b.id]);
    let rule = crate::text::pron_dict::Entry {
        id: "rule".into(), find: "Hello".into(), say: "Hi".into(), ..Default::default()
    };
    try_rule(&p, &pid, "Hello", rule, None, &|_| {}).unwrap();
    assert!(!driver.calls.lock().unwrap().is_empty());
    let id = b.id.clone();
    let mut scope = Scope { ids: Some(vec![id.clone()]), force: true, ..Default::default() };
    let (selection, targets) = checked_order(&p, &project, std::slice::from_ref(&id), &scope).unwrap();
    scope.selection = Some(selection);
    scope.submitted = targets;
    synth_scope(&p, &pid, &scope, &|_| {}).unwrap();
    let mut saved = crate::speech::load(&p.workspace, &pid).unwrap();
    let take = &saved.chapters[0].blocks[1].takes[0];
    assert_eq!(take.key, before[&id]);
    assert_eq!(take.seed, 27);
    assert!(take.engine.starts_with("voxcpm2:voxr-"));
    assert_eq!(take.duration, 0.2);
    let calls = driver.calls.lock().unwrap().len();
    replace_same_stamp(&driver.model, b"changed");
    assert_ne!(keys_cached(&p, &saved)[&id], before[&id]);
    assert!(synth_scope(&p, &pid, &scope, &|_| {}).is_err());
    saved.settings.params.voxcpm_adapter = crate::voices::voxcpm_apply::Choice::Off {};
    crate::speech::save(&p.workspace, &pid, &saved).unwrap();
    fs::write(speech_engines::voxcpm::gguf(&p.models_root), b"GGUFone").unwrap();
    respond(&p, |_| Ok(()));
    assert_eq!(voice_block(&p, &pid, &id, 1, "synth", &|_| {}).unwrap(), [2]);
    assert_eq!(driver.calls.lock().unwrap().len(), calls);
}

#[test]
fn unavailable_assignment_does_not_dispatch_base_or_change_other_keys() {
    use crate::voices::voxcpm_apply::Choice;
    let root = tempfile::tempdir().unwrap();
    let (p, pid, mut project) = fixture(root.path());
    let original = keys_cached(&p, &project);
    project.settings.one_voice = false;
    let id = project.chapters[0].blocks[0].id.clone();
    let other = project.chapters[0].blocks[1].id.clone();
    let params = tts_host::Params {
        voxcpm_adapter: Choice::Use { adapter_id: "missing-1".into(), scale: None }, ..Default::default()
    };
    project.chapters[0].blocks[0].params = Some(params);
    let mut was = crate::speech::load(&p.workspace, &pid).unwrap();
    assert!(crate::speech::api::apply_put(&p, project.clone(), &mut was).is_err());
    crate::speech::save(&p.workspace, &pid, &project).unwrap();
    let mut persisted = crate::speech::load(&p.workspace, &pid).unwrap();
    assert_eq!(keys_cached(&p, &persisted)[&other], original[&other]);
    assert_ne!(keys_cached(&p, &persisted)[&id], original[&id]);
    respond(&p, |_| panic!("native assignment reached audio.cpp"));
    assert!(voice_block(&p, &pid, &id, 1, "synth", &|_| {}).is_err());
    assert!(DISPATCH.take().is_some());
    project.chapters[0].blocks[0].params.as_mut().unwrap().voxcpm_adapter = Choice::Off {};
    crate::speech::api::apply_put(&p, project, &mut persisted).unwrap();
    assert_eq!(keys_cached(&p, &persisted), original);
}

#[test]
fn warm_preview_and_project_dispatch_ru_en() {
    let root = tempfile::tempdir().unwrap();
    let (p, pid, project) = fixture(root.path());
    respond(&p, |_| panic!("warm must not speak"));
    load(&p, VOXCPM, Some("Anna"), "ru").unwrap();
    assert!(DISPATCH.take().is_none());
    for (index, lang, expected, transcript) in [(0, "ru", "Замок стоял.", None), (1, "en", "Hello.", Some("Reference"))] {
        let b = &project.chapters[0].blocks[index];
        let preview = preparation::prepare_text(&p, preparation::PrepareText {
            text: b.text.clone(), pid: Some(pid.clone()), block: Some(b.id.clone()), lang: None, engine: None,
        }).unwrap();
        assert_eq!(preview.prepared.engine_text, expected);
        respond(&p, move |req| {
            assert_eq!(req.lang, lang);
            assert_eq!(req.text, preview.prepared.engine_text);
            assert_eq!(req.ref_text, transcript);
            assert!(req.ref_wav.unwrap().is_file());
            Ok(())
        });
        assert_eq!(voice_block(&p, &pid, &b.id, 1, "synth", &|_| {}).unwrap(), [1]);
        let saved = crate::speech::load(&p.workspace, &pid).unwrap();
        let block = &saved.chapters[0].blocks[index];
        let take = &block.takes[0];
        assert_eq!(take.engine, format!("voxcpm2:{}", voxcpm_source(&p.models_root).unwrap().key));
        assert_eq!(take.voice, project.voice_of(b).unwrap());
        assert_eq!(take.spoken_text.as_deref(), Some(expected));
        assert_eq!(take.duration, 0.2);
        assert_eq!(take.key, keys_cached(&p, &saved)[&b.id]);
        assert_eq!(sp::status_for(&saved, block, &take.key), "ready");
    }
}

fn replace_same_stamp(path: &Path, bytes: &[u8]) {
    let before = fs::metadata(path).unwrap();
    assert_eq!(before.len(), bytes.len() as u64);
    fs::write(path, bytes).unwrap();
    fs::File::options().write(true).open(path).unwrap().set_modified(before.modified().unwrap()).unwrap();
    assert_eq!(before.modified().unwrap(), fs::metadata(path).unwrap().modified().unwrap());
}

#[test]
fn mixed_book_content_cache_loss_and_restore() {
    let root = tempfile::tempdir().unwrap();
    let (p, _, mut project) = fixture(root.path());
    project.chapters[0].blocks[1].engine = Some("higgs".into());
    let id = project.chapters[0].blocks[0].id.clone();
    let other = project.chapters[0].blocks[1].id.clone();
    let original = keys_cached(&p, &project);
    let b = project.block_mut(&id).unwrap();
    b.active = Some(1);
    b.takes.push(Take { n: 1, text: b.text.clone(), key: original[&id].clone(), ..Default::default() });
    let b = &project.chapters[0].blocks[0];
    let path = speech_engines::voxcpm::gguf(&p.models_root);
    let stale = || {
        let current = keys_cached(&p, &project);
        assert_eq!(current, keys(&p, &project));
        assert_eq!(current[&other], original[&other]);
        assert_ne!(current[&id], original[&id]);
        assert_ne!(sp::status_for(&project, b, &current[&id]), "ready");
        assert_eq!(key_for_text(&p, &project, b, &b.text), current[&id]);
    };
    replace_same_stamp(&path, b"GGUFtwo");
    stale();
    fs::remove_file(&path).unwrap();
    stale();
    assert!(load(&p, VOXCPM, None, "en").unwrap_err().contains("voxcpm2-q8_0.gguf"));
    assert!(prepare_attempt(&p, &project, b).is_err());
    assert_eq!(not_ready(&p, &project, &[id.clone()]).unwrap().0, "model_missing");
    assert_eq!(selected_keys(&p, &project, &[other.as_str()].into()).unwrap()[&other], original[&other]);
    fs::write(path, b"GGUFone").unwrap();
    assert_eq!(keys_cached(&p, &project), original);
    fs::write(p.voices_dir.join("Anna.txt"), "New words").unwrap();
    stale();
    fs::remove_file(p.voices_dir.join("Anna.wav")).unwrap();
    stale();
    assert!(no_voice(&p, &project, &[id.clone()]).is_some());
}

#[test]
fn rule_preview_rejects_changed_reference_before_writing() {
    let root = tempfile::tempdir().unwrap();
    let (p, pid, _) = fixture(root.path());
    let rule = crate::text::pron_dict::Entry {
        id: "rule".into(), find: "кот".into(), say: "кит".into(), ..Default::default()
    };
    let transcript = p.voices_dir.join("Anna.txt");
    let called = Rc::new(Cell::new(false));
    let seen = called.clone();
    respond(&p, move |request| {
        assert_eq!(request.text, "кот");
        seen.set(true);
        fs::write(&transcript, "Новый текст.").unwrap();
        Ok(())
    });
    let result = try_rule(&p, &pid, "кот", rule, None, &|_| {});
    assert!(called.get());
    assert_eq!(result.unwrap_err(), "voice_source_changed");
    assert!(!p.workspace.join(pid).join("tries").exists());
}

#[test]
fn batch_pins_model_but_fragment_and_publication_recheck_it() {
    let root = tempfile::tempdir().unwrap();
    let (p, pid, project) = fixture(root.path());
    let first = &project.chapters[0].blocks[0];
    let second = &project.chapters[0].blocks[1];
    let original = keys(&p, &project);
    let mut batch = KeyBatch::new(&p, &project).unwrap();
    let (key, selected) = batch.attempt_key(first);
    assert_eq!(key, original[&first.id]);
    let selected = selected.unwrap().unwrap();
    let tag = selected.tag();
    assert_eq!(tag, engine_tag(&p, &project, VOXCPM));
    assert!(selected.verify(VOXCPM, None, "higgs:q8_0").is_err());
    let path = speech_engines::voxcpm::gguf(&p.models_root);
    replace_same_stamp(&path, b"GGUFtwo");
    assert_eq!(batch.key(second, None), original[&second.id]);
    assert_ne!(block_key(&p, &project, second).unwrap(), original[&second.id]);
    assert!(selected.verify(VOXCPM, None, &tag).is_err());
    respond(&p, move |request| {
        assert_eq!(request.text, "A fragment.");
        replace_same_stamp(&path, b"GGUFone");
        Ok(())
    });
    let result = synth_block_spoken(&p, &pid, &project, second, 2, Some("A fragment."));
    assert!(DISPATCH.take().is_none());
    assert!(result.is_err());
    assert!(!takes_dir(&p, &pid).exists());
}

#[test]
fn cancelled_or_changed_input_never_publishes() {
    for change in ["cancel", "model", "missing", "voice", "audio", "transcript", "text"] {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, project) = fixture(root.path());
        let b = &project.chapters[0].blocks[0];
        let paths = p.clone();
        let book = pid.clone();
        let called = Rc::new(Cell::new(false));
        let seen = called.clone();
        respond(&p, move |_| {
            assert!(!seen.replace(true));
            let path = speech_engines::voxcpm::gguf(&paths.models_root);
            match change {
                "cancel" => return Err(crate::jobs::CANCELLED.into()),
                "model" => replace_same_stamp(&path, b"GGUFtwo"),
                "missing" => fs::remove_file(path).unwrap(),
                "audio" => {
                    let path = paths.voices_dir.join("Anna.wav");
                    let mut bytes = fs::read(&path).unwrap();
                    *bytes.last_mut().unwrap() ^= 1;
                    replace_same_stamp(&path, &bytes);
                }
                "transcript" => fs::write(paths.voices_dir.join("Anna.txt"), "Changed").unwrap(),
                _ => {
                    crate::speech::edit(&paths.workspace, &book, |fresh| {
                        if change == "voice" {
                            fresh.settings.voice = Some("Ben".into());
                        } else {
                            fresh.chapters[0].blocks[0].text = "Другой текст.".into();
                        }
                    }).unwrap();
                }
            }
            Ok(())
        });
        let dir = takes_dir(&p, &pid);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("other.flac"), b"kept").unwrap();
        let result = voice_block(&p, &pid, &b.id, 1, "synth", &|_| panic!("unexpected publication"));
        assert!(called.get(), "{change}: {result:?}");
        match change {
            "cancel" => assert_eq!(result.unwrap_err(), crate::jobs::CANCELLED),
            "audio" | "transcript" => assert_eq!(result.unwrap_err(), "voice_source_changed"),
            "text" => assert!(result.unwrap().is_empty()),
            _ => assert!(result.is_err(), "{change}: {result:?}"),
        }
        let saved = crate::speech::load(&p.workspace, &pid).unwrap();
        assert!(saved.blocks().all(|block| block.takes.is_empty() && block.active.is_none()));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        assert_eq!(fs::read(dir.join("other.flac")).unwrap(), b"kept");
    }
}
