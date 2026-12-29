use std::env;
use std::ffi::OsString;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Error, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
use std::os::unix::fs::{symlink, DirBuilderExt, MetadataExt, OpenOptionsExt};

const PLUGINS: &str = "usr/lib/gstreamer-1.0";

struct Plan {
    mount: PathBuf,
    directory: PathBuf,
    plugin_path: OsString,
    system_path: OsString,
    registry: PathBuf,
}

fn cache_name(image: &Path) -> io::Result<String> {
    let meta = fs::metadata(image)?;
    if !meta.is_file() {
        return Err(Error::other("APPIMAGE is not a file"));
    }
    #[cfg(target_os = "linux")]
    let identity = format!("{}-{}", meta.dev(), meta.ino());
    #[cfg(not(target_os = "linux"))]
    let identity = {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hasher = DefaultHasher::new();
        image.canonicalize()?.hash(&mut hasher);
        hasher.finish().to_string()
    };
    let modified = meta.modified()?.duration_since(std::time::UNIX_EPOCH)
        .map_err(Error::other)?.as_nanos();
    Ok(format!("speech-studio-gst-v1-{}-{identity}-{}-{modified}", env::consts::ARCH, meta.len()))
}

fn plan(
    state_root: &Path,
    appdir: &Path,
    image: &Path,
    exe: &Path,
    get: impl Fn(&str) -> Option<OsString>,
) -> io::Result<Plan> {
    if !appdir.is_absolute() || !image.is_absolute() || !exe.is_absolute() || !state_root.is_absolute() {
        return Err(Error::other("missing or relative AppImage/cache path"));
    }
    let mount = appdir.canonicalize()?;
    if mount.parent().is_none() || !exe.canonicalize()?.starts_with(&mount) || !fs::metadata(exe)?.is_file() {
        return Err(Error::other("executable outside APPDIR"));
    }
    let bundled = appdir.join(PLUGINS);
    let resolved = bundled.canonicalize()
        .map_err(|e| Error::other(format!("AppImage plugins: {e}")))?;
    if !resolved.starts_with(&mount) || !fs::metadata(&resolved)?.is_dir() {
        return Err(Error::other("invalid AppImage plugin directory"));
    }
    if fs::read_dir(&resolved)?.next().transpose()?.is_none() {
        return Err(Error::other("empty AppImage plugin directory"));
    }
    if get("GST_REGISTRY_1_0").is_some() || get("GST_REGISTRY").is_some() {
        return Err(Error::other("custom GStreamer registry"));
    }
    let directory = state_root.join(cache_name(image)?);
    let stable = directory.join("appdir").join(PLUGINS);
    let plugin = get("GST_PLUGIN_PATH_1_0").or_else(|| get("GST_PLUGIN_PATH"));
    let system = get("GST_PLUGIN_SYSTEM_PATH_1_0").or_else(|| get("GST_PLUGIN_SYSTEM_PATH"));
    let mounted = mount.join(PLUGINS);
    let mut uses_bundle = false;
    let mut rewrite = |value: OsString| -> io::Result<OsString> {
        if value.is_empty() {
            return Ok(value);
        }
        let mut paths = Vec::new();
        for path in env::split_paths(&value) {
            if !path.is_absolute() {
                return Err(Error::other("empty or relative GStreamer path entry"));
            }
            if path == bundled || path == resolved || path == mounted {
                paths.push(stable.clone());
                uses_bundle = true;
            } else {
                paths.push(path);
            }
        }
        env::join_paths(paths).map_err(Error::other)
    };
    let system_path = rewrite(match system {
        Some(value) => value,
        None => env::join_paths([&bundled]).map_err(Error::other)?,
    })?;
    let plugin_path = match plugin {
        Some(value) => rewrite(value)?,
        // Do not promote the bundle ahead of a custom system directory or undo an explicit ban.
        None if env::split_paths(&system_path).next().as_ref() == Some(&stable) => {
            env::join_paths([&stable]).map_err(Error::other)?
        }
        None => OsString::new(),
    };
    if !uses_bundle {
        return Err(Error::other("GStreamer paths exclude the bundle"));
    }
    Ok(Plan {
        mount,
        registry: directory.join("registry.bin"),
        directory,
        plugin_path,
        system_path,
    })
}

