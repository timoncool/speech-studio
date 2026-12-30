//! Pinned recognition and analysis weights shared by audio.cpp clients and installers.

use std::path::{Path, PathBuf};

pub use crate::language::LANGUAGE_ID_MIN_SAMPLES as LANGID_MIN_SAMPLES;

#[derive(Debug)]
pub struct Download {
    pub url: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

#[derive(Debug)]
pub struct Model {
    pub id: &'static str,
    pub name: &'static str,
    pub dir: &'static str,
    pub component: &'static str,
    pub file: &'static str,
    pub download: Download,
    pub languages: &'static [&'static str],
}

pub const MODELS: &[Model] = &[
    Model {
        id: "parakeet-v3",
        name: "Parakeet TDT v3",
        dir: "asr-gguf-parakeet-v3",
        component: "parakeet",
        file: "parakeet-tdt-0.6b-v3-Q8_0.gguf",
        download: Download {
            url: "https://huggingface.co/handy-computer/parakeet-tdt-0.6b-v3-gguf/resolve/d8d8c32cb2017c57e5307767343e97870f8a7f53/parakeet-tdt-0.6b-v3-Q8_0.gguf",
            size: 739_508_576,
            sha256: "5859f77944efcd8eafa23a6350731960b2b55b2203df51f319665c807d802cc7",
        },
        languages: &["bg", "hr", "cs", "da", "nl", "en", "et", "fi", "fr", "de", "el", "hu", "it", "lv", "lt", "mt", "pl", "pt", "ro", "ru", "sk", "sl", "es", "sv", "uk"],
    },
    Model {
        id: "parakeet-ultra",
        name: "Parakeet Ultra",
        dir: "asr-gguf-parakeet-ultra",
        component: "parakeet-ultra",
        file: "parakeet-ultra-Q8_0.gguf",
        download: Download {
            url: "https://huggingface.co/handy-computer/parakeet-ultra-gguf/resolve/a1539be1b849ea7463b88343e5277b373d0c4ea9/parakeet-ultra-Q8_0.gguf",
            size: 740_363_168,
            sha256: "007a59761e9258779f189df396b50d12b83bb5b79e66df4b955c230d2f2a0a59",
        },
        languages: &["en", "de", "fr", "es", "it", "pt", "ru", "uk", "hr", "sl", "lv", "lt", "et", "fi", "sv", "da", "nl", "pl", "cs", "sk", "hu", "ro", "bg", "el", "mt"],
    },
    Model {
        id: "nemotron",
        name: "Nemotron 3.5",
        dir: "asr-gguf-nemotron",
        component: "asr-gguf-nemotron",
        file: "nemotron-3.5-asr-streaming-0.6b-Q8_0.gguf",
        download: Download {
            url: "https://huggingface.co/handy-computer/nemotron-3.5-asr-streaming-0.6b-gguf/resolve/53ce288f69326b415aeef030cfcb02a08a8096dd/nemotron-3.5-asr-streaming-0.6b-Q8_0.gguf",
            size: 751_094_240,
            sha256: "b94545b313b3223fda7b2857a52681da813935c2127643d1e9ff0c23d988089c",
        },
        languages: &["en", "es", "fr", "it", "pt", "nl", "de", "tr", "ru", "ar", "hi", "ja", "ko", "vi", "uk", "pl", "sv", "cs", "nb", "da", "bg", "fi", "hr", "sk", "zh", "hu", "ro", "et"],
    },
    Model {
        id: "gigaam-v4",
        name: "GigaAM v4",
        dir: "asr-gguf-gigaam-v4",
        component: "asr-gguf-gigaam-v4",
        file: "gigaam-v4-e2e-rnnt-Q6_K.gguf",
        download: Download {
            url: "https://huggingface.co/handy-computer/gigaam-v4-e2e-rnnt-gguf/resolve/442d9ac7b0e71f6db48ad8021600a51bf48509c8/gigaam-v4-e2e-rnnt-Q6_K.gguf",
            size: 198_385_536,
            sha256: "2a026b8f602b657009440404c58babff079ca459d947f2af9b481e6e0cb2a38b",
        },
        languages: &["ru", "en"],
    },
    Model {
        id: "gigaam-multilingual",
        name: "GigaAM Multilingual v2",
        dir: "asr-gguf-gigaam-multilingual",
        component: "asr-gguf-gigaam-multilingual",
        file: "gigaam-multilingual-v2-e2e-rnnt-Q4_K_M.gguf",
        download: Download {
            url: "https://huggingface.co/handy-computer/gigaam-multilingual-v2-e2e-rnnt-gguf/resolve/900498822f139362454a97a487a9e9778ca57b01/gigaam-multilingual-v2-e2e-rnnt-Q4_K_M.gguf",
            size: 465_101_952,
            sha256: "787de12c943d14c947376447260da75272e92a1ff3eb981203b3985fb82379b6",
        },
        languages: &["ru", "en", "de", "fr", "es", "it", "pt", "nl", "pl", "ro", "be", "kk", "ky", "uz", "tg", "tk", "az", "ka", "hy", "ba", "tt"],
    },
];

