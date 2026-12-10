/** The project the transport and its scale describe: the autoplay run's read snapshot while it runs, the editor's copy
 * otherwise. When the run ends (or an edit to a covered take drops the snapshot), the editor's copy takes over again. */
export function playbackModel<T>(snapshot: T | null, editor: T | null): T | null {
  return snapshot ?? editor;
}

/** The block a skip step lands on within a session's own block order: the snapshot's order while an autoplay run owns
 * playback, so Next/Previous never jump into the editor's older copy. */
export function skipTarget(order: readonly string[], playing: string | null, step: 1 | -1): string | null {
  if (!order.length) return null;
  const at = playing ? order.indexOf(playing) : -1;
  const from = at < 0 ? (step === 1 ? -1 : order.length) : at;
  return order[from + step] ?? null;
}