fn check_file(meta: &Metadata) -> io::Result<()> {
    if !meta.is_file() || meta.permissions().readonly() {
        return Err(Error::other("unsafe cache file"));
    }
    #[cfg(target_os = "linux")]
    if meta.nlink() != 1 || meta.uid() != fs::metadata("/proc/self")?.uid() || meta.mode() & 0o622 != 0o600 {
        return Err(Error::other("unsafe cache file owner, links or permissions"));
    }
    Ok(())
}

impl Plan {
    fn acquire(&self) -> io::Result<File> {
        let builder = &mut fs::DirBuilder::new();
        #[cfg(target_os = "linux")]
        builder.mode(0o700);
        let created = match builder.create(&self.directory) {
            Ok(()) => true,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => false,
            Err(e) => return Err(e),
        };
        let dir = self.directory.symlink_metadata()?;
        if !dir.is_dir() {
            return Err(Error::other("cache path is not a real directory"));
        }
        #[cfg(target_os = "linux")]
        if dir.uid() != fs::metadata("/proc/self")?.uid() || dir.mode() & 0o777 != 0o700 {
            return Err(Error::other("cache directory is not private"));
        }

        // Only the mkdir winner can initialize the marker. Its inode is also the lifetime lock.
        let marker = self.directory.join("owner.lock");
        let signature = self.directory.file_name().unwrap().as_encoded_bytes();
        if !created {
            let meta = marker.symlink_metadata()?;
            check_file(&meta)?;
            if meta.len() != signature.len() as u64 {
                return Err(Error::other("unknown cache marker"));
            }
        }
        let mut options = OpenOptions::new();
        options.read(true).write(true);
        #[cfg(target_os = "linux")]
        options.mode(0o600).custom_flags(0o400000); // Linux O_NOFOLLOW
        let mut guard = options.create_new(created).open(&marker)?;
        guard.try_lock().map_err(|e| Error::other(format!("cache lock: {e}")))?;
        if created {
            guard.write_all(signature)?;
        } else {
            let mut contents = vec![0; signature.len()];
            guard.read_exact(&mut contents)?;
            if contents != signature {
                return Err(Error::other("unknown cache marker"));
            }
        }
        match self.registry.symlink_metadata() {
            Ok(meta) => {
                check_file(&meta)?;
                options.create_new(false).open(&self.registry)?;
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        Ok(guard)
    }

    #[cfg(target_os = "linux")]
    fn install(&self) -> io::Result<File> {
        let guard = self.acquire()?;
        let link = self.directory.join("appdir");
        // A second name for the symlink inode proves ownership even when its target has vanished.
        // The old and new proofs coexist across rename, including if the process dies there.
        let proof = |meta: &Metadata| self.directory.join(format!("link-{}", meta.ino()));
        let previous = match link.symlink_metadata() {
            Ok(meta) => {
                if !meta.is_symlink() || meta.nlink() != 2 || meta.uid() != guard.metadata()?.uid() {
                    return Err(Error::other("foreign appdir entry"));
                }
                let owner = proof(&meta);
                let witness = owner.symlink_metadata()?;
                if (meta.dev(), meta.ino()) != (witness.dev(), witness.ino()) {
                    return Err(Error::other("foreign appdir link"));
                }
                if fs::read_link(&link)? == self.mount {
                    return Ok(guard);
                }
                Some(owner)
            }
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        let staged = self.directory.join(format!("next-{}", std::process::id()));
        symlink(&self.mount, &staged)?;
        let owner = proof(&staged.symlink_metadata()?);
        if let Err(e) = fs::hard_link(&staged, &owner) {
            fs::remove_file(staged)?;
            return Err(e);
        }
        if let Err(e) = fs::rename(&staged, &link) {
            fs::remove_file(owner)?;
            fs::remove_file(staged)?;
            return Err(e);
        }
        if let Some(old) = previous {
            if let Err(e) = fs::remove_file(old) {
                eprintln!("[WARN] GStreamer: old link proof retained: {e}");
            }
        }
        Ok(guard)
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn activate(state_root: &Path) -> Option<File> {
    let appdir = env::var_os("APPDIR");
    let image = env::var_os("APPIMAGE");
    if appdir.is_none() && image.is_none() {
        return None;
    }
    let prepare = || -> io::Result<_> {
        let (Some(appdir), Some(image)) = (appdir, image) else {
            return Err(Error::other("missing APPDIR or APPIMAGE"));
        };
        let plan = plan(state_root, Path::new(&appdir), Path::new(&image), &env::current_exe()?, |k| env::var_os(k))?;
        let guard = plan.install()?;
        Ok((plan, guard))
    };
    match prepare() {
        Ok((plan, guard)) => {
            env::set_var("GST_PLUGIN_PATH_1_0", plan.plugin_path);
            env::set_var("GST_PLUGIN_SYSTEM_PATH_1_0", plan.system_path);
            env::set_var("GST_REGISTRY_1_0", plan.registry);
            Some(guard)
        }
        Err(e) => {
            eprintln!("[WARN] GStreamer AppImage cache disabled: {e}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        root: PathBuf,
        state: PathBuf,
        image: PathBuf,
        a: PathBuf,
        b: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
            let root = env::temp_dir().join(format!(
                "speech gst {} {:?} {}", std::process::id(), std::thread::current().id(), nonce.as_nanos()
            ));
            fs::create_dir(&root).unwrap();
            let fixture = Self {
                state: root.join("studio state"),
                image: root.join("Speech Studio.AppImage"),
                a: root.join("mount A"),
                b: root.join("mount B"),
                root,
            };
            fs::create_dir(&fixture.state).unwrap();
            fs::write(&fixture.image, b"image").unwrap();
            for mount in [&fixture.a, &fixture.b] {
                fs::create_dir_all(mount.join("usr/bin")).unwrap();
                fs::write(mount.join("usr/bin/studio"), b"exe").unwrap();
                fs::create_dir_all(mount.join(PLUGINS)).unwrap();
                fs::write(mount.join(PLUGINS).join("libgsttest.so"), b"plugin").unwrap();
            }
            fixture
        }

        fn plan(&self, mount: &Path, vars: &[(&str, OsString)]) -> io::Result<Plan> {
            plan(&self.state, mount, &self.image, &mount.join("usr/bin/studio"), |key| {
                vars.iter().find(|(name, _)| *name == key).map(|(_, value)| value.clone())
            })
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.root).unwrap();
        }
    }

    fn write_registry(plan: &Plan) {
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(target_os = "linux")]
        options.mode(0o600);
        options.open(&plan.registry).unwrap().write_all(b"cached").unwrap();
    }

    #[test]
    fn stable_paths_follow_the_image_not_the_mount() {
        let f = Fixture::new();
        let a = f.plan(&f.a, &[]).unwrap();
        let b = f.plan(&f.b, &[]).unwrap();
        assert_ne!(a.mount, b.mount);
        assert_eq!(a.plugin_path, a.directory.join("appdir").join(PLUGINS).into_os_string());
        assert_eq!(a.plugin_path, b.plugin_path);
        assert_eq!(a.system_path, b.system_path);
        assert_eq!(a.system_path, a.plugin_path);
        assert_eq!(a.registry, b.registry);
        assert_eq!(a.registry.parent(), Some(a.directory.as_path()));
        let other = f.root.join("another.AppImage");
        fs::write(&other, b"image").unwrap();
        let different = plan(&f.state, &f.a, &other, &f.a.join("usr/bin/studio"), |_| None).unwrap();
        assert_ne!(a.registry, different.registry);
        fs::write(&f.image, b"new image").unwrap();
        let updated = f.plan(&f.a, &[]).unwrap();
        assert_ne!(a.plugin_path, updated.plugin_path);
        assert_ne!(a.registry, updated.registry);
    }

    #[test]
    fn reject_missing_inputs_foreign_executable_and_missing_plugins_before_writing() {
        let f = Fixture::new();
        let exe = f.a.join("usr/bin/studio");
        assert!(plan(&f.state, Path::new(""), &f.image, &exe, |_| None).is_err());
        assert!(plan(&f.state, &f.a, Path::new("relative"), &exe, |_| None).is_err());
        assert!(plan(&f.state, &f.a, &f.root, &exe, |_| None).is_err());
        assert!(plan(&f.state, &f.b, &f.image, &exe, |_| None).is_err());
        fs::remove_dir_all(f.a.join(PLUGINS)).unwrap();
        assert!(f.plan(&f.a, &[]).is_err());
        assert_eq!(fs::read_dir(&f.state).unwrap().count(), 0);
    }

    #[test]
    fn preserve_search_order_precedence_and_explicit_disable() {
        let f = Fixture::new();
        let bundled = f.a.join(PLUGINS);
        let first = f.root.join("first plugins");
        let last = f.root.join("last plugins");
        let list = env::join_paths([&first, &bundled, &last]).unwrap();
        let mixed = f.plan(&f.a, &[
            ("GST_PLUGIN_PATH", list.clone()),
            ("GST_PLUGIN_SYSTEM_PATH", bundled.clone().into_os_string()),
        ]).unwrap();
        let stable = mixed.directory.join("appdir").join(PLUGINS);
        assert_eq!(mixed.plugin_path, env::join_paths([&first, &stable, &last]).unwrap());
        assert_eq!(mixed.system_path, stable.as_os_str());
        let modern = f.plan(&f.a, &[
            ("GST_PLUGIN_PATH", list),
            ("GST_PLUGIN_PATH_1_0", bundled.clone().into_os_string()),
            ("GST_PLUGIN_SYSTEM_PATH_1_0", OsString::new()),
            ("GST_PLUGIN_SYSTEM_PATH", bundled.into_os_string()),
        ]).unwrap();
        assert_eq!(modern.plugin_path, stable.as_os_str());
        assert!(modern.system_path.is_empty());
        let disabled = f.plan(&f.a, &[("GST_PLUGIN_PATH", OsString::new())]).unwrap();
        assert!(disabled.plugin_path.is_empty());
        assert_eq!(disabled.system_path, stable.as_os_str());
        assert!(f.plan(&f.a, &[("GST_PLUGIN_SYSTEM_PATH", OsString::new())]).is_err());
        for key in ["GST_REGISTRY", "GST_REGISTRY_1_0"] {
            assert!(f.plan(&f.a, &[(key, f.root.join("user.bin").into_os_string())]).is_err());
        }
        let malformed = env::join_paths([&first, Path::new(""), &last]).unwrap();
        assert!(f.plan(&f.a, &[("GST_PLUGIN_PATH", malformed)]).is_err());
        assert_eq!(fs::read_dir(&f.state).unwrap().count(), 0);
    }

    #[test]
    fn never_adopt_an_existing_file_directory_or_invalid_marker() {
        let f = Fixture::new();
        let p = f.plan(&f.a, &[]).unwrap();
        fs::write(&p.directory, b"keep file").unwrap();
        assert!(p.acquire().is_err());
        assert_eq!(fs::read(&p.directory).unwrap(), b"keep file");
        fs::remove_file(&p.directory).unwrap();
        let builder = &mut fs::DirBuilder::new();
        #[cfg(target_os = "linux")]
        builder.mode(0o700);
        builder.create(&p.directory).unwrap();
        assert!(p.acquire().is_err());
        assert_eq!(fs::read_dir(&p.directory).unwrap().count(), 0);
        let marker = p.directory.join("owner.lock");
        let foreign = vec![b'x'; p.directory.file_name().unwrap().len()];
        fs::write(&marker, &foreign).unwrap();
        assert!(p.acquire().is_err());
        assert_eq!(fs::read(marker).unwrap(), foreign);
    }

    #[test]
    fn lock_is_nonblocking_and_released_on_drop() {
        let f = Fixture::new();
        let a = f.plan(&f.a, &[]).unwrap();
        let b = f.plan(&f.b, &[]).unwrap();
        let guard = a.acquire().unwrap();
        write_registry(&a);
        assert!(b.acquire().is_err());
        drop(guard);
        let _second = b.acquire().unwrap();
        assert_eq!(fs::read(b.registry).unwrap(), b"cached");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn switch_whole_mount_after_exit_even_if_previous_mount_is_gone() {
        let f = Fixture::new();
        let a = f.plan(&f.a, &[]).unwrap();
        let b = f.plan(&f.b, &[]).unwrap();
        let guard = a.install().unwrap();
        let link = a.directory.join("appdir");
        let original = link.symlink_metadata().unwrap().ino();
        write_registry(&a);
        assert!(b.install().is_err());
        assert_eq!(link.symlink_metadata().unwrap().ino(), original);
        assert_eq!(link.canonicalize().unwrap(), a.mount);
        assert_eq!(fs::read(&b.registry).unwrap(), b"cached");
        drop(guard);
        fs::remove_dir_all(&f.a).unwrap();
        assert!(!link.exists());
        let switched = b.install().unwrap();
        let next = link.symlink_metadata().unwrap().ino();
        assert_ne!(original, next);
        assert_eq!(link.canonicalize().unwrap(), b.mount);
        assert_eq!(a.plugin_path, b.plugin_path);
        assert_eq!(Path::new(&a.plugin_path).canonicalize().unwrap(), b.mount.join(PLUGINS));
        assert_eq!(link.join("usr/lib").canonicalize().unwrap(), b.mount.join("usr/lib"));
        drop(switched);
        let _again = b.install().unwrap();
        assert_eq!(link.symlink_metadata().unwrap().ino(), next);
        assert_eq!(fs::read(&b.registry).unwrap(), b"cached");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn foreign_entries_and_staging_collisions_are_untouched() {
        let f = Fixture::new();
        let a = f.plan(&f.a, &[]).unwrap();
        let b = f.plan(&f.b, &[]).unwrap();
        drop(a.install().unwrap());
        let staged = a.directory.join(format!("next-{}", std::process::id()));
        let link = a.directory.join("appdir");
        fs::write(&staged, b"reserved").unwrap();
        assert!(b.install().is_err());
        assert_eq!(fs::read(&staged).unwrap(), b"reserved");
        assert_eq!(fs::read_link(&link).unwrap(), a.mount);
        fs::remove_file(staged).unwrap();
        fs::remove_file(&link).unwrap();
        symlink(&f.root, &link).unwrap();
        assert!(b.install().is_err());
        assert_eq!(fs::read_link(&link).unwrap(), f.root);
        fs::remove_file(&link).unwrap();
        fs::write(&link, b"unrelated").unwrap();
        assert!(b.install().is_err());
        assert_eq!(fs::read(&link).unwrap(), b"unrelated");
        fs::remove_file(&link).unwrap();
        fs::create_dir(&link).unwrap();
        assert!(b.install().is_err());
        assert!(link.is_dir());
        assert_eq!(fs::read(&f.image).unwrap(), b"image");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn refuse_redirected_cache_marker_and_registry() {
        let f = Fixture::new();
        let a = f.plan(&f.a, &[]).unwrap();
        let b = f.plan(&f.b, &[]).unwrap();
        symlink(&f.root, &a.directory).unwrap();
        assert!(a.install().is_err());
        assert!(!f.root.join("owner.lock").exists());
        fs::remove_file(&a.directory).unwrap();
        drop(a.install().unwrap());
        let link = a.directory.join("appdir");
        let marker = a.directory.join("owner.lock");
        for entry in [&a.registry, &marker] {
            if entry == &marker {
                fs::remove_file(entry).unwrap();
            }
            symlink(&f.image, entry).unwrap();
            assert!(b.install().is_err());
            assert_eq!(fs::read_link(&link).unwrap(), a.mount);
            assert_eq!(fs::read_link(entry).unwrap(), f.image);
            assert_eq!(fs::read(&f.image).unwrap(), b"image");
            fs::remove_file(entry).unwrap();
        }
    }
}
