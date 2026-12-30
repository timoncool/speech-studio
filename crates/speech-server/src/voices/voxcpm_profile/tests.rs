use super::*;
use speech_setup::{FileSpec, Marker, Requirement};
use std::cell::RefCell;

#[derive(Clone, Copy, Eq, PartialEq)]
enum Key {
    A,
    B,
}

fn card(id: Key, ordinal: u32, index: u32) -> Card<Key> {
    Card {
        id: Some(id), ordinal, nvml: Ok(index), _legacy_index: None, name: Some("same".into()),
        compute: Some((8, 9)), build: Some(CudaBuild::Cuda13),
        total: Some(24000), free: Some(18000),
    }
}

fn scan(cards: Vec<Card<Key>>) -> Scan<Key> {
    Scan {
        cards, complete: true,
        driver: Driver { api: Some(13000), version: Some("580".into()) },
        visibility: Visibility { mask: None, order: None },
    }
}

fn pair() -> Scan<Key> {
    scan(vec![card(Key::B, 1, 0), card(Key::A, 0, 1)])
}

fn pin(name: &'static str, bytes: &[u8]) -> Pin {
    let hash: String = Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
    Pin { name, size: bytes.len() as u64, sha256: hash.leak() }
}

struct Fixture {
    _temp: tempfile::TempDir,
    repo: PathBuf,
    models: PathBuf,
    dir: PathBuf,
    release: Release,
    manifest: Vec<Component>,
    model: Pin,
}

impl Fixture {
    fn new() -> Self {
        Self::pack(true)
    }

    fn pack(with_library: bool) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("studio");
        let models = temp.path().join("голос");
        let archive = pin("bundle.zip", b"test archive");
        let install = format!("tools/{RUNNER}/{}", archive.sha256);
        let dir = repo.join(&install);
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(models.join("base")).unwrap();
        let model = pin(MODEL.name, b"test model");
        fs::write(models.join("base").join(model.name), b"test model").unwrap();
        let mut release = Release {
            archive, revision: REVISION, version: "test", abi: "windows-x64-msvc-cuda13-sm89",
            programs: [pin(CLONE, b"clone"), pin(FINETUNE, b"train")],
            libraries: Vec::new(),
            notices: Vec::new(),
            cpu_qualified: false, can_train: true, can_compare: true, can_warm_start: true,
        };
        let mut files = Vec::new();
        let mut digests = std::collections::BTreeMap::new();
        let mut markers = Vec::new();
        let mut contents = vec![
            (FINETUNE, "train"), (CLONE, "clone"), ("NOTICE.txt", "notice"),
            ("THIRD-PARTY-LICENSES.txt", "third party"), ("voxr-license.txt", "license"),
        ];
        if with_library {
            contents.extend([("cudart64_13.dll", "library"), ("CUDA-LICENSE.txt", "cuda"),
                ("voxr-notice.txt", "author")]);
        }
        for (name, bytes) in contents {
            let member = pin(name, bytes.as_bytes());
            if name.ends_with(".txt") {
                release.notices.push(member);
            } else if name.ends_with(".dll") {
                release.libraries.push(member);
            }
            fs::write(dir.join(name), bytes).unwrap();
            let path = format!("{install}/{name}");
            files.push(serde_json::json!({"path":path,"size":bytes.len()}));
            digests.insert(path.clone(), member.sha256);
            markers.push(Marker { rel: path.leak(), expect: member.size });
        }
        let dest = format!("{install}/{}", archive.name);
        let receipt = serde_json::json!({"sha256":archive.sha256,"url":"","archive":dest,"files":files,"digests":digests});
        fs::write(repo.join(format!("{dest}.json")), serde_json::to_vec(&receipt).unwrap()).unwrap();
        let component = |id, pin: Pin, dest_rel, extract, markers| Component {
            id, name: String::new(), purpose: String::new(), requirement: Requirement::Optional,
            delivery: Delivery::Download, size: pin.size, external_url: None, markers,
            files: vec![FileSpec { url: "", dest_rel, extract, size: pin.size, sha256: pin.sha256 }].leak(),
        };
        let manifest = vec![
            component(RUNNER, archive, dest.leak(), Extract::Flat, markers.leak()),
            component("test-base", model, "models/base/VoxCPM2-Q8_0.gguf", Extract::None, &[]),
        ];
        Self { _temp: temp, repo, models, dir, release, manifest, model }
    }

    fn catalogue(&self) -> Catalogue<'_> {
        Catalogue { manifest: &self.manifest, release: Some(&self.release), model: self.model, supported: true }
    }

    fn status(&self, scan: Scan<Key>) -> Snapshot<Key> {
        self.catalogue().snapshot(&self.repo, &self.models, Ok(scan))
    }

    fn select(&self) -> Selection<Key> {
        let status = self.status(pair());
        status.select(&status.devices[2], Tool::VoxcpmFinetune).unwrap()
    }

    fn verify(&self, selection: &Selection<Key>, scan: Scan<Key>) -> Result<Resolved> {
        selection.verify(&self.catalogue(), &self.repo, &self.models, || Ok(scan), |_| Ok(100))
    }
}

