//! Admission only. No native calls until include/tinyasr.h at
//! dkaraush/tinyasr@39021c5372df3d311c9968583c60331e03ab097b is verified.

use libloading::Library;

// No constructible ABI witness, even in tests.
pub(crate) enum Api10 {}
static HEADER: Option<Api10> = None;

pub(crate) struct Runtime {
    _api: &'static Api10,
    _library: Library,
}

/// Path resolution and loading must both stay inside the deferred operation.
pub(crate) fn open_cpu(
    expected_generation: &str,
    installed_generation: Option<&str>,
    load: impl FnOnce(&Api10) -> Result<Library, &'static str>,
) -> (Option<Runtime>, Option<&'static str>) {
    if installed_generation.is_some_and(|generation| generation != expected_generation) {
        return (None, Some("generation_changed"));
    }
    let Some(api) = HEADER.as_ref() else {
        return (None, Some("tinyasr_header_unverified"));
    };
    if installed_generation.is_none() || expected_generation.is_empty() {
        return (None, Some("artifact_missing"));
    }
    match load(api) {
        Ok(library) => (Some(Runtime { _api: api, _library: library }), None),
        Err(reason) => (None, Some(reason)),
    }
}

#[cfg(test)]
mod tests;
