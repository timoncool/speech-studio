//! Deployment targets, not Darwin kernel versions. An unknown product version
//! must not qualify a host for a binary with a known minimum.

pub const ORT_MINIMUM: &str = "macos-14";

fn version(text: &str) -> Option<(u32, u32)> {
    let mut numbers = text.trim().split('.').map(|s| {
        if s.bytes().all(|b| b.is_ascii_digit()) {
            s.parse::<u32>().ok()
        } else {
            None
        }
    });
    let major = numbers.next()??;
    let minor = numbers.next().unwrap_or(Some(0))?;
    numbers.next().unwrap_or(Some(0))?;
    numbers.next().is_none().then_some((major, minor))
}

fn targets(os: &str, product: Option<&str>) -> impl Iterator<Item = &'static str> {
    let actual = product.filter(|_| os == "macos").and_then(version);
    [
        ((13, 3), "macos-13.3"),
        ((14, 0), ORT_MINIMUM),
        ((15, 0), "macos-15"),
    ]
    .into_iter()
    .filter_map(move |(minimum, feature)| actual.is_some_and(|v| v >= minimum).then_some(feature))
}

pub fn features() -> impl Iterator<Item = &'static str> {
    #[cfg(target_os = "macos")]
    let product = {
        static PRODUCT: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
        PRODUCT
            .get_or_init(|| sysinfo::System::os_version().ok())
            .as_deref()
    };
    #[cfg(not(target_os = "macos"))]
    let product = None;
    targets(std::env::consts::OS, product)
}

/// Both the legacy downloader and the loader use Microsoft's 1.31.1 build.
pub fn managed_ort_supported() -> bool {
    !cfg!(target_os = "macos") || features().any(|target| target == ORT_MINIMUM)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_deployment_targets_are_numeric_and_cumulative() {
        let features = |text| targets("macos", Some(text)).collect::<Vec<_>>();
        for text in [
            "",
            "13.0",
            "13.2.9",
            "14.",
            "14.1.beta",
            "+15",
            "15.0.0.0",
            "unknown",
        ] {
            assert!(features(text).is_empty(), "{text}");
        }
        assert_eq!(features("13.3"), ["macos-13.3"]);
        assert_eq!(features("13.10.1"), ["macos-13.3"]);
        assert_eq!(features("14"), ["macos-13.3", "macos-14"]);
        assert_eq!(features("14.9.1"), ["macos-13.3", "macos-14"]);
        for text in ["15.0", "26.1.0"] {
            assert_eq!(features(text), ["macos-13.3", "macos-14", "macos-15"]);
        }
        assert!(targets("macos", None).next().is_none());
        for os in ["linux", "windows"] {
            assert!(targets(os, Some("15.1")).next().is_none());
        }
    }
}