#[test]
fn tools() {
    let f = Fixture::new();
    let status = f.status(pair());
    assert_eq!(status.component_ids, [RUNNER, "test-base"]);
    assert!(status.ready && status.can_train && status.can_compare && status.can_warm_start);
    assert!(!status.can_render && !status.can_resume && !status.can_scale);
    for (tool, name) in [(Tool::VoxcpmFinetune, FINETUNE), (Tool::VoxcpmClone, CLONE)] {
        let selection = status.select(&status.devices[2], tool).unwrap();
        let resolved = f.verify(&selection, pair()).unwrap();
        assert_eq!(resolved.program, f.dir.join(name));
        assert!(matches!(resolved.binary, Binary::CudaEnabled));
        assert_eq!(resolved.device, Device::Cuda);
        let Base::VoxrGgufWithVae(path) = resolved.base() else { panic!() };
        assert_eq!(path, f.models.canonicalize().unwrap().join("base").join(MODEL.name));
    }
}

#[test]
fn cpu() {
    let mut f = Fixture::pack(false);
    f.release.abi = "windows-x64-msvc-cpu";
    f.release.cpu_qualified = true;
    f.release.can_compare = false;
    f.release.can_warm_start = false;
    let status: Snapshot<Key> = f.catalogue().snapshot(&f.repo, &f.models, Err(Reason::Gpu(cards::Error::NoDriver)));
    assert!(status.ready && status.can_train && !status.can_compare && !status.can_warm_start);
    assert_eq!(status.cuda_error, Some(Reason::Gpu(cards::Error::NoDriver)));
    assert_eq!(status.select(&status.devices[0], Tool::VoxcpmClone).err(), Some(Reason::UnsupportedOperation));
    let selection = status.select(&status.devices[0], Tool::VoxcpmFinetune).unwrap();
    let resolved = selection.verify(&f.catalogue(), &f.repo, &f.models, || panic!(), |_| panic!()).unwrap();
    assert!(matches!(resolved.binary, Binary::CpuOnly));
    assert_eq!(resolved.device, Device::Cpu);
    assert_eq!(resolved.free_bytes, None);
    let status = f.status(pair());
    assert_eq!(status.select(&status.devices[2], Tool::VoxcpmFinetune).err(), Some(Reason::CpuOnly));
    f.release.cpu_qualified = false;
    assert_eq!(f.status(pair()).devices[0].reason, Some(Reason::CpuNotQualified));
}

#[test]
fn rebinding() {
    let f = Fixture::new();
    let selected = f.select();
    let swapped = || scan(vec![card(Key::A, 1, 0), card(Key::B, 0, 1)]);
    let status = f.status(swapped());
    assert!(status.devices[1].card_id() == Some(&Key::A));
    assert_eq!(status.devices[1].reason, Some(Reason::SelectorRequired));
    assert_eq!(status.select(&status.devices[1], Tool::VoxcpmClone).err(), Some(Reason::SelectorRequired));
    let missing = scan(vec![card(Key::B, 0, 1)]);
    assert_eq!(f.verify(&selected, missing).err(), Some(Reason::Gpu(cards::Error::Missing)));
    assert_eq!(f.verify(&selected, swapped()).err(), Some(Reason::SelectorRequired));
    let reordered = scan(vec![card(Key::A, 0, 0), card(Key::B, 1, 1)]);
    assert!(f.verify(&selected, reordered).is_ok());
}

