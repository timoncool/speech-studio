import type { HardwarePresets } from "./api";
import type { EngineCaps } from "./speech";

type SpeechEngine = Pick<EngineCaps, "id" | "languages" | "needs_voice" | "unavailable"> & {
  voice_modes?: { presets: boolean; library: boolean };
};

export function speechSupported(item: SpeechEngine, hardware: HardwarePresets["hardware"] | undefined,
  isCloud: (id: string) => boolean, lang: string) {
  if (!hardware || !item.id || item.unavailable !== null) return false;
  if (isCloud(item.id)) return true;
  const ready = hardware.ready_tts;
  if (ready !== undefined || hardware.platform === "macos-arm64") {
    if (!Array.isArray(ready) || !ready.includes(item.id)) return false;
  }
  return lang === "auto" || item.languages.length === 0 || item.languages.includes(lang);
}

export function autoSpeechChoice(engines: readonly SpeechEngine[] | null, hardware: HardwarePresets["hardware"] | undefined,
  isCloud: (id: string) => boolean, lang = "auto") {
  if (!hardware || hardware.platform === "macos-arm64" || hardware.ffmpeg_available === false) return "";
  return engines?.find(item => !isCloud(item.id) && item.needs_voice === false &&
    (item.voice_modes === undefined || item.voice_modes.presets === true) &&
    speechSupported(item, hardware, isCloud, lang))?.id ?? "";
}
