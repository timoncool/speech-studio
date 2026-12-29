import { fromSelection, toSelection, type Focus } from "./performance/ranges";
import { textareaSourceRange } from "./textareaSource";

export type IpaTarget = { pid: string; block_id: string; rev: number; text: string };
type Source = Focus & { block_id: string; digest: string };
type Note = { source: Source; id: string; ipa: string; stale: boolean };
export type IpaView = IpaTarget & { digest: string; writable: boolean; entries: Note[]; stale: Note[] };
type Binding = { source: Source; ipa: string };
type Operation = { create: Binding } | { rebind: Binding & { id: string } };

// The server requires an in-process AuthorWindow extension, not browser headers.
export type AuthorIpaRequest = (pid: string, bid: string, revision: number,
  action?: { preview: Operation } | { change: Operation }) => Promise<unknown>;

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
