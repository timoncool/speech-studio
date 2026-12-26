import { api, type VoiceEntry } from "./api";

export function sampleUrl(voice: VoiceEntry) {
  return api.voiceSampleUrl(voice.name, false, voice.audio_revision ?? voice.size);
}

let active: { stop: () => void } | null = null;

export function stopPreview() {
  active?.stop();
}

export function playPreview(url: string, finish: (failed: boolean) => void) {
  stopPreview();
  const audio = new Audio(url);
  function end(failed: boolean) {
    if (active !== session) return;
    active = null;
    audio.onended = audio.onerror = null;
    audio.pause();
    audio.removeAttribute("src");
    audio.load();
    finish(failed);
  }
  const session = { stop: () => end(false) };
  active = session;
  audio.onended = session.stop;
  audio.onerror = () => end(true);
  audio.play().catch(() => end(true));
  return session.stop;
}
