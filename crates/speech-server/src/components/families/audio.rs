use super::*;

pub(super) fn register(registry: &mut Registry, build: Build) {
    if std::env::var_os("SPEECH_STUDIO_AUDIOCPP_SERVER").is_some()
        || cfg!(target_os = "macos") != matches!(build, Build::Metal)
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
    for owner in ["higgs-engine", id] {
        registry.register(Some(owner), Kind::Engine, "audio", "audiocpp", "v1", "server",
            file("server", Root::Tools, &format!("{directory}/{archive}"), Extract::Flat, &[(program, "program")]));
    }
}