#[test]
fn mask() {
    let before = Visibility::current();
    let f = Fixture::new();
    let masked = || {
        let mut scan = scan(vec![card(Key::A, 0, 2)]);
        scan.cards[0]._legacy_index = Some(5);
        scan.visibility.mask = Some("5".into());
        scan.visibility.order = Some("PCI_BUS_ID".into());
        scan
    };
    let status = f.status(masked());
    let selected = status.select(&status.devices[1], Tool::VoxcpmClone).unwrap();
    assert!(f.verify(&selected, masked()).is_ok());
    assert_eq!(f.verify(&selected, pair()).err(), Some(Reason::VisibilityChanged));
    let mut empty = scan(vec![]);
    empty.visibility.mask = Some("".into());
    assert_eq!(f.status(empty).reason, Some(Reason::Gpu(cards::Error::NoDevice)));
    let mut gap = scan(vec![card(Key::A, 1, 5)]);
    gap.complete = false;
    let status = f.status(gap);
    assert_eq!(status.devices.len(), 2);
    assert_eq!(status.devices[1].reason, Some(Reason::IncompleteInventory));
    assert!(Visibility::current() == before);
}

#[test]
fn identity_errors() {
    let f = Fixture::new();
    let mut unknown = pair();
    unknown.cards[1].id = None;
    assert_eq!(f.status(unknown).devices[2].reason, Some(Reason::Gpu(cards::Error::UnknownIdentity)));
    let mut duplicate = pair();
    duplicate.cards[0].id = Some(Key::A);
    assert_eq!(f.verify(&f.select(), duplicate).err(), Some(Reason::Gpu(cards::Error::Ambiguous)));
    for error in [cards::Error::Ambiguous, cards::Error::Nvml, cards::Error::Missing, cards::Error::UnknownIdentity] {
        let mut failed = pair();
        failed.cards[1].nvml = Err(error);
        assert_eq!(f.status(failed).devices[2].reason, Some(Reason::Gpu(error)));
    }
}

#[test]
fn memory() {
    let f = Fixture::new();
    let selected = f.select();
    let reads = RefCell::new(Vec::new());
    let verify = |reading| selected.verify(&f.catalogue(), &f.repo, &f.models, || Ok(pair()), |id| {
        reads.borrow_mut().push(*id);
        reading
    });
    assert_eq!(verify(Ok(79)).unwrap().free_bytes, Some(79));
    assert_eq!(verify(Ok(0)).err(), Some(Reason::NoFreeMemory));
    assert_eq!(verify(Err(cards::Error::Memory)).err(), Some(Reason::Gpu(cards::Error::Memory)));
    assert!(*reads.borrow() == [Key::A; 3]);
    for (free, reason) in [(None, Reason::UnknownFreeMemory), (Some(0), Reason::NoFreeMemory)] {
        let mut inventory = pair();
        inventory.cards[1].free = free;
        let status = f.status(inventory);
        assert_eq!(status.devices[2].reason, Some(reason));
        assert_eq!(status.devices[2].free_bytes, free);
    }
}

#[test]
fn abi() {
    let mut f = Fixture::new();
    let selected = f.select();
    let mut inventory = pair();
    inventory.cards[1].compute = None;
    assert_eq!(f.verify(&selected, inventory).err(), Some(Reason::UnknownCompute));
    let mut inventory = pair();
    inventory.cards[1].compute = Some((8, 6));
    assert_eq!(f.verify(&selected, inventory).err(), Some(Reason::WrongSm));
    let mut inventory = pair();
    inventory.cards[1].build = Some(CudaBuild::Cuda12);
    assert_eq!(f.verify(&selected, inventory).err(), Some(Reason::WrongCudaBuild));
    let mut inventory = pair();
    inventory.driver.api = Some(12090);
    assert_eq!(f.verify(&selected, inventory).err(), Some(Reason::DriverIncompatible));
    let mut inventory = pair();
    inventory.driver.version = Some("581".into());
    assert_eq!(f.verify(&selected, inventory).err(), Some(Reason::DriverChanged));
    let unsupported = Catalogue { supported: false, ..f.catalogue() };
    assert_eq!(unsupported.snapshot(&f.repo, &f.models, Ok(pair())).reason, Some(Reason::UnsupportedPlatform));
    f.release.abi = "windows-x64-msvc-cuda12-sm89";
    assert_eq!(f.status(pair()).reason, Some(Reason::UnsupportedAbi));
}

