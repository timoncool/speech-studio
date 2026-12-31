import { baseBundles } from "../locales/additions";
import { ApiError } from "./api";
import { isCloudEngine } from "./engines";
import { activeTake, engineOf, reviewableTake, sameRecording, type Block, type Chapter, type EngineCaps, type SpeechProject, type speechApi } from "./speech";

type Status = NonNullable<SpeechProject["status"]>;
const linkedInputs = new WeakMap<Status, { original: Status; inputs: Map<string, string> }>();

function effectiveParams(project: SpeechProject, block: Block) {
  if (project.settings.one_voice) return project.settings.params;
  if (!block.params) return project.cast_params?.[block.speaker] ?? project.settings.params;
  if (block.seed_override === undefined) return block.params;
  return { ...block.params, seed: block.seed_override ?? project.settings.params.seed };
}

export function linkInputs(project: SpeechProject, chapter: Chapter, index: number) {
  const block = chapter.blocks[index];
  const source = chapter.blocks[index - 1];
  return JSON.stringify([chapter.id, index, project.settings.lang, block.match_previous, block.active,
    block.speaker, block.lang, block.hidden, block.text, block.cut_previous, engineOf(project, block),
    block.direction, effectiveParams(project, block),
    source && [source.id, source.speaker, source.lang, source.text, source.direction, source.hidden,
      source.own_ref, source.match_previous, effectiveParams(project, source),
      activeTake(source)]]);
}

export function blockSeed(project: SpeechProject, block: Block, confirmed: boolean, patch: (change: Partial<Block>) => void,
  flush: () => Promise<void>, report: (error: unknown) => void) {
  if (project.settings.one_voice) return;
  const override = block.seed_override;
  const projectBase = project.settings.params.seed;
  const next = confirmed ? project.status?.[block.id]?.next_seed : undefined;
  return {
    override, projectBase, next,
    commit(change: Pick<Partial<Block>, "params" | "seed_override">) {
      // The writer groups edits until its debounce is flushed. Keep both adjacent edits out of this undo step.
      void flush().catch(report);
      patch(change);
      void flush().catch(report);
    },
  };
}

export function clearUnsupportedSeeds(project: SpeechProject, engines: readonly EngineCaps[] | null | undefined) {
  if (!engines) return;
  for (const chapter of project.chapters) for (const block of chapter.blocks) {
    if (typeof block.seed_override !== "number") continue;
    const engine = engineOf(project, block);
    if (engines.find(item => item.id === engine)?.deterministic_seed === false) block.seed_override = null;
  }
}

export function patchReviewedBlock(block: Block, change: Partial<Block>): void {
  const id = block.id;
  const previous = block.review === "approved" ? reviewableTake(block) : null;
  const { review, approved_take, ...fields } = change;
  delete fields.approved_take_inferred;
  Object.assign(block, fields);
  if (Object.hasOwn(change, "params") && !block.params) delete block.seed_override;
  if (review === "" || review === "fix") {
    block.review = review;
    block.approved_take = null;
    block.approved_take_inferred = false;
    return;
  }
  if (review === "approved") {
    const selected = reviewableTake(block);
    if (selected && block.id === id && (approved_take == null || approved_take === selected.n)) {
      block.review = review;
      block.approved_take = selected.n;
      block.approved_take_inferred = false;
      return;
    }
  }
  if (block.review !== "approved") return;
  if (previous && block.id === id && (block.approved_take == null || block.approved_take === previous.n)
    && sameRecording(previous, reviewableTake(block))) {
    if (block.approved_take == null) {
      block.approved_take = previous.n;
      block.approved_take_inferred = true;
    }
    return;
  }
  block.review = "";
  block.approved_take = null;
  block.approved_take_inferred = false;
}

export function unvoicedCopy(block: Block, id: string): Block {
  return {
    ...emptyBlock(id, block.speaker, block.text),
    voice: block.voice, engine: block.engine, lang: block.lang, fx: block.fx,
    direction: block.direction, hidden: block.hidden, word_notes: [],
    params: block.params ? { ...block.params } : block.params,
    ...(block.params && block.seed_override !== undefined ? { seed_override: block.seed_override } : {}),
    ab: undefined, review: undefined, approved_take: undefined, approved_take_inferred: undefined,
    mix: undefined, cut_previous: undefined,
  };
}

/** A copy deep enough for an edit: a project of thousands of blocks is copied on every keystroke, so a full
 * structuredClone is too heavy вЂ” the chapters, the blocks and their takes are copied, and so are the containers an
 * edit callback may change in place (the settings' sampling and checks, a speaker's sampling, the tracks). What a copy
 * does not touch is shared with the last saved answer, which is the base the merge compares against. */
