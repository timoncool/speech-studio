/// The host program's transform of the built-in manifest (the signed remote catalogue's overrides),
/// applied once here so every internal caller — fetch_components, check_space, windows_downloads —
/// sees the same pins without a copy of the loader.
static MANIFEST_TRANSFORM: RwLock<Option<fn(Vec<Component>) -> Vec<Component>>> = RwLock::new(None);

pub fn set_manifest_transform(f: fn(Vec<Component>) -> Vec<Component>) {
    *MANIFEST_TRANSFORM.write().expect("manifest transform lock") = Some(f);
}

/// Keep this pin outside the general catalogue: only the IPA consent flow may install it.
pub fn ipa_stress_ru_plan(data: &std::path::Path, models: &std::path::Path, mut all: Vec<Component>) -> Result<TransferPlan, DlError> {
    const ID: &str = "ipa-stress-ru";
    const PIN: FileSpec = FileSpec {
        url: "https://raw.githubusercontent.com/alexeydott/uccharan/115092916e32e6c039ed80592dc710311d0654f0/data/packs/stress-ru.ucd",
        dest_rel: "models/uccharan/stress-ru.ucd",
        size: 5_523_390,
        sha256: "20eb24d983ce75ffe6bef09a872d777ae74a4f3ec5987ae241e750e512530daa",
        extract: Extract::None,
    };
    if all.iter().any(|c| c.id == ID || c.files.iter().any(|f| f.dest_rel.eq_ignore_ascii_case(PIN.dest_rel))) {
        return Err(DlError::new("requirement_changed", "dictionary_pin_changed"));
    }
    all.push(Component {
        id: ID,
        name: "Uccharan stress-ru 1.2.2".into(),
        purpose: "Wiktionary contributors via kaikki.org · CC BY-SA 4.0".into(),
        requirement: Requirement::Optional,
        delivery: Delivery::Download,
        size: PIN.size,
        files: &[PIN],
        markers: &[Marker { rel: PIN.dest_rel, expect: PIN.size }],
        external_url: None,
    });
    TransferPlan::addressed(data, models, all, &[(ID, PIN.dest_rel)])
}

