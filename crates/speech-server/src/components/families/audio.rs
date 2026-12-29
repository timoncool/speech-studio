use super::*;

#[cfg(test)]
mod tests;

pub(super) fn register(registry: &mut Registry, build: Build) {
    if cfg!(target_os = "macos") {
        if !cfg!(target_arch = "aarch64") || build != Build::Metal {
            return;
        }
        registry.register(Some("transcribe-engine-cpu"), Kind::Engine, "audio", "transcribe", "0.1.4", "metal",
            file("library", Root::Models, "transcribe-engine-cpu/libtranscribe_engine.dylib", Extract::None, &[]));
    } else if !cfg!(all(target_arch = "x86_64", any(windows, target_os = "linux"))) || build == Build::Metal {
        return;
    }
    register_models(registry);
    registry.register_profiles("audio");
    if std::env::var_os("SPEECH_STUDIO_AUDIOCPP_SERVER").is_some()
    {
        return;
    }
    let (id, directory) = match build {
        Build::Cuda13 => ("audiocpp-cuda13", "audiocpp"),
        Build::Cuda12 => ("audiocpp-cuda12", "audiocpp-cuda12"),
        Build::Cpu => ("audiocpp-cpu", "audiocpp-cpu"),
        Build::Vulkan => ("audiocpp-vulkan", "audiocpp-vulkan"),
        Build::Metal => ("audiocpp-metal", "audiocpp-metal"),
    };
    let (archive, program) = if cfg!(windows) {
        ("_server.zip", "audiocpp_server.exe")
    } else {
        ("_server.tar.gz", "audiocpp_server")
    };
    registry.register(Some(id), Kind::Engine, "audio", "audiocpp", "v1", "server",
        file("server", Root::Tools, &format!("{directory}/{archive}"), Extract::Flat, &[(program, "program")]));
}

fn register_models(registry: &mut Registry) {
    registry.register(Some("audio8"), Kind::Model, "audio", "audio8", "gguf", "q8_0",
        file("weights", Root::Models, &format!("audio8/{}", speech_engines::audio8::GGUF), Extract::None, &[]));
    for model in dub_tcpp::MODELS {
        let quant = match model.id {
            "parakeet-ultra" | "nemotron" => "q8_0",
            "gigaam-v4" => "q6_k",
            "gigaam-multilingual" => "q4_k_m",
            _ => continue,
        };
        registry.register(Some(model.component), Kind::Model, "audio", model.id, "gguf", quant,
            file("weights", Root::Models, &format!("{}/{}", model.dir, model.file), Extract::None, &[]));
    }
    for (unit, quant) in [("higgs", "q8_0"), ("higgs-q6_k", "q6_k"), ("higgs-q4_k_m", "q4_k_m")] {
        bundle(registry, unit, "higgs", "gguf", quant, &format!("higgs-{quant}"), &[
            ("weights", &format!("{quant}.gguf")),
            ("config", "config.json"),
            ("chat-template", "chat_template.jinja"),
            ("tokenizer", "tokenizer.json"),
            ("tokenizer-config", "tokenizer_config.json"),
            ("higgs-audio-v2-tokenizer-config", "higgs_audio_v2_tokenizer_config.json"),
        ]);
    }
    bundle(registry, "crisperwhisper-turbo", "crisperwhisper", "safetensors", "turbo",
        speech_engines::acpp::CRISPERWHISPER_DIR, &[
            ("license", "LICENSE.md"),
            ("readme", "README.md"),
            ("added-tokens", "added_tokens.json"),
            ("config", "config.json"),
            ("generation-config", "generation_config.json"),
            ("merges", "merges.txt"),
            ("weights", "model.safetensors"),
            ("normalizer", "normalizer.json"),
            ("preprocessor-config", "preprocessor_config.json"),
            ("special-tokens-map", "special_tokens_map.json"),
            ("tokenizer", "tokenizer.json"),
            ("tokenizer-config", "tokenizer_config.json"),
            ("vocab", "vocab.json"),
        ]);
}

fn bundle(registry: &mut Registry, unit: &'static str, protocol: &str, abi: &str, variant: &str,
    directory: &str, roles: &[(&str, &str)])
{
    registry.owners.push(Some(unit));
    registry.host.adapters.push(Adapter {
        kind: Kind::Model, family: "audio".into(), protocol: protocol.into(), abi: abi.into(),
        variant: variant.into(), training: None,
        files: roles.iter().map(|(role, name)| {
            file(role, Root::Models, &format!("{directory}/{name}"), Extract::None, &[])
        }).collect(),
    });
}
