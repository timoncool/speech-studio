import { apiFetch, BASE } from "./api";
import { speechApi, type Render } from "./speech";

type Failure = "missing" | "changed" | "busy" | "temporary" | "denied" | "codec" | "blocked" | "invalid";
type Preview = {
  revision: string;
  volume: number;
  verified: (revision: string) => void;
  failed: (reason: Failure) => void;
};
export type PlaybackState = {
  source: Render | null;
  playing: boolean;
  heard: boolean;
  position: number;
  duration: number;
  speed: number;
  remember: boolean;
  storageError: boolean;
  choice: boolean;
  checking: boolean;
  failure: Failure | null;
};

export const initialPlayback: PlaybackState = {
  source: null, playing: false, heard: false, position: 0, duration: 0, speed: 1,
  remember: false, storageError: false, choice: false, checking: false, failure: null,
};

export class RenderTransport {
  private preview?: Preview;
  private state = initialPlayback;
  private audio?: HTMLAudioElement;
  private revision = "";
  private url = "";
  private cancelCheck?: () => void;
  private attempt = 0;
  private retried = false;
  private pending: number | null = null;
  private confirmed = 0;
  private started = false;
  private waitingForSeek = false;

  private readonly publish: (state: PlaybackState) => void;
  private readonly refresh: () => void;

  constructor(publish: (state: PlaybackState) => void, refresh: () => void) {
    this.publish = publish;
    this.refresh = refresh;
  }

  private update(patch: Partial<PlaybackState>) {
    this.state = { ...this.state, ...patch };
    this.publish(this.state);
  }

  private get key() { return "speech.render.position." + this.revision; }

  private restore() {
    try {
      const raw = localStorage.getItem(this.key);
      if (raw === null) return;
      const position = Number(raw);
      if (!Number.isFinite(position) || position < 0 || String(position) !== raw) {
        this.update({ storageError: true });
        return;
      }
      this.confirmed = position;
      this.update({ remember: true, position, choice: position > 0, playing: position === 0 });
    } catch {
      this.update({ storageError: true });
    }
  }

  remember(enabled: boolean) {
    if (!this.revision) return;
    try {
      if (enabled) localStorage.setItem(this.key, String(this.confirmed));
      else localStorage.removeItem(this.key);
      this.update({ remember: enabled, storageError: false });
    } catch {
      this.update({ storageError: true });
    }
  }

  private capture() {
    const audio = this.audio;
    if (!audio || !this.started || this.pending !== null || audio.seeking) return;
    const position = audio.currentTime;
    if (!Number.isFinite(position) || position < 0) return;
    const previous = this.confirmed;
    this.confirmed = position >= this.state.duration && this.state.duration > 0 ? 0 : position;
    this.update({ position });
    if (this.state.remember && Math.floor(previous) !== Math.floor(this.confirmed)) this.remember(true);
  }

  private release() {
    this.cancelCheck?.();
    this.attempt++;
    const audio = this.audio;
    this.audio = undefined;
    this.pending = null;
    this.waitingForSeek = false;
    this.started = false;
    if (!audio) return;
    audio.onloadedmetadata = audio.ondurationchange = audio.oncanplay = audio.onseeked = null;
    audio.ontimeupdate = audio.onended = audio.onerror = audio.onplaying = null;
    audio.pause();
    audio.removeAttribute("src");
    audio.load();
  }

  stop = () => {
    this.capture();
    if (this.state.remember) this.remember(true);
    this.release();
    this.preview = undefined;
    this.revision = "";
    this.confirmed = 0;
    this.update({ ...initialPlayback, speed: this.state.speed, storageError: this.state.storageError });
  };

  pause = () => {
    if (!this.state.playing) return;
    if (!this.revision) {
      if (this.preview) return this.update({ playing: false });
      return this.stop();
    }
    this.cancelCheck?.();
    this.attempt++;
    this.audio?.pause();
    this.capture();
    if (this.state.remember) this.remember(true);
    this.update({ playing: false, checking: false });
  };

  private fail(reason: Failure) {
    this.release();
    this.preview?.failed(reason);
    this.update({ playing: false, checking: false, failure: reason, position: this.confirmed });
    if (reason === "changed" || reason === "missing") this.refresh();
  }

  private async check(url: string, expected: string, ready: () => void) {
    this.cancelCheck?.();
    const controller = new AbortController();
    const timer = window.setTimeout(() => this.fail("temporary"), 5000);
    this.cancelCheck = () => {
      window.clearTimeout(timer);
      this.cancelCheck = undefined;
      controller.abort();
    };
    this.update({ checking: true });
    let response: Response;
    try {
      response = await apiFetch(url, { method: "HEAD", cache: "no-store", redirect: "error", signal: controller.signal });
    } catch {
      if (!controller.signal.aborted) this.fail("temporary");
      return;
    }
    if (controller.signal.aborted) return;
    window.clearTimeout(timer);
    this.cancelCheck = undefined;
    this.update({ checking: false });
    if (response.status !== 200) {
      const reasons: Record<number, Failure> = { 404: "missing", 409: "changed", 423: "busy", 403: "denied", 400: "invalid" };
      this.fail(reasons[response.status] ?? "temporary");
      return;
    }
    const revision = response.headers.get("x-speech-render-revision");
    if (!revision || !/^[a-f0-9]{64}$/i.test(revision)) return this.fail("invalid");
    if (expected && revision !== expected) return this.fail("changed");
    this.revision = revision;
    ready();
  }

