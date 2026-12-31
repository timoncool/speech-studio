use super::{acting_settings, Shell};
#[cfg(windows)]
use tauri::Manager;
use tauri::{State, WebviewWindow};

pub(super) const COMMANDS: [&str; 3] = ["ums_status", "ums_pick", "ums_open"];

#[derive(Debug, PartialEq, serde::Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub(super) enum Reply {
    Found,
    Missing,
    Starting,
    Cancelled,
    Unavailable,
}

async fn request(window: WebviewWindow, shell: &Shell, command: &'static str) -> Reply {
    if acting_settings::check_window(&window, shell).is_err() {
        return Reply::Unavailable;
    }
    let script = format!(r#"window.__SPEECH_UMS_CLAIM__("{command}")"#);
    if acting_settings::evaluate_claim(&window, shell, script).await.as_deref() != Ok("true") {
        return Reply::Unavailable;
    }
    #[cfg(not(windows))]
    return Reply::Unavailable;
    #[cfg(windows)]
    {
        let result = tauri::async_runtime::spawn_blocking(move || {
            let dir = window.path().app_local_data_dir().map_err(std::io::Error::other)?;
            native::run(command, &dir, &window)
        }).await;
        match result {
            Ok(Ok(reply)) => reply,
            error => {
                eprintln!("[ERROR] UMS: {error:?}");
                Reply::Unavailable
            }
        }
    }
}

#[tauri::command]
pub(super) async fn ums_status(window: WebviewWindow, shell: State<'_, Shell>) -> Result<Reply, ()> {
    Ok(request(window, &shell, COMMANDS[0]).await)
}

#[tauri::command]
pub(super) async fn ums_pick(window: WebviewWindow, shell: State<'_, Shell>) -> Result<Reply, ()> {
    Ok(request(window, &shell, COMMANDS[1]).await)
}

#[tauri::command]
pub(super) async fn ums_open(window: WebviewWindow, shell: State<'_, Shell>) -> Result<Reply, ()> {
    Ok(request(window, &shell, COMMANDS[2]).await)
}

#[cfg(any(windows, test))]
mod discovery {
    use super::Reply;
    use std::io;
    use std::path::{Path, PathBuf};

    pub const PRODUCT: &str = "YuE2 Studio";
    pub const EXE: &str = "YuE2-Studio.exe";

    pub fn matches(path: &Path, product: impl FnOnce(&Path) -> io::Result<bool>) -> io::Result<bool> {
        if !path.file_name().is_some_and(|name| name.eq_ignore_ascii_case(std::ffi::OsStr::new(EXE))) {
            return Ok(false);
        }
        product(path)
    }

    pub fn pick(
        selected: Option<PathBuf>,
        valid: impl Fn(&Path) -> io::Result<bool>,
        confirm: impl FnOnce(&Path) -> bool,
        save: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<Reply> {
        let Some(path) = selected else { return Ok(Reply::Cancelled) };
        if !matches(&path, &valid)? {
            return Ok(Reply::Unavailable);
        }
        if !confirm(&path) {
            return Ok(Reply::Cancelled);
        }
        if !matches(&path, valid)? {
            return Ok(Reply::Unavailable);
        }
        save(&path)?;
        Ok(Reply::Found)
    }

    pub fn discover(
        saved: Option<PathBuf>,
        installed: impl FnOnce() -> io::Result<Vec<PathBuf>>,
        valid: impl Fn(&Path) -> io::Result<bool>,
        open: bool,
        active: impl FnOnce() -> io::Result<bool>,
        launch: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<Reply> {
        let mut found = None;
        if let Some(path) = saved {
            if matches(&path, &valid)? {
                found = Some(path);
            }
        }
        if found.is_none() {
            for path in installed()? {
                if matches(&path, &valid)? {
                    found = Some(path);
                    break;
                }
            }
        }
        let Some(path) = found else { return Ok(Reply::Missing) };
        if !open {
            return Ok(Reply::Found);
        }
        if !active()? {
            if !matches(&path, valid)? {
                return Ok(Reply::Unavailable);
            }
            launch(&path)?;
        }
        Ok(Reply::Starting)
    }
}

#[cfg(windows)]
mod native {
    use super::{discovery::*, Reply};
    use std::ffi::{OsStr, OsString};
    use std::fs;
    use std::io::{self, Error, ErrorKind};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::fs::MetadataExt;
    use std::path::{Component, Path, PathBuf, Prefix};
    use std::sync::Mutex;

    const ID: &str = "com.timoncool.yue2-studio";
    const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
    static BUSY: Mutex<()> = Mutex::new(());

    fn wide(value: &OsStr) -> Vec<u16> {
        value.encode_wide().chain([0]).collect()
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn RegGetValueW(key: isize, sub: *const u16, name: *const u16, flags: u32,
            kind: *mut u32, data: *mut u16, bytes: *mut u32) -> i32;
    }

    fn registry(root: isize, view: u32, key: &str, value: &str) -> io::Result<Option<PathBuf>> {
        let mut buffer = vec![0u16; 32768];
        let mut bytes = (buffer.len() * 2) as u32;
        let code = unsafe {
            RegGetValueW(root, wide(key.as_ref()).as_ptr(), wide(value.as_ref()).as_ptr(),
                view | 2, std::ptr::null_mut(), buffer.as_mut_ptr(), &mut bytes)
        };
        match code {
            2 | 3 => Ok(None),
            0 => {
                let end = buffer.iter().position(|&c| c == 0).ok_or(ErrorKind::InvalidData)?;
                Ok(Some(OsString::from_wide(&buffer[..end]).into()))
            }
            _ => Err(Error::from_raw_os_error(code)),
        }
    }

    fn installed() -> io::Result<Vec<PathBuf>> {
        let mut paths = Vec::new();
        for root in [-2147483647isize, -2147483646] { // HKCU, HKLM
            for view in [0x00010000, 0x00020000] {
                for key in [PRODUCT, ID] {
                    for (sub, value) in [
                        (format!(r"Software\{key}"), ""),
                        (format!(r"{UNINSTALL}\{key}"), "InstallLocation"),
                    ] {
                        if let Some(dir) = registry(root, view, &sub, value)? {
                            paths.push(dir.join(EXE));
                        }
                    }
                }
                let app = format!(r"Software\Microsoft\Windows\CurrentVersion\App Paths\{EXE}");
                if let Some(path) = registry(root, view, &app, "")? {
                    paths.push(path);
                }
            }
        }
        for name in ["LOCALAPPDATA", "ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"] {
            if let Some(root) = std::env::var_os(name) {
                let root = PathBuf::from(root);
                paths.push(root.join(PRODUCT).join(EXE));
                if name == "LOCALAPPDATA" {
                    paths.push(root.join("Programs").join(PRODUCT).join(EXE));
                }
            }
        }
        Ok(paths)
    }

    #[link(name = "version")]
    extern "system" {
        fn GetFileVersionInfoSizeW(path: *const u16, handle: *mut u32) -> u32;
        fn GetFileVersionInfoW(path: *const u16, handle: u32, size: u32, data: *mut u8) -> i32;
        fn VerQueryValueW(data: *const u8, key: *const u16, value: *mut *const u16, len: *mut u32) -> i32;
    }

    fn version_value<'a>(data: &'a [u8], key: &str, binary: bool) -> io::Result<&'a [u16]> {
        let mut value = std::ptr::null();
        let mut len = 0;
        unsafe {
            if VerQueryValueW(data.as_ptr(), wide(key.as_ref()).as_ptr(), &mut value, &mut len) == 0 {
                return Ok(&[]);
            }
            let count = if binary { len / 2 } else { len } as usize;
            if !value.is_aligned() || (value as usize) < data.as_ptr() as usize ||
                (value as usize).saturating_add(count * 2) > data.as_ptr_range().end as usize {
                return Err(ErrorKind::InvalidData.into());
            }
            Ok(std::slice::from_raw_parts(value, count))
        }
    }

    fn valid(path: &Path) -> io::Result<bool> {
        let mut parts = path.components();
        let Some(Component::Prefix(prefix)) = parts.next() else { return Ok(false) };
        if !matches!(prefix.kind(), Prefix::Disk(_)) || parts.next() != Some(Component::RootDir) {
            return Ok(false);
        }
        let mut current = PathBuf::from(prefix.as_os_str());
        current.push(r"\");
        extern "system" {
            fn GetDriveTypeW(root: *const u16) -> u32;
        }
        if !matches!(unsafe { GetDriveTypeW(wide(current.as_os_str()).as_ptr()) }, 2 | 3) {
            return Ok(false);
        }
        for part in parts {
            let Component::Normal(name) = part else { return Ok(false) };
            if name.encode_wide().any(|c| c == 58 || c == 0) {
                return Ok(false);
            }
            current.push(name);
            match fs::symlink_metadata(&current) {
                Ok(meta) if meta.file_attributes() & 0x400 != 0 => return Ok(false),
                Ok(meta) if current == path && !meta.is_file() => return Ok(false),
                Ok(_) => {}
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
                Err(e) => return Err(e),
            }
        }
        let file = wide(path.as_os_str());
        let size = unsafe { GetFileVersionInfoSizeW(file.as_ptr(), std::ptr::null_mut()) };
        if size == 0 || size > 4 * 1024 * 1024 {
            return Ok(false);
        }
        let mut data = vec![0u8; size as usize];
        if unsafe { GetFileVersionInfoW(file.as_ptr(), 0, size, data.as_mut_ptr()) } == 0 {
            return Err(Error::last_os_error());
        }
        for pair in version_value(&data, r"\VarFileInfo\Translation", true)?.chunks_exact(2) {
            let key = format!(r"\StringFileInfo\{:04x}{:04x}\ProductName", pair[0], pair[1]);
            if version_value(&data, &key, false)? == wide(PRODUCT.as_ref()) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    #[repr(C)]
    struct ProcessEntry {
        size: u32,
        usage: u32,
        pid: u32,
        heap: usize,
        module: u32,
        threads: u32,
        parent: u32,
        priority: i32,
        flags: u32,
        name: [u16; 260],
    }

    fn active() -> io::Result<bool> {
        use std::os::windows::io::{FromRawHandle, OwnedHandle};
        extern "system" {
            fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> isize;
            fn Process32FirstW(snapshot: isize, entry: *mut ProcessEntry) -> i32;
            fn Process32NextW(snapshot: isize, entry: *mut ProcessEntry) -> i32;
        }
        unsafe {
            let handle = CreateToolhelp32Snapshot(2, 0);
            if handle == -1 {
                return Err(Error::last_os_error());
            }
            let _snapshot = OwnedHandle::from_raw_handle(handle as _);
            let mut entry: ProcessEntry = std::mem::zeroed();
            entry.size = std::mem::size_of::<ProcessEntry>() as u32;
            let mut more = Process32FirstW(handle, &mut entry);
            while more != 0 {
                let end = entry.name.iter().position(|&c| c == 0).ok_or(ErrorKind::InvalidData)?;
                if OsString::from_wide(&entry.name[..end]).eq_ignore_ascii_case(OsStr::new(EXE)) {
                    return Ok(true);
                }
                more = Process32NextW(handle, &mut entry);
            }
            let error = Error::last_os_error();
            if error.raw_os_error() == Some(18) { Ok(false) } else { Err(error) }
        }
    }

    pub fn run(command: &str, dir: &Path, window: &tauri::WebviewWindow) -> io::Result<Reply> {
        let _guard = BUSY.try_lock().map_err(|_| ErrorKind::WouldBlock)?;
        let choice = dir.join("ums.json");
        if command == "ums_pick" {
            let selected = rfd::FileDialog::new().set_parent(window).set_title(PRODUCT)
                .add_filter(PRODUCT, &["exe"]).pick_file();
            return pick(selected, valid, |path| {
                rfd::MessageDialog::new().set_parent(window).set_title(PRODUCT)
                    .set_description(format!("{}?", path.display()))
                    .set_buttons(rfd::MessageButtons::YesNo).show() == rfd::MessageDialogResult::Yes
            }, |path| {
                fs::create_dir_all(dir)?;
                fs::write(choice, serde_json::to_vec(path)?)
            });
        }
        let saved = match fs::read(choice) {
            Ok(data) => Some(serde_json::from_slice(&data)?),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        discover(saved, installed, valid, command == "ums_open", active, |path| {
            let mut child = std::process::Command::new(path);
            child.current_dir(path.parent().ok_or(ErrorKind::InvalidInput)?);
            speech_server::process_group::detach_from_group(&mut child).spawn()?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{discovery::*, *};
    use std::cell::Cell;
    use std::path::{Path, PathBuf};

    #[test]
    fn closed_install_and_moved_portable_are_checked_locally() {
        let old = PathBuf::from("Старая папка").join(EXE);
        let installed = PathBuf::from(PRODUCT).join(EXE);
        let check = |exists| discover(Some(old.clone()), || Ok(vec![installed.clone()]),
            |path| Ok(exists && path == installed), false, || panic!(), |_| panic!()).unwrap();
        assert_eq!(check(true), Reply::Found);
        assert_eq!(check(false), Reply::Missing);
        let moved = PathBuf::from("Новая папка").join(EXE);
        assert_eq!(pick(Some(moved.clone()), |_| Ok(true), |_| true, |path| {
            assert_eq!(path, moved);
            Ok(())
        }).unwrap(), Reply::Found);
        let status = discover(Some(moved), || panic!(), |_| Ok(true), false, || panic!(), |_| panic!()).unwrap();
        assert_eq!(serde_json::to_value(status).unwrap(), serde_json::json!({"state":"found"}));
    }

    #[test]
    fn cancellation_and_impostors_never_save() {
        let select = |path, valid| pick(path, |_| Ok(valid), |_| false, |_| panic!()).unwrap();
        assert_eq!(select(None, true), Reply::Cancelled);
        assert_eq!(select(Some(EXE.into()), true), Reply::Cancelled);
        assert_eq!(select(Some(EXE.into()), false), Reply::Unavailable);
        assert_eq!(select(Some("other.exe".into()), true), Reply::Unavailable);
        assert!(!matches(Path::new("YuE2-Studio.exe.cmd"), |_| panic!()).unwrap());
    }

    #[test]
    fn only_explicit_open_launches_once() {
        let started = Cell::new(false);
        for _ in 0..2 {
            let result = discover(None, || Ok(vec![EXE.into()]), |_| Ok(true), true,
                || Ok(started.get()), |_| {
                    assert!(!started.replace(true));
                    Ok(())
                }).unwrap();
            assert_eq!(result, Reply::Starting);
        }
        assert!(started.get());
    }

    #[test]
    fn rejects_other_windows_and_origins() {
        let address = |port| Ok(format!("http://127.0.0.1:{port}/").parse().unwrap());
        assert!(acting_settings::check_editor("widget", address(8797), 8797).is_err());
        assert!(acting_settings::check_editor("main", address(8798), 8797).is_err());
        assert!(acting_settings::check_editor("main", address(8797), 8797).is_ok());
    }
}
