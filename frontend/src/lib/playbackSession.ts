import type { RefObject } from "react";

export function pausedBeforeStart(e: unknown): boolean {
  return e instanceof DOMException && e.name === "AbortError";
}

export class PlaybackSession {
  readonly pid: string;
  private readonly audio: RefObject<HTMLAudioElement | null>;
  private attempt = 0;
  private finish: (() => void) | null = null;
  private detach: (() => void) | null = null;
  private onError: ((error: unknown) => void) | null = null;

  constructor(audio: RefObject<HTMLAudioElement | null>, pid: string) {
    this.audio = audio;
    this.pid = pid;
  }

  get active(): boolean {
    return this.onError !== null;
  }

  mount(onError: (error: unknown) => void): void {
    this.onError = onError;
  }

  unmount(): void {
    this.onError = null;
    this.release();
  }

  release(): void {
    const previous = this.audio.current;
    this.audio.current = null;
    this.attempt++;
    this.finish = null;
    this.detach?.();
    this.detach = null;
    previous?.pause();
  }

  pause(): void {
    this.attempt++;
    this.audio.current?.pause();
  }

  play(): void {
    const a = this.audio.current;
    if (!a || !this.active) return;
    const attempt = ++this.attempt;
    a.onended = () => {
      if (attempt === this.attempt) this.finish?.();
    };
    a.play().catch((error: unknown) => {
      if (attempt !== this.attempt || this.audio.current !== a || !this.active) return;
      if (a.paused && pausedBeforeStart(error)) return;
      this.onError?.(error);
    });
  }

  load(src: string, volume: number, rate: number, from: number, to: number, ended: () => void): void {
    this.release();
    const a = new Audio(src);
    this.audio.current = a;
    a.volume = volume;
    a.playbackRate = rate;
    const current = () => this.active && this.audio.current === a;
    const seekStart = () => {
      if (current()) a.currentTime = Math.min(from, Math.max(0, a.duration - 0.05));
    };
    this.finish = () => {
      if (!current()) return;
      this.release();
      ended();
    };
    const checkCut = () => {
      if (current() && !a.paused && a.currentTime >= to) this.finish?.();
    };
    const error = () => {
      if (current()) this.onError?.(new Error(a.error?.message || `MediaError ${a.error?.code ?? a.networkState}`));
    };
    if (from > 0 && a.readyState >= HTMLMediaElement.HAVE_METADATA) seekStart();
    else if (from > 0) a.addEventListener("loadedmetadata", seekStart, { once: true });
    if (to < Infinity) a.addEventListener("timeupdate", checkCut);
    a.addEventListener("error", error);
    this.detach = () => {
      a.onended = null;
      a.removeEventListener("loadedmetadata", seekStart);
      a.removeEventListener("timeupdate", checkCut);
      a.removeEventListener("error", error);
    };
  }
}
