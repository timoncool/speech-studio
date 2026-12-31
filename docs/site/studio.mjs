// What the project page says about this studio beyond its text: the release it offers, the features
// its tiles show (places in each language's features list, with the screenshot each shows), and the answers it points to.
export const STUDIO = {
  id: 'speech',
  name: 'Speech Studio',
  repo: 'https://github.com/timoncool/speech-studio',
  site: 'https://timoncool.github.io/speech-studio/',
  published: {
    version: '0.6.0',
    imageLanguages: { en: 'en', ru: 'ru', es: 'es', fr: 'fr', pt: 'pt', zh: 'zh', tr: 'en' },
    installerBytes: 23111916,
    files: {
      windows: 'Speech.Studio_0.6.0_x64-setup.exe',
      portable: 'Speech-Studio-0.6.0-portable-windows-x64.zip',
      appimage: 'Speech-Studio-0.6.0-linux-x86_64-experimental.AppImage',
      deb: 'Speech-Studio-0.6.0-linux-amd64-experimental.deb',
    },
  },
  updated: '2026-12-31',
  hero: '01-speech',
  bento: [
    { feature: 0, shot: '02-voices' },
    { feature: 1, shot: '03-stress' },
    { feature: 2, shot: '04-quality' },
    { feature: 3, shot: '05-dialog' },
    { feature: 5, shot: '06-listening' },
    { feature: 7, shot: '07-agent' },
  ],
  faq: { stress: 1, mcp: 7 },
  arch: "Speech Studio (Tauri + React)\n└─ speech-server (Rust / axum)\n   ├─ Drama 3, Qwen3-TTS\n   ├─ ONNX Runtime (RUAccent, DPDFNet)\n   └─ audio.cpp (Higgs, Audio8, Supertonic)",
};
