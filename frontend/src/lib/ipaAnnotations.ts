import { fromSelection, toSelection, type Focus } from "./performance/ranges";
import { textareaSourceRange } from "./textareaSource";

export type IpaTarget = { pid: string; block_id: string; rev: number; text: string; lang?: string };
type Source = Focus & { block_id: string; digest: string };
type Note = { source: Source; id: string; ipa: string; stale: boolean };
export type IpaView = IpaTarget & { digest: string; writable: boolean; entries: Note[]; stale: Note[] };
type Binding = { source: Source; ipa: string };
type Operation = { create: Binding } | { rebind: Binding & { id: string } };

// The server requires an in-process AuthorWindow extension, not browser headers.
export type AuthorIpaRequest = (pid: string, bid: string, revision: number,
  action?: { preview: Operation } | { change: Operation }) => Promise<unknown>;

type Span = { start: number; end: number; source: string };
export type StressChoice = Span & { vowel: number };
export type AuthorIpaSuggestionsRequest = (pid: string, bid: string, revision: number,
  body: { selection: Span; choices: StressChoice[]; include_local_stress_hints?: true }) => Promise<unknown>;
const sourceIds = ["uccharan_stress_ru", "ruaccent_homographs", "ruaccent_yo_homographs"] as const;
type SourceId = typeof sourceIds[number];
export type StressSource = {
  id: SourceId; version: string; license: string;
  status: "verified" | "unavailable"; reason: string | null;
};
const origins = ["author", "lexical", "context", "acute", "yo", "parsed_plus", "drama3"] as const;
const classes = ["proposal", "context_option", "lexical_option", "manual", "needs_stress", "conflict", "protected", "gap"] as const;
export type IpaPiece = Span & {
  local_stress_hints?: { id: SourceId; vowel: number; yo: number[] }[];
  local_stress_conflict?: boolean;
  class: typeof classes[number];
  reason: string | null;
  vowels: { vowel: number; start: number }[];
  options: { origin: typeof origins[number]; ipa: string; vowel: number; draft?: boolean }[];
};

export async function ipaSuggestions(request: AuthorIpaSuggestionsRequest, view: IpaView, focus: Focus, choices: StressChoice[], local = false) {
  check(view.writable);
  toSelection(view.text, focus);
  const selection = { start: focus.from, end: focus.to, source: focus.expected };
  const reply = await request(view.pid, view.block_id, view.rev, {
    selection, choices, ...(local && { include_local_stress_hints: true as const }),
  }) as {
    rev: number; selection: Span; pieces: IpaPiece[]; local_stress_sources?: StressSource[];
  };
  check(reply?.rev === view.rev && reply.selection?.start === focus.from && reply.selection.end === focus.to &&
    reply.selection.source === focus.expected && Array.isArray(reply.pieces));
  const sources = reply.local_stress_sources;
  if (local) {
    check(Array.isArray(sources) && sources.length === sourceIds.length && sourceIds.every(id => sources.some(s => s.id === id)));
    for (const s of sources) {
      check(typeof s.version === "string" && s.version.trim() && typeof s.license === "string" && s.license.trim());
      check(s.status === "verified" ? s.reason === null :
        s.status === "unavailable" && typeof s.reason === "string" && s.reason.trim());
    }
  } else check(sources === undefined);
  let cursor = focus.from;
  for (const piece of reply.pieces) {
    const { start, end, source, options, vowels } = piece;
    check(start === cursor && end <= focus.to && classes.includes(piece.class) &&
      Array.isArray(options) && Array.isArray(vowels));
    toSelection(view.text, { from: start, to: end, expected: source });
    const hints = piece.local_stress_hints;
    if (hints !== undefined || piece.local_stress_conflict !== undefined) {
      check(local && piece.class !== "protected" && piece.class !== "gap" && Array.isArray(hints) && hints.length);
      check(piece.local_stress_conflict === undefined || typeof piece.local_stress_conflict === "boolean");
      // Marked words can have hints even when the server omits the manual vowel picker.
      const letters = Array.from(source.normalize("NFC")).filter(c => /[аеёиоуыэюя]/iu.test(c));
      for (const hint of hints) {
        check(sources?.some(s => s.id === hint.id && s.status === "verified"));
        check(Number.isInteger(hint.vowel) && hint.vowel >= 0 && hint.vowel < letters.length &&
          Array.isArray(hint.yo) && hint.yo.every(i => Number.isInteger(i) && i >= 0 && i < letters.length && /[её]/iu.test(letters[i])));
      }
    }
    if (piece.class === "protected" || piece.class === "gap") check(!options.length && !vowels.length);
    if (view.entries.some(note => note.source.from < end && note.source.to > start)) check(piece.class === "protected");
    vowels.forEach((v, index) => check(v.vowel === index && Number.isInteger(v.start) && v.start >= start && v.start < end));
    for (const option of options) {
      check(origins.includes(option.origin) && typeof option.ipa === "string" && option.ipa.trim() &&
        (option.origin !== "drama3" || option.draft === true));
    }
    cursor = end;
  }
  check(cursor === focus.to);
  return { pieces: reply.pieces, sources };
}

