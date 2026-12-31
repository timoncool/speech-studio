import type { SpeechProject, Take } from "./speech";

type Operation = "words" | "preview" | "render" | "status" | "audio" | "cancel" | "adopt" | "pinyin-receipt" | "pinyin-assess";
export type AuthorStress = (pid: string, bid: string, revision: number, operation: Operation, body: object) => Promise<unknown>;
export type AuditionProps = {
  cancelRef?: import("react").Ref<() => void>;
  valid?: () => boolean;
  focus?: { from: number; to: number; expected: string } | null;
  installed: { project: SpeechProject; revision: number; current: () => boolean };
  pid: string; chapter: string; bid: string; request: AuthorStress; reload: () => void;
};
export type Occurrence = { start: number; end: number; literal: string };
export type Word = Occurrence & { reason: string | null; lexical_hint?: string | null; vowels?: number[] };
export type Preview = { method: string; engine_text: string; preview_token: string; lexical_hint?: string | null };
export type Hearing = { kind: "uncertain" } | { kind: "reading"; pinyin: string } | null;
export type Receipt = Occurrence & { requested_pinyin: string; lexical_hint: string | null; assessment: Hearing };
export const syllable = (value: unknown): value is string => typeof value === "string" && /^[a-z]+[1-5]$/.test(value);

function occurrence(chars: string[], segments: Intl.Segments, offsets: number[], word: Occurrence, zh: boolean) {
  const { start, end, literal } = word;
  if (!Number.isSafeInteger(start) || !Number.isSafeInteger(end) || start < 0 || end > chars.length
      || end <= start || chars.slice(start, end).join("") !== literal) return false;
  if (!zh) return segments.containing(offsets[start])?.index === offsets[start]
    && (end === chars.length || segments.containing(offsets[end])?.index === offsets[end]);
  return end === start + 1 && /^\p{Script=Han}$/u.test(literal) && /^\p{Lo}$/u.test(literal)
    && chars[start - 1] !== "\u200d" && segments.containing(offsets[start])?.segment === literal;
}

export function stressClient({ installed, pid, bid, request, valid }: Omit<AuditionProps, "chapter" | "reload">, take: Take, source: string, alive: () => boolean) {
  const { revision } = installed;
  const chars = Array.from(source);
  const offsets = [0];
  for (const char of chars) offsets.push(offsets[offsets.length - 1] + char.length);
  const segments = new Intl.Segmenter().segment(source);
  const current = () => alive() && installed.current() && (!valid || valid());
  async function send(operation: Operation, body: object) {
    if (!current()) throw Error("stale");
    const result = await request(pid, bid, revision, operation, body);
    if (!current() || !result || typeof result !== "object") throw Error("stale");
    return result as Record<string, unknown>;
  }
  async function inspect(selection?: Occurrence & ({ pinyin: string } | { vowel: number })) {
    const reply = await send(selection ? "preview" : "words", selection ? { take: take.n, selection } : { take: take.n });
    if (reply.rev !== revision || reply.source !== source || reply.block_id !== bid || reply.take !== take.n
      || reply.reason !== null) throw Error("unavailable");
    return reply;
  }
  return {
    current, send,
    async words() {
      const reply = await inspect();
      const zh = reply.method === "zh-pinyin/1";
      if ((!zh && reply.method !== undefined) || !Array.isArray(reply.words)) throw Error("unsupported");
      const words: Word[] = reply.words.filter(word => word.reason === null && occurrence(chars, segments, offsets, word, zh)
        && (zh ? word.lexical_hint === null || syllable(word.lexical_hint) : Array.isArray(word.vowels) && word.vowels.length
          && word.vowels.every((index: number) => Number.isSafeInteger(index) && index >= word.start && index < word.end)));
      if (!words.length) throw Error("unsupported");
      return { zh, words };
    },
    async preview(word: Word, choice: string | number) {
      const { start, end, literal } = word;
      if (typeof choice === "string" ? !syllable(choice) : !word.vowels?.includes(choice)) throw Error("invalid_selection");
      // The author bridge expects a zero-based ordinal, not the scalar offset displayed by words.
      const reply = await inspect(typeof choice === "string" ? { start, end, literal, pinyin: choice }
        : { start, end, literal, vowel: word.vowels!.indexOf(choice) });
      if (typeof reply.preview_token !== "string" || !reply.preview_token || typeof reply.engine_text !== "string" || !reply.engine_text
        || (typeof choice === "string" ? reply.method !== "zh-pinyin/1" || !(reply.lexical_hint === null || syllable(reply.lexical_hint))
          : reply.method !== "supertonic")) throw Error("invalid_preview");
      if (typeof choice === "string") {
        // The preview has no occurrence echo. Verify the marked scalar in the actual wire text.
        const before = source.slice(0, offsets[start]).trimStart();
        const after = source.slice(offsets[end]).trimEnd();
        const expected = before + "<|phoneme_start|>" + choice + "<|phoneme_end|>" + after;
        if (reply.engine_text !== expected || reply.lexical_hint !== word.lexical_hint) throw Error("invalid_occurrence");
      }
      return reply as Preview;
    },
    async receipt(change?: Hearing) {
      const result = change === undefined ? await send("pinyin-receipt", { take: take.n })
        : await send("pinyin-assess", { take: take.n, assessment: change?.kind ?? "clear",
          ...(change?.kind === "reading" && { pinyin: change.pinyin }) });
      const row = result.pinyin_receipt as Receipt & { pid: string; bid: string; take: number };
      if (!Number.isSafeInteger(result.rev) || (change === undefined ? result.rev !== revision : Number(result.rev) <= revision)
        || row.pid !== pid || row.bid !== bid || row.take !== take.n
        || !occurrence(chars, segments, offsets, row, true)
        || !syllable(row.requested_pinyin) || !(row.lexical_hint === null || syllable(row.lexical_hint))) throw Error("invalid_receipt");
      const heard = row.assessment;
      if (heard !== null && heard.kind !== "uncertain" && !(heard.kind === "reading" && syllable(heard.pinyin))) throw Error("invalid_hearing");
      if (change !== undefined && (change?.kind !== heard?.kind || (change?.kind === "reading"
        && (heard?.kind !== "reading" || heard.pinyin !== change.pinyin)))) throw Error("unexpected_hearing");
      return row;
    },
  };
}
export type StressClient = ReturnType<typeof stressClient>;
