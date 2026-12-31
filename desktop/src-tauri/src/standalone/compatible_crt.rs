use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use super::version::{self, Version};
use super::Runtime;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    System,
    Bundled,
}

pub struct Pin {
    name: &'static str,
    size: usize,
    sha256: &'static str,
}

// Load the CRT dependencies before their consumers.
const PINS: [Pin; 7] = [
    Pin {
        name: "VCRUNTIME140.dll",
        size: 176488,
        sha256: "eb1ee979bf02324712346e5bdbfc59c785388bc50d18cc2688aae4b0734915a0",
    },
    Pin {
        name: "VCRUNTIME140_1.dll",
        size: 50544,
        sha256: "a14b4a42a2c6df04d6d53a8340816023d953406f7f3d94996c7cab30c414ff63",
    },
    Pin {
        name: "MSVCP140.dll",
        size: 652136,
        sha256: "59d325227321d52b9a523ea401ce6787a5d59f78229a0ff3a6f124e5d3445685",
    },
    Pin {
        name: "MSVCP140_1.dll",
        size: 35696,
        sha256: "1c6522f4d005539109aa040f063659704bfda94a224142f50942573cfbcf7ec9",
    },
    Pin {
        name: "MSVCP140_ATOMIC_WAIT.dll",
        size: 58736,
        sha256: "8b10c6bd4c3c427ce7c8be96ef0fef0f8187bc236962be62a03caef834b37dcd",
    },
    Pin {
        name: "CONCRT140.dll",
        size: 368064,
        sha256: "8efda0374a4b4df975feeefbea3d86cafdd36802a0144c3d261295bd268071c7",
    },
    Pin {
        name: "VCOMP140.DLL",
        size: 213864,
        sha256: "294397f642d824a97de354aa625f993a97f34d729eca1bde56d5a897ae574888",
    },
];

impl Pin {
    pub(super) fn verify(&self, data: &[u8]) -> Result<(), String> {
        #[link(name = "crypt32")]
        extern "system" {
            fn CryptHashCertificate2(
                algorithm: *const u16, flags: u32, reserved: isize, data: *const u8,
                len: u32, digest: *mut u8, size: *mut u32,
            ) -> i32;
        }

        if data.len() != self.size {
            return Err(format!("размер {}, ожидалось {}", data.len(), self.size));
        }
        let algorithm: Vec<_> = "SHA256\0".encode_utf16().collect();
        let mut digest = [0; 32];
        let mut size = digest.len() as u32;
        let ok = unsafe {
            CryptHashCertificate2(
                algorithm.as_ptr(), 0, 0, data.as_ptr(), data.len() as u32,
                digest.as_mut_ptr(), &mut size,
            )
        };
        if ok == 0 {
            return Err(format!("SHA-256: {}", io::Error::last_os_error()));
        }
        let hash: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        if hash != self.sha256 {
            return Err("SHA-256 не совпадает с поставкой".into());
        }
        Ok(())
    }
}

struct Library {
    path: PathBuf,
    version: Version,
    _lock: File,
}

pub(super) struct Kit {
    origin: Origin,
    libraries: [Library; PINS.len()],
    _directories: Vec<File>,
}

fn lock(path: &Path, directory: bool) -> io::Result<File> {
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x00200000;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x02000000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    let file = File::options()
        .read(true)
        .share_mode(if directory { 3 } else { 1 }) // no delete; no write for DLLs
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let meta = file.metadata()?;
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || (if directory { !meta.is_dir() } else { !meta.is_file() })
    {
        return Err(io::Error::other("перенаправление или неверный тип файла"));
    }
    Ok(file)
}

