import type { Block, SpeechProject } from "./speech";

/** A copy deep enough for an edit: a project of thousands of blocks is copied on every keystroke, so a full
 * structuredClone is too heavy вЂ” the chapters, the blocks and their takes are copied, and so are the containers an
 * edit callback may change in place (the settings' sampling and checks, a speaker's sampling, the tracks). What a copy
 * does not touch is shared with the last saved answer, which is the base the merge compares against. */
export function cloneProject(project: SpeechProject): SpeechProject {
  const settings = project.settings;
  const copies = <T,>(map: Record<string, T> | undefined) => (map ? Object.fromEntries(Object.entries(map).map(([key, value]) => [key, { ...value }])) : map);
  return {
    ...project,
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
}

/** A block with nothing voiced yet: what a new empty block starts as. */
export function emptyBlock(id: string, speaker: string, text = ""): Block {
  return { id, speaker, voice: null, text, direction: "", pause_ms: null, hidden: false, takes: [], active: null, pinned: null, error: null, note: "", marker: "", start: null, end: null };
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
  for (const c of project.chapters) {
    const out: Block[] = [];
    for (const b of c.blocks) {
      out.push(b);
      if (!wanted.has(b.id)) continue;
      const copy: Block = {
        ...b, id: makeId(), takes: [], active: null, pinned: null, error: null,
        note: "", marker: "", start: null, end: null, ab: undefined, review: undefined, mix: undefined, cut_previous: undefined,
      };
      made.push(copy.id);
      out.push(copy);
    }
    c.blocks = out;
  }
  return made;
}

/** Removes the blocks with the given ids from every chapter; answers how many were removed. */
export function removeBlocks(project: SpeechProject, ids: readonly string[]): number {
  const wanted = new Set(ids);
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
