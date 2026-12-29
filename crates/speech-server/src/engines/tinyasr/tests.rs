use super::*;

#[test]
fn missing_header_returns_null_even_on_repeated_matching_requests() {
    for installed in [None, Some("cpu-a"), Some("cpu-a")] {
        let (runtime, reason) = open_cpu("cpu-a", installed, |_| panic!("attempted DLL load"));
        assert!(runtime.is_none());
        assert_eq!(reason, Some("tinyasr_header_unverified"));
    }
}

#[test]
fn unverified_path_is_never_resolved_or_loaded() {
    let mut attempts = Vec::new();
    let (runtime, reason) = open_cpu("", None, |_| {
        attempts.push(std::path::Path::new("untrusted/tinyasr.dll"));
        Err("unexpected_load")
    });
    assert!(attempts.is_empty());
    assert!(runtime.is_none());
    assert_eq!(reason, Some("tinyasr_header_unverified"));
}

#[test]
fn replaced_pack_is_rejected_before_loading() {
    let (runtime, reason) = open_cpu("cpu-a", Some("cpu-b"), |_| panic!("loaded a different pack"));
    assert!(runtime.is_none());
    assert_eq!(reason, Some("generation_changed"));
}