/// Полный список компонентов. Порядок = порядок показа в панели «Первый запуск».
pub fn manifest() -> Vec<Component> {
    let mut all = vec![
        // ── МОДЕЛИ ──────────────────────────────────────────────────────────
        Component {
            id: "higgs",
            name: "Higgs Audio v3 (Q8_0)".into(),
            purpose: t!("setup-comp-higgs-purpose"),
            requirement: Requirement::Required,
            delivery: Delivery::Download,
            size: 5_530_678_590,
            files: &[
                FileSpec { url: "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q8_0/q8_0.gguf", dest_rel: "models/higgs-q8_0/q8_0.gguf", size: 5_519_235_296, sha256: "b857344af06b1b2497f4f8c1d0f0c134d0eeaf9c089c0d28ae6e58084d90f901", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q8_0/config.json", dest_rel: "models/higgs-q8_0/config.json", size: 2_755, sha256: "2ead4442c079ee35c2123a5b197e126e18eccfc0bdb65d31c94767e75d7864d4", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q8_0/chat_template.jinja", dest_rel: "models/higgs-q8_0/chat_template.jinja", size: 2_427, sha256: "44d5f08f3f72b837eaad09f13a54c1f9f4eb58d75240334548b7fd52a5437fa5", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q8_0/tokenizer.json", dest_rel: "models/higgs-q8_0/tokenizer.json", size: 11_433_924, sha256: "eb883de2de5adc5113f1f02b54830a0ea7cd6ef191cde65c41aceb3737d4d1c1", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q8_0/tokenizer_config.json", dest_rel: "models/higgs-q8_0/tokenizer_config.json", size: 1_937, sha256: "b4d632e1239569fb1829bf0bfa3c674fa54f22c42e9cb2669d77c438d4b4e02c", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q8_0/higgs_audio_v2_tokenizer_config.json", dest_rel: "models/higgs-q8_0/higgs_audio_v2_tokenizer_config.json", size: 2_251, sha256: "1f96f10516c2bb59d5a127e04e659a331a50fb1684217b1492fabd1dc94def26", extract: Extract::None },
            ],
            markers: &[
                Marker { rel: "models/higgs-q8_0/q8_0.gguf", expect: 5_519_235_296 },
                Marker { rel: "models/higgs-q8_0/config.json", expect: 2_755 },
                Marker { rel: "models/higgs-q8_0/tokenizer.json", expect: 11_433_924 },
            ],
            external_url: None,
        },
        Component {
            id: "mat-tts-v3",
            name: "Mat-TTS v3 RU INT8".into(),
            purpose: "Russian speech synthesis".into(),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: 481_522_800,
            files: &[
                FileSpec { url: "https://huggingface.co/matreek/mat-tts-v3/resolve/221edba97e34718eef57f7ed257f6c8002f7acfe/config.json", dest_rel: "models/mat-tts-v3/config.json", size: 10_500, sha256: "44b1c4a8a612aa8a4233b3bbf142b34cdedfb294ce44d1dd22a9b7d5d6172aca", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/matreek/mat-tts-v3/resolve/221edba97e34718eef57f7ed257f6c8002f7acfe/weights/int8.safetensors", dest_rel: "models/mat-tts-v3/weights/int8.safetensors", size: 426_677_500, sha256: "34a2cb3eb66f345e1b4fc69b32ba193c9c06c156d49bae66ef1cbadfbde70fda", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/matreek/mat-tts-v3/resolve/221edba97e34718eef57f7ed257f6c8002f7acfe/weights/vocos_ru.safetensors", dest_rel: "models/mat-tts-v3/weights/vocos_ru.safetensors", size: 54_138_712, sha256: "f4b207c7a7e816cf47f7d1eaaaebaa8c16b7b8fcceb7d1e091f00f8500c3297a", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/matreek/mat-tts-v3/resolve/221edba97e34718eef57f7ed257f6c8002f7acfe/weights/voice_prior_gmm.npz", dest_rel: "models/mat-tts-v3/weights/voice_prior_gmm.npz", size: 696_088, sha256: "b04d16b8e8fd19d88f26c994048225a349cf05b0ddf39beb9fe18518e578696e", extract: Extract::None },
            ],
            markers: &[
                Marker { rel: "models/mat-tts-v3/config.json", expect: 10_500 },
                Marker { rel: "models/mat-tts-v3/weights/int8.safetensors", expect: 426_677_500 },
                Marker { rel: "models/mat-tts-v3/weights/vocos_ru.safetensors", expect: 54_138_712 },
                Marker { rel: "models/mat-tts-v3/weights/voice_prior_gmm.npz", expect: 696_088 },
            ],
            external_url: None,
        },
        Component {
            id: "mat-tts-v3-campplus",
            name: "Mat-TTS v3 RU · WeSpeaker CAM++ LM".into(),
            purpose: "Optional voice cloning for Mat-TTS v3".into(),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: 29_292_449,
            files: &[
                FileSpec { url: "https://huggingface.co/Wespeaker/wespeaker-voxceleb-campplus-LM/resolve/c5e01c6fcffcce160861e7e79782828320192b5c/voxceleb_CAM++_LM.onnx", dest_rel: "models/mat-tts-v3-campplus/voxceleb_CAM++_LM.onnx", size: 29_292_449, sha256: "1068e4ac3a76bb9c769e6816ef30bf89363f6e966f1d938210cb8ed4038f8e93", extract: Extract::None },
            ],
            markers: &[
                Marker { rel: "models/mat-tts-v3-campplus/voxceleb_CAM++_LM.onnx", expect: 29_292_449 },
            ],
            external_url: None,
        },
        Component {
            id: "audio8",
            name: "Audio8 TTS (Realistic-Air 0.6B, Q8_0)".into(),
            purpose: t!("setup-comp-audio8-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: 1_495_693_728,
            files: &[
                FileSpec { url: "https://huggingface.co/Hansda/Audio8-TTS-Realistic-Air-GGUF/resolve/10f8bcf54be8b20b53abaaa1a074a62b34089ab2/Audio8-TTS-Realistic-Air-Q8_0.gguf", dest_rel: "models/audio8/Audio8-TTS-Realistic-Air-Q8_0.gguf", size: 1_495_693_728, sha256: "b679845dbced6cbf6d4642c7260372dc2c422d96e0e568eaac860a778dd7702e", extract: Extract::None },
            ],
            markers: &[
                Marker { rel: "models/audio8/Audio8-TTS-Realistic-Air-Q8_0.gguf", expect: 1_495_693_728 },
            ],
            external_url: None,
        },
        Component {
            id: "higgs-engine",
            name: t!("setup-comp-higgs-engine-name"),
            purpose: t!("setup-comp-higgs-engine-purpose"),
            requirement: Requirement::Required,
            delivery: Delivery::Download,
            size: platform::server_parts(build::build()).size,
            files: platform::server_parts(build::build()).files,
            markers: platform::server_parts(build::build()).markers,
            external_url: None,
        },
        Component {
            id: "gemma",
            name: "Gemma-4 12B QAT q4_0 + vision".into(),
            purpose: t!("setup-comp-gemma-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: 7_150_992_992,
            files: &[
                FileSpec { url: "https://huggingface.co/google/gemma-4-12b-it-qat-q4_0-gguf/resolve/2b318d6ebebf093f50ca4376e858325f10703358/gemma-4-12b-it-qat-q4_0.gguf", dest_rel: "models/mt/gemma-4-12b-it-qat-q4_0.gguf", size: 6_975_877_728, sha256: "faff1a63667fac17ac5e777f47114688fcefea96e220e211aaa8d62c2c4561f1", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/google/gemma-4-12b-it-qat-q4_0-gguf/resolve/2b318d6ebebf093f50ca4376e858325f10703358/mmproj-gemma-4-12b-it-qat-q4_0.gguf", dest_rel: "models/mt/mmproj-gemma-4-12b-it-qat-q4_0.gguf", size: 175_115_264, sha256: "e70b0e5cd80323d5d588b4ed06780356b7b1ba03995a4b8164c6ae9db0ff5989", extract: Extract::None },
            ],
            markers: &[
                Marker { rel: "models/mt/gemma-4-12b-it-qat-q4_0.gguf", expect: 6_975_877_728 },
                Marker { rel: "models/mt/mmproj-gemma-4-12b-it-qat-q4_0.gguf", expect: 175_115_264 },
            ],
            external_url: None,
        },
        // Альтернативные кванты Gemma (выбор в настройках; тяжелее q4_0, чуть точнее). Свой mmproj на квант.
        Component {
            id: "gemma-q5_0",
            name: "Gemma-4 12B (Q5_K_M) + vision".into(),
            purpose: t!("setup-comp-gemma-q5-0-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: 8_588_690_400,
            files: &[
                FileSpec { url: "https://huggingface.co/unsloth/gemma-4-12b-it-GGUF/resolve/d997c805aafe035a8024f961c6e1afd6b30d79a5/gemma-4-12b-it-Q5_K_M.gguf", dest_rel: "models/mt-q5_0/gemma-4-12b-it-Q5_K_M.gguf", size: 8_413_574_560, sha256: "1bc633ec98817858bec10f73fa026481c9662449aae4b80a05dfb28ef784c278", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/unsloth/gemma-4-12b-it-GGUF/resolve/d997c805aafe035a8024f961c6e1afd6b30d79a5/mmproj-F16.gguf", dest_rel: "models/mt-q5_0/mmproj-F16.gguf", size: 175_115_840, sha256: "91f086971e56d7a7d8d39e271873fccdb49541bd259d6e02c401a4f1cb7a219e", extract: Extract::None },
            ],
            markers: &[Marker { rel: "models/mt-q5_0/gemma-4-12b-it-Q5_K_M.gguf", expect: 8_413_574_560 }, Marker { rel: "models/mt-q5_0/mmproj-F16.gguf", expect: 175_115_840 }],
            external_url: None,
        },
        Component {
            id: "gemma-q6_k",
            name: "Gemma-4 12B (Q6_K) + vision".into(),
            purpose: t!("setup-comp-gemma-q6-k-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: 9_961_137_120,
            files: &[
                FileSpec { url: "https://huggingface.co/unsloth/gemma-4-12b-it-GGUF/resolve/d997c805aafe035a8024f961c6e1afd6b30d79a5/gemma-4-12b-it-Q6_K.gguf", dest_rel: "models/mt-q6_k/gemma-4-12b-it-Q6_K.gguf", size: 9_786_021_280, sha256: "e1602ddc224c159584eb4c7d6a6c8d682fc6afb2efb8f76c10bfd63ba71436a2", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/unsloth/gemma-4-12b-it-GGUF/resolve/d997c805aafe035a8024f961c6e1afd6b30d79a5/mmproj-F16.gguf", dest_rel: "models/mt-q6_k/mmproj-F16.gguf", size: 175_115_840, sha256: "91f086971e56d7a7d8d39e271873fccdb49541bd259d6e02c401a4f1cb7a219e", extract: Extract::None },
            ],
            markers: &[Marker { rel: "models/mt-q6_k/gemma-4-12b-it-Q6_K.gguf", expect: 9_786_021_280 }, Marker { rel: "models/mt-q6_k/mmproj-F16.gguf", expect: 175_115_840 }],
            external_url: None,
        },
        Component {
            id: "gemma-q8_0",
            name: "Gemma-4 12B (Q8_0) + vision".into(),
            purpose: t!("setup-comp-gemma-q8-0-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: 12_844_762_080,
            files: &[
                FileSpec { url: "https://huggingface.co/unsloth/gemma-4-12b-it-GGUF/resolve/d997c805aafe035a8024f961c6e1afd6b30d79a5/gemma-4-12b-it-Q8_0.gguf", dest_rel: "models/mt-q8_0/gemma-4-12b-it-Q8_0.gguf", size: 12_669_646_240, sha256: "74d2d4f0b5b08ca8589d1a5f50e689c0984469f3cedbdc7d67458c6e9e35496a", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/unsloth/gemma-4-12b-it-GGUF/resolve/d997c805aafe035a8024f961c6e1afd6b30d79a5/mmproj-F16.gguf", dest_rel: "models/mt-q8_0/mmproj-F16.gguf", size: 175_115_840, sha256: "91f086971e56d7a7d8d39e271873fccdb49541bd259d6e02c401a4f1cb7a219e", extract: Extract::None },
            ],
            markers: &[Marker { rel: "models/mt-q8_0/gemma-4-12b-it-Q8_0.gguf", expect: 12_669_646_240 }, Marker { rel: "models/mt-q8_0/mmproj-F16.gguf", expect: 175_115_840 }],
            external_url: None,
        },
        Component {
            id: "parakeet",
            name: "Parakeet TDT 0.6B v3 (GGUF Q8_0)".into(),
            purpose: t!("setup-comp-parakeet-purpose"),
            requirement: Requirement::Required,
            delivery: Delivery::Download,
            size: 739_508_576,
            files: &[FileSpec { url: "https://huggingface.co/handy-computer/parakeet-tdt-0.6b-v3-gguf/resolve/d8d8c32cb2017c57e5307767343e97870f8a7f53/parakeet-tdt-0.6b-v3-Q8_0.gguf", dest_rel: "models/asr-gguf-parakeet-v3/parakeet-tdt-0.6b-v3-Q8_0.gguf", size: 739_508_576, sha256: "5859f77944efcd8eafa23a6350731960b2b55b2203df51f319665c807d802cc7", extract: Extract::None }],
            markers: &[Marker { rel: "models/asr-gguf-parakeet-v3/parakeet-tdt-0.6b-v3-Q8_0.gguf", expect: 739_508_576 }],
            external_url: None,
        },
        // Альтернативные кванты TTS Higgs (выбор в настройках; своя папка на квант, aux те же).
        Component {
            id: "higgs-q6_k",
            name: "Higgs Audio v3 (Q6_K)".into(),
            purpose: t!("setup-comp-higgs-q6-k-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: 5_035_080_542,
            files: &[
                FileSpec { url: "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q6_k/q6_k.gguf", dest_rel: "models/higgs-q6_k/q6_k.gguf", size: 5_023_637_248, sha256: "764399ced4439adaf3d5d3ca95720276b8ab06fc92a6439f9ce28f3ad671ba4c", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q6_k/config.json", dest_rel: "models/higgs-q6_k/config.json", size: 2_755, sha256: "2ead4442c079ee35c2123a5b197e126e18eccfc0bdb65d31c94767e75d7864d4", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q6_k/chat_template.jinja", dest_rel: "models/higgs-q6_k/chat_template.jinja", size: 2_427, sha256: "44d5f08f3f72b837eaad09f13a54c1f9f4eb58d75240334548b7fd52a5437fa5", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q6_k/tokenizer.json", dest_rel: "models/higgs-q6_k/tokenizer.json", size: 11_433_924, sha256: "eb883de2de5adc5113f1f02b54830a0ea7cd6ef191cde65c41aceb3737d4d1c1", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q6_k/tokenizer_config.json", dest_rel: "models/higgs-q6_k/tokenizer_config.json", size: 1_937, sha256: "b4d632e1239569fb1829bf0bfa3c674fa54f22c42e9cb2669d77c438d4b4e02c", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q6_k/higgs_audio_v2_tokenizer_config.json", dest_rel: "models/higgs-q6_k/higgs_audio_v2_tokenizer_config.json", size: 2_251, sha256: "1f96f10516c2bb59d5a127e04e659a331a50fb1684217b1492fabd1dc94def26", extract: Extract::None },
            ],
            markers: &[Marker { rel: "models/higgs-q6_k/q6_k.gguf", expect: 5_023_637_248 }, Marker { rel: "models/higgs-q6_k/tokenizer.json", expect: 11_433_924 }],
            external_url: None,
        },
        Component {
            id: "higgs-q4_k_m",
            name: "Higgs Audio v3 (Q4_K_M)".into(),
            purpose: t!("setup-comp-higgs-q4-k-m-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: 4_098_366_270,
            files: &[
                FileSpec { url: "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q4_k_m/q4_k_m.gguf", dest_rel: "models/higgs-q4_k_m/q4_k_m.gguf", size: 4_086_922_976, sha256: "a6c8a9b5c8c72965865988c6ef411d32446aeb0df730f59e7bd4a3e801cea3a1", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q4_k_m/config.json", dest_rel: "models/higgs-q4_k_m/config.json", size: 2_755, sha256: "2ead4442c079ee35c2123a5b197e126e18eccfc0bdb65d31c94767e75d7864d4", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q4_k_m/chat_template.jinja", dest_rel: "models/higgs-q4_k_m/chat_template.jinja", size: 2_427, sha256: "44d5f08f3f72b837eaad09f13a54c1f9f4eb58d75240334548b7fd52a5437fa5", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q4_k_m/tokenizer.json", dest_rel: "models/higgs-q4_k_m/tokenizer.json", size: 11_433_924, sha256: "eb883de2de5adc5113f1f02b54830a0ea7cd6ef191cde65c41aceb3737d4d1c1", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q4_k_m/tokenizer_config.json", dest_rel: "models/higgs-q4_k_m/tokenizer_config.json", size: 1_937, sha256: "b4d632e1239569fb1829bf0bfa3c674fa54f22c42e9cb2669d77c438d4b4e02c", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q4_k_m/higgs_audio_v2_tokenizer_config.json", dest_rel: "models/higgs-q4_k_m/higgs_audio_v2_tokenizer_config.json", size: 2_251, sha256: "1f96f10516c2bb59d5a127e04e659a331a50fb1684217b1492fabd1dc94def26", extract: Extract::None },
            ],
            markers: &[Marker { rel: "models/higgs-q4_k_m/q4_k_m.gguf", expect: 4_086_922_976 }, Marker { rel: "models/higgs-q4_k_m/tokenizer.json", expect: 11_433_924 }],
            external_url: None,
        },
        // Второй движок озвучки (выбор в настройках, тот же слот tts, что у квантов Higgs).
        Component {
            id: "drama3",
            name: "Fish Audio Drama 3 (Q4)".into(),
            purpose: t!("setup-comp-drama3-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: DRAMA3_WEIGHTS + platform::DRAMA_ENGINE.size,
            files: DRAMA3_FILES,
            markers: DRAMA3_MARKERS,
            external_url: None,
        },
        Component {
            id: "supertonic3",
            name: "Supertonic 3 (int8)".into(),
            purpose: t!("setup-comp-supertonic3-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: SUPERTONIC3_SIZE,
            files: SUPERTONIC3_FILES,
            markers: SUPERTONIC3_MARKERS,
            external_url: None,
        },
        // Qwen3-TTS: the engine (the 12 Hz codec and the build «auto» runs here) and the talkers of each quantisation —
        // CustomVoice for the model's own voices, Base for cloning.
        Component {
            id: "qwen3-tts-engine",
            name: t!("setup-comp-qwen3-tts-engine-name"),
            purpose: t!("setup-comp-qwen3-tts-engine-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: platform::QWEN_ENGINE.size,
            files: platform::QWEN_ENGINE.files,
            markers: platform::QWEN_ENGINE.markers,
            external_url: None,
        },
        Component {
            id: "qwen3-tts",
            name: "Qwen3-TTS 1.7B (Q4_K_M)".into(),
            purpose: t!("setup-comp-qwen3-tts-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: QWEN_Q4_K_M.size + QWEN_BASE_Q4_K_M.size,
            files: &[QWEN_Q4_K_M, QWEN_BASE_Q4_K_M],
            markers: &[Marker { rel: QWEN_Q4_K_M.dest_rel, expect: QWEN_Q4_K_M.size }, Marker { rel: QWEN_BASE_Q4_K_M.dest_rel, expect: QWEN_BASE_Q4_K_M.size }],
            external_url: None,
        },
        Component {
            id: "qwen3-tts-q8_0",
            name: "Qwen3-TTS 1.7B (Q8_0)".into(),
            purpose: t!("setup-comp-qwen3-tts-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: QWEN_Q8_0.size + QWEN_BASE_Q8_0.size,
            files: &[QWEN_Q8_0, QWEN_BASE_Q8_0],
            markers: &[Marker { rel: QWEN_Q8_0.dest_rel, expect: QWEN_Q8_0.size }, Marker { rel: QWEN_BASE_Q8_0.dest_rel, expect: QWEN_BASE_Q8_0.size }],
            external_url: None,
        },
        Component {
            id: "qwen3-tts-design",
            name: format!("{} · Q4_K_M", t!("setup-comp-qwen3-tts-design-name")),
            purpose: t!("setup-comp-qwen3-tts-design-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: QWEN_DESIGN_Q4_K_M.size,
            files: &[QWEN_DESIGN_Q4_K_M],
            markers: &[Marker { rel: QWEN_DESIGN_Q4_K_M.dest_rel, expect: QWEN_DESIGN_Q4_K_M.size }],
            external_url: None,
        },
        Component {
            id: "qwen3-tts-design-q8_0",
            name: format!("{} · Q8_0", t!("setup-comp-qwen3-tts-design-name")),
            purpose: t!("setup-comp-qwen3-tts-design-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: QWEN_DESIGN_Q8_0.size,
            files: &[QWEN_DESIGN_Q8_0],
            markers: &[Marker { rel: QWEN_DESIGN_Q8_0.dest_rel, expect: QWEN_DESIGN_Q8_0.size }],
            external_url: None,
        },
        Component {
            id: "qwen3-tts-ru-stress",
            name: t!("setup-comp-qwen3-tts-ru-stress-name"),
            purpose: t!("setup-comp-qwen3-tts-ru-stress-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: QWEN_RU_STRESS.size,
            files: &[QWEN_RU_STRESS],
            markers: &[Marker { rel: QWEN_RU_STRESS.dest_rel, expect: QWEN_RU_STRESS.size }],
            external_url: None,
        },
        // Parakeet Ultra int8 (Masterx): та же дообученная Moondream модель, квантованная тем же рецептом, что
        // istupakov int8 базовой. Своя папка: энкодер в пределах допуска по размеру от базового int8, а декодер
        // и словарь совпадают с ним по размеру при других байтах.
        Component {
            id: "parakeet-ultra",
            name: "Parakeet Ultra 0.6B (GGUF Q8_0)".into(),
            purpose: t!("setup-comp-parakeet-ultra-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: 740_363_168,
            files: &[FileSpec { url: "https://huggingface.co/handy-computer/parakeet-ultra-gguf/resolve/a1539be1b849ea7463b88343e5277b373d0c4ea9/parakeet-ultra-Q8_0.gguf", dest_rel: "models/asr-gguf-parakeet-ultra/parakeet-ultra-Q8_0.gguf", size: 740_363_168, sha256: "007a59761e9258779f189df396b50d12b83bb5b79e66df4b955c230d2f2a0a59", extract: Extract::None }],
            markers: &[Marker { rel: "models/asr-gguf-parakeet-ultra/parakeet-ultra-Q8_0.gguf", expect: 740_363_168 }],
            external_url: None,
        },
        Component {
            id: "asr-gguf-nemotron",
            name: "Nemotron 3.5 ASR 0.6B (GGUF Q8_0)".into(),
            purpose: t!("setup-comp-asr-gguf-nemotron-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: 751_094_240,
            files: &[FileSpec { url: "https://huggingface.co/handy-computer/nemotron-3.5-asr-streaming-0.6b-gguf/resolve/53ce288f69326b415aeef030cfcb02a08a8096dd/nemotron-3.5-asr-streaming-0.6b-Q8_0.gguf", dest_rel: "models/asr-gguf-nemotron/nemotron-3.5-asr-streaming-0.6b-Q8_0.gguf", size: 751_094_240, sha256: "b94545b313b3223fda7b2857a52681da813935c2127643d1e9ff0c23d988089c", extract: Extract::None }],
            markers: &[Marker { rel: "models/asr-gguf-nemotron/nemotron-3.5-asr-streaming-0.6b-Q8_0.gguf", expect: 751_094_240 }],
            external_url: None,
        },
        Component {
            id: "asr-gguf-gigaam-v4",
            name: "GigaAM v4 (GGUF Q6_K)".into(),
            purpose: t!("setup-comp-asr-gguf-gigaam-v4-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: 198_385_536,
            files: &[FileSpec { url: "https://huggingface.co/handy-computer/gigaam-v4-e2e-rnnt-gguf/resolve/442d9ac7b0e71f6db48ad8021600a51bf48509c8/gigaam-v4-e2e-rnnt-Q6_K.gguf", dest_rel: "models/asr-gguf-gigaam-v4/gigaam-v4-e2e-rnnt-Q6_K.gguf", size: 198_385_536, sha256: "2a026b8f602b657009440404c58babff079ca459d947f2af9b481e6e0cb2a38b", extract: Extract::None }],
            markers: &[Marker { rel: "models/asr-gguf-gigaam-v4/gigaam-v4-e2e-rnnt-Q6_K.gguf", expect: 198_385_536 }],
            external_url: None,
        },
        Component {
            id: "asr-gguf-gigaam-multilingual",
            name: "GigaAM Multilingual v2 (GGUF Q4_K_M)".into(),
            purpose: t!("setup-comp-asr-gguf-gigaam-multilingual-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: 465_101_952,
            files: &[FileSpec { url: "https://huggingface.co/handy-computer/gigaam-multilingual-v2-e2e-rnnt-gguf/resolve/900498822f139362454a97a487a9e9778ca57b01/gigaam-multilingual-v2-e2e-rnnt-Q4_K_M.gguf", dest_rel: "models/asr-gguf-gigaam-multilingual/gigaam-multilingual-v2-e2e-rnnt-Q4_K_M.gguf", size: 465_101_952, sha256: "787de12c943d14c947376447260da75272e92a1ff3eb981203b3985fb82379b6", extract: Extract::None }],
            markers: &[Marker { rel: "models/asr-gguf-gigaam-multilingual/gigaam-multilingual-v2-e2e-rnnt-Q4_K_M.gguf", expect: 465_101_952 }],
            external_url: None,
        },
        // ── Whisper: CrisperWhisper 2.0 turbo (nyralabs, лицензия nyra health Non-Commercial, LICENSE.md рядом) ──
        // Репозиторий Hugging Face как есть, ревизия закреплена: audio.cpp читает папку. Идёт в audiocpp_server студии.
        Component {
            id: "crisperwhisper-turbo",
            name: "CrisperWhisper 2.0 turbo".into(),
            purpose: t!("setup-comp-crisperwhisper-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: 1_623_586_704,
            files: &[
                FileSpec { url: "https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/LICENSE.md", dest_rel: "models/crisperwhisper2-turbo/LICENSE.md", size: 17_784, sha256: "42f43bf4dc72ef422f91f6ca143f4514e21a68b353940d99091c1addcd0aee79", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/README.md", dest_rel: "models/crisperwhisper2-turbo/README.md", size: 10_974, sha256: "ddc82a301a1b59035eefcc1a8b2ec90d56257104df7365b00493c58135a6b029", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/added_tokens.json", dest_rel: "models/crisperwhisper2-turbo/added_tokens.json", size: 35_319, sha256: "228ddf33a2c2b94033dc0fad8e7847b554b1c9f7d2054f5455ffd562b6a30dc7", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/config.json", dest_rel: "models/crisperwhisper2-turbo/config.json", size: 1_211, sha256: "9d823d0eacddfc5ee920fac73897abfd29fbecac7d9e49b5d8e7f0bd63a56144", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/generation_config.json", dest_rel: "models/crisperwhisper2-turbo/generation_config.json", size: 3_880, sha256: "e20fb70a44ce2b3cb3b2bbbea852e064638563b072719640a286d2a6865066e1", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/merges.txt", dest_rel: "models/crisperwhisper2-turbo/merges.txt", size: 493_869, sha256: "2df2990a395e35e8dfbc7511e08c12d56018d8d04691e0133e5d63b21e154dc6", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/model.safetensors", dest_rel: "models/crisperwhisper2-turbo/model.safetensors", size: 1_617_907_538, sha256: "0121a185b87ada7497f22dfbcd6c86b5f599b69dfcc8676e37f36447caf0b630", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/normalizer.json", dest_rel: "models/crisperwhisper2-turbo/normalizer.json", size: 52_666, sha256: "bf1c507dc8724ca9cf9903640dacfb69dae2f00edee4f21ceba106a7392f26dd", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/preprocessor_config.json", dest_rel: "models/crisperwhisper2-turbo/preprocessor_config.json", size: 357, sha256: "654cf18d3e163b948ceaf9766da56ce0b52de265d58673cf61c9376f126bd499", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/special_tokens_map.json", dest_rel: "models/crisperwhisper2-turbo/special_tokens_map.json", size: 2_186, sha256: "baea4ea09372eb4fca86b4e4346139fd73cb807d5087e9de0948e971739c3e74", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/tokenizer.json", dest_rel: "models/crisperwhisper2-turbo/tokenizer.json", size: 3_937_105, sha256: "00e6dce8d06acafefaea8d5d1e57e89c69b3237d08ecbe2bf6eb7124e248bcde", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/tokenizer_config.json", dest_rel: "models/crisperwhisper2-turbo/tokenizer_config.json", size: 288_287, sha256: "3089ab61ce4745667a41e91620081cd3e7d61a9ae1f79fdf91b1bc8983916f4e", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/vocab.json", dest_rel: "models/crisperwhisper2-turbo/vocab.json", size: 835_528, sha256: "6788c80b082e9b0d1393147d3a3e62ba19285ac0c82ace8e5ef00f37ead58971", extract: Extract::None },
            ],
            markers: &[Marker { rel: "models/crisperwhisper2-turbo/model.safetensors", expect: 1_617_907_538 }],
            external_url: None,
        },
        // Диаризация. Маркер — только файл Nemotron: у старых установок лежит лишь Sortformer v2
        // (models/sortformer/…4spk-v2.onnx, его parakeet-rs 0.3.8 не грузит), и компонент для них недостающий —
        // догружается первым запуском или on-demand перед анализом. Старый файл не трогаем.
        Component {
            id: "sortformer",
            name: t!("setup-comp-sortformer-name"),
            purpose: t!("setup-comp-sortformer-purpose"),
            requirement: Requirement::Recommended,
            delivery: Delivery::Download,
            size: 400_509_316,
            files: &[
                FileSpec { url: HF_NEMOTRON_DIAR, dest_rel: "models/nemotron-diar/nemotron3_diar_v3.onnx", size: 400_506_656, sha256: "915e4fa23b0192ed9fadeb1cdd26847df986d50c92012d177be28d0343bbe03a", extract: Extract::None },
                FileSpec { url: HF_NEMOTRON_DIAR_LICENSE, dest_rel: "models/nemotron-diar/LICENSE", size: 2_660, sha256: "14cf93aed5ee7c72516170ecb65fb6d7e54ef19217d328c8b00b78eaf61c8b36", extract: Extract::None },
            ],
            markers: &[Marker { rel: "models/nemotron-diar/nemotron3_diar_v3.onnx", expect: 400_506_656 }],
            external_url: None,
        },
        Component {
            id: "roformer",
            name: "Mel-Band Roformer voc_fv6 (Q8_0)".into(),
            purpose: t!("setup-comp-roformer-purpose"),
            requirement: Requirement::Recommended,
            delivery: Delivery::Download,
            size: 251_707_744,
            files: &[
                FileSpec { url: HF_ROFORMER, dest_rel: "models/bsroformer/voc_fv6-Q8_0.gguf", size: 251_707_744, sha256: "2cd84c9f24513749b0cb1a6ab3e3be5c5e2f7d0e8533e50512c1f394d2828a73", extract: Extract::None },
            ],
            markers: &[Marker { rel: "models/bsroformer/voc_fv6-Q8_0.gguf", expect: 251_707_744 }],
            external_url: None,
        },
        // Альтернативные кванты сепарации (выбор в настройках; лёгкие, качество чуть ниже Q8_0).
        Component {
            id: "roformer-q5",
            name: "Mel-Band Roformer voc_fv6 (Q5_0)".into(),
            purpose: t!("setup-comp-roformer-q5-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: 167_303_008,
            files: &[
                FileSpec { url: "https://huggingface.co/chenmozhijin/BSRoformer-GGUF/resolve/df802a6773d25ba6ef785ff619daa3e510503168/GaboxR67/MelBandRoformers/melbandroformers/vocals/voc_fv6-Q5_0.gguf", dest_rel: "models/bsroformer/voc_fv6-Q5_0.gguf", size: 167_303_008, sha256: "85e465d209684c5269f595a2982ab21dce18d192a591b9f3309386bb57e6a86b", extract: Extract::None },
            ],
            markers: &[Marker { rel: "models/bsroformer/voc_fv6-Q5_0.gguf", expect: 167_303_008 }],
            external_url: None,
        },
        Component {
            id: "roformer-q4",
            name: "Mel-Band Roformer voc_fv6 (Q4_0)".into(),
            purpose: t!("setup-comp-roformer-q4-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: 139_168_096,
            files: &[
                FileSpec { url: "https://huggingface.co/chenmozhijin/BSRoformer-GGUF/resolve/df802a6773d25ba6ef785ff619daa3e510503168/GaboxR67/MelBandRoformers/melbandroformers/vocals/voc_fv6-Q4_0.gguf", dest_rel: "models/bsroformer/voc_fv6-Q4_0.gguf", size: 139_168_096, sha256: "11441e362f9815f4f06b1f4dea8c4b33cafae8083aefb7b9e10e43fe9c2841a1", extract: Extract::None },
            ],
            markers: &[Marker { rel: "models/bsroformer/voc_fv6-Q4_0.gguf", expect: 139_168_096 }],
            external_url: None,
        },
        // ── КАСТИНГ ПЕРСОНАЖЕЙ (#115): лица + голос ──────────────────────────
        // WeSpeaker ResNet34-LM: голосовой эмбеддинг для похожести озвучки на голос рефа (тот же путь и файл, что у Dub
        // Studio, чтобы модель бралась у неё).
        Component {
            id: "wespeaker",
            name: t!("setup-comp-wespeaker-name"),
            purpose: t!("setup-comp-wespeaker-purpose"),
            requirement: Requirement::Recommended,
            delivery: Delivery::Download,
            size: 26_530_309,
            files: &[
                FileSpec { url: "https://huggingface.co/Wespeaker/wespeaker-voxceleb-resnet34-LM/resolve/f0c48c298fd835726c27956a5d617bad7115627e/voxceleb_resnet34_LM.onnx", dest_rel: "models/faces/wespeaker/voxceleb_resnet34_LM.onnx", size: 26_530_309, sha256: "7bb2f06e9df17cdf1ef14ee8a15ab08ed28e8d0ef5054ee135741560df2ec068", extract: Extract::None },
            ],
            markers: &[Marker { rel: "models/faces/wespeaker/voxceleb_resnet34_LM.onnx", expect: 26_530_309 }],
            external_url: None,
        },
        // Voice gate for Live: ReDimNet2-B3 speaker verification (PalabraAI, MIT; SOTA 0.42% EER on VoxCeleb1-O), the
        // waveform-input ONNX (mel frontend in the graph) so the studio recognises the owner's own voice. Pulled on use.
        Component {
            id: "voice-gate",
            name: t!("setup-comp-voice-gate-name"),
            purpose: t!("setup-comp-voice-gate-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: 19_369_751,
            files: &[FileSpec { url: "https://huggingface.co/diarizeapp/redimnet2-b3-onnx/resolve/96144a5d37ba2900e5ba61e726d7cdd7f0c087a8/redimnet2_b3_lm.onnx", dest_rel: "models/voice-gate/redimnet2_b3_lm.onnx", size: 19_369_751, sha256: "23db044710b8a30b1208ac4f6ed9a909398232a99c53e66313720b295051d014", extract: Extract::None }],
            markers: &[Marker { rel: "models/voice-gate/redimnet2_b3_lm.onnx", expect: 19_369_751 }],
            external_url: None,
        },
        // Wake word for Live: PhoneticXeus universal phone recogniser ("An Empirical Recipe for Universal Phone
        // Recognition", int8 ONNX, raw 16 kHz waveform -> IPA CTC) so a phrase the owner sets, in any language, wakes
        // the gate; the phrase is turned to IPA by the bundled eSpeak-ng G2P. Pulled only when a wake word is set.
        Component {
            id: "wake-word",
            name: t!("setup-comp-wake-word-name"),
            purpose: t!("setup-comp-wake-word-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: 356_550_491,
            files: &[
                FileSpec { url: "https://huggingface.co/allan-valin/wav2vec2phoneme-onnx/resolve/73370fc1a1a47d64886f83e949f96c9ef1619bd4/model.int8.onnx", dest_rel: "models/wake-word/model.int8.onnx", size: 356_545_831, sha256: "91503f9430e1a1123e7cb98bbe665ef2ae741143986083937545e7c0f9132cf5", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/allan-valin/wav2vec2phoneme-onnx/resolve/73370fc1a1a47d64886f83e949f96c9ef1619bd4/vocab.json", dest_rel: "models/wake-word/vocab.json", size: 4_660, sha256: "bd312de06296e7e3fae4aa2f473b76a14def34d955f419ea4a2441b7bfebc117", extract: Extract::None },
            ],
            markers: &[Marker { rel: "models/wake-word/model.int8.onnx", expect: 356_545_831 }],
            external_url: None,
        },
        // Ударения, «ё» и омографы русского текста: RUAccent (MIT) — словарь, символьная сеть и сеть омографов
        // tiny2, обе int8; ревизия закреплена.
        Component {
            id: "ruaccent",
            name: "RUAccent".into(),
            purpose: t!("setup-comp-ruaccent-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: 33_942_783,
            files: &[
                FileSpec { url: HF_RUACCENT_ACCENT, dest_rel: "models/ruaccent/nn/nn_accent/model.onnx", size: 803_402, sha256: "4e393144e45626f6f1062a0784ef06f921b97321a8e7b87ac2a09a892286500a", extract: Extract::None },
                FileSpec { url: HF_RUACCENT_ACCENT_CONFIG, dest_rel: "models/ruaccent/nn/nn_accent/config.json", size: 841, sha256: "e377f159a8fc8673e211f100d4a237d5fe3dceb3b6789a5a738bf50bda23be49", extract: Extract::None },
                FileSpec { url: HF_RUACCENT_ACCENT_VOCAB, dest_rel: "models/ruaccent/nn/nn_accent/vocab.txt", size: 140, sha256: "242882b2f27800e49a6babf46867dabf6dc9b6535b600776a68815fe4d4f4382", extract: Extract::None },
                FileSpec { url: HF_RUACCENT_OMOGRAPH, dest_rel: "models/ruaccent/nn/nn_omograph/tiny2/model.onnx", size: 10_528_004, sha256: "c28840ab333be5870451a57b28839d3896e3332b791e8be29e75eb1c13338882", extract: Extract::None },
                FileSpec { url: HF_RUACCENT_OMOGRAPH_TOKENIZER, dest_rel: "models/ruaccent/nn/nn_omograph/tiny2/tokenizer.json", size: 882_532, sha256: "d39943ce113bf88db2556a096c7929080b8c6afedfeefa7e3c3c736ac1eb0090", extract: Extract::None },
                FileSpec { url: HF_RUACCENT_ACCENTS, dest_rel: "models/ruaccent/dictionary/accents.json.gz", size: 20_954_156, sha256: "aa460ebba90de00fbbf3d41d121961f605b98667e45efb7920f127473b15515e", extract: Extract::None },
                FileSpec { url: HF_RUACCENT_OMOGRAPHS, dest_rel: "models/ruaccent/dictionary/omographs.json.gz", size: 219_047, sha256: "04a9e81c68d65f65ba493fe0110f99e79087548c2beeec3032e2b66e28706f36", extract: Extract::None },
                FileSpec { url: HF_RUACCENT_YO_WORDS, dest_rel: "models/ruaccent/dictionary/yo_words.json.gz", size: 548_914, sha256: "a19fa89a964a0691d9fe4ee384783e3934904891843d8f59a1c480d67947a82a", extract: Extract::None },
                FileSpec { url: HF_RUACCENT_YO_HOMOGRAPHS, dest_rel: "models/ruaccent/dictionary/yo_homographs.json.gz", size: 5_747, sha256: "c4ee777bbbab87f9eac838f370ad92974e079d02b21903e480c54b5f0c8c60d1", extract: Extract::None },
            ],
            markers: &[Marker { rel: "models/ruaccent/dictionary/accents.json.gz", expect: 20_954_156 }],
            external_url: None,
        },
        // The large homograph model of RUAccent (big_poetry) as weight-only int8: it makes the fp32 model's choices
        // and replaces tiny2 once it is here.
        Component {
            id: "ruaccent-omograph-big",
            name: t!("setup-comp-ruaccent-omograph-big-name"),
            purpose: t!("setup-comp-ruaccent-omograph-big-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: 181_553_054 + 3_715_061,
            files: &[
                FileSpec { url: "https://huggingface.co/nerualdreming/ruaccent-omograph-int8/resolve/d5c4eb6864d55cfc24ae45530eb4ef96843efb2b/big_poetry/model.onnx", dest_rel: "models/ruaccent/nn/nn_omograph/big_poetry/model.onnx", size: 181_553_054, sha256: "028407ff85d499b56efd25c31c326ecb7bd6496399f52a002b11789a7fc63964", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/nerualdreming/ruaccent-omograph-int8/resolve/d5c4eb6864d55cfc24ae45530eb4ef96843efb2b/big_poetry/tokenizer.json", dest_rel: "models/ruaccent/nn/nn_omograph/big_poetry/tokenizer.json", size: 3_715_061, sha256: "0f120fc8462d8684194e7fff76bd43a3b8535bb63df158ee7cd37b8ba5c92f03", extract: Extract::None },
            ],
            markers: &[Marker { rel: "models/ruaccent/nn/nn_omograph/big_poetry/model.onnx", expect: 181_553_054 }],
            external_url: None,
        },
        Component {
            id: "ruaccent2-dictionary",
            name: "RUAccent 2 · dictionary".into(),
            purpose: t!("setup-comp-ruaccent-purpose"),
            requirement: Requirement::Recommended,
            delivery: Delivery::Download,
            size: 20888149,
            files: &[
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/dictionary/accents.json.gz", dest_rel: "models/ruaccent2/dictionary/accents.json.gz", size: 20888149, sha256: "72f3fc2aa623e5c5e63cb0fef70d54b8224e54868581d1ee335ee41fef91539d", extract: Extract::None },
            ],
            markers: &[
                Marker { rel: "models/ruaccent2/dictionary/accents.json.gz", expect: 20888149 },
            ],
            external_url: None,
        },
        Component {
            id: "ruaccent2-large",
            name: "RUAccent 2 · large".into(),
            purpose: t!("setup-comp-ruaccent-purpose"),
            requirement: Requirement::Recommended,
            delivery: Delivery::Download,
            size: 634994446,
            files: &[
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_large/cands.json", dest_rel: "models/ruaccent2/homograph_large/cands.json", size: 953678, sha256: "cc82459247467af21b264e18c41ec4b862baaf038a3d78eb6ec261c5e50aed2f", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_large/ctx_multi.onnx", dest_rel: "models/ruaccent2/homograph_large/ctx_multi.onnx", size: 597990861, sha256: "2fb0c3e81f3b3e55b1b681b9eb8fbd712ce443c81256ec08dd8c1aca11be7762", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_large/majority.json", dest_rel: "models/ruaccent2/homograph_large/majority.json", size: 491085, sha256: "68f2671a6ef0576f3fbe51056c10745ef9e43cbc3b8c458d029a82e1dfa014ac", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_large/meta.json", dest_rel: "models/ruaccent2/homograph_large/meta.json", size: 12206, sha256: "9d4aeea64ce43a8eaa210ecd24b23bf891a26dfe8bb76ff62c4646520e744216", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_large/morph_pick.json.gz", dest_rel: "models/ruaccent2/homograph_large/morph_pick.json.gz", size: 28198, sha256: "f0b5c13189f8954b088133705f8deddad6e7c7ce816e702e897a7e2d3f048cef", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_large/morphdict.json.gz", dest_rel: "models/ruaccent2/homograph_large/morphdict.json.gz", size: 181279, sha256: "285beea0e236195833be34103a03da55f2b81e4fe284d03727e018fab263cef0", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_large/tokenizer/tokenizer_config.json", dest_rel: "models/ruaccent2/homograph_large/tokenizer/tokenizer_config.json", size: 461, sha256: "aebf0a79db977418944ae4660dc14981c9056789344bebcf07301fe74fb3f180", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_large/tokenizer/tokenizer.json", dest_rel: "models/ruaccent2/homograph_large/tokenizer/tokenizer.json", size: 4753016, sha256: "4d6bb381a4ae440ef17a3400b5979b648795ae9768ab37187f0ff8cb84db83bf", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_large/var_table.npy", dest_rel: "models/ruaccent2/homograph_large/var_table.npy", size: 29957248, sha256: "bd040d23105fcd8704c18cdd21e95d7ac207a2e0f1e668dc6d9b60c24e049314", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_large/variants.json", dest_rel: "models/ruaccent2/homograph_large/variants.json", size: 626414, sha256: "489ad6bf345330e04b5be13306fd8b1c3f241baa714aa2897477fc6e38b39bf0", extract: Extract::None },
            ],
            markers: &[
                Marker { rel: "models/ruaccent2/homograph_large/cands.json", expect: 953678 },
                Marker { rel: "models/ruaccent2/homograph_large/ctx_multi.onnx", expect: 597990861 },
                Marker { rel: "models/ruaccent2/homograph_large/majority.json", expect: 491085 },
                Marker { rel: "models/ruaccent2/homograph_large/meta.json", expect: 12206 },
                Marker { rel: "models/ruaccent2/homograph_large/morph_pick.json.gz", expect: 28198 },
                Marker { rel: "models/ruaccent2/homograph_large/morphdict.json.gz", expect: 181279 },
                Marker { rel: "models/ruaccent2/homograph_large/tokenizer/tokenizer_config.json", expect: 461 },
                Marker { rel: "models/ruaccent2/homograph_large/tokenizer/tokenizer.json", expect: 4753016 },
                Marker { rel: "models/ruaccent2/homograph_large/var_table.npy", expect: 29957248 },
                Marker { rel: "models/ruaccent2/homograph_large/variants.json", expect: 626414 },
            ],
            external_url: None,
        },
        Component {
            id: "ruaccent2-medium",
            name: "RUAccent 2 · medium".into(),
            purpose: t!("setup-comp-ruaccent-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: 175787548,
            files: &[
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_medium/cands.json", dest_rel: "models/ruaccent2/homograph_medium/cands.json", size: 953678, sha256: "cc82459247467af21b264e18c41ec4b862baaf038a3d78eb6ec261c5e50aed2f", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_medium/ctx_multi.onnx", dest_rel: "models/ruaccent2/homograph_medium/ctx_multi.onnx", size: 138784265, sha256: "9d5df0fea81565d8f336e8b79458d9383342933a7c6499b8fda9f0fb0d1a4b36", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_medium/majority.json", dest_rel: "models/ruaccent2/homograph_medium/majority.json", size: 491085, sha256: "68f2671a6ef0576f3fbe51056c10745ef9e43cbc3b8c458d029a82e1dfa014ac", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_medium/meta.json", dest_rel: "models/ruaccent2/homograph_medium/meta.json", size: 11904, sha256: "926255e1b1672781122e6561dcc9054d01bb0c7946898bbae5e14710d1fa85d4", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_medium/morph_pick.json.gz", dest_rel: "models/ruaccent2/homograph_medium/morph_pick.json.gz", size: 28198, sha256: "f0b5c13189f8954b088133705f8deddad6e7c7ce816e702e897a7e2d3f048cef", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_medium/morphdict.json.gz", dest_rel: "models/ruaccent2/homograph_medium/morphdict.json.gz", size: 181279, sha256: "4361f3595dc13297547a1fb53bb8421069d30c4c3dbebd1138aae5b735abca38", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_medium/tokenizer/tokenizer_config.json", dest_rel: "models/ruaccent2/homograph_medium/tokenizer/tokenizer_config.json", size: 461, sha256: "aebf0a79db977418944ae4660dc14981c9056789344bebcf07301fe74fb3f180", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_medium/tokenizer/tokenizer.json", dest_rel: "models/ruaccent2/homograph_medium/tokenizer/tokenizer.json", size: 4753016, sha256: "4d6bb381a4ae440ef17a3400b5979b648795ae9768ab37187f0ff8cb84db83bf", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_medium/var_table.npy", dest_rel: "models/ruaccent2/homograph_medium/var_table.npy", size: 29957248, sha256: "4bbad53655f7969674506c6966fa164faf07a424e14a2a6d4c8406059c4b8f6b", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_medium/variants.json", dest_rel: "models/ruaccent2/homograph_medium/variants.json", size: 626414, sha256: "489ad6bf345330e04b5be13306fd8b1c3f241baa714aa2897477fc6e38b39bf0", extract: Extract::None },
            ],
            markers: &[
                Marker { rel: "models/ruaccent2/homograph_medium/cands.json", expect: 953678 },
                Marker { rel: "models/ruaccent2/homograph_medium/ctx_multi.onnx", expect: 138784265 },
                Marker { rel: "models/ruaccent2/homograph_medium/majority.json", expect: 491085 },
                Marker { rel: "models/ruaccent2/homograph_medium/meta.json", expect: 11904 },
                Marker { rel: "models/ruaccent2/homograph_medium/morph_pick.json.gz", expect: 28198 },
                Marker { rel: "models/ruaccent2/homograph_medium/morphdict.json.gz", expect: 181279 },
                Marker { rel: "models/ruaccent2/homograph_medium/tokenizer/tokenizer_config.json", expect: 461 },
                Marker { rel: "models/ruaccent2/homograph_medium/tokenizer/tokenizer.json", expect: 4753016 },
                Marker { rel: "models/ruaccent2/homograph_medium/var_table.npy", expect: 29957248 },
                Marker { rel: "models/ruaccent2/homograph_medium/variants.json", expect: 626414 },
            ],
            external_url: None,
        },
        Component {
            id: "ruaccent2-small",
            name: "RUAccent 2 · small".into(),
            purpose: t!("setup-comp-ruaccent-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: 145540238,
            files: &[
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_small/cands.json", dest_rel: "models/ruaccent2/homograph_small/cands.json", size: 953678, sha256: "cc82459247467af21b264e18c41ec4b862baaf038a3d78eb6ec261c5e50aed2f", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_small/ctx_multi.onnx", dest_rel: "models/ruaccent2/homograph_small/ctx_multi.onnx", size: 108536930, sha256: "198be3703cfcc2449d21da547296783c08743b0b701ebc834f8aa75545ef7f57", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_small/majority.json", dest_rel: "models/ruaccent2/homograph_small/majority.json", size: 491085, sha256: "68f2671a6ef0576f3fbe51056c10745ef9e43cbc3b8c458d029a82e1dfa014ac", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_small/meta.json", dest_rel: "models/ruaccent2/homograph_small/meta.json", size: 11929, sha256: "c6f32d355d5bb37e0db3ac6122b2096eed8522f0a77d3e06370789de5ac7ece9", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_small/morph_pick.json.gz", dest_rel: "models/ruaccent2/homograph_small/morph_pick.json.gz", size: 28198, sha256: "f0b5c13189f8954b088133705f8deddad6e7c7ce816e702e897a7e2d3f048cef", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_small/morphdict.json.gz", dest_rel: "models/ruaccent2/homograph_small/morphdict.json.gz", size: 181279, sha256: "336a6c3294b56c465e46999b7be4ef9dd933ff22c5c24c0c19eda8d26f3c3933", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_small/tokenizer/tokenizer_config.json", dest_rel: "models/ruaccent2/homograph_small/tokenizer/tokenizer_config.json", size: 461, sha256: "aebf0a79db977418944ae4660dc14981c9056789344bebcf07301fe74fb3f180", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_small/tokenizer/tokenizer.json", dest_rel: "models/ruaccent2/homograph_small/tokenizer/tokenizer.json", size: 4753016, sha256: "4d6bb381a4ae440ef17a3400b5979b648795ae9768ab37187f0ff8cb84db83bf", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_small/var_table.npy", dest_rel: "models/ruaccent2/homograph_small/var_table.npy", size: 29957248, sha256: "4bbad53655f7969674506c6966fa164faf07a424e14a2a6d4c8406059c4b8f6b", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_small/variants.json", dest_rel: "models/ruaccent2/homograph_small/variants.json", size: 626414, sha256: "489ad6bf345330e04b5be13306fd8b1c3f241baa714aa2897477fc6e38b39bf0", extract: Extract::None },
            ],
            markers: &[
                Marker { rel: "models/ruaccent2/homograph_small/cands.json", expect: 953678 },
                Marker { rel: "models/ruaccent2/homograph_small/ctx_multi.onnx", expect: 108536930 },
                Marker { rel: "models/ruaccent2/homograph_small/majority.json", expect: 491085 },
                Marker { rel: "models/ruaccent2/homograph_small/meta.json", expect: 11929 },
                Marker { rel: "models/ruaccent2/homograph_small/morph_pick.json.gz", expect: 28198 },
                Marker { rel: "models/ruaccent2/homograph_small/morphdict.json.gz", expect: 181279 },
                Marker { rel: "models/ruaccent2/homograph_small/tokenizer/tokenizer_config.json", expect: 461 },
                Marker { rel: "models/ruaccent2/homograph_small/tokenizer/tokenizer.json", expect: 4753016 },
                Marker { rel: "models/ruaccent2/homograph_small/var_table.npy", expect: 29957248 },
                Marker { rel: "models/ruaccent2/homograph_small/variants.json", expect: 626414 },
            ],
            external_url: None,
        },
        Component {
            id: "ruaccent2-stress-big",
            name: "RUAccent 2 · stress-big".into(),
            purpose: t!("setup-comp-ruaccent-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: 19181875,
            files: &[
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/stress_big/meta.json", dest_rel: "models/ruaccent2/stress_big/meta.json", size: 2391, sha256: "1f332476c65f879e71ebd11624c58c0bc77dd204a297d6bccead30ed0ab001e6", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/stress_big/model.onnx", dest_rel: "models/ruaccent2/stress_big/model.onnx", size: 19179484, sha256: "b04756d1480a19fc77ea20dc893c5b31684f38ef9aed03d38ed1b96a51262d60", extract: Extract::None },
            ],
            markers: &[
                Marker { rel: "models/ruaccent2/stress_big/meta.json", expect: 2391 },
                Marker { rel: "models/ruaccent2/stress_big/model.onnx", expect: 19179484 },
            ],
            external_url: None,
        },
        Component {
            id: "ruaccent2-patch",
            name: "RUAccent 2 · patch".into(),
            purpose: t!("setup-comp-ruaccent-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: 4425,
            files: &[
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/stress_patch.json.gz", dest_rel: "models/ruaccent2/stress_patch.json.gz", size: 4425, sha256: "a0b7d7689c482018fcf4e47aebcb7734f01dc4d597a1ed5b60eefc321e20c6a6", extract: Extract::None },
            ],
            markers: &[
                Marker { rel: "models/ruaccent2/stress_patch.json.gz", expect: 4425 },
            ],
            external_url: None,
        },
        Component {
            id: "ruaccent2-stress-small",
            name: "RUAccent 2 · stress-small".into(),
            purpose: t!("setup-comp-ruaccent-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: 3319676,
            files: &[
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/stress_small/meta.json", dest_rel: "models/ruaccent2/stress_small/meta.json", size: 2422, sha256: "3ff769ea783b2e7edfcada2f7ba5e9cffd399dbb8cda223a0105b94a8e8c87d9", extract: Extract::None },
                FileSpec { url: "https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/stress_small/model.onnx", dest_rel: "models/ruaccent2/stress_small/model.onnx", size: 3317254, sha256: "67a939706e70c976d978a7b442fa27afb6915da45cd5c35a72cfb9c488cd41ea", extract: Extract::None },
            ],
            markers: &[
                Marker { rel: "models/ruaccent2/stress_small/meta.json", expect: 2422 },
                Marker { rel: "models/ruaccent2/stress_small/model.onnx", expect: 3317254 },
            ],
            external_url: None,
        },
        // The end of a phrase in Live heard by Smart Turn v3.2 (pipecat, BSD-2) on the audio.cpp server, when the person
        // chooses it over the pause alone. Pulled only then.
        Component {
            id: "smart-turn",
            name: t!("setup-comp-smart-turn-name"),
            purpose: t!("setup-comp-smart-turn-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: 32_014_304,
            files: &[FileSpec { url: "https://huggingface.co/audio-cpp/audio.cpp-gguf/resolve/73ce4162f6cce370dd533c6782b772135c1b2a8e/Smart-Turn-v3-GGUF/smart-turn-v3.2-f32.gguf", dest_rel: "models/smart-turn/smart-turn-v3.2-f32.gguf", size: 32_014_304, sha256: "dbd3fde8c39271b201c950d43f027318a3ec650292e40cecc37a29f82abc1e88", extract: Extract::None }],
            markers: &[Marker { rel: "models/smart-turn/smart-turn-v3.2-f32.gguf", expect: 32_014_304 }],
            external_url: None,
        },
        Component {
            id: "silero-vad",
            name: t!("setup-comp-silero-vad-name"),
            purpose: t!("setup-comp-silero-vad-purpose"),
            requirement: Requirement::Recommended,
            delivery: Delivery::Download,
            size: 1_241_056,
            files: &[FileSpec { url: "https://huggingface.co/handy-computer/silero-vad-v6.2-gguf/resolve/a9b2d61c20ae4ddf3644edb34969e8185a485448/silero-vad-v6.2-F32.gguf", dest_rel: "models/silero-vad/silero-vad-v6.2-F32.gguf", size: 1_241_056, sha256: "0d871a800c420fdd5d1b17a3aea4296d1c39608f0ff4a9295eb76457eb1c88e6", extract: Extract::None }],
            markers: &[Marker { rel: "models/silero-vad/silero-vad-v6.2-F32.gguf", expect: 1_241_056 }],
            external_url: None,
        },
        Component {
            id: "langid",
            name: "VoxLingua107 ECAPA Q8_0".into(),
            purpose: t!("setup-comp-langid-purpose"),
            requirement: Requirement::Required,
            delivery: Delivery::Download,
            size: 26_693_632,
            files: &[FileSpec { url: "https://huggingface.co/handy-computer/lang-id-voxlingua107-ecapa-gguf/resolve/e59f0f3847e77723b7d58447ef9456fa0c7e9436/lang-id-voxlingua107-ecapa-Q8_0.gguf", dest_rel: "models/langid-voxlingua107/lang-id-voxlingua107-ecapa-Q8_0.gguf", size: 26_693_632, sha256: "063e6cb0af3d53085fc7d68356dfde5ecee2ffa7bc79855f7e4ff930081bfe3a", extract: Extract::None }],
            markers: &[Marker { rel: "models/langid-voxlingua107/lang-id-voxlingua107-ecapa-Q8_0.gguf", expect: 26_693_632 }],
            external_url: None,
        },
        Component {
            id: "dpdfnet",
            name: t!("setup-comp-dpdfnet-name"),
            purpose: t!("setup-comp-dpdfnet-purpose"),
            requirement: Requirement::Recommended,
            delivery: Delivery::Download,
            size: 10_493_337,
            files: &[FileSpec { url: "https://huggingface.co/Ceva-IP/DPDFNet/resolve/dd6818d00f50c836fed43a6243ebe49116de5964/onnx/dpdfnet2_48khz_hr.onnx", dest_rel: "models/dpdfnet/dpdfnet2_48khz_hr.onnx", size: 10_493_337, sha256: "7f0575a5cec0ba4ffd8f8bd657e06d007e4ccdd955d76faab922b9d3291dc14b", extract: Extract::None }],
            markers: &[Marker { rel: "models/dpdfnet/dpdfnet2_48khz_hr.onnx", expect: 10_493_337 }],
            external_url: None,
        },
        // ── СAЙДКАРЫ / ДВИЖКИ ───────────────────────────────────────────────
        Component {
            id: "bsroformer-engine",
            name: t!("setup-comp-bsroformer-engine-name"),
            purpose: t!("setup-comp-bsroformer-engine-purpose"),
            requirement: Requirement::Recommended,
            delivery: Delivery::Download,
            size: platform::BSROFORMER.size,
            files: platform::BSROFORMER.files,
            markers: platform::BSROFORMER.markers,
            external_url: None,
        },
        Component {
            id: "bsroformer-engine-cpu",
            name: t!("setup-comp-bsroformer-engine-cpu-name"),
            purpose: t!("setup-comp-bsroformer-engine-cpu-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: platform::BSROFORMER_CPU.size,
            files: platform::BSROFORMER_CPU.files,
            markers: platform::BSROFORMER_CPU.markers,
            external_url: None,
        },
        Component {
            id: "bsroformer-engine-vulkan",
            name: format!("{} · Vulkan", t!("setup-comp-bsroformer-engine-name")),
            purpose: t!("setup-comp-bsroformer-engine-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: platform::BSROFORMER_VULKAN.size,
            files: platform::BSROFORMER_VULKAN.files,
            markers: platform::BSROFORMER_VULKAN.markers,
            external_url: None,
        },
        Component {
            id: "llama",
            name: t!("setup-comp-llama-name"),
            purpose: t!("setup-comp-llama-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            // Размер сжатого zip (для прогресса закачки); распакованный footprint ~183 МБ.
            size: llama_parts(llama_build()).size,
            files: llama_parts(llama_build()).files,
            markers: llama_parts(llama_build()).markers,
            external_url: None,
        },
        Component {
            id: "onnxruntime",
            name: "ONNX Runtime 1.31.1".into(),
            purpose: t!("setup-comp-onnxruntime-purpose"),
            requirement: Requirement::Required,
            delivery: Delivery::Download,
            size: platform::ORT.size,
            files: platform::ORT.files,
            markers: platform::ORT.markers,
            external_url: None,
        },
        Component {
            id: "onnxruntime-gpu",
            name: "ONNX Runtime 1.31.1 GPU (CUDA)".into(),
            purpose: t!("setup-comp-onnxruntime-gpu-purpose"),
            requirement: Requirement::Recommended,
            delivery: Delivery::Download,
            size: platform::ORT_GPU.size,
            files: platform::ORT_GPU.files,
            markers: platform::ORT_GPU.markers,
            external_url: None,
        },
        Component {
            id: "ffmpeg",
            name: "FFmpeg (static)".into(),
            purpose: t!("setup-comp-ffmpeg-purpose"),
            requirement: Requirement::Required,
            delivery: Delivery::Download,
            size: platform::FFMPEG.size,
            files: platform::FFMPEG.files,
            markers: platform::FFMPEG.markers,
            external_url: None,
        },
        Component {
            id: "ytdlp",
            name: t!("setup-comp-ytdlp-name"),
            purpose: t!("setup-comp-ytdlp-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: platform::YTDLP.size,
            files: platform::YTDLP.files,
            markers: platform::YTDLP.markers,
            external_url: None,
        },
        // ── СИСТЕМНОЕ ────────────────────────────────────────────────────────
        Component {
            id: "cuda-runtime",
            name: "CUDA 13 runtime (cudart + cuBLAS + cuFFT)".into(),
            purpose: t!("setup-comp-cuda-runtime-purpose"),
            requirement: Requirement::Required,
            delivery: Delivery::Download,
            size: platform::CUDA_RUNTIME.size,
            files: platform::CUDA_RUNTIME.files,
            markers: platform::CUDA_RUNTIME.markers,
            external_url: None,
        },
        Component {
            id: "cudnn",
            name: "cuDNN 9 (CUDA 13)".into(),
            purpose: t!("setup-comp-cudnn-purpose"),
            requirement: Requirement::Recommended,
            delivery: Delivery::Download,
            size: platform::CUDNN.size,
            files: platform::CUDNN.files,
            markers: platform::CUDNN.markers,
            external_url: None,
        },
        Component {
            id: "vcruntime",
            name: "Visual C++ Runtime (2015–2022)".into(),
            purpose: t!("setup-comp-vcruntime-purpose"),
            requirement: Requirement::Required,
            delivery: Delivery::Bundled,
            size: 1_555_528,
            files: &[],
            // MSVCP140_1.dll импортирует onnxruntime 1.31 (ASR/диаризация/OCR на CPU) — без него на машине без
            // VC++ Redistributable рантайм не грузится (scripts/check-dll-imports.ps1).
            // onnxruntime_providers_cuda.dll напрямую импортирует MSVCP140_ATOMIC_WAIT.dll.
            markers: &[
                // audio.cpp uses the concurrency runtime even with the CPU backend.
                Marker { rel: "models/higgs-engine/CONCRT140.dll", expect: 0 },
                Marker { rel: "models/higgs-engine/MSVCP140.dll", expect: 0 },
                Marker { rel: "models/higgs-engine/MSVCP140_1.dll", expect: 0 },
                Marker { rel: "models/higgs-engine/MSVCP140_ATOMIC_WAIT.dll", expect: 0 },
                Marker { rel: "models/higgs-engine/VCRUNTIME140.dll", expect: 0 },
                Marker { rel: "models/higgs-engine/VCRUNTIME140_1.dll", expect: 0 },
                Marker { rel: "models/higgs-engine/VCOMP140.DLL", expect: 0 },
            ],
            external_url: None,
        },
        Component {
            id: "nvidia-driver",
            name: t!("setup-comp-nvidia-driver-name"),
            purpose: t!("setup-comp-nvidia-driver-purpose"),
            requirement: Requirement::Required,
            delivery: Delivery::External,
            size: 0,
            files: &[],
            markers: &[],
            external_url: Some(NVIDIA_DRIVER_URL),
        },
    ];
    // Среда исполнения Visual C++ есть только у Windows-сборок движков.
    if !cfg!(windows) {
        all.retain(|c| c.id != "vcruntime");
    }
    // the server's other builds this computer can be set to, fetched when a stage is set to their device: the card's
    // CUDA build, Vulkan and the processor
    let card = build::build_for("gpu").ok();
    for build in [acpp_server::asset::Build::Cuda13, acpp_server::asset::Build::Cuda12, acpp_server::asset::Build::Vulkan, acpp_server::asset::Build::Cpu] {
        let cuda = matches!(build, acpp_server::asset::Build::Cuda13 | acpp_server::asset::Build::Cuda12);
        if build == build::build() || (cuda && Some(build) != card) {
            continue;
        }
        let label = match build {
            acpp_server::asset::Build::Cuda13 => "CUDA 13",
            acpp_server::asset::Build::Cuda12 => "CUDA 12.9",
            acpp_server::asset::Build::Vulkan => "Vulkan",
            acpp_server::asset::Build::Cpu => "CPU",
            acpp_server::asset::Build::Metal => "Metal",
        };
        let parts = platform::server_parts(build);
        all.push(Component {
            id: build::component(build),
            name: t!("setup-comp-audiocpp-build-name", build = label),
            purpose: t!("setup-comp-audiocpp-build-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: parts.size,
            files: parts.files,
            markers: parts.markers,
            external_url: None,
        });
    }
    // the separation engine's CUDA 12.9 build, for the card that takes it
    if card == Some(acpp_server::asset::Build::Cuda12) {
        all.push(Component {
            id: "bsroformer-engine-cuda12",
            name: format!("{} · CUDA 12.9", t!("setup-comp-bsroformer-engine-name")),
            purpose: t!("setup-comp-bsroformer-engine-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: platform::BSROFORMER_CUDA12.size,
            files: platform::BSROFORMER_CUDA12.files,
            markers: platform::BSROFORMER_CUDA12.markers,
            external_url: None,
        });
    }
    // Qwen3-TTS's backend modules, fetched when voicing is set to their device: Vulkan, and the CUDA one of this
    // computer's card (macOS: Metal is in the engine itself, and these have no files there)
    {
        all.push(Component {
            id: "qwen3-tts-vulkan",
            name: format!("{} · Vulkan", t!("setup-comp-qwen3-tts-engine-name")),
            purpose: t!("setup-comp-audiocpp-build-purpose"),
            requirement: Requirement::Optional,
            delivery: Delivery::Download,
            size: platform::QWEN_VULKAN.size,
            files: platform::QWEN_VULKAN.files,
            markers: platform::QWEN_VULKAN.markers,
            external_url: None,
        });
        let cuda = match card {
            Some(acpp_server::asset::Build::Cuda13) => Some(("CUDA 13", &platform::QWEN_CUDA13)),
            Some(acpp_server::asset::Build::Cuda12) => Some(("CUDA 12.9", &platform::QWEN_CUDA12)),
            _ => None,
        };
        if let Some((label, parts)) = cuda {
            all.push(Component {
                id: "qwen3-tts-cuda",
                name: format!("{} · {label}", t!("setup-comp-qwen3-tts-engine-name")),
                purpose: t!("setup-comp-audiocpp-build-purpose"),
                requirement: Requirement::Optional,
                delivery: Delivery::Download,
                size: parts.size,
                files: parts.files,
                markers: parts.markers,
                external_url: None,
            });
        }
    }
    if build::build() == acpp_server::asset::Build::Cuda12 {
        all.push(Component {
            id: "cuda12-runtime",
            name: "CUDA 12.9 runtime (cudart + cuBLAS + cuFFT)".into(),
            purpose: t!("setup-comp-cuda-runtime-purpose"),
            requirement: Requirement::Required,
            delivery: Delivery::Download,
            size: platform::CUDA12_RUNTIME.size,
            files: platform::CUDA12_RUNTIME.files,
            markers: platform::CUDA12_RUNTIME.markers,
            external_url: None,
        });
    }
    all.extend(audio_extras::components());
    engine_inventory::extend(&mut all);
    // a platform without a build of audiocpp_server has nothing to run Higgs, Supertonic and CrisperWhisper on
    if platform::server_parts(build::build()).files.is_empty() {
        all.retain(|c| !SERVER_ONLY.contains(&c.id));
    }
    // macOS: no NVIDIA card and no CUDA engine; what has no build here is not offered
    if cfg!(target_os = "macos") {
        all.retain(|c| !matches!(c.id, "nvidia-driver" | "drama3") && (c.delivery != Delivery::Download || !c.files.is_empty()));
    }
    let mut components = match *MANIFEST_TRANSFORM.read().expect("manifest transform lock") {
        Some(f) => f(all),
        None => all,
    };
    components.retain(available_component);
    // This container is bound to the native profile, not a replaceable audio.cpp quant.
    if voxcpm_runner::SUPPORTED {
        components.push(voxcpm_runner::model());
    }
    components
}

fn available_component(c: &Component) -> bool {
    !retired_engine(c.id)
        && !c.files.iter().any(|f| retired_file(f) || missing_archive_target(f.sha256).is_some())
        && !c.markers.iter().any(|m| retired_path(m.rel))
}

/// Retired engine IDs cannot be reassigned to a generic catalogue provider.
pub fn retired_engine(id: &str) -> bool {
    ["transcribe-engine", "transcribe-engine-cuda12", "transcribe-engine-vulkan", "transcribe-engine-cpu"]
        .iter().any(|name| id.eq_ignore_ascii_case(name))
}

fn retired_path(rel: &str) -> bool {
    let mut parts = rel.split(['/', '\\']);
    let leaf = parts.clone().next_back().unwrap();
    if parts.next().is_some_and(|dir| dir.eq_ignore_ascii_case("models"))
        && parts.next().is_some_and(retired_engine) {
        return true;
    }
    retired_filename(leaf)
}

fn retired_filename(leaf: &str) -> bool {
    matches!(leaf.to_ascii_lowercase().as_str(),
        "transcribe_engine.dll" | "transcribe_engine.dll.json"
        | "transcribe_engine-cpu.dll" | "transcribe_engine-cpu.dll.json"
        | "transcribe_engine-vulkan.dll" | "transcribe_engine-vulkan.dll.json"
        | "transcribe.dll" | "transcribe-ggml.dll"
        | "libtranscribe.so" | "libtranscribe-ggml.so.0" | "libtranscribe_engine.dylib")
}

fn retired_source(url: &str) -> bool {
    let path = url.split(['?', '#']).next().unwrap();
    path.split('/').any(|part| part.eq_ignore_ascii_case("transcribe.cpp"))
        || retired_filename(leaf_of(path))
}

fn retired_file(file: &FileSpec) -> bool {
    retired_path(file.dest_rel) || retired_source(file.url)
}

#[cfg(test)]
mod retired_manifest {
    use super::*;

    const PIN: FileSpec = FileSpec {
        url: "https://example.invalid/package.bin",
        dest_rel: "models/shared/Cohere-Transcribe.gguf",
        size: 1,
        sha256: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        extract: Extract::None,
    };

    fn candidate(id: &'static str, pin: FileSpec) -> Component {
        Component {
            id, name: id.into(), purpose: String::new(),
            requirement: Requirement::Required, delivery: Delivery::Download,
            size: pin.size, files: Box::leak(Box::new([pin])), markers: &[], external_url: None,
        }
    }

    #[test]
    fn retired_aliases_leave_the_catalogue_and_fail_before_transfer() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let models = root.join("models");
        let reject = |c: Component, code: &str| {
            assert!(!available_component(&c), "{}", c.files[0].dest_rel);
            let ids = [c.id.to_owned()];
            let plan = TransferPlan::full(root, &models, vec![c], &ids).unwrap();
            let error = fetch_plan(&plan, &|| panic!("transfer started"), &|_| panic!("progress"),
                || Ok((None, ())), || Ok(()), |_| ()).unwrap_err();
            assert_eq!(error.code, code);
        };
        for dest_rel in [
            "tools/shared/transcribe_engine.dll", "tools/shared/TRANSCRIBE_ENGINE.DLL.json",
            "tools/shared/Transcribe_Engine-CPU.Dll", "tools/shared/transcribe_engine-cpu.dll.JSON",
            "tools/shared/transcribe_engine-vulkan.dll", "tools/shared/TRANSCRIBE_ENGINE-VULKAN.DLL.Json",
        ] {
            reject(candidate("alias", FileSpec { dest_rel, ..PIN }), "invalid_installation");
            let mut marker_only = candidate("alias", PIN);
            marker_only.markers = Box::leak(Box::new([Marker { rel: dest_rel, expect: 1 }]));
            assert!(!available_component(&marker_only), "{dest_rel}");
        }
        reject(candidate("Transcribe-Engine-CPU", PIN), "unknown_component");
        reject(candidate("alias", FileSpec {
            url: "https://example.invalid/Transcribe_Engine-Vulkan.dll?download=1", ..PIN
        }), "invalid_installation");
    }

    #[test]
    fn shared_gguf_and_unrelated_names_remain_available() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let model = candidate("alias", FileSpec {
            url: "https://example.invalid/Cohere-Transcribe.gguf", ..PIN
        });
        assert!(available_component(&model));
        let plan = TransferPlan::full(root, &root.join("models"), vec![model], &["alias".into()]).unwrap();
        assert_eq!(plan.pins()[0].dest_rel, PIN.dest_rel);
        for dest_rel in ["tools/audiocpp_server.exe", "tools/vendor-transcribe_engine-cpu.dll",
            "tools/transcribe_engine-vulkan.dll.json.bak"] {
            assert!(available_component(&candidate("alias", FileSpec { dest_rel, ..PIN })));
        }
    }
}

/// A component as the README tables name it: its id, how much it is needed and its files.
pub struct Download {
    pub id: &'static str,
    pub requirement: Requirement,
    pub files: &'static [FileSpec],
}

/// What the app downloads on Windows, for the README tables of `scripts/readme-downloads.rs`: the components of a
/// computer whose NVIDIA card runs CUDA 13, then the other builds a computer is offered — CUDA 12.9, Vulkan and the
/// processor — whatever card this one has.
#[cfg(windows)]
pub fn windows_downloads() -> Vec<Download> {
    use acpp_server::asset::Build;
    let card_bound = |id: &str| {
        id.starts_with("audiocpp-") || matches!(id, "bsroformer-engine-cuda12" | "qwen3-tts-vulkan" | "qwen3-tts-cuda" | "cuda12-runtime")
    };
    let mut all: Vec<Download> = manifest()
        .into_iter()
        .filter(|c| c.delivery == Delivery::Download && !card_bound(c.id))
        .map(|c| Download {
            id: c.id,
            requirement: c.requirement,
            files: match c.id {
                "higgs-engine" => platform::server_parts(Build::Cuda13).files,
                "llama" => llama_parts(Build::Cuda13).files,
                _ => c.files,
            },
        })
        .collect();
    let other = |id, files| Download { id, requirement: Requirement::Optional, files };
    all.extend([
        other("audiocpp-cuda12", platform::server_parts(Build::Cuda12).files),
        other("audiocpp-vulkan", platform::server_parts(Build::Vulkan).files),
        other("audiocpp-cpu", platform::server_parts(Build::Cpu).files),
        other("cuda12-runtime", platform::CUDA12_RUNTIME.files),
        other("qwen3-tts-cuda13", platform::QWEN_CUDA13.files),
        other("qwen3-tts-cuda12", platform::QWEN_CUDA12.files),
        other("qwen3-tts-vulkan", platform::QWEN_VULKAN.files),
        other("bsroformer-engine-cuda12", platform::BSROFORMER_CUDA12.files),
        other("llama-cuda12", llama_parts(Build::Cuda12).files),
        other("llama-vulkan", llama_parts(Build::Vulkan).files),
        other("llama-cpu", llama_parts(Build::Cpu).files),
    ]);
    all
}

/// The components only audiocpp_server runs: its program and the models no other engine of the studio reads.
mod audio_extras;
pub mod engine_inventory;
pub use audio_extras::{FISH_AUDIO_FILE, VOXCPM2_FILE};

const SERVER_ONLY: &[&str] = &["higgs-engine", "higgs", "higgs-q6_k", "higgs-q4_k_m", "supertonic3", "audio8", "fish-audio", "voxcpm2", "crisperwhisper-turbo"];
