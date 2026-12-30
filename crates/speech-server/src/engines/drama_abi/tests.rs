use super::*;
use std::cell::{Cell, RefCell};

type Log = RefCell<Vec<&'static str>>;

pub(in crate::engines) struct Handle<'a> {
    log: &'a Log,
    code: i32,
    mode: Option<bool>,
}

unsafe extern "C" fn set_compat(raw: *mut Handle<'_>, enabled: i32) -> i32 {
    let Some(handle) = (unsafe { raw.as_mut() }) else { return -1 };
    handle.log.borrow_mut().push(match enabled {
        0 => "set:0",
        1 => "set:1",
        _ => return -1,
    });
    handle.mode = Some(enabled != 0);
    handle.code
}

impl Handle<'_> {
    pub(in crate::engines) fn speak(&self) -> Option<bool> {
        self.log.borrow_mut().push("speak");
        self.mode
    }
}

impl Drop for Handle<'_> {
    fn drop(&mut self) {
        self.log.borrow_mut().push("free");
    }
}

fn supported() -> Capabilities {
    Capabilities { confirmed: true, ru_ipa: true, zh_pinyin: false }
}

pub(in crate::engines) fn mock(
    log: &Log, mode: Mode, exported: bool, code: i32, check: impl Fn() -> Result<(), String>,
) -> Result<Handle<'_>, String> {
    open(mode, &supported(), 4096, check, |_| panic!("unexpected retry"), |ipa| {
        if ipa.is_some() {
            log.borrow_mut().push("probe");
            if !exported {
                return Err(DramaError::Load("drama_set_ru_ipa_compat: private/path".into()));
            }
        }
        log.borrow_mut().push("load");
        let mut handle = Handle { log, code, mode: None };
        if let Some(enabled) = ipa {
            let result = unsafe { set_compat(&mut handle, i32::from(enabled)) };
            if result != 0 {
                return Err(DramaError::Engine(format!("drama_set_ru_ipa_compat ({result}): private/path")));
            }
        }
        let actual = handle.mode;
        Ok((handle, actual))
    })
}

#[test]
fn legacy_and_per_handle_modes() {
    for (ipa, expected) in [
        (None, vec!["load", "speak", "free"]),
        (Some(false), vec!["probe", "load", "set:0", "speak", "free"]),
        (Some(true), vec!["probe", "load", "set:1", "speak", "free"]),
    ] {
        let log = Log::default();
        let mode = Mode { ru_ipa_compat: ipa, zh_pinyin: false };
        let handle = mock(&log, mode, ipa.is_some(), 0, || Ok(())).unwrap();
        assert_eq!(handle.speak(), ipa);
        drop(handle);
        assert_eq!(log.into_inner(), expected);
    }
}

#[test]
fn missing_export_and_rejected_setter_are_terminal() {
    let mode = Mode { ru_ipa_compat: Some(false), zh_pinyin: false };
    let log = Log::default();
    assert_eq!(mock(&log, mode, false, 0, || Ok(())).err().unwrap(), NO_SYMBOL);
    assert_eq!(log.take(), ["probe"]);
    assert_eq!(mock(&log, mode, true, 2, || Ok(())).err().unwrap(), SET_FAILED);
    assert_eq!(log.take(), ["probe", "load", "set:0", "free"]);
}

#[test]
fn cancellation_before_and_after_dub() {
    let mode = Mode { ru_ipa_compat: Some(true), zh_pinyin: false };
    for boundary in [0, 1] {
        let log = Log::default();
        let calls = Cell::new(0);
        let result = mock(&log, mode, true, 0, || {
            let index = calls.get();
            calls.set(index + 1);
            if index == boundary { Err(crate::jobs::CANCELLED.into()) } else { Ok(()) }
        });
        assert_eq!(result.err().unwrap(), crate::jobs::CANCELLED);
        if boundary == 0 {
            assert!(log.take().is_empty());
        } else {
            assert_eq!(log.take(), ["probe", "load", "set:1", "free"]);
        }
    }
}

#[test]
fn unsupported_platform_and_independent_capabilities_stop_before_probe() {
    let ru = Mode { ru_ipa_compat: Some(false), zh_pinyin: false };
    let zh = Mode { ru_ipa_compat: None, zh_pinyin: true };
    for (mode, caps, reason) in [
        (ru, Capabilities::default(), UNVERIFIED),
        (ru, Capabilities { confirmed: false, ..supported() }, UNVERIFIED),
        (ru, Capabilities { ru_ipa: false, ..supported() }, UNSUPPORTED),
        (zh, supported(), UNSUPPORTED),
    ] {
        let result = open::<()>(mode, &caps, 0, || Ok(()), |_| panic!(), |_| panic!("probe"));
        assert_eq!(result.unwrap_err(), reason);
    }
}

#[test]
fn plain_pin_does_not_confer_either_phoneme_permission() {
    let plain = Mode::default();
    let ru = Mode { ru_ipa_compat: Some(false), ..plain };
    let zh = Mode { zh_pinyin: true, ..plain };
    let caps = Capabilities { confirmed: true, ..Capabilities::default() };
    for capabilities in [Capabilities::default(), caps] {
        admit(plain, &capabilities).unwrap();
        for mode in [ru, zh] {
            let reason = if capabilities.confirmed { UNSUPPORTED } else { UNVERIFIED };
            assert_eq!(admit(mode, &capabilities).unwrap_err(), reason);
        }
    }
    let mandarin = Capabilities { zh_pinyin: true, ..caps };
    admit(zh, &mandarin).unwrap();
    assert_eq!(admit(ru, &mandarin).unwrap_err(), UNSUPPORTED);
}

#[test]
fn wrong_mode_is_dropped_before_publication() {
    let log = Log::default();
    let mode = Mode { ru_ipa_compat: Some(false), zh_pinyin: false };
    let result = open(mode, &supported(), 0, || Ok(()), |_| panic!(), |_| {
        let handle = Handle { log: &log, code: 0, mode: None };
        Ok((handle, None))
    });
    assert_eq!(result.err().unwrap(), SET_FAILED);
    assert_eq!(log.take(), ["free"]);
}

#[test]
fn unverified_or_unsupported_platform_refuses_special_load_without_library() {
    let dir = tempfile::tempdir().unwrap();
    let mode = Mode { ru_ipa_compat: Some(true), zh_pinyin: false };
    assert_eq!(load(dir.path(), 2048, 0, mode).err().unwrap(), UNVERIFIED);
}

#[test]
fn only_plain_library_load_retries() {
    for ipa in [None, Some(true)] {
        let waits = RefCell::new(Vec::new());
        let mut attempts = 0;
        let mode = Mode { ru_ipa_compat: ipa, zh_pinyin: false };
        let result = open(mode, &supported(), 0, || Ok(()), |delay| waits.borrow_mut().push(delay.as_millis()), |_| {
            attempts += 1;
            if attempts < 3 {
                Err(DramaError::Load("private/path: LoadLibraryExW failed".into()))
            } else {
                Ok(((), None))
            }
        });
        if ipa.is_none() {
            result.unwrap();
            assert_eq!(waits.into_inner(), [250, 500]);
        } else {
            assert!(!result.unwrap_err().contains("private/path"));
            assert_eq!(attempts, 1);
            assert!(waits.into_inner().is_empty());
        }
    }
}