  select(source: Render, preview?: Preview, switching = false) {
    if (switching) this.capture();
    const { position, playing, duration } = this.state;
    this.stop();
    this.preview = preview;
    this.confirmed = switching ? position : 0;
    this.update({ source, playing: preview ? switching && playing : true,
      position: this.confirmed, duration: switching ? duration : 0 });
    const path = speechApi.exportUrl(source.pid, source.file);
    const url = new URL(path, window.location.href);
    if (url.origin !== new URL(BASE || "/", window.location.href).origin || url.search || url.hash ||
        !source.pid || /[/?#\\]/.test(source.pid) || /^\.{1,2}$/.test(source.pid) ||
        !source.file || /^\.{1,2}$/.test(source.file)) return this.fail("invalid");
    this.retried = false;
    void this.check(path + "?render_probe=1", preview?.revision ?? "", () => {
      this.url = path + "?render_rev=" + encodeURIComponent(this.revision);
      if (preview) preview.verified(this.revision);
      else this.restore();
      if (!this.state.choice) this.load();
    });
  }

  resume(reset = false) {
    if (this.state.playing || this.state.checking) return;
    if (!this.revision) {
      if (this.state.source && !this.preview) this.select(this.state.source);
      return;
    }
    if (reset || (this.preview && !this.waitingForSeek && this.state.duration && this.state.position >= this.state.duration)) {
      this.confirmed = 0;
      if (this.audio) this.audio.currentTime = 0;
      if (this.state.remember) this.remember(true);
    }
    this.update({ playing: true, choice: false, failure: null, position: this.pending ?? this.confirmed });
    this.retried = false;
    void this.check(this.url, this.revision, () => {
      if (this.audio) {
        if (!this.waitingForSeek) this.play(this.audio);
      }
      else this.load();
    });
  }

  previewVolume(volume: number) {
    if (!this.preview) return;
    this.preview.volume = volume;
    if (this.audio) this.audio.volume = volume;
  }

  speed(speed: number) {
    if (this.audio) this.audio.playbackRate = speed;
    this.update({ speed });
  }

  seek(position: number) {
    if (!Number.isFinite(position) || !this.state.duration) return;
    this.pending = Math.max(0, Math.min(position, this.state.duration));
    this.update({ position: this.pending });
    if (this.audio && this.audio.readyState >= 1) this.audio.currentTime = this.pending;
  }

  private play(audio: HTMLAudioElement) {
    const attempt = ++this.attempt;
    audio.playbackRate = this.state.speed;
    void audio.play().catch((error: DOMException) => {
      if (attempt !== this.attempt) return;
      if (error.name === "AbortError") return this.pause();
      if (error.name === "NotAllowedError") return this.fail("blocked");
      this.recover(audio, error.name === "NotSupportedError");
    });
  }

  private recover(audio: HTMLAudioElement, codec: boolean) {
    if (audio !== this.audio) return;
    if (new URL(audio.currentSrc || audio.src, window.location.href).href !== new URL(this.url, window.location.href).href) {
      return this.fail("invalid");
    }
    this.capture();
    const playing = this.state.playing;
    this.release();
    if ((!playing && !this.preview) || this.retried) return this.fail(codec ? "codec" : "temporary");
    this.retried = true;
    this.update({ position: this.confirmed });
    void this.check(this.url, this.revision, () => {
      if (codec) this.fail("codec");
      else this.load();
    });
  }

  private load() {
    const audio = new Audio();
    this.audio = audio;
    if (this.preview) audio.volume = this.preview.volume;
    this.pending = this.pending ?? (this.state.position > 0 ? this.state.position : null);
    this.waitingForSeek = this.pending !== null;
    audio.playbackRate = this.state.speed;
    let applied = false;
    audio.onloadedmetadata = audio.ondurationchange = audio.oncanplay = () => {
      if (audio !== this.audio) return;
      const duration = Number.isFinite(audio.duration) && audio.duration > 0 ? audio.duration : 0;
      this.update({ duration });
      if (applied || this.pending === null || audio.readyState < 1 || audio.seeking) return;
      if (this.preview && duration && this.pending >= duration) {
        audio.pause();
        this.pending = this.confirmed = duration;
        this.update({ playing: false, position: duration });
      } else if (duration && this.pending > duration) {
        this.confirmed = 0;
        if (this.state.remember) this.remember(true);
        return this.fail("invalid");
      }
      applied = true;
      audio.currentTime = this.pending;
    };
    audio.onseeked = () => {
      if (audio !== this.audio || audio.seeking) return;
      this.pending = null;
      this.started = true;
      this.capture();
      if (this.state.remember) this.remember(true);
      if (this.waitingForSeek) {
        this.waitingForSeek = false;
        if (this.state.playing && !this.state.checking) this.play(audio);
      }
    };
    audio.onplaying = () => {
      if (audio === this.audio && this.state.playing) {
        this.started = true;
        if (this.preview) this.update({ heard: true });
      }
    };
    audio.ontimeupdate = () => {
      if (audio === this.audio) this.capture();
    };
    audio.onended = () => {
      if (audio !== this.audio || !this.state.playing) return;
      this.confirmed = this.preview ? this.state.duration : 0;
      if (this.state.remember) this.remember(true);
      this.release();
      this.update({ position: this.confirmed, playing: false });
    };
    audio.onerror = () => {
      if (audio !== this.audio) return;
      const code = audio.error?.code;
      if (code === 1) return this.pause();
      this.recover(audio, code === 3 || code === 4);
    };
    audio.preload = "auto";
    audio.src = this.url;
    if (this.pending === null && this.state.playing) this.play(audio);
  }
}