export function cloneProject(project: SpeechProject): SpeechProject {
  const settings = project.settings;
  const copies = <T,>(map: Record<string, T> | undefined) => (map ? Object.fromEntries(Object.entries(map).map(([key, value]) => [key, { ...value }])) : map);
  const draft: SpeechProject = {
    ...project,
    _managed_takes: project._managed_takes?.map((take) => ({ ...take })),
    settings: {
      ...settings,
      params: { ...settings.params },
      qc: { ...settings.qc, heuristics: settings.qc.heuristics ? [...settings.qc.heuristics] : settings.qc.heuristics },
      normalize_off: [...settings.normalize_off],
      lang_voices: settings.lang_voices ? { ...settings.lang_voices } : settings.lang_voices,
      cloud_values: { ...settings.cloud_values },
    },
    cast: { ...project.cast },
    cast_engines: project.cast_engines ? { ...project.cast_engines } : project.cast_engines,
    cast_params: copies(project.cast_params),
    cast_fx: project.cast_fx ? { ...project.cast_fx } : project.cast_fx,
    characters: copies(project.characters),
    tracks: project.tracks?.map((track) => ({ ...track, clips: track.clips.map((clip) => ({ ...clip })) })),
    chapters: project.chapters.map((chapter) => ({
      ...chapter,
      blocks: chapter.blocks.map((block) => ({ ...block, takes: block.takes.map((take) => ({ ...take })) })),
    })),
  };
  if (!project.status) return draft;
  const previous = linkedInputs.get(project.status);
  const original = previous?.original ?? project.status;
  const inputs = previous?.inputs ?? new Map<string, string>();
  const status = { ...original };
  // Edits run after cloning. All readers, including filters and counts, need the same live state.
  for (const chapter of draft.chapters) chapter.blocks.forEach((block, index) => {
    const id = block.id;
    const saved = original[id];
    if (!block.match_previous || saved?.state !== "ready") return;
    if (!previous) inputs.set(id, linkInputs(draft, chapter, index));
    const stale = { ...saved, state: "stale" as const };
    Object.defineProperty(status, id, {
      enumerable: true,
      get: () => chapter.blocks[index]?.id === id && linkInputs(draft, chapter, index) === inputs.get(id) ? saved : stale,
    });
  });
  if (inputs.size) {
    linkedInputs.set(status, { original, inputs });
    draft.status = status;
  }
  return draft;
}

/** A block with nothing voiced yet: what a new empty block starts as. */
export function emptyBlock(id: string, speaker: string, text = ""): Block {
  return { id, speaker, voice: null, text, direction: "", pause_ms: null, hidden: false, takes: [], active: null, pinned: null, error: null, note: "", marker: "", start: null, end: null };
}

export function projectSpeakers(project: SpeechProject | null): string[] {
  if (!project) return [];
  const roles = new Set<string>();
  for (const chapter of project.chapters) {
    for (const block of chapter.blocks) {
      if (block.speaker.trim()) roles.add(block.speaker);
    }
  }
  for (const map of [project.cast, project.cast_engines, project.cast_params, project.cast_fx, project.characters]) {
    if (map) for (const role of Object.keys(map)) if (role.trim()) roles.add(role);
  }
  return [...roles];
}

/** Roles are keyed by their exact display name on the wire. Never merge two roles. */
export function roleNameAvailable(project: SpeechProject, name: string, except?: string): boolean {
  return !!name.trim() && name === name.trim() && !["__proto__", "prototype", "constructor"].includes(name)
    && !projectSpeakers(project).some(role => role === name && role !== except)
    && !(project.performance?.characters ?? []).some(role => role.speaker === name && role.speaker !== except);
}

export function addRole(project: SpeechProject, name: string): boolean {
  if (!roleNameAvailable(project, name)) return false;
  project.characters = { ...project.characters, [name]: {} };
  return true;
}

export function renameRole(project: SpeechProject, from: string, to: string): boolean {
  if (from === to || !projectSpeakers(project).includes(from) || !roleNameAvailable(project, to)) return false;
  for (const map of [project.cast, project.cast_engines, project.cast_params, project.cast_fx, project.characters]) {
    if (map && Object.hasOwn(map, from)) {
      // Keep the original value and every other role intact; maps are already copied by cloneProject.
      Object.defineProperty(map, to, { value: map[from], enumerable: true, writable: true, configurable: true });
      delete map[from];
    }
  }
  for (const chapter of project.chapters) for (const block of chapter.blocks) {
    if (block.speaker === from) block.speaker = to;
  }
  if (project.performance?.characters?.some(role => role.speaker === from)) {
    project.performance = { ...project.performance, characters: project.performance.characters.map(role =>
      role.speaker === from ? { ...role, speaker: to } : role) };
  }
  return true;
}

