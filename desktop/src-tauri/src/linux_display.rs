use std::ffi::OsStr;

fn backend_preference(
    opt_in: Option<&OsStr>,
    wayland_display: Option<&OsStr>,
    display: Option<&OsStr>,
    gdk_backend: Option<&OsStr>,
) -> Option<&'static str> {
    if opt_in == Some(OsStr::new("1"))
        && wayland_display.is_some_and(|value| !value.is_empty())
        && display.is_some_and(|value| !value.is_empty())
        && gdk_backend.is_none()
    {
        Some("x11,wayland")
    } else {
        None
    }
}

pub fn configure() {
    use std::env::var_os;

    if let Some(order) = backend_preference(
        var_os("SPEECH_STUDIO_XWAYLAND").as_deref(),
        var_os("WAYLAND_DISPLAY").as_deref(),
        var_os("DISPLAY").as_deref(),
        var_os("GDK_BACKEND").as_deref(),
    ) {
        std::env::set_var("GDK_BACKEND", order);
        eprintln!("Speech Studio: запрошен порядок GDK_BACKEND={order}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_x11_then_wayland_only_once() {
        let enabled = Some(OsStr::new("1"));
        let wayland = Some(OsStr::new("wayland-0"));
        let x11 = Some(OsStr::new(":0"));
        let order = backend_preference(enabled, wayland, x11, None);
        assert_eq!(order, Some("x11,wayland"));
        assert_eq!(backend_preference(enabled, wayland, x11, order.map(OsStr::new)), None);
    }

    #[test]
    fn requires_exact_opt_in() {
        let wayland = Some(OsStr::new("wayland-0"));
        let x11 = Some(OsStr::new(":0"));
        for flag in [None, Some(""), Some("0"), Some("true"), Some(" 1"), Some("1 ")] {
            assert_eq!(backend_preference(flag.map(OsStr::new), wayland, x11, None), None);
        }
    }

    #[test]
    fn requires_both_nonempty_displays() {
        let enabled = Some(OsStr::new("1"));
        let absent = [None, Some(OsStr::new(""))];
        for missing in absent {
            assert_eq!(backend_preference(enabled, missing, Some(OsStr::new(":0")), None), None);
            assert_eq!(backend_preference(enabled, Some(OsStr::new("wayland-0")), missing, None), None);
            for other in absent {
                assert_eq!(backend_preference(enabled, missing, other, None), None);
            }
        }
    }

    #[test]
    fn preserves_manual_backend() {
        let enabled = Some(OsStr::new("1"));
        let wayland = Some(OsStr::new("wayland-0"));
        let x11 = Some(OsStr::new(":0"));
        for backend in ["wayland", "x11", "custom,wayland,x11", ""] {
            assert_eq!(backend_preference(enabled, wayland, x11, Some(OsStr::new(backend))), None);
        }
    }
}