fn inspect(root: &Path, origin: Origin, runtime: &impl Runtime) -> Result<Kit, String> {
    if !root.is_absolute() {
        return Err(format!("не абсолютный путь: {}", root.display()));
    }
    let mut dir = fs::canonicalize(root).map_err(|e| format!("{}: {e}", root.display()))?;
    let mut directories = vec![lock(root, true).map_err(|e| format!("{}: {e}", root.display()))?];
    if origin == Origin::Bundled {
        for part in ["models", "higgs-engine"] {
            dir.push(part);
            directories.push(lock(&dir, true).map_err(|e| format!("{}: {e}", dir.display()))?);
        }
    }

    let mut paths: [Option<PathBuf>; PINS.len()] = Default::default();
    for entry in fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
        let name = entry.file_name();
        if let Some(index) = PINS.iter().position(|pin| name.eq_ignore_ascii_case(OsStr::new(pin.name))) {
            if paths[index].replace(entry.path()).is_some() {
                return Err(format!("дубликат {}", entry.path().display()));
            }
        }
    }

    let mut libraries = Vec::new();
    for (pin, path) in PINS.iter().zip(paths) {
        let path = path.ok_or_else(|| format!("нет {}", dir.join(pin.name).display()))?;
        let error = |e: io::Error| format!("{}: {e}", path.display());
        let mut file = lock(&path, false).map_err(error)?;
        if fs::canonicalize(&path).map_err(error)? != path {
            return Err(format!("путь подменён: {}", path.display()));
        }
        let mut data = Vec::new();
        file.read_to_end(&mut data).map_err(error)?;
        let version = version::read(&data, pin.name).map_err(|e| format!("{}: {e}", path.display()))?;
        runtime.authenticate(origin, pin, &path, &file, &data)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        libraries.push(Library { path, version, _lock: file });
    }
    Ok(Kit {
        origin,
        libraries: libraries.try_into().map_err(|_| "неполный комплект VC++")?,
        _directories: directories,
    })
}

pub(super) fn select(executable: &Path, runtime: &impl Runtime) -> Result<Kit, String> {
    // Without the pinned baseline there is no trustworthy per-file version floor.
    let bundled = inspect(executable, Origin::Bundled, runtime)?;
    let system = runtime.system_directory().and_then(|dir| inspect(&dir, Origin::System, runtime));
    match system {
        Ok(system) => {
            let mut newer = false;
            for (candidate, baseline) in system.libraries.iter().zip(&bundled.libraries) {
                if candidate.version < baseline.version {
                    eprintln!("VC++: {} старее поставки, используется комплект приложения", candidate.path.display());
                    return Ok(bundled);
                }
                newer |= candidate.version > baseline.version;
            }
            if newer {
                return Ok(system);
            }
        }
        Err(e) => eprintln!("VC++: системный комплект отклонён ({e}), используется комплект приложения"),
    }
    Ok(bundled)
}

impl Kit {
    fn check_modules(&self, runtime: &impl Runtime, complete: bool) -> Result<(), String> {
        let mut found = [false; PINS.len()];
        for path in runtime.modules()? {
            let Some(name) = path.file_name() else { continue };
            let Some(index) = PINS.iter().position(|pin| name.eq_ignore_ascii_case(OsStr::new(pin.name))) else {
                continue;
            };
            let expected = &self.libraries[index].path;
            if found[index] || !path.is_absolute()
                || fs::canonicalize(&path).map_err(|e| format!("{}: {e}", path.display()))? != *expected
            {
                return Err(format!("конфликт VC++: загружена {}, ожидалась {}", path.display(), expected.display()));
            }
            found[index] = true;
        }
        if complete {
            if let Some(index) = found.iter().position(|present| !present) {
                return Err(format!("не загружена {}", self.libraries[index].path.display()));
            }
        }
        Ok(())
    }

