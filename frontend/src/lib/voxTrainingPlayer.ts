export type VoxTrainingSide = "base" | "adapted";

export type VoxTrainingTrack = {
  id: string;
  src: string;
  label: string;
};

export type VoxTrainingPlayerProps = {
  pairId: string;
  base: VoxTrainingTrack;
  adapted: VoxTrainingTrack;
  onSideChange?: (side: VoxTrainingSide) => void;
};

export type PlaybackState = "paused" | "waiting" | "playing" | "ended";
export type PlaybackFailure =
  | { kind: "duration" }
  | { kind: "media" | "play"; detail: string };

function localSource(track: VoxTrainingTrack) {
  if (!track?.id?.trim() || !track.label?.trim() || !track.src?.trim()) return null;
  if (!URL.canParse(track.src, location.href)) return null;
  const url = new URL(track.src, location.href);
  if (url.origin !== location.origin || url.origin === "null" || url.username || url.password) return null;
  if (!["http:", "https:", "blob:"].includes(url.protocol)) return null;
  return url.href;
}

export function comparisonSources({ pairId, base, adapted }: VoxTrainingPlayerProps) {
  const a = localSource(base);
  const b = localSource(adapted);
  if (!pairId?.trim() || !a || !b || base.id.trim() === adapted.id.trim()) return null;
  // A media fragment can change the playback range, not the identity of a recording.
  if (a.split("#")[0] === b.split("#")[0]) return null;
  return { base: a, adapted: b };
}

export function playbackTarget(seconds: number, duration: number | null, resume: boolean) {
  const position = duration === null ? seconds : Math.min(seconds, duration);
  const state: PlaybackState = position === duration ? "ended" : resume ? "waiting" : "paused";
  return { position, state };
}
