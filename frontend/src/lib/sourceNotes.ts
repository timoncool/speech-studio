import { api, apiFetch, BASE, snapshotRev } from "./api";
import { recognitionGeneration, tokensOf, type ListenProject } from "./listen";
import { reviewableTake, type SpeechProject } from "./speech";

type Project = SpeechProject | ListenProject;
export type RangeTarget = { id: string; from: number; to: number };
export type Anchor = RangeTarget & {
  kind: Project["kind"]; pid: string; rev: number; created: number;
  take: number | null; generation: number | null; start: number; end: number;
  phrase: boolean; fingerprint: string;
};
export type SourceNote = { key: string; title: string; author: "person" | "assistant"; anchor: Anchor };

async function digest(value: unknown) {
  const bytes = new TextEncoder().encode(JSON.stringify(value));
  const hash = await crypto.subtle.digest("SHA-256", bytes);
  return Array.from(new Uint8Array(hash), byte => byte.toString(16).padStart(2, "0")).join("");
}

export async function collectionKey() {
  const { projects_dir } = await api.appPaths();
  if (!projects_dir?.trim()) throw new Error();
  return "speech-studio:source-notes:v1:" + await digest(projects_dir);
}

const integer = (n: number) => Number.isSafeInteger(n) && n >= 0;
const validTime = (start: number, end: number) => Number.isFinite(start) && Number.isFinite(end) && start >= 0 && end > start;
const validId = (id: string) => typeof id === "string" && !!id.trim();

export function readNotes(raw: string | null): SourceNote[] {
  if (raw === null) return [];
  const notes: SourceNote[] = JSON.parse(raw);
  if (!Array.isArray(notes) || new Set(notes.map(n => n.key)).size !== notes.length) throw new Error();
  for (const { key, title, author, anchor: a } of notes) {
    if (!validId(key) || !validId(title) || !["person", "assistant"].includes(author)
      || !validId(a.id) || !validId(a.pid) || !/^[a-zA-Z0-9]{1,40}$/.test(a.pid)
      || !integer(a.rev) || !Number.isFinite(a.created) || !integer(a.from) || !integer(a.to) || a.to <= a.from
      || !validTime(a.start, a.end) || !/^[a-f0-9]{64}$/.test(a.fingerprint) || typeof a.phrase !== "boolean"
      || !(a.kind === "speech" && a.take !== null && integer(a.take) && a.generation === null
        || a.kind === "listening" && a.generation !== null && integer(a.generation) && a.take === null)) throw new Error();
  }
  return notes;
}

// Offsets are half-open: Unicode characters for a book block, word indices within a transcript line.
export async function resolveSource(pid: string, project: Project, { id, from, to }: RangeTarget, rev = snapshotRev(project)) {
  if (rev === undefined || !integer(rev) || !Number.isFinite(project.created) || !validId(id)
    || !integer(from) || !integer(to) || from >= to) throw new Error();
  const base = { pid, kind: project.kind, created: project.created, rev, id, from, to };
  if (project.kind === "speech") {
    const matches = project.chapters.flatMap(c => c.blocks.filter(b => b.id === id).map(block => ({ chapter: c.id, block })));
    if (matches.length !== 1 || project.status?.[id]?.state !== "ready") throw new Error();
    const { chapter, block } = matches[0];
    const take = reviewableTake(block);
    const chars = Array.from(block.text);
    if (!take || block.hidden || !integer(take.n) || !Number.isFinite(take.created) || to > chars.length) throw new Error();
    const [start, end] = take.cut ?? [0, take.duration];
    const quote = chars.slice(from, to).join("");
    if (!quote.trim() || !validTime(start, end) || end > take.duration) throw new Error();
    const fingerprint = await digest([base, chapter, block.text, quote, block.speaker, take.n, take.file, take.key, take.created, take.duration, take.text, start, end]);
    return { quote, anchor: { ...base, take: take.n, generation: null, start, end, phrase: true, fingerprint } };
  }
  const matches = project.lines.filter(line => line.id === id);
  const line = matches[0];
  if (matches.length !== 1 || line.hidden || !project.source || to > line.words.length) throw new Error();
  const words = tokensOf([line]).filter(token => token.word >= from && token.word < to);
  if (words.length !== to - from || words.some((w, index) => w.cut || !w.text.trim()
    || (!line.approx && (!validTime(w.start, w.end) || w.end > project.duration
      || index > 0 && (words[index - 1].start > w.start || words[index - 1].end > w.end))))) throw new Error();
  const start = line.approx ? line.start : words[0].start;
  const end = line.approx ? line.end : words.at(-1)!.end;
  if (!validTime(start, end) || end > project.duration) throw new Error();
  const generation = recognitionGeneration(project);
  const quote = words.map(w => w.text).join(" ");
  const fingerprint = await digest([base, project.source, project.origin, project.duration, generation, line.text,
    line.speaker, line.start, line.end, line.approx, words, quote]);
  return { quote, anchor: { ...base, take: null, generation, start, end, phrase: line.approx, fingerprint } };
}

export async function verifySource(anchor: Anchor, local?: Project) {
  const { kind, pid } = anchor;
  let project = local;
  if (!project) {
    // A second decoded editor snapshot would invalidate the open writer even at the same revision.
    const path = kind === "speech" ? "projects" : "listen";
    const response = await apiFetch(`${BASE}/${path}/${pid}`, { cache: "no-store" });
    if (!response.ok || response.headers.get("x-project-rev") !== String(anchor.rev)) throw new Error();
    project = await response.json() as Project;
  }
  if (project.kind !== kind) throw new Error();
  const result = await resolveSource(pid, project, anchor, local ? snapshotRev(local) : anchor.rev);
  if (JSON.stringify(result.anchor) !== JSON.stringify(anchor)) throw new Error();
  return result;
}

export function proposalTitle(answer: string, source: Awaited<ReturnType<typeof resolveSource>>) {
  const data = JSON.parse(answer);
  const { id, pid, kind, from, to, take, generation, rev, start, end, created } = source.anchor;
  const expected = { id, pid, kind, from, to, take, generation, rev, start, end, created, quote: source.quote };
  if (!data || Object.keys(data).length !== 2 || !validId(data.title) || data.title.length > 240
    || !data.sourceNote || Object.keys(data.sourceNote).length !== Object.keys(expected).length
    || Object.entries(expected).some(([key, value]) => data.sourceNote[key] !== value)) throw new Error();
  return data.title.trim() as string;
}
