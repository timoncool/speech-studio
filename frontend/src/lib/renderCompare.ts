import type { Render } from "./speech";
import type { PlaybackState } from "./renderPlayback";

export const renderKey = (r: Render) => JSON.stringify([r.pid, r.file]);
export type Participant = {
  file: Render;
  revision: string;
  failure: PlaybackState["failure"];
};
export type Pair = [Participant | null, Participant | null];
export const volumeKey = "speech.render.previewVolume";

export function readPreviewVolume() {
  try {
    const stored = localStorage.getItem(volumeKey);
    if (stored === null) return { level: 1, error: false };
    const level = Number(stored);
    if (stored.trim() && Number.isFinite(level) && level >= 0 && level <= 1) return { level, error: false };
  } catch {
    return { level: 0, error: true };
  }
  return { level: 0, error: true };
}
