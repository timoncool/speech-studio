import { useCallback, useEffect, useRef, useState } from "react";
import { api, ApiError, type VoiceEntry, type VoiceListing } from "./api";
import { VOICES_CHANGED, useChanged } from "./mcpBridge";
import { DUB_LANGS } from "./i18n";

/** A voice name as people read it: the pack's `RU_Female_` prefix and the underscores go. */
export const prettyVoice = (name: string) => name.replace(/^[a-z]{2}_(female|famale|male)_/i, "").replace(/_/g, " ");

/** A language code's name as the studio lists languages, else the code. */
export const langName = (code: string) => DUB_LANGS.find((l) => l.code === code)?.name ?? code.toUpperCase();

export function referenceLanguage(code?: string): string {
  const language = code?.trim().toLowerCase().split(/[-_]/, 1)[0] ?? "";
  return /^[a-z]{2,3}$/.test(language) ? new Intl.Locale(language).language ?? "" : "";
}

export function referenceLanguageName(code: string, locale: string): string {
  return new Intl.DisplayNames(locale, { type: "language" }).of(code) ?? code.toUpperCase();
}

export function targetReferenceLanguage(block: string | undefined, project: string): string {
  return referenceLanguage(block || project);
}

export function groupReferences<T extends { card: { lang: string } }>(voices: readonly T[], language: string) {
  const matching: T[] = [];
  const other: T[] = [];
  for (const voice of voices) {
    (language && referenceLanguage(voice.card.lang) === language ? matching : other).push(voice);
  }
  return { matching, other };
}

/** A library voice's name as shown: the one its source gives it, else the file's. */
export const voiceLabel = (v: { name: string; card: { display?: string } }) => v.card.display || prettyVoice(v.name);

// the names the library's last listing gives, for the places that know a voice by its file name alone
const shownNames = new Map<string, string>();

/** A voice known by its file name, shown as the library shows it. */
export const libraryVoiceName = (name: string) => shownNames.get(name) ?? prettyVoice(name);

const RECENT = "speech.recentVoices";

/** The library voices last picked in this window, newest first. */
export function recentVoices(): string[] {
  try { return (JSON.parse(localStorage.getItem(RECENT) ?? "[]") as string[]).slice(0, 5); } catch { return []; }
}

export function rememberVoice(name: string): void {
  try { localStorage.setItem(RECENT, JSON.stringify([name, ...recentVoices().filter((v) => v !== name)].slice(0, 5))); } catch { /* the list stays as it was */ }
}

/** The library voice an engine that only clones starts with, as the server gives a new project one: in the project's
 * language before another, with its reference text first when the engine needs it (one without is heard before
 * voicing), a favourite first, then one of the pack. Null when the library has none. */
export function defaultLibraryVoice(listing: VoiceListing | null, lang: string, needsText: boolean): string | null {
  const own = (listing?.voices ?? []).filter((v) => v.card.kind !== "preset");
  const rank = (v: VoiceEntry) => [
    !lang || lang === "auto" || v.card.lang === lang ? 0 : 1,
    !needsText || v.transcript?.trim() ? 0 : 1,
    v.card.favorite ? 0 : v.card.source === "pack" ? 1 : 2,
  ];
  const before = (a: VoiceEntry, b: VoiceEntry) => {
    const [x, y] = [rank(a), rank(b)];
    return x[0] - y[0] || x[1] - y[1] || x[2] - y[2];
  };
  return [...own].sort(before)[0]?.name ?? null;
}

export const errorText = (e: unknown) => (e instanceof ApiError ? e.detail || e.code : e instanceof Error ? e.message : String(e));

/** The voice library, read again whenever the studio says the voices changed. */
export function useVoices(): { listing: VoiceListing | null; error: string | null; reload: () => void; patch: (v: VoiceEntry) => void } {
  const [listing, setListing] = useState<VoiceListing | null>(null);
  const [error, setError] = useState<string | null>(null);
  const request = useRef(0);
  const reload = useCallback(() => {
    const revision = ++request.current;
    api.voices().then((l) => {
      if (request.current !== revision) return;
      for (const v of l.voices) shownNames.set(v.name, voiceLabel(v));
      setListing(l);
      setError(null);
    }, (e: unknown) => { if (request.current === revision) setError(errorText(e)); });
  }, []);
  useEffect(() => { reload(); }, [reload]);
  useChanged(VOICES_CHANGED, reload);
  const patch = useCallback((v: VoiceEntry) => {
    setListing((cur) => (cur ? { ...cur, voices: cur.voices.map((x) => (x.name === v.name ? v : x)) } : cur));
  }, []);
  return { listing, error, reload, patch };
}