pub fn model(id: &str) -> Option<&'static Model> {
    MODELS.iter().find(|m| m.id == id)
}

/// Saved Parakeet variants include names from the ONNX packages.
pub fn chosen(engine: &str, variant: Option<&str>) -> Option<&'static Model> {
    match engine {
        "nemotron" => model("nemotron"),
        "gigaam" => match variant {
            Some("multilingual") => model("gigaam-multilingual"),
            _ => model("gigaam-v4"),
        },
        "" | "parakeet" => match variant {
            Some("ultra") | Some("ultra-int8") => model("parakeet-ultra"),
            _ => model("parakeet-v3"),
        },
        _ => None,
    }
}

pub fn knows(m: &Model, lang: &str) -> bool {
    lang.is_empty() || lang == "auto" || m.languages.is_empty() || m.languages.contains(&lang)
}

pub fn model_path(models_root: &Path, m: &Model) -> PathBuf {
    models_root.join(m.dir).join(m.file)
}

#[derive(Debug)]
pub struct Helper {
    pub id: &'static str,
    pub dir: &'static str,
    pub file: &'static str,
    pub download: Download,
}

pub const VAD: Helper = Helper {
    id: "silero-vad",
    dir: "silero-vad",
    file: "silero-vad-v6.2-F32.gguf",
    download: Download {
        url: "https://huggingface.co/handy-computer/silero-vad-v6.2-gguf/resolve/a9b2d61c20ae4ddf3644edb34969e8185a485448/silero-vad-v6.2-F32.gguf",
        size: 1_241_056,
        sha256: "0d871a800c420fdd5d1b17a3aea4296d1c39608f0ff4a9295eb76457eb1c88e6",
    },
};

pub const LANGID: Helper = Helper {
    id: "langid",
    dir: "langid-voxlingua107",
    file: "lang-id-voxlingua107-ecapa-Q8_0.gguf",
    download: Download {
        url: "https://huggingface.co/handy-computer/lang-id-voxlingua107-ecapa-gguf/resolve/e59f0f3847e77723b7d58447ef9456fa0c7e9436/lang-id-voxlingua107-ecapa-Q8_0.gguf",
        size: 26_693_632,
        sha256: "063e6cb0af3d53085fc7d68356dfde5ecee2ffa7bc79855f7e4ff930081bfe3a",
    },
};

pub fn helper_path(models_root: &Path, h: &Helper) -> PathBuf {
    models_root.join(h.dir).join(h.file)
}