export function newStory(project: SpeechProject, narrator: string, makeId: () => string): SpeechProject {
  const roles = projectSpeakers(project);
  const used = new Set<string>();
  for (const chapter of project.chapters) {
    used.add(chapter.id);
    for (const block of chapter.blocks) used.add(block.id);
  }
  const nextId = () => {
    const id = makeId();
    if (!id || used.has(id)) throw new ApiError("invalid_response", "story.id");
    used.add(id);
    return id;
  };
  const draft = structuredClone(project);
  draft.name = "";
  delete draft.book;
  delete draft.status;
  delete draft._managed_takes;
  delete draft.reading_revisions;
  const id = nextId();
  draft.chapters = [{ id, title: "", blocks: (roles.length ? roles : [narrator]).map(role => emptyBlock(nextId(), role)) }];
  return draft;
}

// The project keeps the narrator's name in the language used at import, even after a UI language change.
const narrators = new Set(Object.values(baseBundles).map((locale) => locale.speech.narrator));

export async function planSpeechSplit(project: SpeechProject, ids: readonly string[] | null,
  directSpeech: typeof speechApi.directSpeech, makeId: () => string) {
  const selected = ids && new Set(ids);
  const used = new Set<string>();
  const sources: { chapter: number; index: number; id: string; speaker: string; text: string; snapshot: string }[] = [];
  const version = project.version;
  const layout = project.chapters.map(chapter => ({ id: chapter.id, blocks: chapter.blocks.map(block => block.id) }));
  let timed = 0;
  for (const [chapterIndex, chapter] of project.chapters.entries()) {
    for (const [index, block] of chapter.blocks.entries()) {
      const { id, speaker, text } = block;
      if (used.has(id)) throw new ApiError("invalid_response", "block.id");
      used.add(id);
      if (selected && !selected.has(id)) continue;
      if (block.start != null || block.end != null) {
        timed++;
        continue;
      }
      if (block.hidden || block.review === "approved" || !text.trim() || (speaker.trim() && !narrators.has(speaker))) continue;
      sources.push({ chapter: chapterIndex, index, id, speaker, text, snapshot: JSON.stringify(block) });
    }
  }

  const cuts = new Map<string, { id: string; speaker: string; text: string }[]>();
  for (const source of sources) {
    const { parts, speaker } = await directSpeech(source.text);
    if (!Array.isArray(parts) || typeof speaker !== "string" || !speaker.trim()
      || parts.some((part) => typeof part?.speech !== "boolean" || typeof part.text !== "string" || !part.text.trim())) {
      throw new ApiError("invalid_response", "directSpeech");
    }
    if (source.speaker === speaker || !parts.some((part) => part.speech)) continue;
    cuts.set(source.id, parts.map((part, index) => {
      const id = index === 0 ? source.id : makeId();
      if (index > 0 && (!id || used.has(id))) throw new ApiError("invalid_response", "block.id");
      used.add(id);
      return { id, speaker: part.speech ? speaker : source.speaker, text: part.text };
    }));
  }

  const matches = (current: SpeechProject) => {
    if (current.version !== version || current.chapters.length !== layout.length) return false;
    return current.chapters.every((chapter, index) => {
      const before = layout[index];
      return chapter.id === before.id && chapter.blocks.length === before.blocks.length
        && chapter.blocks.every((block, at) => block.id === before.blocks[at]);
    }) && sources.every((source) => JSON.stringify(current.chapters[source.chapter].blocks[source.index]) === source.snapshot);
  };
  const apply = (current: SpeechProject) => {
    if (!cuts.size || !matches(current)) return 0;
    for (const chapter of current.chapters) {
      chapter.blocks = chapter.blocks.flatMap((block) => {
        const parts = cuts.get(block.id);
        if (!parts) return [block];
        return parts.map((part, index) => {
          const source = index === 0 ? block : unvoicedCopy(block, part.id);
          const next: Block = { ...source, ...part, pause_ms: index === parts.length - 1 ? block.pause_ms : null };
          if (part.speaker !== block.speaker) {
            next.voice = null;
            next.engine = undefined;
            next.params = undefined;
            delete next.seed_override;
          }
          return next;
        });
      });
    }
    return cuts.size;
  };
  return { timed, changed: cuts.size, matches, apply };
}

