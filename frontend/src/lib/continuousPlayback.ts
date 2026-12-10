/** The key the continuous player's setting is kept under: "1" runs the book as one, "0" plays block by block. */
export const CONTINUOUS_KEY = "speech.continuous";

type Reader = { getItem: (key: string) => string | null };
type Writer = { setItem: (key: string, value: string) => void };

/** The cause of a storage failure as the editor shows it, so a window without working storage is not silently off. */
function cause(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

/**
 * Whether the player runs the book as one, and why the window could not tell: a storage that refuses the read is said,
 * not silently read as off — the setting then lasts for the session, and the reader learns why.
 */
export function readContinuous(storage: () => Reader): { on: boolean; error: string | null } {
  try {
    return { on: storage().getItem(CONTINUOUS_KEY) === "1", error: null };
  } catch (e) {
    return { on: false, error: cause(e) };
  }
}

/** Keeps the setting; the failure to keep it comes back instead of being swallowed, the toggle still applying today. */
export function writeContinuous(storage: () => Writer, on: boolean): string | null {
  try {
    storage().setItem(CONTINUOUS_KEY, on ? "1" : "0");
    return null;
  } catch (e) {
    return cause(e);
  }
}