export function ipaSelection(text: string, value: string, start: number, end: number) {
  return fromSelection(text, ...textareaSourceRange(text, value, start, end));
}

export function currentIpa(target: IpaTarget, view: IpaView) {
  return target.pid === view.pid && target.block_id === view.block_id &&
    target.rev === view.rev && target.text === view.text;
}

function check(ok: unknown): asserts ok {
  if (!ok) throw new Error("invalid_ipa_response");
}

export function ipaClient(request: AuthorIpaRequest) {
  return {
    async get({ pid, block_id, rev, text }: IpaTarget): Promise<IpaView> {
      check(Number.isSafeInteger(rev) && rev >= 0 && !/\p{Surrogate}/u.test(text));
      const reply = await request(pid, block_id, rev) as Omit<IpaView, "text">;
      check(reply && reply.pid === pid && reply.block_id === block_id && reply.rev === rev &&
        typeof reply.writable === "boolean" && Array.isArray(reply.entries) && Array.isArray(reply.stale));
      const bytes = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
      const digest = Array.from(new Uint8Array(bytes), n => n.toString(16).padStart(2, "0")).join("");
      check(reply.digest === digest);
      const ids = new Set<string>();
      for (const note of [...reply.entries, ...reply.stale]) {
        const source = note.source;
        check(typeof note.id === "string" && note.id.trim() && !ids.has(note.id) &&
          typeof note.ipa === "string" && note.ipa.trim() && source.block_id === block_id &&
          typeof source.digest === "string" && /^[a-f0-9]{64}$/.test(source.digest) &&
          typeof source.expected === "string" && source.expected.trim() &&
          Number.isSafeInteger(source.from) && source.from >= 0 && Number.isSafeInteger(source.to) &&
          source.to - source.from === Array.from(source.expected).length);
        ids.add(note.id);
      }
      for (const note of reply.stale) check(note.stale === true);
      const entries = [...reply.entries].sort((a, b) => a.source.from - b.source.from);
      let end = 0;
      for (const note of entries) {
        check(note.stale === false && note.source.digest === digest && note.source.from >= end);
        toSelection(text, note.source);
        end = note.source.to;
      }
      return { pid, block_id, rev, text, digest, entries, stale: reply.stale, writable: reply.writable };
    },
    async preview(view: IpaView, focus: Focus, ipa: string, id?: string) {
      const { pid, block_id, rev, digest } = view;
      check(view.writable && ipa.trim());
      toSelection(view.text, focus);
      const { from, to, expected } = focus;
      const source = { block_id, digest, from, to, expected };
      const existing = view.entries.find(n => n.source.from === from && n.source.to === to);
      const edit = id ?? existing?.id;
      check(!edit || [...view.entries, ...view.stale].some(n => n.id === edit));
      check(!view.entries.some(n => n.id !== edit && n.source.from < to && n.source.to > from));
      const operation: Operation = edit ? { rebind: { id: edit, source, ipa } } : { create: { source, ipa } };
      const result = await request(pid, block_id, rev, { preview: operation }) as { preview: boolean; rev: number };
      check(result?.preview === true && result.rev === rev);
      return {
        async change() {
          const saved = await request(pid, block_id, rev, { change: operation }) as { rev: number; id: string };
          check(saved?.rev === rev + 1 && typeof saved.id === "string" && saved.id.trim() && (!edit || saved.id === edit));
          return saved.rev;
        },
      };
    },
  };
}
