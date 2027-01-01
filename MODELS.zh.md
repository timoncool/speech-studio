<a id="models-zh"></a>
# 模型与引擎

[README](README.zh.md) · [English](MODELS.md#models-en) · [Русский](MODELS.ru.md#models-ru) · [中文](MODELS.zh.md#models-zh) · [Español](MODELS.es.md#models-es) · [Português](MODELS.pt.md#models-pt) · [Français](MODELS.fr.md#models-fr) · [Türkçe](MODELS.tr.md#models-tr)

本目录介绍 Speech Studio 使用的模型、引擎和辅助文件。请在应用中选择功能和设备；可用性取决于已安装组件、平台和所选后端。下方每个已发布组件均列出来源和固定版本；大小与路径以对应构建为准。

[Windows 下载](#downloads) · [引擎与设备](#devices) · [模型许可](#terms) · [性能实测](#speed)

## 下载与依赖项

首次运行面板会下载选定的组件。如果无法访问 Hugging Face，请在**设置 → 网络**中配置代理。已有的匹配文件可通过**从文件夹导入**提供；受管理的归档有各自的安装流程。应用会按固定的哈希校验文件。请选择适合操作系统和设备的构建。

模型权重不是运行模型的引擎。有些模型还需要共享文件：例如 Qwen3-TTS 的 Q4 和 Q8 都使用同一个 12 Hz 编解码器。应用可以导入匹配的已有文件；压缩包和受管理组件遵循各自的安装流程。

## 如何选择模型

- **参考音频合成** — VoxCPM2 可生成 48 kHz 音频。中文和英文可试用 IndexTTS2，标注重音的俄语可选 Mat-TTS v3。
- **转写和听写** — TinyASR 通过 audio.cpp 运行。从 12 个语言包中选择支持目标语言的一个即可。中文请选择 ZH。
- **语音对话** — Haru 4B Q8 支持实验性流式语音回复。SAVA 可检测说话结束的时间。
- **训练** — 训练 VoxCPM2 LoRA 需要专用 Q8 权重和 voxr，运行环境为 Windows x64、CUDA 13 和 SM 89 显卡。

**TinyASR · 语言包**

AR · EN-ES-IT-PT · EN-FA · EN-KM · EN-RU-UK · FR-DE · HI-MR-UR · ID-MS · PL-CS-SK · TR-AZ · UZ · ZH

**其他识别模型**

Parakeet TDT v3 · Parakeet Ultra · GigaAM v4 · GigaAM Multilingual v2 · Nemotron 3.5 · Nemotron Labs Unified ASR 0.6B · Cohere Transcribe 2.0 / Nano · CrisperWhisper Turbo

**暂不可安装** — AmphionLive 9B FP8 ([components.json](docs/components/1/components.json), `amphionlive_9b_fp8`, `withdrawn`).

<a id="devices"></a>
## 引擎与设备

所选路径决定组件在本机如何运行以及需要哪种后端。Qwen3-TTS Base 使用 audio.cpp；CustomVoice 和 VoiceDesign 使用 qwentts.cpp。RUAccent2 为兼容引擎处理俄语文本，它不是语音模型。已验证的构建与平台见下方各条目。

<a id="downloads"></a>
## Windows 下载

<!-- downloads:start -->
| 组件 | 必要性 | 文件（直接链接） | 大小 | 存放位置 |
|---|---|---|---|---|
| Higgs Audio v3 Q8_0 | 必需 | [q8_0.gguf](https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q8_0/q8_0.gguf) → `models\higgs-q8_0\q8_0.gguf`<br>[config.json](https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q8_0/config.json) → `models\higgs-q8_0\config.json`<br>[chat_template.jinja](https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q8_0/chat_template.jinja) → `models\higgs-q8_0\chat_template.jinja`<br>[tokenizer.json](https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q8_0/tokenizer.json) → `models\higgs-q8_0\tokenizer.json`<br>[tokenizer_config.json](https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q8_0/tokenizer_config.json) → `models\higgs-q8_0\tokenizer_config.json`<br>[higgs_audio_v2_tokenizer_config.json](https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q8_0/higgs_audio_v2_tokenizer_config.json) → `models\higgs-q8_0\higgs_audio_v2_tokenizer_config.json` | 5.5 GB | 原样放入，路径见箭头后 |
| Mat-TTS v3 RU INT8 (OpenRAIL) | 可选 | [config.json](https://huggingface.co/matreek/mat-tts-v3/resolve/221edba97e34718eef57f7ed257f6c8002f7acfe/config.json) → `models\mat-tts-v3\config.json`<br>[int8.safetensors](https://huggingface.co/matreek/mat-tts-v3/resolve/221edba97e34718eef57f7ed257f6c8002f7acfe/weights/int8.safetensors) → `models\mat-tts-v3\weights\int8.safetensors`<br>[vocos_ru.safetensors](https://huggingface.co/matreek/mat-tts-v3/resolve/221edba97e34718eef57f7ed257f6c8002f7acfe/weights/vocos_ru.safetensors) → `models\mat-tts-v3\weights\vocos_ru.safetensors`<br>[voice_prior_gmm.npz](https://huggingface.co/matreek/mat-tts-v3/resolve/221edba97e34718eef57f7ed257f6c8002f7acfe/weights/voice_prior_gmm.npz) → `models\mat-tts-v3\weights\voice_prior_gmm.npz` | 482 MB | 原样放入，路径见箭头后 |
| Mat-TTS v3 RU · WeSpeaker CAM++ LM (Apache-2.0) | 可选 | [voxceleb_CAM++_LM.onnx](https://huggingface.co/Wespeaker/wespeaker-voxceleb-campplus-LM/resolve/c5e01c6fcffcce160861e7e79782828320192b5c/voxceleb_CAM++_LM.onnx) → `models\mat-tts-v3-campplus\voxceleb_CAM++_LM.onnx` | 29 MB | 原样放入，路径见箭头后 |
| Audio8 TTS Realistic-Air Q8_0 | 可选 | [Audio8-TTS-Realistic-Air-Q8_0.gguf](https://huggingface.co/Hansda/Audio8-TTS-Realistic-Air-GGUF/resolve/10f8bcf54be8b20b53abaaa1a074a62b34089ab2/Audio8-TTS-Realistic-Air-Q8_0.gguf) → `models\audio8\Audio8-TTS-Realistic-Air-Q8_0.gguf` | 1.5 GB | 原样放入，路径见箭头后 |
| audio.cpp server, CUDA 13 | 必需 | [audiocpp-server-win-cuda13-x64.zip](https://github.com/timoncool/audio.cpp/releases/download/server-b257ecbf/audiocpp-server-win-cuda13-x64.zip) | 142 MB | 解压文件（不含子文件夹）到 `tools\audiocpp\` |
| Gemma-4 12B QAT q4_0 + vision | 可选 | [gemma-4-12b-it-qat-q4_0.gguf](https://huggingface.co/google/gemma-4-12b-it-qat-q4_0-gguf/resolve/2b318d6ebebf093f50ca4376e858325f10703358/gemma-4-12b-it-qat-q4_0.gguf) → `models\mt\gemma-4-12b-it-qat-q4_0.gguf`<br>[mmproj-gemma-4-12b-it-qat-q4_0.gguf](https://huggingface.co/google/gemma-4-12b-it-qat-q4_0-gguf/resolve/2b318d6ebebf093f50ca4376e858325f10703358/mmproj-gemma-4-12b-it-qat-q4_0.gguf) → `models\mt\mmproj-gemma-4-12b-it-qat-q4_0.gguf` | 7.2 GB | 原样放入，路径见箭头后 |
| Gemma-4 12B Q5_K_M + vision | 可选 | [gemma-4-12b-it-Q5_K_M.gguf](https://huggingface.co/unsloth/gemma-4-12b-it-GGUF/resolve/d997c805aafe035a8024f961c6e1afd6b30d79a5/gemma-4-12b-it-Q5_K_M.gguf) → `models\mt-q5_0\gemma-4-12b-it-Q5_K_M.gguf`<br>[mmproj-F16.gguf](https://huggingface.co/unsloth/gemma-4-12b-it-GGUF/resolve/d997c805aafe035a8024f961c6e1afd6b30d79a5/mmproj-F16.gguf) → `models\mt-q5_0\mmproj-F16.gguf` | 8.6 GB | 原样放入，路径见箭头后 |
| Gemma-4 12B Q6_K + vision | 可选 | [gemma-4-12b-it-Q6_K.gguf](https://huggingface.co/unsloth/gemma-4-12b-it-GGUF/resolve/d997c805aafe035a8024f961c6e1afd6b30d79a5/gemma-4-12b-it-Q6_K.gguf) → `models\mt-q6_k\gemma-4-12b-it-Q6_K.gguf`<br>[mmproj-F16.gguf](https://huggingface.co/unsloth/gemma-4-12b-it-GGUF/resolve/d997c805aafe035a8024f961c6e1afd6b30d79a5/mmproj-F16.gguf) → `models\mt-q6_k\mmproj-F16.gguf` | 10.0 GB | 原样放入，路径见箭头后 |
| Gemma-4 12B Q8_0 + vision | 可选 | [gemma-4-12b-it-Q8_0.gguf](https://huggingface.co/unsloth/gemma-4-12b-it-GGUF/resolve/d997c805aafe035a8024f961c6e1afd6b30d79a5/gemma-4-12b-it-Q8_0.gguf) → `models\mt-q8_0\gemma-4-12b-it-Q8_0.gguf`<br>[mmproj-F16.gguf](https://huggingface.co/unsloth/gemma-4-12b-it-GGUF/resolve/d997c805aafe035a8024f961c6e1afd6b30d79a5/mmproj-F16.gguf) → `models\mt-q8_0\mmproj-F16.gguf` | 12.8 GB | 原样放入，路径见箭头后 |
| Parakeet-TDT 0.6B v3 Q8_0 | 必需 | [parakeet-tdt-0.6b-v3-Q8_0.gguf](https://huggingface.co/handy-computer/parakeet-tdt-0.6b-v3-gguf/resolve/d8d8c32cb2017c57e5307767343e97870f8a7f53/parakeet-tdt-0.6b-v3-Q8_0.gguf) → `models\asr-gguf-parakeet-v3\parakeet-tdt-0.6b-v3-Q8_0.gguf` | 740 MB | 原样放入，路径见箭头后 |
| Higgs Audio v3 Q6_K | 可选 | [q6_k.gguf](https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q6_k/q6_k.gguf) → `models\higgs-q6_k\q6_k.gguf`<br>[config.json](https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q6_k/config.json) → `models\higgs-q6_k\config.json`<br>[chat_template.jinja](https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q6_k/chat_template.jinja) → `models\higgs-q6_k\chat_template.jinja`<br>[tokenizer.json](https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q6_k/tokenizer.json) → `models\higgs-q6_k\tokenizer.json`<br>[tokenizer_config.json](https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q6_k/tokenizer_config.json) → `models\higgs-q6_k\tokenizer_config.json`<br>[higgs_audio_v2_tokenizer_config.json](https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q6_k/higgs_audio_v2_tokenizer_config.json) → `models\higgs-q6_k\higgs_audio_v2_tokenizer_config.json` | 5.0 GB | 原样放入，路径见箭头后 |
| Higgs Audio v3 Q4_K_M | 可选 | [q4_k_m.gguf](https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q4_k_m/q4_k_m.gguf) → `models\higgs-q4_k_m\q4_k_m.gguf`<br>[config.json](https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q4_k_m/config.json) → `models\higgs-q4_k_m\config.json`<br>[chat_template.jinja](https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q4_k_m/chat_template.jinja) → `models\higgs-q4_k_m\chat_template.jinja`<br>[tokenizer.json](https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q4_k_m/tokenizer.json) → `models\higgs-q4_k_m\tokenizer.json`<br>[tokenizer_config.json](https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q4_k_m/tokenizer_config.json) → `models\higgs-q4_k_m\tokenizer_config.json`<br>[higgs_audio_v2_tokenizer_config.json](https://huggingface.co/drbaph/Higgs-Audio-v3-Studio/resolve/c6e9db5a2062c15accc1b9bfa54d927bbdb124dc/models/higgs-q4_k_m/higgs_audio_v2_tokenizer_config.json) → `models\higgs-q4_k_m\higgs_audio_v2_tokenizer_config.json` | 4.1 GB | 原样放入，路径见箭头后 |
| Fish Audio Drama 3 Q4 + drama_engine (6 GB+ GPU, 32 GB RAM under 24 GB) | 可选 | [.gitattributes](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/.gitattributes) → `models\drama3\.gitattributes`<br>[LICENSE](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/LICENSE) → `models\drama3\LICENSE`<br>[NOTICE](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/NOTICE) → `models\drama3\NOTICE`<br>[README.md](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/README.md) → `models\drama3\README.md`<br>[codec.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/codec.safetensors) → `models\drama3\codec.safetensors`<br>[drama.json](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/drama.json) → `models\drama3\drama.json`<br>[globals.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/globals.safetensors) → `models\drama3\globals.safetensors`<br>[layer00.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer00.safetensors) → `models\drama3\layer00.safetensors`<br>[layer01.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer01.safetensors) → `models\drama3\layer01.safetensors`<br>[layer02.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer02.safetensors) → `models\drama3\layer02.safetensors`<br>[layer03.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer03.safetensors) → `models\drama3\layer03.safetensors`<br>[layer04.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer04.safetensors) → `models\drama3\layer04.safetensors`<br>[layer05.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer05.safetensors) → `models\drama3\layer05.safetensors`<br>[layer06.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer06.safetensors) → `models\drama3\layer06.safetensors`<br>[layer07.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer07.safetensors) → `models\drama3\layer07.safetensors`<br>[layer08.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer08.safetensors) → `models\drama3\layer08.safetensors`<br>[layer09.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer09.safetensors) → `models\drama3\layer09.safetensors`<br>[layer10.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer10.safetensors) → `models\drama3\layer10.safetensors`<br>[layer11.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer11.safetensors) → `models\drama3\layer11.safetensors`<br>[layer12.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer12.safetensors) → `models\drama3\layer12.safetensors`<br>[layer13.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer13.safetensors) → `models\drama3\layer13.safetensors`<br>[layer14.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer14.safetensors) → `models\drama3\layer14.safetensors`<br>[layer15.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer15.safetensors) → `models\drama3\layer15.safetensors`<br>[layer16.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer16.safetensors) → `models\drama3\layer16.safetensors`<br>[layer17.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer17.safetensors) → `models\drama3\layer17.safetensors`<br>[layer18.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer18.safetensors) → `models\drama3\layer18.safetensors`<br>[layer19.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer19.safetensors) → `models\drama3\layer19.safetensors`<br>[layer20.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer20.safetensors) → `models\drama3\layer20.safetensors`<br>[layer21.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer21.safetensors) → `models\drama3\layer21.safetensors`<br>[layer22.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer22.safetensors) → `models\drama3\layer22.safetensors`<br>[layer23.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer23.safetensors) → `models\drama3\layer23.safetensors`<br>[layer24.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer24.safetensors) → `models\drama3\layer24.safetensors`<br>[layer25.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer25.safetensors) → `models\drama3\layer25.safetensors`<br>[layer26.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer26.safetensors) → `models\drama3\layer26.safetensors`<br>[layer27.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer27.safetensors) → `models\drama3\layer27.safetensors`<br>[layer28.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer28.safetensors) → `models\drama3\layer28.safetensors`<br>[layer29.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer29.safetensors) → `models\drama3\layer29.safetensors`<br>[layer30.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer30.safetensors) → `models\drama3\layer30.safetensors`<br>[layer31.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer31.safetensors) → `models\drama3\layer31.safetensors`<br>[layer32.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer32.safetensors) → `models\drama3\layer32.safetensors`<br>[layer33.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer33.safetensors) → `models\drama3\layer33.safetensors`<br>[layer34.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer34.safetensors) → `models\drama3\layer34.safetensors`<br>[layer35.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer35.safetensors) → `models\drama3\layer35.safetensors`<br>[layer36.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer36.safetensors) → `models\drama3\layer36.safetensors`<br>[layer37.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer37.safetensors) → `models\drama3\layer37.safetensors`<br>[layer38.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer38.safetensors) → `models\drama3\layer38.safetensors`<br>[layer39.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer39.safetensors) → `models\drama3\layer39.safetensors`<br>[tokenizer.json](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/tokenizer.json) → `models\drama3\tokenizer.json`<br>[tower.safetensors](https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/tower.safetensors) → `models\drama3\tower.safetensors`<br>[drama_engine.dll](https://github.com/timoncool/drama-rs/releases/download/engine-0.1.3/drama_engine.dll) → `models\drama-engine\drama_engine.dll` | 23.0 GB | 原样放入，路径见箭头后 |
| Supertonic 3 int8 | 可选 | [LICENSE](https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/LICENSE) → `models\supertonic3\LICENSE`<br>[duration_predictor.onnx](https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/onnx/duration_predictor.onnx) → `models\supertonic3\onnx\duration_predictor.onnx`<br>[text_encoder.onnx](https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/onnx/text_encoder.onnx) → `models\supertonic3\onnx\text_encoder.onnx`<br>[vector_estimator.onnx](https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/onnx/vector_estimator.onnx) → `models\supertonic3\onnx\vector_estimator.onnx`<br>[vocoder.onnx](https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/onnx/vocoder.onnx) → `models\supertonic3\onnx\vocoder.onnx`<br>[tts.json](https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/onnx/tts.json) → `models\supertonic3\onnx\tts.json`<br>[unicode_indexer.json](https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/onnx/unicode_indexer.json) → `models\supertonic3\onnx\unicode_indexer.json`<br>[F1.json](https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/voice_styles/F1.json) → `models\supertonic3\voice_styles\F1.json`<br>[F2.json](https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/voice_styles/F2.json) → `models\supertonic3\voice_styles\F2.json`<br>[F3.json](https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/voice_styles/F3.json) → `models\supertonic3\voice_styles\F3.json`<br>[F4.json](https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/voice_styles/F4.json) → `models\supertonic3\voice_styles\F4.json`<br>[F5.json](https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/voice_styles/F5.json) → `models\supertonic3\voice_styles\F5.json`<br>[M1.json](https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/voice_styles/M1.json) → `models\supertonic3\voice_styles\M1.json`<br>[M2.json](https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/voice_styles/M2.json) → `models\supertonic3\voice_styles\M2.json`<br>[M3.json](https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/voice_styles/M3.json) → `models\supertonic3\voice_styles\M3.json`<br>[M4.json](https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/voice_styles/M4.json) → `models\supertonic3\voice_styles\M4.json`<br>[M5.json](https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/voice_styles/M5.json) → `models\supertonic3\voice_styles\M5.json` | 108 MB | 原样放入，路径见箭头后 |
| Qwen3-TTS engine (qwen.dll) and codec | 可选 | [qwen-tokenizer-12hz-Q8_0.gguf](https://huggingface.co/Serveurperso/Qwen3-TTS-GGUF/resolve/b7ee2e8c7459c3bea99da23e3d178125a7d1713c/qwen-tokenizer-12hz-Q8_0.gguf) → `models\qwen3-tts\qwen-tokenizer-12hz-Q8_0.gguf`<br>[qwen-windows-x64.zip](https://github.com/timoncool/qwentts.cpp/releases/download/engine-0.2.2/qwen-windows-x64.zip) | 295 MB | 原样放入，路径见箭头后<br>解压文件（不含子文件夹）到 `models\qwen3-tts\` |
| Qwen3-TTS 1.7B Q4_K_M (CustomVoice + Base) | 可选 | [qwen-talker-1.7b-customvoice-Q4_K_M.gguf](https://huggingface.co/Serveurperso/Qwen3-TTS-GGUF/resolve/b7ee2e8c7459c3bea99da23e3d178125a7d1713c/qwen-talker-1.7b-customvoice-Q4_K_M.gguf) → `models\qwen3-tts\qwen-talker-1.7b-customvoice-Q4_K_M.gguf`<br>[qwen-talker-1.7b-base-Q4_K_M.gguf](https://huggingface.co/Serveurperso/Qwen3-TTS-GGUF/resolve/b7ee2e8c7459c3bea99da23e3d178125a7d1713c/qwen-talker-1.7b-base-Q4_K_M.gguf) → `models\qwen3-tts\qwen-talker-1.7b-base-Q4_K_M.gguf` | 2.4 GB | 原样放入，路径见箭头后 |
| Qwen3-TTS 1.7B Q8_0 (CustomVoice + Base) | 可选 | [qwen-talker-1.7b-customvoice-Q8_0.gguf](https://huggingface.co/Serveurperso/Qwen3-TTS-GGUF/resolve/b7ee2e8c7459c3bea99da23e3d178125a7d1713c/qwen-talker-1.7b-customvoice-Q8_0.gguf) → `models\qwen3-tts\qwen-talker-1.7b-customvoice-Q8_0.gguf`<br>[qwen-talker-1.7b-base-Q8_0.gguf](https://huggingface.co/Serveurperso/Qwen3-TTS-GGUF/resolve/b7ee2e8c7459c3bea99da23e3d178125a7d1713c/qwen-talker-1.7b-base-Q8_0.gguf) → `models\qwen3-tts\qwen-talker-1.7b-base-Q8_0.gguf` | 4.1 GB | 原样放入，路径见箭头后 |
| Qwen3-TTS VoiceDesign Q4_K_M | 可选 | [qwen-talker-1.7b-voicedesign-Q4_K_M.gguf](https://huggingface.co/Serveurperso/Qwen3-TTS-GGUF/resolve/b7ee2e8c7459c3bea99da23e3d178125a7d1713c/qwen-talker-1.7b-voicedesign-Q4_K_M.gguf) → `models\qwen3-tts\qwen-talker-1.7b-voicedesign-Q4_K_M.gguf` | 1.2 GB | 原样放入，路径见箭头后 |
| Qwen3-TTS VoiceDesign Q8_0 | 可选 | [qwen-talker-1.7b-voicedesign-Q8_0.gguf](https://huggingface.co/Serveurperso/Qwen3-TTS-GGUF/resolve/b7ee2e8c7459c3bea99da23e3d178125a7d1713c/qwen-talker-1.7b-voicedesign-Q8_0.gguf) → `models\qwen3-tts\qwen-talker-1.7b-voicedesign-Q8_0.gguf` | 2.0 GB | 原样放入，路径见箭头后 |
| Qwen3-TTS Russian stress LoRA | 可选 | [adapter.safetensors](https://huggingface.co/siriusfreak/qwen3-tts-12hz-1.7b-ru-stress-cf/resolve/c16b3af3db3095120efc1ebb73f6522442bcb3b1/lora/adapter.safetensors) → `models\qwen3-tts\qwen-talker-1.7b-base-ru-stress-lora.safetensors` | 35 MB | 原样放入，路径见箭头后 |
| Parakeet Ultra 0.6B Q8_0 (Moondream) | 可选 | [parakeet-ultra-Q8_0.gguf](https://huggingface.co/handy-computer/parakeet-ultra-gguf/resolve/a1539be1b849ea7463b88343e5277b373d0c4ea9/parakeet-ultra-Q8_0.gguf) → `models\asr-gguf-parakeet-ultra\parakeet-ultra-Q8_0.gguf` | 740 MB | 原样放入，路径见箭头后 |
| Nemotron 3.5 ASR 0.6B Q8_0 (NVIDIA) | 可选 | [nemotron-3.5-asr-streaming-0.6b-Q8_0.gguf](https://huggingface.co/handy-computer/nemotron-3.5-asr-streaming-0.6b-gguf/resolve/53ce288f69326b415aeef030cfcb02a08a8096dd/nemotron-3.5-asr-streaming-0.6b-Q8_0.gguf) → `models\asr-gguf-nemotron\nemotron-3.5-asr-streaming-0.6b-Q8_0.gguf` | 751 MB | 原样放入，路径见箭头后 |
| GigaAM v4 Q6_K (Russian, Sber) | 可选 | [gigaam-v4-e2e-rnnt-Q6_K.gguf](https://huggingface.co/handy-computer/gigaam-v4-e2e-rnnt-gguf/resolve/442d9ac7b0e71f6db48ad8021600a51bf48509c8/gigaam-v4-e2e-rnnt-Q6_K.gguf) → `models\asr-gguf-gigaam-v4\gigaam-v4-e2e-rnnt-Q6_K.gguf` | 198 MB | 原样放入，路径见箭头后 |
| GigaAM Multilingual v2 Q4_K_M (21 languages, Sber) | 可选 | [gigaam-multilingual-v2-e2e-rnnt-Q4_K_M.gguf](https://huggingface.co/handy-computer/gigaam-multilingual-v2-e2e-rnnt-gguf/resolve/900498822f139362454a97a487a9e9778ca57b01/gigaam-multilingual-v2-e2e-rnnt-Q4_K_M.gguf) → `models\asr-gguf-gigaam-multilingual\gigaam-multilingual-v2-e2e-rnnt-Q4_K_M.gguf` | 465 MB | 原样放入，路径见箭头后 |
| CrisperWhisper 2.0 turbo | 可选 | [LICENSE.md](https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/LICENSE.md) → `models\crisperwhisper2-turbo\LICENSE.md`<br>[README.md](https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/README.md) → `models\crisperwhisper2-turbo\README.md`<br>[added_tokens.json](https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/added_tokens.json) → `models\crisperwhisper2-turbo\added_tokens.json`<br>[config.json](https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/config.json) → `models\crisperwhisper2-turbo\config.json`<br>[generation_config.json](https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/generation_config.json) → `models\crisperwhisper2-turbo\generation_config.json`<br>[merges.txt](https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/merges.txt) → `models\crisperwhisper2-turbo\merges.txt`<br>[model.safetensors](https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/model.safetensors) → `models\crisperwhisper2-turbo\model.safetensors`<br>[normalizer.json](https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/normalizer.json) → `models\crisperwhisper2-turbo\normalizer.json`<br>[preprocessor_config.json](https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/preprocessor_config.json) → `models\crisperwhisper2-turbo\preprocessor_config.json`<br>[special_tokens_map.json](https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/special_tokens_map.json) → `models\crisperwhisper2-turbo\special_tokens_map.json`<br>[tokenizer.json](https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/tokenizer.json) → `models\crisperwhisper2-turbo\tokenizer.json`<br>[tokenizer_config.json](https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/tokenizer_config.json) → `models\crisperwhisper2-turbo\tokenizer_config.json`<br>[vocab.json](https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo/resolve/de0369c8a68025b7f6e86387b6eb5a3b369787c8/vocab.json) → `models\crisperwhisper2-turbo\vocab.json` | 1.6 GB | 原样放入，路径见箭头后 |
| Nemotron 3 Diarization | 推荐 | [nemotron3_diar_v3.onnx](https://huggingface.co/altunenes/parakeet-rs/resolve/4d2a8bc71f5c896ec40faa59732e6716295edaf2/nemotron-3-diarization/nemotron3_diar_v3.onnx) → `models\nemotron-diar\nemotron3_diar_v3.onnx`<br>[LICENSE](https://huggingface.co/altunenes/parakeet-rs/resolve/4d2a8bc71f5c896ec40faa59732e6716295edaf2/nemotron-3-diarization/LICENSE) → `models\nemotron-diar\LICENSE` | 401 MB | 原样放入，路径见箭头后 |
| Mel-Band Roformer voc_fv6 Q8_0 | 推荐 | [voc_fv6-Q8_0.gguf](https://huggingface.co/chenmozhijin/BSRoformer-GGUF/resolve/df802a6773d25ba6ef785ff619daa3e510503168/GaboxR67/MelBandRoformers/melbandroformers/vocals/voc_fv6-Q8_0.gguf) → `models\bsroformer\voc_fv6-Q8_0.gguf` | 252 MB | 原样放入，路径见箭头后 |
| Mel-Band Roformer voc_fv6 Q5_0 | 可选 | [voc_fv6-Q5_0.gguf](https://huggingface.co/chenmozhijin/BSRoformer-GGUF/resolve/df802a6773d25ba6ef785ff619daa3e510503168/GaboxR67/MelBandRoformers/melbandroformers/vocals/voc_fv6-Q5_0.gguf) → `models\bsroformer\voc_fv6-Q5_0.gguf` | 167 MB | 原样放入，路径见箭头后 |
| Mel-Band Roformer voc_fv6 Q4_0 | 可选 | [voc_fv6-Q4_0.gguf](https://huggingface.co/chenmozhijin/BSRoformer-GGUF/resolve/df802a6773d25ba6ef785ff619daa3e510503168/GaboxR67/MelBandRoformers/melbandroformers/vocals/voc_fv6-Q4_0.gguf) → `models\bsroformer\voc_fv6-Q4_0.gguf` | 139 MB | 原样放入，路径见箭头后 |
| WeSpeaker ResNet34-LM (voice similarity) | 推荐 | [voxceleb_resnet34_LM.onnx](https://huggingface.co/Wespeaker/wespeaker-voxceleb-resnet34-LM/resolve/f0c48c298fd835726c27956a5d617bad7115627e/voxceleb_resnet34_LM.onnx) → `models\faces\wespeaker\voxceleb_resnet34_LM.onnx` | 27 MB | 原样放入，路径见箭头后 |
| Voice gate (ReDimNet2-B3) | 可选 | [redimnet2_b3_lm.onnx](https://huggingface.co/diarizeapp/redimnet2-b3-onnx/resolve/96144a5d37ba2900e5ba61e726d7cdd7f0c087a8/redimnet2_b3_lm.onnx) → `models\voice-gate\redimnet2_b3_lm.onnx` | 19 MB | 原样放入，路径见箭头后 |
| Wake word (PhoneticXeus int8) | 可选 | [model.int8.onnx](https://huggingface.co/allan-valin/wav2vec2phoneme-onnx/resolve/73370fc1a1a47d64886f83e949f96c9ef1619bd4/model.int8.onnx) → `models\wake-word\model.int8.onnx`<br>[vocab.json](https://huggingface.co/allan-valin/wav2vec2phoneme-onnx/resolve/73370fc1a1a47d64886f83e949f96c9ef1619bd4/vocab.json) → `models\wake-word\vocab.json` | 357 MB | 原样放入，路径见箭头后 |
| RUAccent (stress, «ё», homographs) | 推荐 | [model.onnx](https://huggingface.co/ruaccent/accentuator/resolve/b78ae5ea1e62beaf138bed1865cd8c3b0b5ca855/nn/nn_accent/model.onnx) → `models\ruaccent\nn\nn_accent\model.onnx`<br>[config.json](https://huggingface.co/ruaccent/accentuator/resolve/b78ae5ea1e62beaf138bed1865cd8c3b0b5ca855/nn/nn_accent/config.json) → `models\ruaccent\nn\nn_accent\config.json`<br>[vocab.txt](https://huggingface.co/ruaccent/accentuator/resolve/b78ae5ea1e62beaf138bed1865cd8c3b0b5ca855/nn/nn_accent/vocab.txt) → `models\ruaccent\nn\nn_accent\vocab.txt`<br>[model.onnx](https://huggingface.co/ruaccent/accentuator/resolve/b78ae5ea1e62beaf138bed1865cd8c3b0b5ca855/nn/nn_omograph/tiny2/model.onnx) → `models\ruaccent\nn\nn_omograph\tiny2\model.onnx`<br>[tokenizer.json](https://huggingface.co/ruaccent/accentuator/resolve/b78ae5ea1e62beaf138bed1865cd8c3b0b5ca855/nn/nn_omograph/tiny2/tokenizer.json) → `models\ruaccent\nn\nn_omograph\tiny2\tokenizer.json`<br>[accents.json.gz](https://huggingface.co/ruaccent/accentuator/resolve/b78ae5ea1e62beaf138bed1865cd8c3b0b5ca855/dictionary/accents.json.gz) → `models\ruaccent\dictionary\accents.json.gz`<br>[omographs.json.gz](https://huggingface.co/ruaccent/accentuator/resolve/b78ae5ea1e62beaf138bed1865cd8c3b0b5ca855/dictionary/omographs.json.gz) → `models\ruaccent\dictionary\omographs.json.gz`<br>[yo_words.json.gz](https://huggingface.co/ruaccent/accentuator/resolve/b78ae5ea1e62beaf138bed1865cd8c3b0b5ca855/dictionary/yo_words.json.gz) → `models\ruaccent\dictionary\yo_words.json.gz`<br>[yo_homographs.json.gz](https://huggingface.co/ruaccent/accentuator/resolve/b78ae5ea1e62beaf138bed1865cd8c3b0b5ca855/dictionary/yo_homographs.json.gz) → `models\ruaccent\dictionary\yo_homographs.json.gz` | 34 MB | 原样放入，路径见箭头后 |
| RUAccent big_poetry homographs int8 | 可选 | [model.onnx](https://huggingface.co/nerualdreming/ruaccent-omograph-int8/resolve/d5c4eb6864d55cfc24ae45530eb4ef96843efb2b/big_poetry/model.onnx) → `models\ruaccent\nn\nn_omograph\big_poetry\model.onnx`<br>[tokenizer.json](https://huggingface.co/nerualdreming/ruaccent-omograph-int8/resolve/d5c4eb6864d55cfc24ae45530eb4ef96843efb2b/big_poetry/tokenizer.json) → `models\ruaccent\nn\nn_omograph\big_poetry\tokenizer.json` | 185 MB | 原样放入，路径见箭头后 |
| RUAccent 2 · dictionary | 可选 | [accents.json.gz](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/dictionary/accents.json.gz) → `models\ruaccent2\dictionary\accents.json.gz` | 21 MB | 原样放入，路径见箭头后 |
| RUAccent 2 · large homograph model | 可选 | [cands.json](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_large/cands.json) → `models\ruaccent2\homograph_large\cands.json`<br>[ctx_multi.onnx](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_large/ctx_multi.onnx) → `models\ruaccent2\homograph_large\ctx_multi.onnx`<br>[majority.json](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_large/majority.json) → `models\ruaccent2\homograph_large\majority.json`<br>[meta.json](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_large/meta.json) → `models\ruaccent2\homograph_large\meta.json`<br>[morph_pick.json.gz](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_large/morph_pick.json.gz) → `models\ruaccent2\homograph_large\morph_pick.json.gz`<br>[morphdict.json.gz](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_large/morphdict.json.gz) → `models\ruaccent2\homograph_large\morphdict.json.gz`<br>[tokenizer_config.json](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_large/tokenizer/tokenizer_config.json) → `models\ruaccent2\homograph_large\tokenizer\tokenizer_config.json`<br>[tokenizer.json](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_large/tokenizer/tokenizer.json) → `models\ruaccent2\homograph_large\tokenizer\tokenizer.json`<br>[var_table.npy](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_large/var_table.npy) → `models\ruaccent2\homograph_large\var_table.npy`<br>[variants.json](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_large/variants.json) → `models\ruaccent2\homograph_large\variants.json` | 635 MB | 原样放入，路径见箭头后 |
| RUAccent 2 · medium homograph model | 可选 | [cands.json](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_medium/cands.json) → `models\ruaccent2\homograph_medium\cands.json`<br>[ctx_multi.onnx](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_medium/ctx_multi.onnx) → `models\ruaccent2\homograph_medium\ctx_multi.onnx`<br>[majority.json](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_medium/majority.json) → `models\ruaccent2\homograph_medium\majority.json`<br>[meta.json](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_medium/meta.json) → `models\ruaccent2\homograph_medium\meta.json`<br>[morph_pick.json.gz](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_medium/morph_pick.json.gz) → `models\ruaccent2\homograph_medium\morph_pick.json.gz`<br>[morphdict.json.gz](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_medium/morphdict.json.gz) → `models\ruaccent2\homograph_medium\morphdict.json.gz`<br>[tokenizer_config.json](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_medium/tokenizer/tokenizer_config.json) → `models\ruaccent2\homograph_medium\tokenizer\tokenizer_config.json`<br>[tokenizer.json](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_medium/tokenizer/tokenizer.json) → `models\ruaccent2\homograph_medium\tokenizer\tokenizer.json`<br>[var_table.npy](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_medium/var_table.npy) → `models\ruaccent2\homograph_medium\var_table.npy`<br>[variants.json](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_medium/variants.json) → `models\ruaccent2\homograph_medium\variants.json` | 176 MB | 原样放入，路径见箭头后 |
| RUAccent 2 · small homograph model | 可选 | [cands.json](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_small/cands.json) → `models\ruaccent2\homograph_small\cands.json`<br>[ctx_multi.onnx](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_small/ctx_multi.onnx) → `models\ruaccent2\homograph_small\ctx_multi.onnx`<br>[majority.json](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_small/majority.json) → `models\ruaccent2\homograph_small\majority.json`<br>[meta.json](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_small/meta.json) → `models\ruaccent2\homograph_small\meta.json`<br>[morph_pick.json.gz](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_small/morph_pick.json.gz) → `models\ruaccent2\homograph_small\morph_pick.json.gz`<br>[morphdict.json.gz](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_small/morphdict.json.gz) → `models\ruaccent2\homograph_small\morphdict.json.gz`<br>[tokenizer_config.json](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_small/tokenizer/tokenizer_config.json) → `models\ruaccent2\homograph_small\tokenizer\tokenizer_config.json`<br>[tokenizer.json](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_small/tokenizer/tokenizer.json) → `models\ruaccent2\homograph_small\tokenizer\tokenizer.json`<br>[var_table.npy](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_small/var_table.npy) → `models\ruaccent2\homograph_small\var_table.npy`<br>[variants.json](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/homograph_small/variants.json) → `models\ruaccent2\homograph_small\variants.json` | 146 MB | 原样放入，路径见箭头后 |
| RUAccent 2 · big stress model | 可选 | [meta.json](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/stress_big/meta.json) → `models\ruaccent2\stress_big\meta.json`<br>[model.onnx](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/stress_big/model.onnx) → `models\ruaccent2\stress_big\model.onnx` | 19 MB | 原样放入，路径见箭头后 |
| RUAccent 2 · stress patch | 可选 | [stress_patch.json.gz](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/stress_patch.json.gz) → `models\ruaccent2\stress_patch.json.gz` | 4 KB | 原样放入，路径见箭头后 |
| RUAccent 2 · small stress model | 可选 | [meta.json](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/stress_small/meta.json) → `models\ruaccent2\stress_small\meta.json`<br>[model.onnx](https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/stress_small/model.onnx) → `models\ruaccent2\stress_small\model.onnx` | 3 MB | 原样放入，路径见箭头后 |
| Smart Turn v3.2 (end of phrase in Live) | 可选 | [smart-turn-v3.2-f32.gguf](https://huggingface.co/audio-cpp/audio.cpp-gguf/resolve/73ce4162f6cce370dd533c6782b772135c1b2a8e/Smart-Turn-v3-GGUF/smart-turn-v3.2-f32.gguf) → `models\smart-turn\smart-turn-v3.2-f32.gguf` | 32 MB | 原样放入，路径见箭头后 |
| Silero VAD v6.2 | 推荐 | [silero-vad-v6.2-F32.gguf](https://huggingface.co/handy-computer/silero-vad-v6.2-gguf/resolve/a9b2d61c20ae4ddf3644edb34969e8185a485448/silero-vad-v6.2-F32.gguf) → `models\silero-vad\silero-vad-v6.2-F32.gguf` | 1 MB | 原样放入，路径见箭头后 |
| VoxLingua107 ECAPA language identification Q8_0 | 必需 | [lang-id-voxlingua107-ecapa-Q8_0.gguf](https://huggingface.co/handy-computer/lang-id-voxlingua107-ecapa-gguf/resolve/e59f0f3847e77723b7d58447ef9456fa0c7e9436/lang-id-voxlingua107-ecapa-Q8_0.gguf) → `models\langid-voxlingua107\lang-id-voxlingua107-ecapa-Q8_0.gguf` | 27 MB | 原样放入，路径见箭头后 |
| DPDFNet2 48 kHz HR (noise suppression) | 推荐 | [dpdfnet2_48khz_hr.onnx](https://huggingface.co/Ceva-IP/DPDFNet/resolve/dd6818d00f50c836fed43a6243ebe49116de5964/onnx/dpdfnet2_48khz_hr.onnx) → `models\dpdfnet\dpdfnet2_48khz_hr.onnx` | 10 MB | 原样放入，路径见箭头后 |
| BSRoformer.cpp (CUDA 13) | 推荐 | [BSRoformer-windows-cuda13-x64.zip](https://github.com/timoncool/BSRoformer.cpp/releases/download/studio-0.1.2/BSRoformer-windows-cuda13-x64.zip) | 120 MB | 解压文件（不含子文件夹）到 `tools\bsroformer\` |
| BSRoformer.cpp (CPU) | 可选 | [BSRoformer-windows-cpu-x64.zip](https://github.com/timoncool/BSRoformer.cpp/releases/download/studio-0.1.2/BSRoformer-windows-cpu-x64.zip) | 3 MB | 解压文件（不含子文件夹）到 `tools\bsroformer-cpu\` |
| BSRoformer.cpp (Vulkan) | 可选 | [BSRoformer-windows-vulkan-x64.zip](https://github.com/timoncool/BSRoformer.cpp/releases/download/studio-0.1.2/BSRoformer-windows-vulkan-x64.zip) | 26 MB | 解压文件（不含子文件夹）到 `tools\bsroformer-vulkan\` |
| llama.cpp server (CUDA 13) | 可选 | [llama-b13132-bin-win-cuda-13.5-x64.zip](https://github.com/ggml-org/llama.cpp/releases/download/b13132/llama-b13132-bin-win-cuda-13.5-x64.zip) | 236 MB | 解压文件（不含子文件夹）到 `tools\llama\` |
| ONNX Runtime 1.31.1 | 必需 | [onnxruntime-win-x64-1.31.1.zip](https://github.com/microsoft/onnxruntime/releases/download/v1.31.1/onnxruntime-win-x64-1.31.1.zip) | 83 MB | 保留文件夹结构解压到 `models\runtime\` |
| ONNX Runtime 1.31.1 GPU (CUDA) | 推荐 | [onnxruntime-win-x64-gpu_cuda13-1.31.1.zip](https://github.com/microsoft/onnxruntime/releases/download/v1.31.1/onnxruntime-win-x64-gpu_cuda13-1.31.1.zip) | 309 MB | 保留文件夹结构解压到 `models\runtime\` |
| FFmpeg (static build) | 必需 | [ffmpeg-N-131207-gda8c815cd5-win64-gpl.zip](https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/autobuild-2026-12-30-12-43/ffmpeg-N-131207-gda8c815cd5-win64-gpl.zip) | 208 MB | 从压缩包中取出 ffmpeg.exe 和 ffprobe.exe 放入 `tools\ffmpeg\` |
| yt-dlp + deno | 可选 | [yt-dlp.exe](https://github.com/yt-dlp/yt-dlp/releases/download/2026.12.12/yt-dlp.exe) → `tools\yt-dlp\yt-dlp.exe`<br>[deno-x86_64-pc-windows-msvc.zip](https://github.com/denoland/deno/releases/download/v2.9.10/deno-x86_64-pc-windows-msvc.zip) | 68 MB | 原样放入，路径见箭头后<br>解压文件（不含子文件夹）到 `tools\yt-dlp\` |
| CUDA 13 runtime (cudart, cuBLAS, cuFFT) | 必需 | [nvidia_cuda_runtime-13.4.92-py3-none-win_amd64.whl](https://files.pythonhosted.org/packages/86/00/d5436004268f049214193659ebc36550b5ef3925c3d13b4cc980e13be6f5/nvidia_cuda_runtime-13.4.92-py3-none-win_amd64.whl)<br>[nvidia_cublas-13.8.0.4-py3-none-win_amd64.whl](https://files.pythonhosted.org/packages/a3/df/f1246959833e2c437db8be3e5b477f66b87f8817821ed40de6c7561c9a36/nvidia_cublas-13.8.0.4-py3-none-win_amd64.whl)<br>[libcufft-windows-x86_64-12.4.0.43-archive.zip](https://developer.download.nvidia.com/compute/cuda/redist/libcufft/windows-x86_64/libcufft-windows-x86_64-12.4.0.43-archive.zip) | 586 MB | 取出压缩包中所有 .dll 放入 `models\higgs-engine\` |
| cuDNN 9 (CUDA 13) | 推荐 | [nvidia_cudnn_cu13-9.27.0.42-py3-none-win_amd64.whl](https://files.pythonhosted.org/packages/87/6a/e55ff0ac26a5c6e2b21f41c9d04ad096b4ed6da593fba7e25845c61b0532/nvidia_cudnn_cu13-9.27.0.42-py3-none-win_amd64.whl) | 436 MB | 取出压缩包中所有 .dll 放入 `models\higgs-engine\` |
| Fish Audio S2 Pro (GGUF Q8_0) | 可选 | [fish-audio-s2-pro-q8_0.gguf](https://huggingface.co/audio-cpp/audio.cpp-gguf/resolve/6f45df32f8fb283e4cfce3d3e1cb7688986fcbe6/Fish-Audio-S2-Pro-GGUF/fish-audio-s2-pro-q8_0.gguf) → `models\fish-audio\fish-audio-s2-pro-q8_0.gguf` | 6.3 GB | 原样放入，路径见箭头后 |
| VoxCPM2 (Q8_0, 48 kHz) | 可选 | [voxcpm2-q8_0.gguf](https://huggingface.co/audio-cpp/audio.cpp-gguf/resolve/445cb2157d72040b54cff1809424bd072fa9707b/VoxCPM2-GGUF/voxcpm2-q8_0.gguf) → `models\voxcpm2\voxcpm2-q8_0.gguf` | 3.0 GB | 原样放入，路径见箭头后 |
| ml-rust VoxCPM2 Q8_0 | 可选 | [VoxCPM2-Q8_0.gguf](https://huggingface.co/ml-rust/VoxCPM2-Q8_0-GGUF/resolve/c4e9349121809f40e16d9d1a7e254eff5aa7b2b5/VoxCPM2-Q8_0.gguf) → `models\voxcpm2-training-q8\VoxCPM2-Q8_0.gguf` | 2.8 GB | 原样放入，路径见箭头后 |
| audio.cpp server, CUDA 12.9 | 可选 | [audiocpp-server-win-cuda12-x64.zip](https://github.com/timoncool/audio.cpp/releases/download/server-b257ecbf/audiocpp-server-win-cuda12-x64.zip) | 189 MB | 解压文件（不含子文件夹）到 `tools\audiocpp-cuda12\` |
| audio.cpp server, Vulkan | 可选 | [audiocpp-server-win-vulkan-x64.zip](https://github.com/timoncool/audio.cpp/releases/download/server-b257ecbf/audiocpp-server-win-vulkan-x64.zip) | 41 MB | 解压文件（不含子文件夹）到 `tools\audiocpp-vulkan\` |
| audio.cpp server, CPU | 可选 | [audiocpp-server-win-cpu-x64.zip](https://github.com/timoncool/audio.cpp/releases/download/server-b257ecbf/audiocpp-server-win-cpu-x64.zip) | 23 MB | 解压文件（不含子文件夹）到 `tools\audiocpp-cpu\` |
| CUDA 12.9 runtime (cudart, cuBLAS, cuFFT) | 可选 | [nvidia_cuda_runtime_cu12-12.9.79-py3-none-win_amd64.whl](https://files.pythonhosted.org/packages/59/df/e7c3a360be4f7b93cee39271b792669baeb3846c58a4df6dfcf187a7ffab/nvidia_cuda_runtime_cu12-12.9.79-py3-none-win_amd64.whl)<br>[nvidia_cublas_cu12-12.9.2.10-py3-none-win_amd64.whl](https://files.pythonhosted.org/packages/20/e2/fc9a0e985249d873150276d5afb02e39a66817fedbf1a385724393e505ed/nvidia_cublas_cu12-12.9.2.10-py3-none-win_amd64.whl)<br>[nvidia_cufft_cu12-11.4.1.4-py3-none-win_amd64.whl](https://files.pythonhosted.org/packages/20/ee/29955203338515b940bd4f60ffdbc073428f25ef9bfbce44c9a066aedc5c/nvidia_cufft_cu12-11.4.1.4-py3-none-win_amd64.whl) | 757 MB | 取出压缩包中所有 .dll 放入 `models\cuda12-runtime\` |
| Qwen3-TTS CUDA 13 module | 可选 | [ggml-cuda13-windows-x64.dll](https://github.com/timoncool/qwentts.cpp/releases/download/engine-0.2.2/ggml-cuda13-windows-x64.dll) → `models\qwen3-tts\ggml-cuda.dll` | 142 MB | 原样放入，路径见箭头后 |
| Qwen3-TTS CUDA 12.9 module | 可选 | [ggml-cuda12-windows-x64.dll](https://github.com/timoncool/qwentts.cpp/releases/download/engine-0.2.2/ggml-cuda12-windows-x64.dll) → `models\qwen3-tts\ggml-cuda.dll` | 170 MB | 原样放入，路径见箭头后 |
| Qwen3-TTS Vulkan module | 可选 | [ggml-vulkan-windows-x64.dll](https://github.com/timoncool/qwentts.cpp/releases/download/engine-0.2.2/ggml-vulkan-windows-x64.dll) → `models\qwen3-tts\ggml-vulkan.dll` | 42 MB | 原样放入，路径见箭头后 |
| BSRoformer.cpp (CUDA 12.9) | 可选 | [BSRoformer-windows-cuda12-x64.zip](https://github.com/timoncool/BSRoformer.cpp/releases/download/studio-0.1.2/BSRoformer-windows-cuda12-x64.zip) | 173 MB | 解压文件（不含子文件夹）到 `tools\bsroformer-cuda12\` |
| llama.cpp server (CUDA 12.4) | 可选 | [llama-b13132-bin-win-cuda-12.4-x64.zip](https://github.com/ggml-org/llama.cpp/releases/download/b13132/llama-b13132-bin-win-cuda-12.4-x64.zip) | 377 MB | 解压文件（不含子文件夹）到 `tools\llama-cuda12\` |
| llama.cpp server (Vulkan) | 可选 | [llama-b13132-bin-win-vulkan-x64.zip](https://github.com/ggml-org/llama.cpp/releases/download/b13132/llama-b13132-bin-win-vulkan-x64.zip) | 39 MB | 解压文件（不含子文件夹）到 `tools\llama-vulkan\` |
| llama.cpp server (CPU) | 可选 | [llama-b13132-bin-win-cpu-x64.zip](https://github.com/ggml-org/llama.cpp/releases/download/b13132/llama-b13132-bin-win-cpu-x64.zip) | 26 MB | 解压文件（不含子文件夹）到 `tools\llama-cpu\` |
<!-- downloads:end -->

<a id="terms"></a>
## 模型许可与条款

工作室的 MIT 许可不能替代模型或运行库的条款。使用或再分发前，请查看各提供方的许可。

### Fish Audio S2 Pro

[Fish Audio Research License](https://huggingface.co/fishaudio/s2-pro/blob/1de9996b6be38b745688de084d87a5633f714e4e/LICENSE.md) 适用于研究和非商业用途；商业使用须另获 Fish Audio 的书面许可，并保留[署名通知](distribution/components-src/voice-notices/Notice.txt)。

### VoxCPM2

[OpenBMB](https://huggingface.co/openbmb/VoxCPM2/tree/7936080b41163874f38610f46f438e2c0757f9fd)，[Apache-2.0](https://www.apache.org/licenses/LICENSE-2.0)。

### IndexTTS2

请阅读 [bilibili Model Use License](https://huggingface.co/IndexTeam/IndexTTS-2/blob/740dcaff396282ffb241903d150ac011cd4b1ede/LICENSE.txt) 和 [GGUF 提供方说明](https://huggingface.co/audio-cpp/audio.cpp-gguf/tree/0dc9c9307387635eb7731ae879671026c6994824/IndexTTS2-GGUF)，包括衍生作品的免责声明。

<a id="speed"></a>
## 实测速度

同一台电脑：RTX 4090（24 GB）、Windows 11，安装版 Speech Studio。

**配音**——Speech Studio 0.2.0，同一段 17 秒的俄语文本，每个引擎第二次运行（模型已加载）；Higgs 为 22.10 在 audio.cpp 引擎中运行三次，首个声音未测；Audio8 为 09.11 测得，18 秒俄语文本、克隆音色：它整句输出，因此首个声音在该文本上为 2.3 秒，在 Live 中说一句话为 0.4–1.0 秒；首个声音指窗口中开始出声的时间，显存为朗读时的峰值。

| 引擎 | 比实时快 | 首个声音 | 流式 | 下载 | 显存 |
|---|---|---|---|---|---|
| Supertonic 3 | 168× | 103 毫秒 | 按句 | 0.1 GB | 1.0 GB |
| Qwen3-TTS | 12× | 19 毫秒 | 边说边出 | 2.2 GB | 3.1 GB |
| Qwen3-TTS + ru stress LoRA | 10× | 26 毫秒 | 边说边出 | 2.3 GB | 3.5 GB |
| Fish Audio Drama 3 | 7.0× | 326 毫秒 | 边说边出 | 21.4 GB | 21.9 GB |
| Audio8 TTS | 5.8× | 2.3 秒 | 按句 | 1.5 GB | 2.0 GB |
| Higgs Audio v3 | 3.4× | — | 边说边出 | 5.3 GB | ~7 GB |

**识别**——Speech Studio 0.2.1（CrisperWhisper 为 22.10 的 audio.cpp 引擎：625.8 秒俄语录音，含引擎加载；处理器上的速度和显存未测），在 Listening 中识别同一段 5 分钟单人俄语录音（299.7 秒，不区分说话人），含模型加载时间；任务结束后模型释放显存。

| 模型 | 显卡 | 处理器 | 语言数 | 下载 | 显存 |
|---|---|---|---|---|---|
| Parakeet TDT v3 | 96× (3.1 秒) | 33× (9.2 秒) | 25 | 0.7 GB | 1.2 GB |
| Parakeet Ultra | 73× (4.1 秒) | 33× (9.2 秒) | 25 | 0.7 GB | 1.0 GB |
| Nemotron 3.5 | 73× (4.1 秒) | 29× (10.3 秒) | 28 | 0.7 GB | 1.0 GB |
| CrisperWhisper 2.0 turbo | 96× (6.5 秒) | — | 99 | 1.6 GB | — |

**Live**——对话中的一个来回。

| 步骤 | 时间 |
|---|---|
| 你说完后这句话变成文字（显卡上的 Parakeet，含判定说完的停顿） | 0.64–0.74 秒 |
| 智能体写出回答（Claude Sonnet） | 2.0–3.9 秒 |
| 回答的首个声音（按引擎，见“配音”） | 15 毫秒 – 1.0 秒 |


<a id="credits"></a>
## 组件许可与致谢

### Higgs Audio v3（Boson AI）

[Boson Higgs TTS 3 Research and Non-Commercial License](https://huggingface.co/bosonai/higgs-tts-3-4b/blob/main/LICENSE). 研究和个人使用；数字创作者在注明 Boson AI 的 Higgs Audio 时可依据 Creator Use Grant 将自己的内容变现；为他人提供产品或服务需要 Boson 的许可

### Fish Audio Drama 3

[Fish Audio Community License](https://huggingface.co/fishaudio/drama-3/blob/main/LICENSE). 研究和非商业使用；年收入低于 50 万美元时可商业使用，超过则需 Fish Audio 许可；不得提供托管的文字转语音服务

### Qwen3-TTS（Qwen）

Apache-2.0

### Qwen3-TTS 俄语重音 LoRA（siriusfreak）

Apache-2.0

### Audio8 TTS Realistic-Air（Edge0）

Apache-2.0

### Supertonic 3（Supertone）

BigScience OpenRAIL-M. 请阅读其使用限制

### RUAccent 及其 int8 同形词模型

MIT

### Parakeet-TDT、Nemotron 3 Diarization（NVIDIA）

CC-BY-4.0、OpenMDW-1.1. 需注明 NVIDIA

### Nemotron 3.5 ASR（NVIDIA）

OpenMDW-1.1. 请注明 NVIDIA

### transcribe.cpp

Speech 的早期版本使用过 [timoncool/transcribe.cpp](https://github.com/timoncool/transcribe.cpp)；现在语音识别使用 audio.cpp。

MIT

### Silero VAD

MIT

### DPDFNet（Ceva）

Apache-2.0

### CrisperWhisper 2.0 turbo（nyra health）

代码为 MIT；权重及其输出为 nyra health Non-Commercial Research License. 仅限非商业使用；商业使用需获得 nyra health 的许可

### audio.cpp

Apache-2.0

### Mel-Band Roformer voc_fv6、GGUF

模型页面未注明许可证. 商业使用前请询问作者

### WeSpeaker ResNet34-LM

CC-BY-4.0. 需注明 WeSpeaker

### Gemma-4 12B（Google）

Gemma 条款. 请阅读

### llama.cpp、ONNX Runtime、BSRoformer.cpp、qwentts.cpp

MIT

### ElevenLabs UI Orb、SiriWave

MIT

### LiveKit Agents UI Aura

Apache-2.0

### FFmpeg（BtbN 构建）

GPL 构建. 作为独立程序，不链接进本程序

### NVIDIA CUDA runtime、cuBLAS、cuFFT、cuDNN

NVIDIA 自有条款. 从 NVIDIA 和 PyPI 下载