#[test]
fn integrity() {
    let f = Fixture::new();
    let selected = f.select();
    for (path, role) in [
        (f.dir.join(CLONE), Role::Clone),
        (f.dir.join(FINETUNE), Role::Finetune),
        (f.dir.join("cudart64_13.dll"), Role::Library),
        (f.dir.join("voxr-license.txt"), Role::Notice),
        (f.dir.join("voxr-notice.txt"), Role::Notice),
        (f.dir.join("NOTICE.txt"), Role::Notice),
        (f.dir.join("THIRD-PARTY-LICENSES.txt"), Role::Notice),
        (f.dir.join("CUDA-LICENSE.txt"), Role::Notice),
        (f.models.join("base").join(MODEL.name), Role::ModelWithVae),
    ] {
        let time = path.metadata().unwrap().modified().unwrap();
        let bytes = fs::read(&path).unwrap();
        fs::write(&path, vec![0; bytes.len()]).unwrap();
        File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
        assert_eq!(path.metadata().unwrap().modified().unwrap(), time);
        assert!(f.status(pair()).ready);
        assert_eq!(f.verify(&selected, pair()).err(), Some(Reason::DigestMismatch(role)));
        fs::write(&path, bytes).unwrap();
    }
    fs::remove_file(f.dir.join(CLONE)).unwrap();
    assert_eq!(f.status(pair()).reason, Some(Reason::Missing(Role::Clone)));
}

#[test]
fn pack_roles() {
    let mut f = Fixture::new();
    let original = f.release.clone();
    for name in ["notice.txt", "other.txt", "NOTICE.txt.exe", "sub/NOTICE.txt", "NOTICE.txt:stream",
        "NOTICE.txt", "voxr-license.txt"] {
        f.release.notices.push(pin(name, b"extra"));
        assert_eq!(f.status(pair()).reason, Some(Reason::InvalidRelease), "{name}");
        f.release = original.clone();
    }
    for name in ["NOTICE.txt", "THIRD-PARTY-LICENSES.txt", "voxr-license.txt", "CUDA-LICENSE.txt"] {
        f.release.notices.retain(|pin| pin.name != name);
        assert_eq!(f.status(pair()).reason, Some(Reason::InvalidRelease), "{name}");
        f.release = original.clone();
    }
    for name in ["nvcuda.dll", "NVCUDA64.DLL", "NOTICE.txt", "CUDART64_13.DLL"] {
        f.release.libraries.push(pin(name, b"extra"));
        assert_eq!(f.status(pair()).reason, Some(Reason::InvalidRelease), "{name}");
        f.release = original.clone();
    }
    f.release.archive.name = "voxr-license.txt";
    assert_eq!(f.status(pair()).reason, Some(Reason::InvalidRelease));
}

#[test]
fn exact_directory() {
    let f = Fixture::new();
    let selected = f.select();
    for name in ["extra.exe", "extra.DlL", "extra.txt", "bundle.zip", "bundle.zip.part",
        "bundle.zip.json.tmp", "review.json"] {
        let path = f.dir.join(name);
        fs::write(&path, b"extra").unwrap();
        let reason = if name == "extra.DlL" { Reason::UnexpectedLibrary } else { Reason::InvalidArchive };
        assert_eq!(f.status(pair()).reason, Some(reason), "{name}");
        assert_eq!(f.verify(&selected, pair()).err(), Some(reason), "{name}");
        fs::remove_file(path).unwrap();
    }
    fs::create_dir(f.dir.join("nested")).unwrap();
    assert_eq!(f.verify(&selected, pair()).err(), Some(Reason::InvalidArchive));
}