/** The list a block lives in and its place there. */
function place(project: SpeechProject, id: string): { list: Block[]; at: number } | null {
  for (const c of project.chapters) {
    const at = c.blocks.findIndex((b) => b.id === id);
    if (at >= 0) return { list: c.blocks, at };
  }
  return null;
}

/** Adds an empty block above or below `target`, speaking with the target's speaker: where the reader types next. */
export function insertBlock(project: SpeechProject, target: string, where: "above" | "below", id: string): string | null {
  const p = place(project, target);
  if (!p) return null;
  p.list.splice(where === "above" ? p.at : p.at + 1, 0, emptyBlock(id, p.list[p.at].speaker));
  return id;
}

/** Copies the blocks with the given ids, each copy right after its original: text, speaker, voice and settings stay,
 * the takes and the review do not — a copy is voiced anew. */
export function duplicateBlocks(project: SpeechProject, ids: readonly string[], makeId: () => string): string[] {
  const wanted = new Set(ids);
  const made: string[] = [];
  const used = new Set(project.chapters.flatMap(c => c.blocks.map(b => b.id)));
  const replacements = new Map<Chapter, Block[]>();
  for (const c of project.chapters) {
    const out: Block[] = [];
    for (const b of c.blocks) {
      out.push(b);
      if (!wanted.has(b.id)) continue;
      const copy = unvoicedCopy(b, makeId());
      if (b.match_previous && b.own_ref) copy.own_ref = { ...b.own_ref };
      if (!copy.id.trim() || used.has(copy.id)) throw new ApiError("invalid_response", "block.id");
      used.add(copy.id);
      made.push(copy.id);
      out.push(copy);
    }
    if (out.length !== c.blocks.length) replacements.set(c, out);
  }
  for (const [chapter, blocks] of replacements) chapter.blocks = blocks;
  return made;
}

/** Removes the blocks with the given ids from every chapter; answers how many were removed. */
export function removeBlocks(project: SpeechProject, ids: readonly string[]): number {
  const wanted = new Set(ids);
  if (!project.chapters.some(c => c.blocks.some(b => !wanted.has(b.id)))) return 0;
  let removed = 0;
  for (const c of project.chapters) {
    c.blocks = c.blocks.filter((b) => {
      if (!wanted.has(b.id)) return true;
      removed++;
      return false;
    });
  }
  return removed;
}

/** The voice every block of a chapter speaks with, or null when they differ (or inherit from the cast): what the chapter
 * picker shows. */
export function chapterVoiceMixed(chapter: Chapter): boolean {
  const first = chapter.blocks[0]?.voice ?? null;
  return chapter.blocks.some((b) => (b.voice ?? null) !== first);
}

export function chapterVoiceOf(chapter: Chapter): string | null {
  return chapterVoiceMixed(chapter) ? null : chapter.blocks[0]?.voice ?? null;
}

/** The engine a whole-chapter voice would apply to, or null when no single voice fits the chapter: its blocks do not all
 * speak with one engine, or that engine takes the narrator's voice from the project's settings rather than the block
 * (a cloud provider), so setting a block voice would change nothing while making the chapter's takes stale. */
export function chapterVoiceEngine(project: SpeechProject, chapter: Chapter): string | null {
  const first = chapter.blocks[0];
  if (!first || project.settings.one_voice) return null;
  const engine = engineOf(project, first);
  if (!engine.trim() || isCloudEngine(engine)) return null;
  return chapter.blocks.every((block) => engineOf(project, block) === engine) ? engine : null;
}

/** Sets the voice of every block of a chapter at once (null — back to the cast's voice): a whole chapter of the book
 * spoken by another narrator, without a block-by-block edit. */
export function setChapterVoice(chapter: Chapter, voice: string | null,
  context?: { project: SpeechProject; engine: string; available: ReadonlySet<string> | null }): number {
  if (voice !== null && (typeof voice !== "string" || !voice.trim() || voice.trim() !== voice)) return 0;
  if (context) {
    if (chapterVoiceEngine(context.project, chapter) !== context.engine
      || (voice !== null && !context.available?.has(voice))) return 0;
  } else {
    const explicit = new Set(chapter.blocks.map(b => b.engine).filter((id): id is string => !!id));
    if (explicit.size > 1 || [...explicit].some(isCloudEngine)) return 0;
  }
  let changed = 0;
  for (const block of chapter.blocks) {
    if (block.own_ref || block.pinned != null || block.review === "approved" || (block.voice ?? null) === voice) continue;
    block.voice = voice;
    changed++;
  }
  return changed;
}