/// Languages ranked within the allowed set, and its share of total probability.
#[derive(Debug, Clone)]
pub struct LangGuess {
    pub ranked: Vec<(String, f32)>,
    pub allowed_mass: f32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn eng_remove_preserves_weight_paths_and_download_pins() {
        let expected = [
            ("parakeet-v3", "asr-gguf-parakeet-v3/parakeet-tdt-0.6b-v3-Q8_0.gguf",
                "parakeet-tdt-0.6b-v3-gguf", "d8d8c32cb2017c57e5307767343e97870f8a7f53",
                739_508_576, "5859f77944efcd8eafa23a6350731960b2b55b2203df51f319665c807d802cc7"),
            ("parakeet-ultra", "asr-gguf-parakeet-ultra/parakeet-ultra-Q8_0.gguf",
                "parakeet-ultra-gguf", "a1539be1b849ea7463b88343e5277b373d0c4ea9",
                740_363_168, "007a59761e9258779f189df396b50d12b83bb5b79e66df4b955c230d2f2a0a59"),
            ("nemotron", "asr-gguf-nemotron/nemotron-3.5-asr-streaming-0.6b-Q8_0.gguf",
                "nemotron-3.5-asr-streaming-0.6b-gguf", "53ce288f69326b415aeef030cfcb02a08a8096dd",
                751_094_240, "b94545b313b3223fda7b2857a52681da813935c2127643d1e9ff0c23d988089c"),
            ("gigaam-v4", "asr-gguf-gigaam-v4/gigaam-v4-e2e-rnnt-Q6_K.gguf",
                "gigaam-v4-e2e-rnnt-gguf", "442d9ac7b0e71f6db48ad8021600a51bf48509c8",
                198_385_536, "2a026b8f602b657009440404c58babff079ca459d947f2af9b481e6e0cb2a38b"),
            ("gigaam-multilingual", "asr-gguf-gigaam-multilingual/gigaam-multilingual-v2-e2e-rnnt-Q4_K_M.gguf",
                "gigaam-multilingual-v2-e2e-rnnt-gguf", "900498822f139362454a97a487a9e9778ca57b01",
                465_101_952, "787de12c943d14c947376447260da75272e92a1ff3eb981203b3985fb82379b6"),
            ("silero-vad", "silero-vad/silero-vad-v6.2-F32.gguf",
                "silero-vad-v6.2-gguf", "a9b2d61c20ae4ddf3644edb34969e8185a485448",
                1_241_056, "0d871a800c420fdd5d1b17a3aea4296d1c39608f0ff4a9295eb76457eb1c88e6"),
            ("langid", "langid-voxlingua107/lang-id-voxlingua107-ecapa-Q8_0.gguf",
                "lang-id-voxlingua107-ecapa-gguf", "e59f0f3847e77723b7d58447ef9456fa0c7e9436",
                26_693_632, "063e6cb0af3d53085fc7d68356dfde5ecee2ffa7bc79855f7e4ff930081bfe3a"),
        ];
        let root = Path::new("models");
        let models = MODELS.iter().map(|m| (m.id, m.dir, model_path(root, m), &m.download));
        let helpers = [&VAD, &LANGID].into_iter().map(|h| (h.id, h.dir, helper_path(root, h), &h.download));
        let mut ids = HashSet::new();
        let mut dirs = HashSet::new();
        assert_eq!(MODELS.len(), 5);
        for ((id, dir, path, pin), (key, relative, repo, revision, size, sha)) in models.chain(helpers).zip(expected) {
            assert!(ids.insert(id) && dirs.insert(dir), "{id}");
            assert_eq!(id, key);
            assert_eq!(path, root.join(relative));
            let file = path.file_name().unwrap().to_str().unwrap();
            assert_eq!(pin.url, format!("https://huggingface.co/handy-computer/{repo}/resolve/{revision}/{file}"));
            assert_eq!((pin.size, pin.sha256), (size, sha), "{id}");
        }
        assert_eq!(ids.len(), 7);
        assert_eq!(LANGID_MIN_SAMPLES, 8_000);
    }

    #[test]
    fn eng_remove_preserves_components_and_languages() {
        let mut components = HashSet::new();
        for (id, component, languages) in [
            ("parakeet-v3", "parakeet", "bg hr cs da nl en et fi fr de el hu it lv lt mt pl pt ro ru sk sl es sv uk"),
            ("parakeet-ultra", "parakeet-ultra", "en de fr es it pt ru uk hr sl lv lt et fi sv da nl pl cs sk hu ro bg el mt"),
            ("nemotron", "asr-gguf-nemotron", "en es fr it pt nl de tr ru ar hi ja ko vi uk pl sv cs nb da bg fi hr sk zh hu ro et"),
            ("gigaam-v4", "asr-gguf-gigaam-v4", "ru en"),
            ("gigaam-multilingual", "asr-gguf-gigaam-multilingual", "ru en de fr es it pt nl pl ro be kk ky uz tg tk az ka hy ba tt"),
        ] {
            let m = model(id).unwrap();
            assert!(components.insert(m.component));
            assert_eq!(m.component, component);
            assert_eq!(m.languages.join(" "), languages);
            assert!(knows(m, "") && knows(m, "auto") && knows(m, "ru"));
            assert_eq!(knows(m, "ja"), id == "nemotron");
            assert_eq!(knows(m, "ky"), id == "gigaam-multilingual");
        }
        assert!(model("unknown").is_none());
    }

    #[test]
    fn eng_remove_preserves_saved_selections() {
        for engine in ["", "parakeet"] {
            for variant in [None, Some("int8"), Some("fp32")] {
                assert_eq!(chosen(engine, variant).unwrap().id, "parakeet-v3");
            }
            for variant in ["ultra", "ultra-int8"] {
                assert_eq!(chosen(engine, Some(variant)).unwrap().id, "parakeet-ultra");
            }
        }
        assert_eq!(chosen("nemotron", None).unwrap().id, "nemotron");
        assert_eq!(chosen("gigaam", None).unwrap().id, "gigaam-v4");
        assert_eq!(chosen("gigaam", Some("v4")).unwrap().id, "gigaam-v4");
        assert_eq!(chosen("gigaam", Some("multilingual")).unwrap().id, "gigaam-multilingual");
        assert!(chosen("whisper", None).is_none());
        assert!(chosen("cloud", None).is_none());
    }
}
