<div align="center">

<img src="frontend/public/favicon.svg" width="72" alt="Speech Studio 标志"/>

# Speech Studio

**免费、离线的 AI 语音工作室，支持 Windows、macOS（Apple silicon）和 Linux——用克隆声音和内置声音为任意文本配音，把录音转成带说话人的文字。俄语处理到位：数字按格变化、重音、«ё» 与同形异音词。100% 本地运行，零 Python：一个原生程序（Rust + C++，运行于 CUDA、Vulkan 或 Metal）。按需下载组件。**

[![License](https://img.shields.io/github/license/timoncool/speech-studio?style=flat-square)](LICENSE)
[![Stars](https://img.shields.io/github/stars/timoncool/speech-studio?style=flat-square)](https://github.com/timoncool/speech-studio/stargazers)
[![Latest release](https://img.shields.io/github/v/release/timoncool/speech-studio?include_prereleases&style=flat-square)](https://github.com/timoncool/speech-studio/releases)
[![Downloads](https://img.shields.io/github/downloads/timoncool/speech-studio/total?style=flat-square)](https://github.com/timoncool/speech-studio/releases)
[![Last commit](https://img.shields.io/github/last-commit/timoncool/speech-studio?style=flat-square)](https://github.com/timoncool/speech-studio/commits)

[English](README.md) · [Русский](README.ru.md) · **中文** · [Español](README.es.md) · [Português](README.pt.md) · [Français](README.fr.md) · [Türkçe](README.tr.md)

![Speech Studio——配好音的对话，每个角色一个声音](docs/screenshots/zh-01-speech.webp)

</div>

## 这是什么

**Speech Studio** 有三种模式。**Speech** 为文本配音：一句话、每个角色各有声音的对话、由“导演”为你写好的播客，或者来自 EPUB、FB2、PDF、DOCX 的整本书。**Listening** 把录音、视频或链接转成文字，标明谁在什么时候说了什么，可以按文字剪辑，可以把配音与应有的文本逐词核对，还能从说话人生成声音库里的声音。**Live** 是与通过 MCP 连接的 AI 智能体进行语音对话：它写出一句就立刻说出一句，并通过麦克风听你说话。

一切都**在你的电脑上本地运行**——无云端、无订阅；你的文本、录音和声纹不会离开电脑。如果想用显卡跑不动的声音，也可以使用 **OpenRouter**、**Google Gemini**、**fal.ai** 和 **Runware** 的云端声音，每个都有自己的密钥，第一次调用前会请你确认；默认关闭。

这是一个**完全原生的程序**：没有内嵌 Python、没有 torch、没有 CUDA wheel。整个工作室是 **Rust + 原生 C++ 引擎（GGUF/ONNX），运行于 CUDA、Vulkan 或 Metal**。模型、引擎、CUDA 与 VC++ 运行库和 ffmpeg 在首次运行时**由程序自己下载**；作者其他工作室里已有的模型会直接拿来用，不再重复下载。**本程序为 NVIDIA 显卡构建并测试**；其他情况见“各阶段在哪里运行”。

## 给 AI 智能体

Speech Studio 打开时，会在 `http://127.0.0.1:8797/mcp` 提供 MCP：Claude Code、Claude Desktop、Cursor、Codex 等智能体可以用同一套代码完成窗口能做的一切——一次调用把文本配成文件、逐块创建和编辑项目、给角色分配声音、按描述设计声音、识别并核对录音、导出带章节和字幕的有声书。设置里的 **智能体 (MCP)** 显示是否已连接，以及要粘贴到客户端的内容。智能体唯一不能做的是打开麦克风：Live、录音和麦克风测试只会在你亲手点击或按键时开始。

1. 从[最新发布](https://github.com/timoncool/speech-studio/releases/latest)安装并启动工作室。
2. 连接它的 MCP 服务器：
   ```bash
   claude mcp add --transport http speech-studio http://127.0.0.1:8797/mcp
   ```
   其他客户端：`{ "mcpServers": { "speech-studio": { "type": "streamable-http", "url": "http://127.0.0.1:8797/mcp" } } }`
3. 阅读服务器提供的技能说明（资源 `studio://skill`，与 [docs/mcp-skill.md](docs/mcp-skill.md) 内容相同），从工具 `studio_status` 开始。

同一端口上还提供 OpenAI 音频 API——`POST /v1/audio/speech`、`POST /v1/audio/transcriptions`、`GET /v1/models`——为 OpenAI 编写的工具可直接通过它配音和识别，`voice` 填声音库中的声音名称。[llms.txt](llms.txt) 为寻找它的工具提供同样的信息。只有本机上的程序可以连接。

## 能用它做什么

- **有声书**——拖入 EPUB 或 FB2：分章、角色各有声音、带章节和封面的 M4B，并检查 ACX 响度。
- **播客或对话**——“导演”为两到三位说话人写一期主题播客，或粘贴“安娜：……”这样的台词；时间线显示每一处重叠。
- **视频配音**——把脚本或字幕配进各自的时间点，在多轨编辑器里铺上音乐和音效，按视频响度导出。
- **采访或讲座的文字稿**——谁在何时说了什么、每个词的时间、按播出机构规则的字幕、按文字剪辑录音。
- **核对配音**——把脚本对到录音上，看到每个读错或漏读的词。
- **你自己的声音库**——录制或导入声音并清理，从录音里的说话人生成声音。
- **给你的 AI 智能体一副嗓子**——在 Live 中与 Claude Code 或任何 MCP 智能体语音对话，或让它通过 MCP 或兼容 OpenAI 的 API 配音和识别文件。

所有引擎和声音的示例，以及俄语重音的前后对比，见[项目页面](https://timoncool.github.io/speech-studio/zh.html)。

## 三种模式

| 模式 | 作用 |
|------|--------------|
| 🔊 **Speech** | 文本、对话、播客或书 → 带多个版本的配音块，逐句听审，导出为 WAV、FLAC、MP3、OGG、M4A 或带章节的 M4B，附字幕和同步文本 |
| 👂 **Listening** | 音频、视频或链接 → 带说话人和逐词时间的文字稿，卡拉 OK 播放器，按文字剪辑，导出 SRT、VTT、ASS、TXT 或 JSON，与参考文本核对 |
| 🎙️ **Live** | 与 AI 智能体语音对话：通过 MCP 连接的智能体每写完一句就立即说出，你对着麦克风回答并逐句识别，说一句话就能打断它；麦克风只能由你打开，按 M 或 Ctrl+Shift+空格暂停，悬浮在所有窗口之上的小组件 |

## 功能

**声音与引擎**

- **六个本地引擎**——[Higgs Audio v3](https://huggingface.co/bosonai)（克隆、情绪和声音效果）、**Fish Audio Drama 3**（最强的开源声音；24 GB 显卡可整体加载，6 GB 起专家放在内存中）、**Audio8 TTS**（23 种语言的自然语音，克隆或模型自带声音）、**Supertonic 3**（快速，十个内置声音）、**Qwen3-TTS 1.7B**（九个内置声音、克隆、每块一条指令）以及**带俄语重音的 Qwen3-TTS**（运行时加载 siriusfreak 的 LoRA）。
- **角色和块可以有自己的引擎**，覆盖项目引擎；不能说当前声音的引擎会告诉你它会改用哪个内置声音。
- **声音库**——一键导入声音包、云端目录中的 743 个俄语声音、麦克风录音、导入文件和 ZIP、照片、性别、年龄、语言、标签和授权说明；参考音频的文本只识别一次并保存。
- **清理参考音频**——Mel-Band Roformer 把人声从音乐中分离，**DPDFNet** 去除噪声并可调节强度，让语音保持自然；原始文件会保留。
- **参考音频的最佳片段**——按识别出的词之间的停顿切窗，每个窗口给出长度、信噪比、削波和最长停顿。
- **按描述生成声音**——Qwen3-TTS VoiceDesign 根据“一位声音柔和、略带沙哑的老奶奶……”生成声音：试听多个候选，把最好的保存到声音库。

- **云端声音**——OpenRouter、Google Gemini（并行请求或半价的 Batch）、fal.ai 和 Runware，各自使用自己的密钥，首次调用前需确认。

**听起来正确的文本**

- **俄语规范化**——数字按正确的格和性、日期、时间、货币、单位、罗马数字、拉丁字母品牌名和缩写。
- **RUAccent 处理重音、«ё» 和同形异音词**——大号同形词模型（int8 的 big_poetry，选择与 fp32 一致）根据句子判断；有疑问的会高亮供你选择，你自己的 `+` 不会被改动。
- **发音词典**——替换、正则和音素，作用范围可为项目、语言、声音或引擎，可导入 Balabolka 的 `.rex`/`.dic`/`.bxd`，并能在词典里直接试听规则。
- **兼容 SpeechKit 的标记**——`+` 重音、`sil<[300]>` 和 `[pause 500ms]` 停顿、`[rate:1.2]` 语速、`**重读**`；引擎不理解的内容会被标出，而不是悄悄丢掉。

- **更多文本读得正确**——SSML 子集、逐词着色的韵律提示、电话号码、邮箱和代码、用同一声音朗读的外语片段，以及配音前的脚本检查。

**项目**

- **文本即时间轴**——带说话人的块、多个版本（最多五个）、过期追踪、撤销重做、拖动排序、支持正则的查找替换、注释和标记。
- **质量控制**——每个版本都会被反向识别并逐词比对，另有削波、静音、截断、结尾咔哒声、重复短语、长尾音、音乐或噪声代替语音、与参考声音相似度等检查；多版本自动选出最佳。
- **对话和播客**——`Anna:` 和 `[Anna]` 行会变成角色，导演为 N 个说话人按主题写播客，还能在已打开的项目里续写脚本或改写所选台词，负停顿形成插话，**时间轴**显示每处重叠，可选择截断、接续或保留。
- **有声书**——EPUB、FB2、PDF、DOCX、HTML、Markdown 和 TXT，章节预览、导演按角色分配、带章节和封面的 M4B、长书分卷、ACX 响度检查。
- **字幕即项目**——SRT、VTT 和 ASS 的台词配到各自的时间段：预先提高语速，不合适的版本会重试，然后再加速并借用台词前的静音。
- **导出前检查**——导出前列出缺音频、过期、失败、文件被改动或比台词更长的块；只有时长不符可以放行。
- **响度**——视频（−14 LUFS）、播客（−16 LUFS）和 ACX 预设，带 true-peak 限幅器、房间底噪和块之间的呼吸声。
- **项目文件**——`.speechproj` 包含文本、声音和音频，可把项目带到另一台电脑。

- **剪辑**——文本下方的多轨编辑器：移动、裁剪、淡入淡出和调整每个片段的音量，来自文件或文件夹的音乐和音效轨，或直接在 YuE2、MiniMax Music3、ACE-Step Studio 中生成的歌曲。
- **满足各种用途的导出**——每章一个文件、每个角色一条音轨打包为 ZIP、CSV 台词表、声音效果（对讲机、电话、扩音器）、片段响度一致、采样率与位深、文件名模板、SHA-256 清单以及制作说明。
- **比较与确认**——录音的 A/B 对比、同一文本上的引擎盲测、重新配音时不会改动的已确认块、质量红绿灯和项目报告。
- **书籍与剧本**——直接引语与旁白分开、为角色挑选声音的角色表、清理脚注、把书中的名字加入词典、从修正后的书更新项目而不丢失已配音内容，以及书的 HTML 播放器。

**Listening**

- 语音识别使用共享的 audio.cpp 服务器；可用功能取决于安装的版本。
- **给 CrisperWhisper 的提示**——主题和术语写法，加上你添加的更正。
- **批量**——一次拖入多个文件，每个都会成为排队识别的录音。
- **把已知文本铺到录音上**——参考文本逐句获得每个被听到的词的时间。
- **从说话人生成声音**——用每个说话人最清晰的词生成声音库声音。

- **边说边识别**——从麦克风逐句识别、后台识别监视的文件夹、无需编辑器的快速识别。
- **自动选对模型**——语言设为“自动”时由 VoxLingua107 判断语言，录音交给懂这门语言的识别模型；所选模型在首次使用时下载。
- **按播出机构规则生成字幕**（Netflix、BBC 等）、谁说了多少、导出时数字用阿拉伯数字。

**Live**

- **语音对话**——通过 MCP 连接的智能体写出一句就说出一句；你对着麦克风回答，逐句被识别；你说出至少两个词的一句话会打断智能体，咳嗽、笑声或“嗯”则不会；输入的文字也会像说出的话一样传给智能体。
- **随时更换**——智能体的声音、识别模型、语言和麦克风都能在对话中途更换，由你更换或由智能体按你的要求更换：识别模型就地切换，换麦克风或语言会让麦克风重新开始，新声音的引擎加载时窗口显示“正在加载声音…”。
- **自然的节奏**——智能体的句子在 300 个字符以内整句说出，引擎在句中留下的停顿最长 0.6 秒，每句话只播放一次。
- **麦克风只能由你打开**——Live、Listening 录音、声音录制和麦克风测试只会在你亲手点击或按键时开始；智能体没有任何能打开麦克风的工具，窗口也不接受它对这些按钮的点击。顶部栏显示“麦克风已开启”、用途和时长，并带一个关闭它的叉号；如果五秒内没有打开任何工作室窗口，麦克风会自动关闭。
- **麦克风与声音**——在任何窗口按 M 或 Ctrl+Shift+空格暂停（智能体停止说话也不再听你；按住说话），叉号结束对话并打断智能体的发言、电平表、回放自己的声音、扬声器测试和智能体音量。
- **角色：任何对话的陪练**——选择代理扮演谁：面试官、投资人、想要折扣的客户、怀疑者、上司、难相处的同事、听众、语伴、辩论对手。角色是现成的点子，不是框架：代理可以修改它，你们也可以边聊边想出自己的角色——一场艰难的谈话、发音或语言练习、即兴表演、一场戏——并保存为 `roles` 文件夹里的文件。对话结束后，代理的复盘会给出你的语速、停顿、口头禅和应答速度，你的三句话、三处可改之处和一个目标，并与你上次扮演同一角色时相比较。
- **五种外观和小部件**——光环、声波、柱状、环形和点阵，以及置于所有窗口之上的小部件；Ctrl+3 打开 Live。
- **实测**——你说完后 0.64–0.74 秒这句话就变成文字（RTX 4090 上的 Parakeet），智能体写出回答后 15 毫秒到 1 秒即可听到首个声音，取决于引擎。

**其他**

- **兼容 OpenAI 的 API**、带窗口控制的 **MCP**、使用同一套工具的 OpenRouter 模型助手面板。
- **诊断**——显卡、驱动、CUDA、库、日志，以及不含密钥的问题报告包。
- **整个程序支持六种语言**，浅色和深色主题，自动更新，完全便携。
- **首次启动只问你需要什么**——声音、识别和附加功能；引擎、库和适配你显卡的版本会随所选内容一起下载，每项一行并标明大小。
- **命令面板**（Ctrl+K）、自定义快捷键、简易模式，以及每个控件旁的“?”提示。

## 截图

开始界面——文本、书、字幕或播客脚本都能变成项目：

![Speech Studio 开始界面](docs/screenshots/zh-08-home.webp)

Listening——带说话人和逐词时间的文字稿、卡拉 OK 播放器、按文字剪辑和导出：

![Speech Studio Listening](docs/screenshots/zh-06-listening.webp)

Live——与 AI 智能体语音对话：你说了什么、它回答了什么，五种外观，暂停和结束对话：

![Speech Studio 中的 Live](docs/screenshots/zh-11-live.webp)

## 系统要求

- **系统：** Windows 10 / 11（x64）；Apple silicon 上的 macOS 13 或更新版本和 Linux x86-64 为实验性构建
- **显卡：** 8 GB 或以上显存的 NVIDIA 显卡。Turing 及更新的显卡（GTX 16、RTX 20 及以上）配 580 或更新的驱动运行 CUDA 13 构建；GTX 900、GTX 10、Volta 以及 525–579 驱动运行 Higgs、Audio8、Supertonic、Parakeet、Nemotron、CrisperWhisper、说话人分离、Qwen3-TTS、人声分离和导演的 CUDA 12 构建，Parakeet Ultra 则走 Vulkan。Drama 3 需要 CUDA 13：可整体放入 24 GB；6 GB 起其专家（18 GB）放在内存中，此时需要 32 GB 内存，占用多少显存在设置中选择（“自动”或 5 至 24 GB）。AMD 或 Intel 显卡运行 Vulkan 构建，没有显卡的电脑运行 CPU 构建，Mac 运行 Metal（没有 Drama 3）；这些配置作者未测试
- **WebView2**——Windows 11 已预装；Windows 10 上安装程序会自动获取
- **磁盘：** 默认模型、引擎和运行库约 9 GB，另加你添加的内容（Drama 3 为 23 GB）

在 NVIDIA 电脑上，唯一需要手动安装的是较新的 **[NVIDIA 驱动](https://www.nvidia.com/Download/index.aspx)**。

## 快速开始

1. 从[最新发布](https://github.com/timoncool/speech-studio/releases/latest)**下载**：Windows 用便携版 `Speech-Studio-<版本>-portable-windows-x64.zip`（解压到任意位置）或安装程序 `Speech.Studio_<版本>_x64-setup.exe`；macOS 用 `Speech-Studio-<版本>-macos-arm64.dmg`；Linux 用 `Speech-Studio-<版本>-linux-x86_64-experimental.AppImage` 或 `Speech-Studio-<版本>-linux-amd64-experimental.deb`。
2. **运行** `Speech Studio.exe`（Windows）、“应用程序”中的 Speech Studio（macOS）或 AppImage（Linux）。
3. 在**首次运行**面板点击**下载所选**——程序一次性下载模型、引擎和运行库。
4. **粘贴文本**并点击**创建**，或切换到 **Listening** 拖入录音。

> 在 Windows 上，所有内容都下载并保存在**程序文件夹内**：模型、缓存、声音和项目不会写到别处。在 Linux 上保存在 `~/.local/share/speech-studio`，在 macOS 上保存在 `~/Library/Application Support/Speech Studio`。

变更记录见 [CHANGELOG.md](CHANGELOG.md)，程序顶部的星光按钮也会显示。贡献者和编程智能体的规则：[AGENTS.md](AGENTS.md)。

## 模型与引擎

- **参考音频合成** — VoxCPM2 可生成 48 kHz 音频。中文和英文可试用 IndexTTS2，标注重音的俄语可选 Mat-TTS v3。
- **转写和听写** — TinyASR 通过 audio.cpp 运行。从 12 个语言包中选择支持目标语言的一个即可。中文请选择 ZH。
- **语音对话** — Haru 4B Q8 支持实验性流式语音回复。SAVA 可检测说话结束的时间。
- **训练** — 训练 VoxCPM2 LoRA 需要专用 Q8 权重和 voxr，运行环境为 Windows x64、CUDA 13 和 SM 89 显卡。

Speech Studio 会为你选择的功能和设备下载所需组件。模型、引擎和依赖项并不相同：安装模型不一定会同时安装共享运行库或编解码器。来源、文件、兼容构建和使用条款见[模型与引擎目录](MODELS.zh.md#models-zh)。

## 故障排除

**安装程序卡在 WebView2。** 使用微软的 [Evergreen Standalone x64](https://go.microsoft.com/fwlink/p/?LinkId=2124701) 离线安装程序安装 WebView2，然后重新运行 Speech Studio 安装程序。

**下载停滞或失败。** 大文件会从中断处继续，再点一次按钮即可。若无法访问 Hugging Face 或 GitHub，请在“设置 → **网络**”中设置代理，或把表中的文件放到位后点击**从文件夹导入**。

**声音引擎提示显卡或驱动过旧。** CUDA 13 构建需要 Turing 及更新的显卡（GTX 16、RTX 20 及以上）和 580 或更新的驱动；GTX 900、GTX 10、Volta 以及 525–579 驱动会自动获得 CUDA 12 构建。Drama 3 只有 CUDA 13 构建：在较旧的显卡或驱动上，请更新驱动，或换用其他引擎或云端声音。

**识别找不到语音。** 录音比语音阈值更安静：在“识别 → 按停顿切分”中降低阈值。

**设置 → 诊断**可生成不含密钥的问题报告包，请附在 [issue](https://github.com/timoncool/speech-studio/issues) 中。

## 工作原理

Speech Studio 使用 **Tauri 2（Rust）** 外壳、本地 `speech-server`（axum，`127.0.0.1:8797`）以及 React 19、Vite 和 Tailwind 界面。Dub crates 已包含在应用中。离线识别（包括 TinyASR）使用 [timoncool/audio.cpp](https://github.com/timoncool/audio.cpp) 服务器。Qwen3-TTS Base 使用 audio.cpp，CustomVoice 和 VoiceDesign 使用 [qwentts.cpp](https://github.com/timoncool/qwentts.cpp)，Drama 3 使用 [drama-rs](https://github.com/timoncool/drama-rs)。DPDFNet、RUAccent 和 WeSpeaker 使用 ONNX Runtime。BSRoformer.cpp 和 llama.cpp 是辅助服务器，FFmpeg 处理音频；运行时不需要 Python 进程。

### 从源码构建

```bash
git clone https://github.com/timoncool/speech-studio.git
cd speech-studio

cd frontend && npm install && npm run build && cd ..   # 1) SPA
cargo build --release -p speech-server                  # 2) 原生服务器（axum）
cd desktop && npm install && npx tauri build            # 3) 桌面外壳（Tauri）
```

需要 Node 20+、Rust（MSVC 工具链）和 WebView2。引擎无需重新构建——程序会下载预编译的二进制文件。发布包由 `scripts/build-release.ps1`（Windows）、`scripts/build-linux-docker.sh`（Linux，在 Ubuntu 22.04 容器中）和 `scripts/build-release-macos.sh`（macOS，在 Apple silicon 的 Mac 上）构建。

### Linux（实验性）

Linux x86-64 的 .deb 和 AppImage 为**实验性**：同一份代码，配上同样引擎的 Linux 构建，作者没有在真实 Linux 桌面上运行过。非常欢迎以 pull request 提交修复。NVIDIA 驱动（CUDA 13 构建需 580 或更新，CUDA 12 构建需 525 或更新）、`libgomp1` 和 `libssl3` 来自系统；模型和引擎存放在 `~/.local/share/speech-studio`。

### macOS（实验性）

适用于 Apple silicon 上 macOS 13 或更新版本的 .dmg 同样是**实验性**的：同样引擎的 macOS 构建，运行于 Metal，作者没有在真实的 Mac 上运行过。那里没有 Drama 3，它只在 NVIDIA 显卡上运行。程序为 ad hoc 签名且未经公证，所以 macOS 会拦下首次启动：请在“系统设置 → 隐私与安全性”中点一次**仍要打开**。模型和引擎存放在 `~/Library/Application Support/Speech Studio`。

## 匿名统计与新闻

程序启动时及之后每小时向作者的服务器获取新闻，请求不带任何标识。首次运行界面有一个默认勾选的**发送匿名使用统计**复选框；设置中也有同样的开关，旁边是**发送了什么**。勾选时，程序发送当天的报告：本机生成的随机安装 id、程序版本、操作系统、界面语言、显卡厂商、显存档位以及 CUDA 是否可用、完成/失败/取消的任务数量、各阶段使用的模型、本地引擎配音的语音秒数及其工作秒数，以及任务失败原因（一行文字，已去除路径、名称和引号中的文本；下载失败时为组件及其来源网站）。绝不发送：文本、录音、声音、文件名或任何个人信息。环境变量 `DO_NOT_TRACK=1` 或 `STUDIO_TELEMETRY=0` 会完全关闭统计。

## 更多便携 AI 程序

| 项目 | 简介 |
|--------|----------|
| [Dub Studio](https://github.com/timoncool/dub-studio) | AI 视频配音：克隆声音、翻译字幕和画面文字 |
| [ACE-Step Studio](https://github.com/timoncool/ACE-Step-Studio) | AI 音乐工作室——歌曲、人声、翻唱、MV |
| [YuE2 Studio](https://github.com/timoncool/YuE2-Studio) | 带可编辑乐谱的 AI 歌曲生成器 |
| [MiniMax Music3 Studio](https://github.com/timoncool/MiniMax-Music3-Studio) | 基于 MiniMax Music 3 的本地/云端原生音乐工作室 |
| [VideoSOS](https://github.com/timoncool/videosos) | AI 视频工作室 |

## 参与与分支

非常欢迎协作者：修复 **macOS 和 Linux** 构建，改进 Vulkan 上的 **AMD 和 Intel 显卡**支持，增加界面语言（`frontend/src/locales/`、`crates/speech-i18n/locales/`）——fork 后提交 pull request。

## 作者

- **Nerual Dreming** — [Telegram](https://t.me/nerual_dreming) | [X](https://x.com/nerualdreming) | [neuro-cartel.com](https://neuro-cartel.com) | [ArtGeneration.me](https://artgeneration.me) 创始人
- **Neuro-Soft** — [Telegram](https://t.me/neuroport) | 便携 AI 程序

## 致谢

- **[Boson AI](https://huggingface.co/bosonai)**——Higgs Audio v3；**[drbaph / Higgs-Audio-v3-Studio](https://huggingface.co/drbaph/Higgs-Audio-v3-Studio)**——其 GGUF 量化。
- **[Fish Audio](https://fish.audio)**——Drama 3；**[apiplant/drama-q4](https://huggingface.co/apiplant/drama-q4)**——Q4 权重；**[drama-rs](https://github.com/timoncool/drama-rs)**——Rust/CUDA 引擎。
- **[Qwen 团队](https://huggingface.co/Qwen)**——Qwen3-TTS；**[ServeurpersoCom / qwentts.cpp](https://github.com/ServeurpersoCom/qwentts.cpp)** 和 **[Serveurperso/Qwen3-TTS-GGUF](https://huggingface.co/Serveurperso/Qwen3-TTS-GGUF)**——C++ 引擎和 GGUF 量化；**[siriusfreak](https://huggingface.co/siriusfreak/qwen3-tts-12hz-1.7b-ru-stress-cf)**——俄语重音 LoRA。
- **[Edge0](https://huggingface.co/Edge0/Audio8-TTS-Realistic-Air)**——Audio8 TTS Realistic-Air；**[Hansda/Audio8-TTS-Realistic-Air-GGUF](https://huggingface.co/Hansda/Audio8-TTS-Realistic-Air-GGUF)**——GGUF 量化。
- **[Supertone](https://huggingface.co/Supertone)**——Supertonic 3；**[askurios8/supertonic-3-int8](https://huggingface.co/askurios8/supertonic-3-int8)**——int8 导出。
- **[RUAccent](https://huggingface.co/ruaccent)**——重音、«ё» 和同形异音词。
- **[NVIDIA](https://huggingface.co/nvidia)**——Parakeet-TDT、Nemotron 3.5 ASR 和 Nemotron 3 Diarization；说话人分离的 ONNX 来自 [altunenes/parakeet-rs](https://github.com/altunenes/parakeet-rs)。
- **[handy-computer / transcribe.cpp](https://github.com/handy-computer/transcribe.cpp)** — 旧版本 (GGUF: Parakeet-TDT, Parakeet Ultra, Nemotron 3.5, Silero VAD, VoxLingua107).
- **[Silero](https://github.com/snakers4/silero-vad)**——Silero VAD v6；**[Ceva-IP / DPDFNet](https://huggingface.co/Ceva-IP/DPDFNet)**——降噪。
- **[nyra health / CrisperWhisper 2.0 turbo](https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo)**——带词时间的 Whisper 识别；**[0xShug0 / audio.cpp](https://github.com/0xShug0/audio.cpp)**——运行 Higgs Audio v3、Audio8 TTS、Supertonic 3、Parakeet-TDT v3、Nemotron 3.5、CrisperWhisper 和 Nemotron 3 Diarization 的引擎。
- **[chenmozhijin / BSRoformer.cpp](https://github.com/chenmozhijin/BSRoformer.cpp)** 和 **[GaboxR67](https://huggingface.co/GaboxR67)**——人声分离。
- **[WeSpeaker](https://huggingface.co/Wespeaker/wespeaker-voxceleb-resnet34-LM)**——声音相似度；**[Google Gemma](https://huggingface.co/google)** 和 **[llama.cpp](https://github.com/ggml-org/llama.cpp)**——导演。
- **[ONNX Runtime](https://github.com/microsoft/onnxruntime)**、**[FFmpeg](https://ffmpeg.org)**、**[Tauri](https://tauri.app)**、**[ort](https://github.com/pykeio/ort)** 以及 NVIDIA CUDA 库。

## 支持作者

我开发开源软件并从事 AI 研究——我做的大部分东西都免费开放。捐助能让我做更多开发和研究。

<!-- donate:start -->
<p>
<a href="https://app.lava.top/products/b2b5622d-76aa-4f3f-a551-863974877dc5/46fa7e6f-7a34-4c7c-b171-fab47d03eae0?currency=USD"><img src=".github/donate/zh-lava-button-2f0873f1.svg" alt="任何国家，包括中国. 一次性捐助 · 每月支持. Visa · Mastercard · Apple Pay · PayPal · JCB · Diners Club · Discover · PIX · SEPA · iDEAL / Wero · Bancontact · MB WAY · Mir · SBP" width="450"></a>&nbsp;&nbsp;<a href="https://boosty.to/neuro_art"><img src=".github/donate/zh-boosty-button-66348464.svg" alt="来自俄罗斯、白俄罗斯和独联体. 每月订阅. Visa / Mastercard，任何国家（美元、欧元）· 俄罗斯银行卡（Mir）· SBP · SberPay" width="370"></a>
</p>
<p>
<a href="DONATE.zh.md"><b>全部支持方式及说明</b></a> · <a href="https://timoncool.github.io/speech-studio/donate.html">网站版</a>
</p>
<!-- donate:end -->

## Star 历史

<a href="https://github.com/timoncool/speech-studio/stargazers">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="docs/stars-dark.svg" />
   <source media="(prefers-color-scheme: light)" srcset="docs/stars-light.svg" />
   <img alt="Star History Chart" src="docs/stars-light.svg" />
 </picture>
</a>

## 许可证

应用代码采用 [MIT](LICENSE)。模型及其他组件有各自的[许可与条款](MODELS.zh.md#models-zh)。

<sub>文本转语音 · 声音克隆 · 俄语 TTS · 重音标注 · 有声书制作 · 播客 · 语音识别 · 转写 · 说话人分离 · 离线 · 本地 · 开源 · Windows · macOS · Linux</sub>