#[test]
fn notice_identity() {
    let f = Fixture::new();
    let selected = f.select();
    let path = f.dir.join("NOTICE.txt");
    let original = f.repo.join("original");
    fs::rename(&path, &original).unwrap();
    assert_eq!(f.status(pair()).reason, Some(Reason::Missing(Role::Notice)));
    fs::hard_link(&original, &path).unwrap();
    assert_eq!(f.verify(&selected, pair()).err(), Some(Reason::Unreadable(Role::Notice)));
    fs::remove_file(&path).unwrap();
    fs::copy(original, &path).unwrap();
    assert_eq!(f.verify(&selected, pair()).err(), Some(Reason::ProfileChanged));
    assert!(f.verify(&f.select(), pair()).is_ok());
}

#[test]
fn notice_inventory() {
    let mut f = Fixture::new();
    let selected = f.select();
    let markers = f.manifest[0].markers;
    let mut changed = markers.to_vec();
    let index = changed.iter().position(|marker| marker.rel.ends_with("/NOTICE.txt")).unwrap();
    let path = changed[index].rel;
    changed[index].expect = 0;
    f.manifest[0].markers = changed.leak();
    assert_eq!(f.status(pair()).reason, Some(Reason::InvalidMarker));
    f.manifest[0].markers = markers;
    let record = f.dir.join("bundle.zip.json");
    let receipt: serde_json::Value = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
    let mut wrong_digest = receipt.clone();
    wrong_digest["digests"][path] = f.model.sha256.into();
    let mut duplicate = receipt.clone();
    duplicate["files"][index] = receipt["files"][0].clone();
    let mut missing = receipt.clone();
    missing["files"].as_array_mut().unwrap().remove(index);
    for invalid in [wrong_digest, duplicate, missing] {
        fs::write(&record, serde_json::to_vec(&invalid).unwrap()).unwrap();
        assert_eq!(f.status(pair()).reason, Some(Reason::InvalidArchive));
        assert_eq!(f.verify(&selected, pair()).err(), Some(Reason::InvalidArchive));
    }
}

#[test]
fn pins() {
    let mut f = Fixture::new();
    let untrusted = Catalogue { release: None, ..f.catalogue() };
    let status = untrusted.snapshot(&f.repo, &f.models, Ok(pair()));
    assert_eq!(status.component_ids, [RUNNER, "test-base"]);
    assert_eq!(status.reason, Some(Reason::MissingRelease));
    let selection = f.select();
    f.release.version = "new";
    assert_eq!(f.verify(&selection, pair()).err(), Some(Reason::ProfileChanged));
    let markers = f.manifest[0].markers;
    let mut outside = markers.to_vec();
    outside[0] = Marker { rel: "tools/outside.exe", expect: 5 };
    f.manifest[0].markers = outside.leak();
    assert_eq!(f.status(pair()).reason, Some(Reason::InvalidMarker));
    f.manifest[0].markers = &[];
    assert_eq!(f.status(pair()).reason, Some(Reason::InvalidMarker));
    f.manifest[0].markers = markers;
    fs::write(f.dir.join("bundle.zip.json"), b"{}").unwrap();
    assert_eq!(f.status(pair()).reason, Some(Reason::InvalidArchive));
    f.manifest[1].files = &[FileSpec {
        dest_rel: "models/base/voxcpm2-q8_0.gguf", extract: Extract::None, size: 2_955_007_488,
        sha256: "8df1faf274e1bdeedef1fd9ddd6aba6632536f66f2e080991d2352af35ceef72", url: "",
    }];
    let production = Catalogue { model: MODEL, ..f.catalogue() };
    let status = production.snapshot(&f.repo, &f.models, Ok(pair()));
    assert_eq!(status.component_ids, [RUNNER]);
    assert_eq!(status.reason, Some(Reason::MissingModelPin));
}

#[test]
fn roots() {
    let f = Fixture::new();
    let selected = f.select();
    let replacement = Fixture::new();
    let changed = selected.verify(&f.catalogue(), &f.repo, &replacement.models, || Ok(pair()), |_| Ok(1));
    assert_eq!(changed.err(), Some(Reason::ProfileChanged));
    let base = f.models.join("base");
    let moved = f.models.join("moved");
    fs::rename(&base, &moved).unwrap();
    fs::create_dir(&base).unwrap();
    fs::rename(moved.join(MODEL.name), base.join(MODEL.name)).unwrap();
    assert_eq!(f.verify(&selected, pair()).err(), Some(Reason::ProfileChanged));
}
