/** The studio's own volume over everything it plays: media elements and Web Audio graphs alike. Each element keeps the
 * volume its code set; what it plays is that times the studio's level. Kept in this window's storage. */

const KEY = "speech-studio:volume";

let level = readLevel();
const elements = new Set<WeakRef<HTMLMediaElement>>();
const gains = new Set<WeakRef<GainNode>>();
const ownVolume = new WeakMap<HTMLMediaElement, number>();
const routed = new WeakSet<HTMLMediaElement>();
const outputOf = new WeakMap<BaseAudioContext, GainNode>();
let installed = false;

function readLevel(): number {
  try {
    const v = Number(localStorage.getItem(KEY));
    return localStorage.getItem(KEY) !== null && Number.isFinite(v) ? Math.min(1, Math.max(0, v)) : 1;
  } catch {
    return 1;
  }
}

/** Fired on the window whenever the studio's level changes, so every control (Settings, the player) stays in step;
 * detail is the new level in 0..1. */
export const MASTER_VOLUME_EVENT = "speech-studio:volume-changed";

export function masterVolume(): number {
  return level;
}

export function setMasterVolume(v: number): void {
  level = Math.min(1, Math.max(0, v));
  try { localStorage.setItem(KEY, String(level)); } catch { /* the level is only remembered where storage works */ }
  for (const ref of elements) {
    const el = ref.deref();
    if (!el || routed.has(el)) { elements.delete(ref); continue; }
    nativeVolume?.set?.call(el, (ownVolume.get(el) ?? 1) * level);
  }
  for (const ref of gains) {
    const g = ref.deref();
    if (!g) { gains.delete(ref); continue; }
    g.gain.value = level;
  }
  if (typeof window !== "undefined") {
    window.dispatchEvent(new CustomEvent(MASTER_VOLUME_EVENT, { detail: level }));
  }
}

const nativeVolume = typeof HTMLMediaElement !== "undefined" ? Object.getOwnPropertyDescriptor(HTMLMediaElement.prototype, "volume") : undefined;

/** Routes every element and every Web Audio output through the studio's level; called once at startup. */
export function installMasterVolume(): void {
  if (installed || typeof HTMLMediaElement === "undefined" || !nativeVolume?.set || !nativeVolume.get) return;
  installed = true;
  const { get, set } = nativeVolume;
  function track(el: HTMLMediaElement) {
    if (!ownVolume.has(el)) {
      ownVolume.set(el, get.call(el));
      if (!routed.has(el)) elements.add(new WeakRef(el));
    }
  }
  function applyVolume(el: HTMLMediaElement, volume: number) {
    set.call(el, routed.has(el) ? volume : volume * level);
  }
  Object.defineProperty(HTMLMediaElement.prototype, "volume", {
    configurable: true,
    get(this: HTMLMediaElement) { track(this); return ownVolume.get(this) ?? get.call(this); },
    set(this: HTMLMediaElement, v: number) { track(this); applyVolume(this, v); ownVolume.set(this, v); },
  });
  const play = HTMLMediaElement.prototype.play;
  HTMLMediaElement.prototype.play = function (this: HTMLMediaElement) {
    track(this);
    applyVolume(this, ownVolume.get(this) ?? 1);
    return play.call(this);
  };
  if (typeof AudioNode === "undefined" || typeof AudioContext === "undefined") return;
  const createSource = AudioContext.prototype.createMediaElementSource;
  if (typeof createSource === "function") {
    AudioContext.prototype.createMediaElementSource = function (this: AudioContext, el: HTMLMediaElement) {
      const source = createSource.call(this, el);
      // Successful creation permanently redirects playback, even before the source is connected.
      routed.add(el);
      set.call(el, ownVolume.get(el) ?? get.call(el));
      return source;
    };
  }
  const connect = AudioNode.prototype.connect as (this: AudioNode, ...args: unknown[]) => unknown;
  AudioNode.prototype.connect = function (this: AudioNode, ...args: unknown[]) {
    const dest = args[0];
    if (this.context instanceof AudioContext && dest === this.context.destination && outputOf.get(this.context) !== this) {
      let out = outputOf.get(this.context);
      if (!out) {
        out = this.context.createGain();
        out.gain.value = level;
        connect.call(out, dest);
        outputOf.set(this.context, out);
        gains.add(new WeakRef(out));
      }
      connect.call(this, out, ...args.slice(1));
      return dest;
    }
    return connect.call(this, ...args);
  } as typeof AudioNode.prototype.connect;
  const disconnect = AudioNode.prototype.disconnect as (this: AudioNode, ...args: unknown[]) => void;
  AudioNode.prototype.disconnect = function (this: AudioNode, ...args: unknown[]) {
    const out = outputOf.get(this.context);
    if (out && this !== out && args[0] === this.context.destination) args[0] = out;
    return disconnect.call(this, ...args);
  };
}