    pub(super) fn activate(&self, runtime: &mut impl Runtime) -> Result<(), String> {
        self.check_modules(runtime, false)?;
        for library in &self.libraries {
            let path = &library.path;
            let loaded = runtime.load(path).map_err(|e| format!("{}: {e}", path.display()))?;
            if !loaded.is_absolute()
                || fs::canonicalize(&loaded).map_err(|e| format!("{}: {e}", loaded.display()))? != *path
            {
                return Err(format!("вместо {} загружена {}", path.display(), loaded.display()));
            }
        }
        self.check_modules(runtime, true)?;
        eprintln!("VC++ x64: {:?}, {}", self.origin, self.libraries[0].path.display());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Layout;
    use crate::standalone::{prepare, BundleType};

    const BASE: Version = [14, 9, 100, 1];
    const NEW: Version = [14, 10, 0, 0];
    const ATOMIC: &str = "MSVCP140_ATOMIC_WAIT.dll";

    #[test]
    fn matches_release_gate_and_rejects_same_size_substitution() {
        let script = include_str!("../../../../scripts/build-release.ps1");
        let (_, table) = script.split_once("$bundledRuntime = [ordered]@{").unwrap();
        let (table, _) = table.split_once("\n}").unwrap();
        let rows: Vec<_> = table.lines().filter(|s| !s.trim().is_empty())
            .map(|s| s.split_whitespace().collect::<String>()).collect();
        assert_eq!(rows.len(), PINS.len());
        for pin in PINS {
            assert!(rows.contains(&format!("'{}'=@{{Size={};Sha256='{}'}}", pin.name, pin.size, pin.sha256)));
        }
        let pin = Pin {
            name: "test.dll",
            size: 3,
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        };
        pin.verify(b"abc").unwrap();
        assert!(pin.verify(b"abd").is_err());
        assert!(pin.verify(b"ab").is_err());
    }

    #[derive(Default)]
    struct Fake {
        system: PathBuf,
        untrusted: Option<&'static str>,
        loaded: Vec<PathBuf>,
        attempts: Vec<PathBuf>,
        fail_at: Option<usize>,
        redirect: Option<PathBuf>,
        omit_last: bool,
    }

    impl Runtime for Fake {
        fn system_directory(&self) -> Result<PathBuf, String> {
            Ok(self.system.clone())
        }

        fn authenticate(&self, origin: Origin, pin: &Pin, _: &Path, _: &File, data: &[u8]) -> Result<(), String> {
            if origin == Origin::Bundled && data != version::fixture(pin.name, BASE) {
                return Err("подмена поставки".into());
            }
            if origin == Origin::System && self.untrusted == Some(pin.name) {
                return Err("чужая подпись".into());
            }
            Ok(())
        }

        fn modules(&self) -> Result<Vec<PathBuf>, String> {
            Ok(self.loaded.clone())
        }

        fn load(&mut self, path: &Path) -> Result<PathBuf, String> {
            self.attempts.push(path.into());
            if Some(self.attempts.len()) == self.fail_at {
                return Err("отказ загрузчика".into());
            }
            if let Some(other) = &self.redirect {
                return Ok(other.clone());
            }
            if !self.omit_last || self.attempts.len() != PINS.len() {
                self.loaded.push(path.into());
            }
            Ok(path.into())
        }
    }

    struct Installation {
        root: PathBuf,
        exe: PathBuf,
        bundled: PathBuf,
        layout: Layout,
        runtime: Fake,
    }

    impl Installation {
        fn new(label: &str, system_version: Version) -> Self {
            let root = std::env::temp_dir().join(format!("speech-crt-{}-{label}", std::process::id()));
            fs::create_dir(&root).unwrap();
            let root = fs::canonicalize(root).unwrap();
            let exe = root.join("app");
            let bundled = exe.join("models").join("higgs-engine");
            let system = root.join("system");
            let data = root.join("data");
            for (dir, number) in [(&bundled, BASE), (&system, system_version)] {
                fs::create_dir_all(dir).unwrap();
                for pin in PINS {
                    fs::write(dir.join(pin.name), version::fixture(pin.name, number)).unwrap();
                }
            }
            let copy = data.join("models").join("higgs-engine");
            fs::create_dir_all(&copy).unwrap();
            fs::write(copy.join(ATOMIC), b"not the release").unwrap();
            Self {
                root, exe, bundled,
                layout: Layout { server_root: data.clone(), state_root: data, redirect_temp: true },
                runtime: Fake { system, ..Fake::default() },
            }
        }

        fn start(&mut self) -> Result<(), String> {
            prepare(&self.layout, &self.exe, false, None, &mut self.runtime)
        }

        fn expect(&mut self, origin: Origin) {
            self.start().unwrap();
            let dir = match origin {
                Origin::Bundled => &self.bundled,
                Origin::System => &self.runtime.system,
            };
            assert_eq!(self.runtime.attempts, PINS.map(|pin| dir.join(pin.name)));
            assert_eq!(self.runtime.loaded, self.runtime.attempts);
        }
    }

    impl Drop for Installation {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.root).unwrap();
        }
    }

    #[test]
    fn startup_uses_delivery_not_data_and_requires_a_strict_advantage() {
        Installation::new("equal", BASE).expect(Origin::Bundled);
        Installation::new("new", NEW).expect(Origin::System);
        let mut one = Installation::new("one", BASE);
        fs::write(one.runtime.system.join(ATOMIC), version::fixture(ATOMIC, NEW)).unwrap();
        one.layout.server_root = one.exe.clone();
        one.expect(Origin::System);
    }

    #[test]
    fn rejects_whole_system_kit_for_one_bad_member() {
        for case in ["older", "missing", "corrupt", "other", "signer", "directory", "x86", "major"] {
            let mut app = Installation::new(case, NEW);
            let path = app.runtime.system.join(ATOMIC);
            match case {
                "older" => fs::write(path, version::fixture(ATOMIC, [14, 9, 100, 0])).unwrap(),
                "missing" => fs::remove_file(path).unwrap(),
                "corrupt" => fs::write(path, &version::fixture(ATOMIC, NEW)[..0x200]).unwrap(),
                "other" => fs::write(path, version::fixture("MSVCP140.dll", NEW)).unwrap(),
                "signer" => app.runtime.untrusted = Some(ATOMIC),
                "directory" => {
                    fs::remove_file(&path).unwrap();
                    fs::create_dir(path).unwrap();
                }
                "x86" => {
                    let mut bad = version::fixture(ATOMIC, NEW);
                    bad[0x84..0x86].copy_from_slice(&0x14cu16.to_le_bytes());
                    fs::write(path, bad).unwrap();
                }
                "major" => fs::write(path, version::fixture(ATOMIC, [15, 0, 0, 0])).unwrap(),
                _ => unreachable!(),
            }
            app.expect(Origin::Bundled);
        }
    }

    #[test]
    fn missing_or_tampered_baseline_never_starts() {
        let mut app = Installation::new("incomplete", NEW);
        let path = app.bundled.join(ATOMIC);
        let mut replaced = version::fixture(ATOMIC, BASE);
        replaced[0x500] = 1;
        fs::write(&path, replaced).unwrap();
        assert!(app.start().unwrap_err().contains("подмена"));
        fs::remove_file(path).unwrap();
        fs::remove_file(app.runtime.system.join("VCOMP140.DLL")).unwrap();
        assert!(app.start().unwrap_err().contains(ATOMIC));
        assert!(app.runtime.attempts.is_empty());
    }

    #[test]
    fn all_selected_files_are_locked_until_activation_finishes() {
        let app = Installation::new("locked", NEW);
        let chosen = select(&app.exe, &app.runtime).unwrap();
        for library in &chosen.libraries {
            assert_eq!(library.version, NEW);
            assert!(File::options().write(true).open(&library.path).is_err());
            assert!(fs::rename(&library.path, app.root.join("moved")).is_err());
        }
    }

    #[test]
    fn conflicting_module_or_load_failure_stops_without_retry() {
        let mut app = Installation::new("conflict", NEW);
        app.runtime.loaded.push(app.bundled.join(ATOMIC));
        assert!(app.start().unwrap_err().contains("конфликт"));
        assert!(app.runtime.attempts.is_empty());

        let mut app = Installation::new("partial", NEW);
        app.runtime.fail_at = Some(3);
        assert!(app.start().unwrap_err().contains("отказ загрузчика"));
        assert_eq!(app.runtime.attempts.len(), 3);
        assert_eq!(app.runtime.loaded.len(), 2);

        let mut app = Installation::new("redirect", NEW);
        app.runtime.redirect = Some(app.bundled.join(PINS[0].name));
        assert!(app.start().unwrap_err().contains("вместо"));
        assert_eq!(app.runtime.attempts.len(), 1);

        let mut app = Installation::new("omitted", NEW);
        app.runtime.omit_last = true;
        assert!(app.start().unwrap_err().contains("не загружена"));
    }

    #[test]
    fn other_layouts_never_inspect_or_load_the_kit() {
        let mut app = Installation::new("skip", NEW);
        fs::remove_file(app.bundled.join(ATOMIC)).unwrap();
        prepare(&app.layout, &app.exe, true, None, &mut app.runtime).unwrap();
        prepare(&app.layout, &app.exe, false, Some(BundleType::Nsis), &mut app.runtime).unwrap();
        app.layout.redirect_temp = false;
        app.start().unwrap();
        assert!(app.runtime.attempts.is_empty());
    }
}
