use super::{
    checked_zip::{check_sidecar, portable_keys, safe_name},
    library::{self, AUDIO_EXTS, CHANGED, PHOTO_EXTS},
    namespace, snapshot, RenderInput, VoiceCard,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{Read, Seek},
    path::{Path, PathBuf},
};

// Same limits as checked_zip::walk_directory and api::validate_timings.
const DIRECTORY_BYTES: u64 = 16 << 20;
const WORD_BYTES: usize = 256 << 10;

pub(crate) struct Plan {
    dir: PathBuf,
    families: Vec<Family>,
    initialized: bool,
}

struct Family {
    snapshot: snapshot::VoiceSnapshot,
    files: Vec<Entry>,
}

#[derive(Clone, PartialEq)]
struct Entry {
    path: PathBuf,
    archive: String,
    size: u64,
    photo_digest: Option<String>,
    alternate_text: bool,
}

struct OpenFamily {
    entries: Vec<Entry>,
    inputs: Vec<RenderInput>,
    parent: String,
    _lock: Option<File>,
}

fn initialized(dir: &Path) -> Result<bool, String> {
    dir.join(library::WORK).try_exists().map_err(|e| e.to_string())
}

fn register(name: &str, originals: &mut BTreeSet<String>, targets: &mut BTreeSet<String>) -> Result<(), String> {
    let target = library::sanitize(name);
    if library::check_name(name)? != name || !safe_name(name) || !safe_name(&target) {
        return Err(t!("voices-bad-name"));
    }
    for (keys, seen) in [(namespace::keys(name).collect::<Vec<_>>(), originals),
                         (portable_keys(&target).to_vec(), targets)] {
        if keys.iter().any(|key| seen.contains(key)) {
            return Err(format!("ambiguous voice name in archive: {name}"));
        }
        seen.extend(keys);
    }
    Ok(())
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Slot {
    Audio,
    Photo,
    Transcript,
    Card,
    Timings,
}

impl OpenFamily {
    fn slots(dir: &Path, name: &str) -> Result<BTreeMap<Slot, (PathBuf, String, bool)>, String> {
        namespace::ownership(dir, name)?;
        let mut slots = BTreeMap::new();
        for item in fs::read_dir(dir).map_err(|e| e.to_string())? {
            let path = item.map_err(|e| e.to_string())?.path();
            let Some(suffix) = path.file_name().and_then(|s| s.to_str())
                .and_then(|s| s.strip_prefix(name)).and_then(|s| s.strip_prefix('.')) else { continue };
            let lower = suffix.to_ascii_lowercase();
            let ext = lower.as_str();
            let (order, canonical) = if AUDIO_EXTS.contains(&ext) {
                (Slot::Audio, ext)
            } else if PHOTO_EXTS.contains(&ext) {
                (Slot::Photo, ext)
            } else if matches!(ext, "txt" | "lab")
                || ext.strip_suffix(".txt").is_some_and(|inner| AUDIO_EXTS.contains(&inner)) {
                (Slot::Transcript, "txt")
            } else if ext == "json" {
                (Slot::Card, ext)
            } else if ext == "words.json" {
                (Slot::Timings, ext)
            } else {
                continue;
            };
            let archive = format!("{name}.{canonical}");
            if !safe_name(&archive) || slots.insert(order, (path, archive, ext != canonical)).is_some() {
                return Err(format!("damaged or duplicate voice entry: {name}.{canonical}"));
            }
        }
        if !slots.contains_key(&Slot::Audio) {
            return Err(t!("voice-missing", name = name.to_owned()));
        }
        Ok(slots)
    }

    fn open(dir: &Path, name: &str, initialized: bool) -> Result<Self, String> {
        let slots = Self::slots(dir, name)?;
        let mut entries = Vec::new();
        let mut inputs = Vec::new();
        let mut parent = String::new();
        for (order, (path, archive, alternate_text)) in slots {
            let input = RenderInput::open(&path)?;
            let mut file = input.file();
            let size = file.metadata().map_err(|e| e.to_string())?.len();
            if order == Slot::Audio && size == 0 {
                return Err(format!("{name}: empty audio"));
            }
            if order >= Slot::Transcript {
                check_sidecar(&archive, size, false)?;
                let mut bytes = Vec::new();
                file.take(size + 1).read_to_end(&mut bytes).map_err(|e| format!("{archive}: {e}"))?;
                if bytes.len() as u64 != size {
                    return Err(CHANGED.into());
                }
                check_sidecar(&archive, size, bytes.iter().all(u8::is_ascii_whitespace))?;
                if order == Slot::Card {
                    let card: VoiceCard = serde_json::from_slice(&bytes).map_err(|e| format!("{archive}: {e}"))?;
                    if !card.variant_of.is_empty() && card.variant.is_empty() {
                        return Err(format!("{name}: invalid variant"));
                    }
                    parent = card.variant_of;
                }
                file.rewind().map_err(|e| e.to_string())?;
            }
            // Photos are not part of the reference revision.
            let photo_digest = if order == Slot::Photo {
                let digest = library::recording_digest(file, &path)?;
                file.rewind().map_err(|e| e.to_string())?;
                Some(digest)
            } else {
                None
            };
            entries.push(Entry { path, archive, size, photo_digest, alternate_text });
            inputs.push(input);
        }
        let lock = initialized.then(|| library::read_lock(dir, name)).transpose()?;
        Ok(Self { entries, inputs, parent, _lock: lock })
    }

    fn verify(&self) -> Result<(), String> {
        for (entry, input) in self.entries.iter().zip(&self.inputs) {
            input.verify(&entry.path)?;
        }
        Ok(())
    }
}

impl Plan {
    pub(crate) fn build(dir: &Path, names: &[String]) -> Result<Self, String> {
        if names.is_empty() {
            return Err("empty voice archive".into());
        }
        let initialized = initialized(dir)?;
        let mut originals = BTreeSet::new();
        let mut targets = BTreeSet::new();
        let mut requested = BTreeSet::new();
        let mut order = names.to_vec();
        for name in names {
            register(name, &mut originals, &mut targets)?;
            requested.insert(name.clone());
        }
        let mut opened = Vec::new();
        let mut directory = 0u64;
        let mut total = 0u64;
        while opened.len() < order.len() {
            let name = &order[opened.len()];
            let family = OpenFamily::open(dir, name, initialized)?;
            for entry in &family.entries {
                total = total.checked_add(entry.size).ok_or(CHANGED)?;
                directory += 46 + entry.archive.len() as u64;
                if directory > DIRECTORY_BYTES {
                    return Err(t!("speechproj-not-a-package"));
                }
            }
            if !family.parent.is_empty() && requested.insert(family.parent.clone()) {
                register(&family.parent, &mut originals, &mut targets)?;
                order.push(family.parent.clone());
            }
            opened.push(family);
        }
        let mut families = Vec::new();
        for (name, family) in order.iter().zip(&opened) {
            let snapshot = snapshot::capture_in(dir, name, "current")?;
            if snapshot.card.variant_of != family.parent
                || snapshot.parent.as_ref().map_or("", |p| p.name.as_str()) != family.parent
                || snapshot.words.iter().flatten().any(|word| word.word.len() > WORD_BYTES) {
                return Err(format!("{name}: invalid voice metadata"));
            }
            families.push(Family { snapshot, files: family.entries.clone() });
        }
        let plan = Self { dir: dir.to_owned(), families, initialized };
        plan.verify()?;
        for family in opened {
            family.verify()?;
        }
        Ok(plan)
    }

    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        self.families.iter().map(|family| family.snapshot.name.as_str())
    }

    fn verify(&self) -> Result<(), String> {
        for family in &self.families {
            let slots = OpenFamily::slots(&self.dir, &family.snapshot.name)?;
            if slots.values().map(|(path, _, _)| path).ne(family.files.iter().map(|entry| &entry.path))
                || !snapshot::same_snapshot_in(&self.dir, &family.snapshot)? {
                return Err(CHANGED.into());
            }
        }
        if initialized(&self.dir)? != self.initialized {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    pub(crate) fn read(&self, mut visit: impl FnMut(&str, u64, &mut dyn Read) -> Result<(), String>) -> Result<(), String> {
        let mut opened = Vec::new();
        for family in &self.families {
            let live = OpenFamily::open(&self.dir, &family.snapshot.name, self.initialized)?;
            if live.entries != family.files || live.parent != family.snapshot.card.variant_of {
                return Err(CHANGED.into());
            }
            opened.push(live);
        }
        self.verify()?;
        for family in &opened {
            family.verify()?;
        }
        for (family, live) in self.families.iter().zip(&opened) {
            for (entry, input) in family.files.iter().zip(&live.inputs) {
                let mut file = input.file();
                let mut text;
                let (reader, size): (&mut dyn Read, _) = if entry.alternate_text {
                    text = family.snapshot.transcript.as_ref().ok_or(CHANGED)?.as_bytes();
                    if text.is_empty() {
                        continue;
                    }
                    let len = text.len() as u64;
                    (&mut text, len)
                } else {
                    (&mut file, entry.size)
                };
                let mut segment = Read::take(reader, size);
                visit(&entry.archive, size, &mut segment)?;
                if segment.limit() != 0 || segment.into_inner().read(&mut [0]).map_err(|e| e.to_string())? != 0 {
                    return Err(CHANGED.into());
                }
            }
        }
        self.verify()?;
        for family in opened {
            family.verify()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn portable_names_and_import_aliases() {
        for name in ["Anna", "Анна (2)", "Éva", "A.B", "e\u{301}va"] {
            let root = tempfile::tempdir().unwrap();
            fs::write(root.path().join(format!("{name}.wav")), b"voice").unwrap();
            Plan::build(root.path(), &[name.into()]).unwrap();
        }
        for name in ["", " A", "A.", "A/B", "CON", "COM¹", "!!!", "A~1", ".hidden"] {
            assert!(register(name, &mut BTreeSet::new(), &mut BTreeSet::new()).is_err());
        }
        assert!(!safe_name(&format!("{}.wav", "a".repeat(252))));
        let root = tempfile::tempdir().unwrap();
        for (a, b) in [("Éva", "e\u{301}va"), ("Anna", "ANNA"), ("Straẞe", "STRASSE"),
                       ("A.B", "AB"), ("A", "A.words"), ("A", "A.WAV")] {
            let error = Plan::build(root.path(), &[a.into(), b.into()]).err().unwrap();
            assert!(error.contains("ambiguous"), "{error}");
        }
    }

    #[test]
    fn shared_parent_is_appended_once_and_round_trips() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let files: &[(&str, &[u8])] = &[
            ("Soft.wav", b"one"), ("Soft.png", b"image"), ("Soft.txt", b" text "),
            ("Soft.json", br#"{"variant_of":"Base","variant":"soft"}"#),
            ("Soft.words.json", b"[]"), ("Loud.mp3", b"two"),
            ("Loud.json", br#"{"variant_of":"Base","variant":"loud"}"#),
            ("Base.flac", b"three"),
        ];
        for &(name, bytes) in files {
            fs::write(dir.join(name), bytes).unwrap();
        }
        fs::write(dir.join("Base.lab"), b" parent ").unwrap();
        let plan = Plan::build(dir, &["Soft".into(), "Loud".into()]).unwrap();
        assert_eq!(plan.names().collect::<Vec<_>>(), ["Soft", "Loud", "Base"]);
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let mut paths = Vec::new();
        plan.read(|path, size, reader| {
            paths.push(path.to_owned());
            zip.start_file(path, zip::write::SimpleFileOptions::default()).unwrap();
            assert_eq!(std::io::copy(reader, &mut zip).unwrap(), size);
            Ok(())
        }).unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        assert_eq!(paths, files.iter().map(|f| f.0).chain(["Base.txt"]).collect::<Vec<_>>());
        let dest = tempfile::tempdir().unwrap();
        let (added, same) = super::super::api::import_zip(dest.path(), &bytes).unwrap();
        assert_eq!(added.len(), 3);
        assert!(same.is_empty());
        for &(name, bytes) in files {
            assert_eq!(fs::read(dest.path().join(name)).unwrap(), bytes);
        }
        assert_eq!(fs::read(dest.path().join("Base.txt")).unwrap(), b"parent");
        assert!(!dir.join(library::WORK).exists());
    }

    #[test]
    fn rejects_conflicts_bad_data_and_broken_edges() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        fs::write(dir.join("A.wav"), b"one").unwrap();
        fs::write(dir.join("A.png"), b"image").unwrap();
        fs::write(dir.join("B.wav"), b"two").unwrap();
        fs::write(dir.join("B.json"), br#"{"variant_of":"A","variant":"soft"}"#).unwrap();
        let build = || Plan::build(dir, &["A".into()]);
        build().unwrap();
        for (file, data) in [
            ("A.mp3", "two"), ("A.webp", "image"), ("A.words.json", "{}"),
            ("A.json", "{"), ("A.json", r#"{"variant_of":"Missing","variant":"x"}"#),
            ("A.json", r#"{"variant_of":"B","variant":"x"}"#),
            ("A.json", r#"{"variant_of":"A","variant":"x"}"#),
        ] {
            fs::write(dir.join(file), data).unwrap();
            assert!(build().is_err(), "{file}");
            fs::remove_file(dir.join(file)).unwrap();
        }
        let text = File::create(dir.join("A.txt")).unwrap();
        text.set_len((16 << 20) + 1).unwrap();
        drop(text);
        assert!(build().err().unwrap().contains("metadata too large"));
        fs::write(dir.join("A.txt"), vec![b' '; (8 << 20) + 1]).unwrap();
        assert!(build().is_err());
    }

    #[test]
    fn incomplete_read_or_changed_photo_invalidates_the_plan() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        fs::write(dir.join("A.wav"), b"voice").unwrap();
        fs::write(dir.join("A.png"), b"first").unwrap();
        let plan = Plan::build(dir, &["A".into()]).unwrap();
        assert!(plan.read(|_, _, _| Ok(())).is_err());
        fs::write(dir.join("A.png"), b"other").unwrap();
        assert!(plan.read(|_, _, _| panic!("changed photo")).is_err());
    }

    #[test]
    fn missing_sidecar_aborts_before_first_entry() {
        for file in ["A.png", "A.txt", "A.words.json", "A.json"] {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path();
            fs::write(dir.join("A.wav"), b"voice").unwrap();
            fs::write(dir.join(file), if file == "A.json" { "{}" } else { "[]" }).unwrap();
            let plan = Plan::build(dir, &["A".into()]).unwrap();
            fs::remove_file(dir.join(file)).unwrap();
            assert!(plan.read(|_, _, _| panic!("stale plan")).is_err());
        }
    }
}
