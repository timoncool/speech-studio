use super::*;

pub const FISH_AUDIO_FILE: FileSpec = FileSpec {
    url: "https://huggingface.co/audio-cpp/audio.cpp-gguf/resolve/6f45df32f8fb283e4cfce3d3e1cb7688986fcbe6/Fish-Audio-S2-Pro-GGUF/fish-audio-s2-pro-q8_0.gguf",
    dest_rel: "models/fish-audio/fish-audio-s2-pro-q8_0.gguf",
    size: 6317915552,
    sha256: "4f051347079cfb61f9ef2996f67057229e486fefce31374721b5690940dfc34a",
    extract: Extract::None,
};

pub const VOXCPM2_FILE: FileSpec = FileSpec {
    url: "https://huggingface.co/audio-cpp/audio.cpp-gguf/resolve/445cb2157d72040b54cff1809424bd072fa9707b/VoxCPM2-GGUF/voxcpm2-q8_0.gguf",
    dest_rel: "models/voxcpm2/voxcpm2-q8_0.gguf",
    size: 2955007488,
    sha256: "8df1faf274e1bdeedef1fd9ddd6aba6632536f66f2e080991d2352af35ceef72",
    extract: Extract::None,
};

pub(super) fn components() -> [Component; 2] {
    [
        Component {
            id: "fish-audio",
            name: "Fish Audio S2 Pro (GGUF Q8_0)".into(),
            purpose: t!("setup-comp-fish-audio-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: FISH_AUDIO_FILE.size,
            files: &[FISH_AUDIO_FILE],
            markers: &[Marker { rel: FISH_AUDIO_FILE.dest_rel, expect: FISH_AUDIO_FILE.size }],
            external_url: None,
        },
        Component {
            id: "voxcpm2",
            name: "VoxCPM2 (Q8_0, 48 kHz)".into(),
            purpose: t!("setup-comp-voxcpm-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: VOXCPM2_FILE.size,
            files: &[VOXCPM2_FILE],
            markers: &[Marker { rel: VOXCPM2_FILE.dest_rel, expect: VOXCPM2_FILE.size }],
            external_url: None,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optional_pins_are_unique_and_do_not_select_an_engine() {
        let all = manifest();
        for (id, dest, size, hash, url) in [
            ("fish-audio", "models/fish-audio/fish-audio-s2-pro-q8_0.gguf", 6317915552,
                "4f051347079cfb61f9ef2996f67057229e486fefce31374721b5690940dfc34a",
                "https://huggingface.co/audio-cpp/audio.cpp-gguf/resolve/6f45df32f8fb283e4cfce3d3e1cb7688986fcbe6/Fish-Audio-S2-Pro-GGUF/fish-audio-s2-pro-q8_0.gguf"),
            ("voxcpm2", "models/voxcpm2/voxcpm2-q8_0.gguf", 2955007488,
                "8df1faf274e1bdeedef1fd9ddd6aba6632536f66f2e080991d2352af35ceef72",
                "https://huggingface.co/audio-cpp/audio.cpp-gguf/resolve/445cb2157d72040b54cff1809424bd072fa9707b/VoxCPM2-GGUF/voxcpm2-q8_0.gguf"),
        ] {
            let matches: Vec<_> = all.iter().filter(|c| c.id == id).collect();
            if platform::server_parts(build::build()).files.is_empty() {
                assert!(matches.is_empty());
                continue;
            }
            assert_eq!(matches.len(), 1);
            let c = matches[0];
            assert_eq!(c.requirement, Requirement::Optional);
            assert_eq!(c.delivery, Delivery::Download);
            assert!(c.external_url.is_none());
            assert_eq!(c.size, size);
            assert_eq!(c.markers.len(), 1);
            assert_eq!((c.markers[0].rel, c.markers[0].expect), (dest, size));
            let check = |files: &[FileSpec]| {
                assert_eq!(files.len(), 1);
                let f = &files[0];
                assert_eq!((f.dest_rel, f.size, f.sha256, f.url, f.extract), (dest, size, hash, url, Extract::None));
            };
            check(c.files);
            assert_eq!(all.iter().flat_map(|c| c.files).filter(|f| f.dest_rel == dest || f.url == url).count(), 1);
            assert!(component_selection(id).is_empty());
            #[cfg(windows)]
            {
                let downloads = windows_downloads();
                let mut entries = downloads.iter().filter(|d| d.id == id);
                let entry = entries.next().unwrap();
                assert!(entries.next().is_none());
                assert_eq!(entry.requirement, Requirement::Optional);
                check(entry.files);
            }
        }
    }

    #[test]
    fn missing_and_short_profile_weights_never_count_as_installed() {
        let temp = tempfile::tempdir().unwrap();
        let models = temp.path().join("profile");
        let roots = installed::storage::Roots::new(&temp.path().join("data"), &models);
        for c in components() {
            let f = &c.files[0];
            let path = models.join(f.dest_rel.strip_prefix("models/").unwrap());
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            for short in [false, true] {
                if short {
                    std::fs::write(&path, b"GGUF").unwrap();
                }
                let status = installed::status_in(&roots, &c, None);
                assert!(!status.installed);
                assert_eq!(status.missing, [f.dest_rel]);
                assert_eq!(status.bytes_on_disk, 0);
            }
        }
    }
}
