# Experimental native VoxCPM 1.5

This branch adds a Rust adapter and a command-line smoke test for the separate ggml-based [VoxCPM.cpp](https://github.com/bluryar/VoxCPM.cpp) runtime. The existing Speech Studio engine catalog and production audio.cpp configuration are unchanged. This is not yet a selectable desktop engine.

## Why a separate runtime?

The audio.cpp documentation for family voxcpm1 describes the original 0.5B, 16 kHz model, not the 44.1 kHz VoxCPM1.5 checkpoint. OpenBMB's [deployment guide](https://voxcpm.readthedocs.io/en/latest/deployment/voxcpm_cpp.html) explicitly documents VoxCPM.cpp support for 1.5. Its CLI exposes the same CFG and inference timestep settings as the original Python application. Do not substitute 0.5B weights or pass a PyTorch checkpoint to the native executable.

## Windows smoke test

Prerequisites: Git, CMake, a C++17 compiler, the Rust toolchain required by Speech Studio, and CUDA Toolkit for a CUDA build. The upstream build instructions take precedence if they change. In a separate development directory, build the native runtime:

```powershell
git clone https://github.com/bluryar/VoxCPM.cpp.git
cd VoxCPM.cpp
cmake -B build -DVOXCPM_BUILD_TESTS=OFF -DVOXCPM_BUILD_BENCHMARK=OFF
cmake --build build --config Release
```

For CUDA, use a separate build directory with -DVOXCPM_CUDA=ON and the CUDA architecture matching your GPU; do not blindly select architecture 89. Locate the resulting voxcpm_tts.exe (the exact path depends on the CMake generator). Download voxcpm1.5-q8_0-audiovae-f16.gguf from https://huggingface.co/bluryar/VoxCPM-GGUF. Record the source revision, model revision and SHA-256 before packaging. No executable or model weights are bundled or automatically downloaded by this experimental adapter.

From the Speech Studio checkout on feature/voxcpm-native, replace the placeholder paths:

```powershell
cargo test -p speech-server --lib voxcpm_native
cargo run -p speech-server --release --example voxcpm_native_smoke -- "C:\path\to\voxcpm_tts.exe" "C:\path\to\voxcpm1.5-q8_0-audiovae-f16.gguf" "native.wav" cpu "The native voice engine is working."
```

For cloning, supply a reference WAV you have permission to use and its exact transcript as the final two arguments. Select cuda instead of cpu only if the runtime was built for CUDA:

```powershell
cargo run -p speech-server --release --example voxcpm_native_smoke -- "C:\path\to\voxcpm_tts.exe" "C:\path\to\voxcpm1.5-q8_0-audiovae-f16.gguf" "clone.wav" cuda "This is a native voice cloning test." "C:\path\to\reference.wav" "Exact words from the reference recording."
```

Expected: nonempty mono 44.1 kHz WAV, plus audio duration, cold generation time and real-time factor. The example refuses to overwrite an existing output. The Rust module validates the original application's CFG 1–3 and inference step 4–30 ranges; the example uses its defaults (2 and 10). The adapter does not implement the Python app's optional denoising or text normalization.

## Acceptance gate and next work

- Build the unmodified main branch and then this branch; run the adapter unit tests.
- Smoke-test plain TTS and cloned TTS with actual 1.5 GGUF on CPU and the intended GPU. Listen for glitches and verify voice similarity. This has not yet been run on actual hardware.
- Measure the original Python 1.5 implementation and the native implementation with identical reference and text, CFG and steps. Record GPU, precision, versions, reference length, output duration, cold time, warm time and VRAM. A quantized native model is not an identical precision comparison.
- The first adapter launches one process per request (cold model load); this is deliberately a validation path, not the final performance architecture. It does not yet provide cancellation, timeout, streaming or a warm model.
- Evaluate a persistent local sidecar or native library interface. Preserve CFG/step controls, lifecycle, cancellation and the selected device. Register the new engine in the capability manifest and TTS dispatch only after validating those contracts.
- Wire the UI, model installation and pinned hashes, voice library, export and Windows packaging. Review runtime and model licences before distribution. Keep existing engines operational.

This is experimental code, not a tested release. No desktop build or native benchmark result is claimed.
