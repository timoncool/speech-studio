<div align="center">

<img src="frontend/public/favicon.svg" width="72" alt="Speech Studio logo"/>

# Speech Studio

**Free, offline AI voice studio for Windows, macOS (Apple silicon) and Linux — voice any text with cloned and built-in voices, and turn recordings into text with the speakers. Russian done right: numbers in their cases, stress marks, «ё» and homographs. 100% local, zero Python: one native app (Rust + C++ on CUDA, Vulkan or Metal). Download components as needed.**

[![License](https://img.shields.io/github/license/timoncool/speech-studio?style=flat-square)](LICENSE)
[![Stars](https://img.shields.io/github/stars/timoncool/speech-studio?style=flat-square)](https://github.com/timoncool/speech-studio/stargazers)
[![Latest release](https://img.shields.io/github/v/release/timoncool/speech-studio?include_prereleases&style=flat-square)](https://github.com/timoncool/speech-studio/releases)
[![Downloads](https://img.shields.io/github/downloads/timoncool/speech-studio/total?style=flat-square)](https://github.com/timoncool/speech-studio/releases)
[![Last commit](https://img.shields.io/github/last-commit/timoncool/speech-studio?style=flat-square)](https://github.com/timoncool/speech-studio/commits)

**English** · [Русский](README.ru.md) · [中文](README.zh.md) · [Español](README.es.md) · [Português](README.pt.md) · [Français](README.fr.md) · [Türkçe](README.tr.md)

![Speech Studio — a voiced dialog with a voice per character](docs/screenshots/en-01-speech.webp)

</div>

## What it is

**Speech Studio** has three modes. **Speech** voices text: a line, a dialog with a voice per character, a podcast the director writes for you, or a whole book from EPUB, FB2, PDF or DOCX. **Listening** turns a recording, a video or a link into text with who said what and when, cuts it by its words, checks a voicing against the text it should say and makes library voices from its speakers. **Live** is a voice conversation with an AI agent connected over MCP: it says each phrase as soon as it writes it and hears you through the microphone.

Everything runs **locally on your machine** — no cloud, no subscription; your texts, recordings and voiceprints never leave your computer. If you want a voice your card can't run, the cloud voices of **OpenRouter**, **Google Gemini**, **fal.ai** and **Runware** are there too, each behind its own key and a confirmation before the first call; they are off by default.

It's a **fully native app**: no embeddable Python, no torch, no CUDA wheels. The whole studio is **Rust + native C++ engines (GGUF/ONNX) on CUDA, Vulkan or Metal**. Models, engines, the CUDA and VC++ runtimes and ffmpeg are **downloaded by the app itself** on first run, and a model another of the author's studios already has is taken from it instead of downloaded again. **An NVIDIA GPU is what the app is built and tested for**; see *What runs where* for the rest.

## For AI agents

While Speech Studio is open it serves MCP at `http://127.0.0.1:8797/mcp`. Depending on the active profile, an agent such as Claude Code, Claude Desktop, Cursor or Codex can voice text, edit projects, cast voices, transcribe recordings and export audiobooks. Settings, **Agent (MCP)** shows whether an agent is connected and what to paste into the client. Only you can switch on the microphone. See [platform availability and author controls](docs/USER-GUIDE.md#availability).

1. Install the studio from the [latest release](https://github.com/timoncool/speech-studio/releases/latest) and start it.
2. Connect to its MCP server:
   ```bash
   claude mcp add --transport http speech-studio http://127.0.0.1:8797/mcp
   ```
   Other clients: `{ "mcpServers": { "speech-studio": { "type": "streamable-http", "url": "http://127.0.0.1:8797/mcp" } } }`
3. Read the skill the server serves (resource `studio://skill`), the same text as [docs/mcp-skill.md](docs/mcp-skill.md), and start with the tool `studio_status`.

The studio also speaks the OpenAI audio API on the same port — `POST /v1/audio/speech`, `POST /v1/audio/transcriptions`, `GET /v1/models` — so tools written for OpenAI voice and transcribe through it, with a library voice's name as `voice`. [llms.txt](llms.txt) says the same for tools that look for it. Only programs on this computer may connect.

## What you can make with it

- **An audiobook** — drop an EPUB or FB2: chapters, characters with their own voices, an M4B with chapters and cover, ACX loudness checked.
- **A podcast or a dialog** — the director writes a podcast on a topic for two or three speakers, or paste lines like «Anna: …»; the timeline shows every overlap.
- **A voice-over for a video** — voice a script or subtitles into their cues, lay music and sounds under it in the track editor, export at the video's loudness.
- **A transcript of an interview or a lecture** — who said what and when, word times, subtitles by broadcasters' rules, the recording cut by its text.
- **A check of a dubbing** — lay the script over the recording and see every word said wrong or skipped.
- **Your own voice library** — record or import voices, clean them, make voices from the speakers of a recording.
- **A voice for your AI agent** — talk with Claude Code or any MCP agent in Live, or let it voice and transcribe files through MCP or the OpenAI-compatible API.

Examples of every engine and voice, with Russian stress before and after, are on the [project page](https://timoncool.github.io/speech-studio/).

## Three modes

| Mode | What it does |
|------|--------------|
| 🔊 **Speech** | Text, dialog, podcast or book → voiced blocks with takes, checked by ear, exported as WAV, FLAC, MP3, OGG, M4A or M4B with chapters, subtitles and synced text |
| 👂 **Listening** | Audio, video or a link → a transcript with speakers and word times, a karaoke player, cut-by-text, export to SRT, VTT, ASS, TXT or JSON, a check against a reference text |
| 🎙️ **Live** | A voice conversation with an AI agent: the agent connected over MCP speaks each phrase as it writes it, you answer into the microphone and are recognised phrase by phrase, a phrase said over it stops it; only you turn the microphone on, pause with M or Ctrl+Shift+Space, a widget over every window |

## Features

**Voices and engines**

- **Six local engines** — [Higgs Audio v3](https://huggingface.co/bosonai) (cloning, emotions and sounds), **Fish Audio Drama 3** (the strongest open voice; the whole model on a 24 GB card, from 6 GB with its experts in RAM), **Audio8 TTS** (natural speech in 23 languages, cloning or the model's own voice), **Supertonic 3** (fast, ten built-in voices), **Qwen3-TTS 1.7B** (nine built-in voices, cloning, an instruction per block) and **Qwen3-TTS with Russian stress**, siriusfreak's LoRA applied at run time.
- **Engine per character and per block** over the project's own; an engine that can't speak the voice in use says which of its voices it takes.
- **Voice library** — a voice pack in one click, 743 Russian voices from the cloud catalogue, recording from the microphone, import of files and ZIPs, photo, gender, age, language, tags and consent; the reference transcript is recognised once and kept.
- **Clean a reference** — Mel-Band Roformer takes the voice from music, **DPDFNet** takes noise away with a strength control so speech stays alive; the original is kept.
- **Best piece of a reference** — windows at pauses between recognised words, each with its length, signal-to-noise, clipping and longest pause.
- **Voice by description** — Qwen3-TTS VoiceDesign makes a voice from "an elderly woman with a soft, slightly hoarse voice…": hear several candidates, keep one in the library.

- **Cloud voices** — OpenRouter, Google Gemini (parallel requests or Batch at half the price), fal.ai and Runware, each behind its own key and a confirmation before the first call.

**Text that sounds right**

- **Russian normaliser** — numbers in the right case and gender, dates, times, money, units, Roman numerals, Latin brand names and abbreviations.
- **Stress, «ё» and homographs** by RUAccent — the large homograph model (big_poetry in int8, the same choices as fp32) picks замо́к or за́мок by the sentence; doubtful ones are highlighted for you, your own `+` marks stay.
- **Pronunciation dictionary** — replace, regex and phonemes, scoped to the project, a language, a voice or an engine, Balabolka `.rex`/`.dic`/`.bxd` import, and a check by ear right from the dictionary.
- **SpeechKit-compatible markup** — `+` stress, `sil<[300]>` and `[pause 500ms]` pauses, `[rate:1.2]` tempo, `**accent**`; what an engine ignores is marked, never silently dropped.

- **More of the text read right** — an SSML subset, prosody hints coloured word by word, phone numbers, e-mail addresses and codes, a passage in another language in the same voice, and a check of the script before voicing.

**Projects**

- **Text as the timeline** — blocks with speakers, takes (up to five), stale tracking, undo and redo, drag to reorder, search and replace with regex, notes and markers.
- **Quality control** — every take recognised back and compared word by word, plus checks for clipping, silence, cut-off, a click at the end, a repeated phrase, a long tail, music or noise instead of speech, and similarity to the reference voice; several takes with the best one picked.
- **Dialog and podcasts** — `Anna:` and `[Anna]` lines become characters, the director writes a podcast on a topic for N speakers, continues a script inside an open project or rewrites the lines you select, negative pauses make interruptions, and the **timeline** shows every overlap with cut, join or keep.
- **Audiobooks** — EPUB, FB2, PDF, DOCX, HTML, Markdown and TXT with chapter preview, cast by the director, M4B with chapters and cover, parts for long books, ACX loudness check.
- **Subtitles as a project** — SRT, VTT and ASS lines voiced into their cues: the tempo raised ahead, a retry when a take doesn't fit, then stretching and borrowing the silence before the line.
- **Export check** — blocks missing, stale, failed, with a changed file or too long for their cue are listed before export; only the length may be allowed through.
- **Loudness** — video (−14 LUFS), podcast (−16 LUFS) and ACX presets with a true-peak limiter, room tone and breaths between blocks.
- **Project file** — `.speechproj` with text, voices and audio carries a project to another computer.

- **Montage** — a track editor under the text: move, trim, fade and level each clip, music and sound tracks from files or folders, or a song made right there in YuE2, MiniMax Music3 or ACE-Step Studio.
- **Export for every use** — a file per chapter, a track per character in a ZIP, a CSV table of lines, voice effects (radio, phone, loudspeaker), even loudness of pieces, sample rate and bit depth, file name templates, a SHA-256 manifest and a note on how it was made.
- **Compare and approve** — A/B of takes, a blind comparison of engines on the same text, approved blocks a re-voicing leaves alone, a quality traffic light and a project report.
- **Books and plays** — direct speech apart from the author's, a cast of characters with voices picked for them, footnotes cleaned out, the book's names into the dictionary, a project updated from a corrected book without losing what is voiced, and an HTML player of the book.

**Listening**

- Speech recognition uses the shared audio.cpp server; availability depends on the installed build.
- **A hint for CrisperWhisper** — topic and spellings, plus the corrections you add.
- **Batch** — drop several files at once; each becomes a recording queued for recognition.
- **Lay a known text over the recording** — the reference text takes the time of each heard word, sentence by sentence.
- **Voices from speakers** — a library voice from each speaker's cleanest words.

- **As you speak** — recognition from the microphone phrase by phrase, a watched folder recognised in the background, quick recognition without the editor.
- **The right model by itself** — with the language on Auto, VoxLingua107 finds it and the recording goes to a recogniser that knows it; the chosen model downloads the first time it is used.
- **Subtitles by broadcasters' rules** (Netflix, BBC and others), who talks how much, numbers as digits in export.

**Live**

- **A conversation by voice** — the agent connected over MCP says each phrase as soon as it writes it; you answer into the microphone and are recognised phrase by phrase; a phrase of two words or more said over the agent stops it, while a cough, a laugh or an «uh-huh» does not; a typed line reaches the agent like a spoken one.
- **Hands-free start — the voice gate** — Live can arm itself and start a conversation on its own: on your own voice (a voice print enrolled on the device; no one else's voice starts it) and a wake phrase you set in any language, used alone or together, each with its own strictness and a live check that shows how surely it fires. The voice print and the wake-word model stay on the device, everything is off by default, and autostart on login opens Live ready to listen.
- **Changes on the fly** — the agent's voice, the recogniser, the language and the microphone can be changed in the middle of a conversation, by you or by the agent at your request: the recogniser switches in place, a new microphone or language restarts the microphone, and the window says «Loading the voice…» while a new voice's engine loads.
- **A natural pace** — an agent's sentence is said whole up to 300 characters, a pause an engine leaves inside a phrase is heard at most 0.6 s long, and each phrase is heard once.
- **Only you turn the microphone on** — Live, a Listening recording, a voice recording and the microphone test start only on your own click or key; an agent has no tool that turns the microphone on, and the window does not take its clicks on those buttons. The top bar shows «Microphone on», what it is on for and for how long, with a cross that turns it off; with no studio window open for five seconds the microphone turns off by itself.
- **Microphone and sound** — pause with M or Ctrl+Shift+Space from any window (the agent falls silent and does not hear you; hold to talk), the cross ends the conversation and what the agent is saying, level meters, hearing yourself back, a speaker test and the agent's volume.
- **Roles: a trainer for any conversation** — pick who the agent plays: an interviewer, an investor, a client after a discount, a sceptic, a boss, a difficult colleague, an audience, a language partner, a debate opponent. A role is a ready idea, not a frame: the agent may change it, and you two make up your own just by talking — a hard conversation, a diction or language drill, an improvisation, a scene of a play — and keep it as a file in the `roles` folder. After the conversation the agent's review gives your pace, pauses, filler words and how soon you answered, three of your phrases, three things to change and one goal, compared with your last time in the same role.
- **Five looks and a widget** — aura, wave, bars, radial and matrix, and a small widget over every window; Ctrl+3 opens Live.
- **Measured** — your phrase is text 0.64–0.74 s after you stop speaking (Parakeet on an RTX 4090), and the first sound of the answer comes 15 ms to 1 s after the agent writes it, by engine.

**Everywhere**

- **OpenAI-compatible API**, **MCP** with window control for agents, an assistant panel on an OpenRouter model with the same tools.
- **Diagnostics** — graphics card, driver, CUDA, libraries, logs, a bug-report package without keys.
- **The whole app in six languages**, light and dark theme, auto-update, fully portable.
- **First run asks only what you want** — voices, recognition and extras; engines, libraries and the build for your card come with them, one line each with its size.
- **Command palette** (Ctrl+K), your own hotkeys, a simple mode and a «?» hint on every control.

## Screenshots

The start screen — a text, a book, subtitles or a podcast script becomes a project:

![Speech Studio start screen](docs/screenshots/en-08-home.webp)

Listening — a transcript with speakers and word times, a karaoke player, cut-by-text and export:

![Speech Studio Listening](docs/screenshots/en-06-listening.webp)

Live — a voice conversation with an AI agent: what you said and what it answers, five looks, pause and end the conversation:

![Live in Speech Studio](docs/screenshots/en-11-live.webp)

The voice gate — Live starts hands-free on your own voice and a wake phrase you set, each checked live:

![The voice gate in Speech Studio](docs/screenshots/en-12-voicegate.webp)

## Requirements

- **OS:** Windows 10 / 11 (x64); macOS 13 or newer on Apple silicon and Linux x86-64 as experimental builds
- **GPU:** NVIDIA with 8 GB of VRAM or more. Cards from Turing on (GTX 16, RTX 20 and newer) with driver 580 or newer run the CUDA 13 builds; GTX 900, GTX 10, Volta and drivers 525–579 run the CUDA 12 builds of Higgs, Audio8, Supertonic, Parakeet, Nemotron, CrisperWhisper, diarization, Qwen3-TTS, separation and the director, and Parakeet Ultra through Vulkan. Drama 3 needs CUDA 13: it runs whole on 24 GB; from 6 GB its experts (18 GB) live in RAM, which then needs 32 GB, and the VRAM it takes is set in Settings (Auto or 5 to 24 GB). An AMD or Intel card runs the Vulkan builds, a computer without a card the CPU ones, a Mac Metal (no Drama 3); these setups are not tested by the author
- **WebView2** — preinstalled on Windows 11; on Windows 10 the installer fetches it
- **Disk:** about 9 GB for the default models, engines and runtime, plus what you add (Drama 3 is 23 GB)

On an NVIDIA machine the only thing you install by hand is a recent **[NVIDIA driver](https://www.nvidia.com/Download/index.aspx)**.

## Quick start

1. **Download** from the [latest release](https://github.com/timoncool/speech-studio/releases/latest): for Windows the portable `Speech-Studio-<version>-portable-windows-x64.zip` (unzip anywhere) or the installer `Speech.Studio_<version>_x64-setup.exe`; for macOS `Speech-Studio-<version>-macos-arm64.dmg`; for Linux `Speech-Studio-<version>-linux-x86_64-experimental.AppImage` or `Speech-Studio-<version>-linux-amd64-experimental.deb`.
2. **Run** `Speech Studio.exe` (Windows), Speech Studio from Applications (macOS) or the AppImage (Linux).
3. On the **First run** panel press **Download selected** — the app fetches models, engines and runtime once.
4. **Paste a text** and press **Create**, or switch to **Listening** and drop a recording.

> On Windows everything downloads and lives **inside the app folder**: models, caches, voices and projects go nowhere else. On Linux it lives in `~/.local/share/speech-studio`, on macOS in `~/Library/Application Support/Speech Studio`.

What changed and when is in [CHANGELOG.md](CHANGELOG.md), and the sparkles button at the top of the app shows it. Rules for contributors and coding agents: [AGENTS.md](AGENTS.md).

## Models and engines

- **Speech from a voice sample** — VoxCPM2 generates 48 kHz speech. For Chinese or English, try IndexTTS2. For Russian, Mat-TTS v3 supports stress marks.
- **Transcription and dictation** — TinyASR runs through audio.cpp. The [TinyASR EN/RU/UK language pack](https://huggingface.co/amx-community/TinyASR-GGUF) ships with the app. On first use Speech fetches the pack for the requested language, using the interface language for Auto. Installed packs are reused.
- **Voice conversations** — Haru 4B Q8 is an experimental streaming model. SAVA detects when you finish speaking.
- **Training** — VoxCPM2 LoRA training uses separate Q8 weights and voxr on Windows x64 with CUDA 13 and an SM 89 GPU.

Speech Studio downloads the components needed for the features and devices you select. Models, engines and their dependencies are separate: installing one model does not necessarily install every runtime or shared codec. See the [models and engines catalogue](MODELS.md#models-en) for sources, files, supported builds and model terms.

## Troubleshooting

**The installer stops on WebView2.** Install WebView2 from Microsoft's [Evergreen Standalone x64](https://go.microsoft.com/fwlink/p/?LinkId=2124701) installer, then run the installer of Speech Studio again.

**Downloads stall or fail.** Large files resume from where they stopped, so press the button again. If Hugging Face or GitHub is blocked for you, set a proxy in Settings → **Network**, or put the files from the table in place and press **Import from folder**.

**A voice engine reports an old card or driver.** The CUDA 13 builds need a card from Turing on (GTX 16, RTX 20 and newer) and driver 580 or newer; GTX 900, GTX 10, Volta and drivers 525–579 get the CUDA 12 builds by themselves. Drama 3 has only a CUDA 13 build: on an older card or driver update the driver or use another engine or the cloud voices.

**Recognition finds no speech.** The recording is quieter than the speech threshold: lower it in **Recognition → Cutting at pauses**.

**Settings → Diagnostics** collects a package for a bug report without keys: attach it to an [issue](https://github.com/timoncool/speech-studio/issues).

## How it works

Speech Studio uses a native **Tauri 2 (Rust)** shell, `speech-server` (axum) on `127.0.0.1:8797`, and a React 19, Vite and Tailwind interface. Its Dub crates are part of the application. Offline recognition, including TinyASR, uses the [timoncool/audio.cpp](https://github.com/timoncool/audio.cpp) server. Qwen3-TTS Base uses audio.cpp; CustomVoice and VoiceDesign use [qwentts.cpp](https://github.com/timoncool/qwentts.cpp). Drama 3 uses [drama-rs](https://github.com/timoncool/drama-rs); DPDFNet, RUAccent and WeSpeaker use ONNX Runtime. BSRoformer.cpp and llama.cpp are helper servers; FFmpeg handles audio. There is no Python process at runtime.


### Build from source

```bash
git clone https://github.com/timoncool/speech-studio.git
cd speech-studio

cd frontend && npm install && npm run build && cd ..   # 1) SPA
cargo build --release -p speech-server                  # 2) native server (axum)
cd desktop && npm install && npx tauri build            # 3) desktop shell (Tauri)
```

Needs Node 20+, Rust (MSVC toolchain) and WebView2. The engines don't need rebuilding — the app downloads prebuilt binaries. The release packages come from `scripts/build-release.ps1` (Windows), `scripts/build-linux-docker.sh` (Linux, in an Ubuntu 22.04 container) and `scripts/build-release-macos.sh` (macOS, on a Mac with Apple silicon).

### Linux (experimental)

The .deb and the AppImage for Linux x86-64 are **experimental**: the same code with the Linux builds of the same engines, not run by the author on a real Linux desktop. Fixes are very welcome as pull requests. The NVIDIA driver (580 or newer for the CUDA 13 builds, 525 or newer for the CUDA 12 ones), `libgomp1` and `libssl3` come from the system; models and engines go into `~/.local/share/speech-studio`.

### macOS (experimental)

The .dmg for macOS 13 or newer on Apple silicon is **experimental** too: the macOS builds of the same engines on Metal, not run by the author on a real Mac. Drama 3 is not offered there, it runs on NVIDIA cards only. Models and engines go into `~/Library/Application Support/Speech Studio`.

**Gatekeeper:** Speech Studio is signed ad hoc and not notarized. Only proceed if you’ve verified that your copy came from the [official releases](https://github.com/timoncool/speech-studio/releases). Try opening **Speech Studio** from Applications first. If macOS blocks it because it can’t verify the developer, go to **System Settings → Privacy & Security** and click **Open Anyway** next to the notice for **Speech Studio** only. Confirm the app name before opening it. Leave system-wide security settings unchanged.

## Anonymous statistics and news

The app asks the author's server for news at start and then every hour; the request carries no id. The first-run screen has a checkbox **Send anonymous usage statistics**, checked by default; the same switch is in Settings, next to **What is sent**. While it is checked, the app sends the day's report: a random install id made on this computer, the app version, the OS, the window language, the graphics card as vendor, a video memory bucket and whether CUDA works, how many tasks finished, failed or were cancelled, the models each stage ran on, the seconds of speech the local engines voiced and the seconds they worked for them, and why a task failed as one line with paths, names and quoted text removed (for a failed download, the component and the site it came from). Never: texts, recordings, voices, file names or anything personal. `DO_NOT_TRACK=1` or `STUDIO_TELEMETRY=0` turns statistics off entirely.

## More portable AI apps

| Project | What it is |
|--------|----------|
| [Dub Studio](https://github.com/timoncool/dub-studio) | AI video dubbing with cloned voices, translated captions and on-screen text |
| [ACE-Step Studio](https://github.com/timoncool/ACE-Step-Studio) | AI music studio — songs, vocals, covers, clips |
| [YuE2 Studio](https://github.com/timoncool/YuE2-Studio) | AI song generator with an editable score |
| [MiniMax Music3 Studio](https://github.com/timoncool/MiniMax-Music3-Studio) | Native local/cloud AI music studio powered by MiniMax Music 3 |
| [VideoSOS](https://github.com/timoncool/videosos) | AI video studio |

## Contributing & forks

Collaborators are very welcome: fixes to the **macOS and Linux** builds, **AMD and Intel cards** on Vulkan, and more interface languages (`frontend/src/locales/`, `crates/speech-i18n/locales/`) — fork it and send a pull request.

## Authors

- **Nerual Dreming** — [Telegram](https://t.me/nerual_dreming) | [X](https://x.com/nerualdreming) | [neuro-cartel.com](https://neuro-cartel.com) | founder of [ArtGeneration.me](https://artgeneration.me)
- **Neuro-Soft** — [Telegram](https://t.me/neuroport) | portable AI apps

## Credits

- **[Boson AI](https://huggingface.co/bosonai)** — Higgs Audio v3, and **[drbaph / Higgs-Audio-v3-Studio](https://huggingface.co/drbaph/Higgs-Audio-v3-Studio)** — its GGUF quants.
- **[Fish Audio](https://fish.audio)** — Drama 3; **[apiplant/drama-q4](https://huggingface.co/apiplant/drama-q4)** — its Q4 weights; **[drama-rs](https://github.com/timoncool/drama-rs)** — the Rust/CUDA engine.
- **[Qwen team](https://huggingface.co/Qwen)** — Qwen3-TTS; **[ServeurpersoCom / qwentts.cpp](https://github.com/ServeurpersoCom/qwentts.cpp)** and **[Serveurperso/Qwen3-TTS-GGUF](https://huggingface.co/Serveurperso/Qwen3-TTS-GGUF)** — the C++ engine and the GGUF quants; **[siriusfreak](https://huggingface.co/siriusfreak/qwen3-tts-12hz-1.7b-ru-stress-cf)** — the Russian stress LoRA.
- **[Edge0](https://huggingface.co/Edge0/Audio8-TTS-Realistic-Air)** — Audio8 TTS Realistic-Air; **[Hansda/Audio8-TTS-Realistic-Air-GGUF](https://huggingface.co/Hansda/Audio8-TTS-Realistic-Air-GGUF)** — its GGUF quants.
- **[Supertone](https://huggingface.co/Supertone)** — Supertonic 3; **[askurios8/supertonic-3-int8](https://huggingface.co/askurios8/supertonic-3-int8)** — its int8 export.
- **[RUAccent](https://huggingface.co/ruaccent)** — stress, «ё» and homographs.
- **[NVIDIA](https://huggingface.co/nvidia)** — Parakeet-TDT, Nemotron 3.5 ASR and Nemotron 3 Diarization; the diarization's ONNX from [altunenes/parakeet-rs](https://github.com/altunenes/parakeet-rs).
- **[handy-computer / transcribe.cpp](https://github.com/handy-computer/transcribe.cpp)** — Earlier versions (GGUF: Parakeet-TDT, Parakeet Ultra, Nemotron 3.5, Silero VAD, VoxLingua107).
- **[Silero](https://github.com/snakers4/silero-vad)** — Silero VAD v6; **[Ceva-IP / DPDFNet](https://huggingface.co/Ceva-IP/DPDFNet)** — noise suppression.
- **[nyra health / CrisperWhisper 2.0 turbo](https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo)** — Whisper recognition with word times; **[0xShug0 / audio.cpp](https://github.com/0xShug0/audio.cpp)** — the engine Higgs Audio v3, Audio8 TTS, Supertonic 3, Parakeet-TDT v3, Nemotron 3.5, CrisperWhisper and Nemotron 3 Diarization run in.
- **[chenmozhijin / BSRoformer.cpp](https://github.com/chenmozhijin/BSRoformer.cpp)** and **[GaboxR67](https://huggingface.co/GaboxR67)** — voice separation.
- **[WeSpeaker](https://huggingface.co/Wespeaker/wespeaker-voxceleb-resnet34-LM)** — voice similarity; **[Google Gemma](https://huggingface.co/google)** and **[llama.cpp](https://github.com/ggml-org/llama.cpp)** — the director.
- **[ONNX Runtime](https://github.com/microsoft/onnxruntime)**, **[FFmpeg](https://ffmpeg.org)**, **[Tauri](https://tauri.app)**, **[ort](https://github.com/pykeio/ort)** and the NVIDIA CUDA libraries.

## Support the author

I build open-source software and do AI research — most of what I make is freely available. Donations let me build and research more.

<!-- donate:start -->
<p>
<a href="https://app.lava.top/products/b2b5622d-76aa-4f3f-a551-863974877dc5/46fa7e6f-7a34-4c7c-b171-fab47d03eae0?currency=USD"><img src=".github/donate/en-lava-button-7bb523e7.svg" alt="From any country, including China. One-time donation · Monthly support. Visa · Mastercard · Apple Pay · PayPal · JCB · Diners Club · Discover · PIX · SEPA · iDEAL / Wero · Bancontact · MB WAY · Mir · SBP" width="450"></a>&nbsp;&nbsp;<a href="https://boosty.to/neuro_art"><img src=".github/donate/en-boosty-button-024a53dd.svg" alt="From Russia, Belarus or CIS. Monthly subscription. Visa / Mastercard from any country (USD, EUR) · Russian cards (Mir) · SBP · SberPay" width="370"></a>
</p>
<p>
<a href="DONATE.md"><b>All the ways to support, with instructions</b></a> · <a href="https://timoncool.github.io/speech-studio/donate.html">on the site</a>
</p>
<!-- donate:end -->

## Star history

<a href="https://github.com/timoncool/speech-studio/stargazers">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="docs/stars-dark.svg" />
   <source media="(prefers-color-scheme: light)" srcset="docs/stars-light.svg" />
   <img alt="Star History Chart" src="docs/stars-light.svg" />
 </picture>
</a>

## License

The bundled [tweakcn theme presets](https://github.com/jnsahaj/tweakcn/blob/a3b47b37cba97dd637de517aab52c45ec0f83456/utils/theme-presets.ts) are adapted for Speech Studio under [Apache 2.0](frontend/src/lib/tweakcn-LICENSE.txt).

The application code is [MIT](LICENSE). Models and other components have their own [licences and terms](MODELS.md#models-en).

<sub>text to speech · voice cloning · Russian TTS · stress marks · audiobook maker · podcast · speech recognition · transcription · speaker diarization · offline · local · open source · Windows · macOS · Linux</sub>
