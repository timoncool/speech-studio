use super::*;
use speech_setup::voxcpm_runner::{self, MODEL, MODEL_ID, MODEL_REVISION};
use crate::components::packages::Snapshot;

mod release_drama;
mod release_qwen;
mod qwen_native;

#[cfg(test)]
mod tests;

#[test]
fn russian_adapter_is_one_independent_base_pin_and_rejects_a_foreign_layout() {
    use serde_json::{json, Value};
    use speech_engines::qwen::STRESS_UNIT;
    let mut doc: Value = serde_json::from_str(include_str!(
        "../../../../../distribution/components-src/tts.json"
    )).unwrap();
    for key in ["bindings", "extensions", "proofs"] { doc.as_object_mut().unwrap().remove(key); }
    let resolve = |source: &Value, ids: &[&str]| -> anyhow::Result<_> {
        let catalogue = speech_setup::package_catalogue::parse(&serde_json::to_vec(source)?)?;
        Snapshot::fixture(catalogue).resolve(
            if cfg!(target_os = "macos") { Build::Metal } else { Build::Cpu },
            &ids.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &Default::default(), Default::default())
    };
    let selected = resolve(&doc, &[STRESS_UNIT]).unwrap();
    assert_eq!(selected.files().len(), 1);
    let file = &selected.files()[0];
    assert_eq!(file.bytes, 34_908_456);
    assert_eq!(file.sha256, "88a94c0fbe85800d309f94bb9c28d698bf9c86d9494617b6cf4dd996cc13648b");
    for base in ["qwen3-tts", "qwen3-tts-q8_0"] {
        let pair = resolve(&doc, &[base, STRESS_UNIT]).unwrap();
        assert_eq!(pair.files().len(), 3);
        assert_eq!(pair.files().iter().filter(|f| f.role == "codec").count(), 1);
    }
    let mut changed = doc.clone();
    let unit = changed["units"].as_array_mut().unwrap().iter_mut().find(|u| u["unit_id"] == STRESS_UNIT).unwrap();
    unit["releases"][0]["abi"] = json!("gguf");
    assert!(resolve(&changed, &[STRESS_UNIT]).is_err());
    let other = doc["files"].as_array_mut().unwrap().iter_mut().find(|f| f["file_id"] == file.file_id).unwrap();
    other["path"] = json!("qwen3-tts/other.safetensors");
    other["marker"] = other["path"].clone();
    assert!(resolve(&doc, &[STRESS_UNIT]).is_err());
}

type Model = (&'static str, &'static str, &'static str, &'static str, &'static [(&'static str, &'static str)]);

const MODELS: &[Model] = &[
    ("mat-tts-v3", "mat-tts-v3", "safetensors", "int8", &[
            ("config", "mat-tts-v3/config.json"),
            ("weights", "mat-tts-v3/weights/int8.safetensors"),
            ("vocos", "mat-tts-v3/weights/vocos_ru.safetensors"),
            ("prior", "mat-tts-v3/weights/voice_prior_gmm.npz"),
    ]),
    ("mat-tts-v3-campplus", "wespeaker-campplus-lm", "onnx", "campplus", &[
            ("campplus", "mat-tts-v3-campplus/voxceleb_CAM++_LM.onnx"),
    ]),
    ("ruaccent2-dictionary", "ruaccent2", "onnx", "dictionary", &[
            ("accents", "ruaccent2/dictionary/accents.json.gz"),
    ]),
    ("ruaccent2-large-cands", "ruaccent2", "onnx", "large-cands", &[
            ("cands", "ruaccent2/homograph_large/cands.json"),
    ]),
    ("ruaccent2-large", "ruaccent2", "onnx", "large", &[
            ("ctx-multi", "ruaccent2/homograph_large/ctx_multi.onnx"),
    ]),
    ("ruaccent2-large-majority", "ruaccent2", "onnx", "large-majority", &[
            ("majority", "ruaccent2/homograph_large/majority.json"),
    ]),
    ("ruaccent2-large-meta", "ruaccent2", "onnx", "large-meta", &[
            ("meta", "ruaccent2/homograph_large/meta.json"),
    ]),
    ("ruaccent2-large-morph-pick", "ruaccent2", "onnx", "large-morph-pick", &[
            ("morph-pick", "ruaccent2/homograph_large/morph_pick.json.gz"),
    ]),
    ("ruaccent2-large-morphdict", "ruaccent2", "onnx", "large-morphdict", &[
            ("morphdict", "ruaccent2/homograph_large/morphdict.json.gz"),
    ]),
    ("ruaccent2-large-tokenizer-config", "ruaccent2", "onnx", "large-tokenizer-config", &[
            ("tokenizer-config", "ruaccent2/homograph_large/tokenizer/tokenizer_config.json"),
    ]),
    ("ruaccent2-large-tokenizer", "ruaccent2", "onnx", "large-tokenizer", &[
            ("tokenizer", "ruaccent2/homograph_large/tokenizer/tokenizer.json"),
    ]),
    ("ruaccent2-large-var-table", "ruaccent2", "onnx", "large-var-table", &[
            ("var-table", "ruaccent2/homograph_large/var_table.npy"),
    ]),
    ("ruaccent2-large-variants", "ruaccent2", "onnx", "large-variants", &[
            ("variants", "ruaccent2/homograph_large/variants.json"),
    ]),
    ("ruaccent2-medium-cands", "ruaccent2", "onnx", "medium-cands", &[
            ("cands", "ruaccent2/homograph_medium/cands.json"),
    ]),
    ("ruaccent2-medium", "ruaccent2", "onnx", "medium", &[
            ("ctx-multi", "ruaccent2/homograph_medium/ctx_multi.onnx"),
    ]),
    ("ruaccent2-medium-majority", "ruaccent2", "onnx", "medium-majority", &[
            ("majority", "ruaccent2/homograph_medium/majority.json"),
    ]),
    ("ruaccent2-medium-meta", "ruaccent2", "onnx", "medium-meta", &[
            ("meta", "ruaccent2/homograph_medium/meta.json"),
    ]),
    ("ruaccent2-medium-morph-pick", "ruaccent2", "onnx", "medium-morph-pick", &[
            ("morph-pick", "ruaccent2/homograph_medium/morph_pick.json.gz"),
    ]),
    ("ruaccent2-medium-morphdict", "ruaccent2", "onnx", "medium-morphdict", &[
            ("morphdict", "ruaccent2/homograph_medium/morphdict.json.gz"),
    ]),
    ("ruaccent2-medium-tokenizer-config", "ruaccent2", "onnx", "medium-tokenizer-config", &[
            ("tokenizer-config", "ruaccent2/homograph_medium/tokenizer/tokenizer_config.json"),
    ]),
    ("ruaccent2-medium-tokenizer", "ruaccent2", "onnx", "medium-tokenizer", &[
            ("tokenizer", "ruaccent2/homograph_medium/tokenizer/tokenizer.json"),
    ]),
    ("ruaccent2-medium-var-table", "ruaccent2", "onnx", "medium-var-table", &[
            ("var-table", "ruaccent2/homograph_medium/var_table.npy"),
    ]),
    ("ruaccent2-medium-variants", "ruaccent2", "onnx", "medium-variants", &[
            ("variants", "ruaccent2/homograph_medium/variants.json"),
    ]),
    ("ruaccent2-small-cands", "ruaccent2", "onnx", "small-cands", &[
            ("cands", "ruaccent2/homograph_small/cands.json"),
    ]),
    ("ruaccent2-small", "ruaccent2", "onnx", "small", &[
            ("ctx-multi", "ruaccent2/homograph_small/ctx_multi.onnx"),
    ]),
    ("ruaccent2-small-majority", "ruaccent2", "onnx", "small-majority", &[
            ("majority", "ruaccent2/homograph_small/majority.json"),
    ]),
    ("ruaccent2-small-meta", "ruaccent2", "onnx", "small-meta", &[
            ("meta", "ruaccent2/homograph_small/meta.json"),
    ]),
    ("ruaccent2-small-morph-pick", "ruaccent2", "onnx", "small-morph-pick", &[
            ("morph-pick", "ruaccent2/homograph_small/morph_pick.json.gz"),
    ]),
    ("ruaccent2-small-morphdict", "ruaccent2", "onnx", "small-morphdict", &[
            ("morphdict", "ruaccent2/homograph_small/morphdict.json.gz"),
    ]),
    ("ruaccent2-small-tokenizer-config", "ruaccent2", "onnx", "small-tokenizer-config", &[
            ("tokenizer-config", "ruaccent2/homograph_small/tokenizer/tokenizer_config.json"),
    ]),
    ("ruaccent2-small-tokenizer", "ruaccent2", "onnx", "small-tokenizer", &[
            ("tokenizer", "ruaccent2/homograph_small/tokenizer/tokenizer.json"),
    ]),
    ("ruaccent2-small-var-table", "ruaccent2", "onnx", "small-var-table", &[
            ("var-table", "ruaccent2/homograph_small/var_table.npy"),
    ]),
    ("ruaccent2-small-variants", "ruaccent2", "onnx", "small-variants", &[
            ("variants", "ruaccent2/homograph_small/variants.json"),
    ]),
    ("ruaccent2-stress-big-meta", "ruaccent2", "onnx", "stress-big-meta", &[
            ("meta", "ruaccent2/stress_big/meta.json"),
    ]),
    ("ruaccent2-stress-big", "ruaccent2", "onnx", "stress-big", &[
            ("model", "ruaccent2/stress_big/model.onnx"),
    ]),
    ("ruaccent2-patch", "ruaccent2", "onnx", "patch", &[
            ("stress-patch", "ruaccent2/stress_patch.json.gz"),
    ]),
    ("ruaccent2-stress-small-meta", "ruaccent2", "onnx", "stress-small-meta", &[
            ("meta", "ruaccent2/stress_small/meta.json"),
    ]),
    ("ruaccent2-stress-small", "ruaccent2", "onnx", "stress-small", &[
            ("model", "ruaccent2/stress_small/model.onnx"),
    ]),
    ("qwen3-tts-codec", "qwen-12hz", "gguf", "codec", &[
            ("codec", "qwen3-tts/qwen-tokenizer-12hz-Q8_0.gguf"),
    ]),
    ("qwen3-tts", "audiocpp-qwen", "gguf", "q4_k_m", &[
            ("base", "qwen3-tts/qwen-talker-1.7b-base-Q4_K_M.gguf"),
    ]),
    ("qwen3-tts-ru-stress", "audiocpp-qwen", "base-1.7b-lora-r16-alpha32", "ru-stress", &[
            ("stress", "qwen3-tts/qwen-talker-1.7b-base-ru-stress-lora.safetensors"),
    ]),
    ("qwen3-tts-customvoice", "qwentts", "7", "q4_k_m", &[
            ("customvoice", "qwen3-tts/qwen-talker-1.7b-customvoice-Q4_K_M.gguf"),
    ]),
    ("qwen3-tts-design", "qwentts", "7", "q4_k_m", &[
            ("voicedesign", "qwen3-tts/qwen-talker-1.7b-voicedesign-Q4_K_M.gguf"),
    ]),
    ("qwen3-tts-q8_0", "audiocpp-qwen", "gguf", "q8_0", &[
            ("base", "qwen3-tts/qwen-talker-1.7b-base-Q8_0.gguf"),
    ]),
    ("qwen3-tts-customvoice-q8_0", "qwentts", "7", "q8_0", &[
            ("customvoice", "qwen3-tts/qwen-talker-1.7b-customvoice-Q8_0.gguf"),
    ]),
    ("qwen3-tts-design-q8_0", "qwentts", "7", "q8_0", &[
            ("voicedesign", "qwen3-tts/qwen-talker-1.7b-voicedesign-Q8_0.gguf"),
    ]),
    ("supertonic3", "audiocpp-supertonic", "onnx", "int8", &[
            ("license", "supertonic3/LICENSE"),
            ("duration", "supertonic3/onnx/duration_predictor.onnx"),
            ("encoder", "supertonic3/onnx/text_encoder.onnx"),
            ("config", "supertonic3/onnx/tts.json"),
            ("unicode", "supertonic3/onnx/unicode_indexer.json"),
            ("estimator", "supertonic3/onnx/vector_estimator.onnx"),
            ("vocoder", "supertonic3/onnx/vocoder.onnx"),
            ("f1", "supertonic3/voice_styles/F1.json"),
            ("f2", "supertonic3/voice_styles/F2.json"),
            ("f3", "supertonic3/voice_styles/F3.json"),
            ("f4", "supertonic3/voice_styles/F4.json"),
            ("f5", "supertonic3/voice_styles/F5.json"),
            ("m1", "supertonic3/voice_styles/M1.json"),
            ("m2", "supertonic3/voice_styles/M2.json"),
            ("m3", "supertonic3/voice_styles/M3.json"),
            ("m4", "supertonic3/voice_styles/M4.json"),
            ("m5", "supertonic3/voice_styles/M5.json"),
    ]),
    ("ruaccent", "ruaccent", "onnx", "tiny2", &[
            ("accents", "ruaccent/dictionary/accents.json.gz"),
            ("omographs", "ruaccent/dictionary/omographs.json.gz"),
            ("yo-homographs", "ruaccent/dictionary/yo_homographs.json.gz"),
            ("yo-words", "ruaccent/dictionary/yo_words.json.gz"),
            ("config", "ruaccent/nn/nn_accent/config.json"),
            ("accent", "ruaccent/nn/nn_accent/model.onnx"),
            ("vocab", "ruaccent/nn/nn_accent/vocab.txt"),
            ("tiny-model", "ruaccent/nn/nn_omograph/tiny2/model.onnx"),
            ("tiny-tokenizer", "ruaccent/nn/nn_omograph/tiny2/tokenizer.json"),
    ]),
    ("ruaccent-omograph-big", "ruaccent", "onnx", "big-poetry", &[
            ("big-model", "ruaccent/nn/nn_omograph/big_poetry/model.onnx"),
            ("big-tokenizer", "ruaccent/nn/nn_omograph/big_poetry/tokenizer.json"),
    ]),
];


pub(super) const CUDA: &str = if cfg!(windows) {
    "models/qwen3-tts/ggml-cuda.dll"
} else {
    "models/qwen3-tts/libggml-cuda.so"
};

pub(super) fn register(registry: &mut Registry, build: Build) {
    release_drama::register(registry);
    if voxcpm_runner::SUPPORTED {
        registry.register(Some(MODEL_ID), Kind::Model, "tts", "voxr-voxcpm2", "gguf", "q8_0",
            file("weights", Root::Models, MODEL.dest_rel.strip_prefix("models/").unwrap(), Extract::None, &[]));
    }
    for &(owner, protocol, abi, variant, roles) in MODELS {
        if protocol == "qwentts" && !release_qwen::native_supported(&registry.host, build) {
            continue;
        }
        registry.owners.push(Some(owner));
        registry.host.adapters.push(Adapter {
            kind: Kind::Model, family: "tts".into(), protocol: protocol.into(),
            abi: abi.into(), variant: variant.into(), training: None,
            files: roles.iter().map(|(role, path)| file(role, Root::Models, path, Extract::None, &[])).collect(),
        });
    }
    // Different pins cannot share a transport path within a catalogue.
    // Keep the ABI and the exact file name fixed, and scope the transport
    // to its signed owner/release. Receipts restore the stable local layout.
    for &(owner, protocol, abi, variant, roles) in MODELS {
        if !owner.starts_with("qwen3-tts") || roles.len() != 1
            || protocol == "qwentts" && !release_qwen::native_supported(&registry.host, build) {
            continue;
        }
        let (role, name) = roles[0];
        if let Some(tail) = name.strip_prefix("qwen3-tts/") {
            registry.register(Some(owner), Kind::Model, "tts", protocol, abi, variant,
                file(role, Root::Models,
                    &format!("modules/{{unit_id}}/{{release_id}}/qwen3-tts/{tail}"), Extract::None, &[]));
        }
    }
    registry.register_profiles("tts");
    release_qwen::register_module(registry, build);
    qwen_native::register(registry);
    if build == Build::Vulkan && release_qwen::native_supported(&registry.host, build) {
        let path = if cfg!(windows) { "qwen3-tts/ggml-vulkan.dll" } else { "qwen3-tts/libggml-vulkan.so" };
        registry.register(Some("qwen3-tts-vulkan"), Kind::Engine, "tts", "qwen3-tts", "ggml", "vulkan",
            file("module", Root::Models, path, Extract::None, &[]));
    }
}

impl Snapshot {
    pub(crate) fn voxcpm_model_revision(&self) -> anyhow::Result<&'static str> {
        let selection = self.resolve(Build::Cpu, &[MODEL_ID.into()],
            &Default::default(), Default::default())?;
        let [choice] = selection.choices() else { anyhow::bail!("unexpected_dependency") };
        let [file] = selection.files() else { anyhow::bail!("unexpected_layout") };
        let [build] = selection.builds() else { anyhow::bail!("unexpected_build") };
        anyhow::ensure!(choice.release_id == MODEL_REVISION && build.os == "windows"
            && build.arch == "x86_64" && build.backend == "cpu" && build.needs.is_empty()
            && file.root.destination(&file.path) == MODEL.dest_rel && file.marker_bytes() == Some(MODEL.size)
            && file.sha256 == MODEL.sha256 && file.url == MODEL.url
            && file.mirrors.iter().all(|url| *url == speech_setup::mirror_url(MODEL.url)),
            "voxcpm_model_pin_mismatch");
        Ok(MODEL_REVISION)
    }
}
