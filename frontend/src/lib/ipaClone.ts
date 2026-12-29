import { ApiError, apiFetch, BASE, coded } from "./api";
import { ipaClient, type AuthorIpaRequest } from "./ipaAnnotations";
import { readableProject } from "./saveRecovery";
import type { Block, SpeechProject } from "./speech";

export async function confirmedPlain(pid: string, revision: number, blocks: Block[], request: AuthorIpaRequest) {
  const client = ipaClient(request);
  for (const block of blocks) {
    if (block.hidden) return false;
    const view = await client.get({ pid, block_id: block.id, rev: revision, text: block.text });
    if (view.entries.length) return false;
  }
  return true;
}

export async function requestCopies(pid: string, revision: number, ids: string[], before: SpeechProject) {
  const response = await apiFetch(`${BASE}/projects/${encodeURIComponent(pid)}/duplicate-blocks`, {
    method: "POST", headers: { "content-type": "application/json", "x-project-rev": String(revision) },
    body: JSON.stringify({ revision, ids }),
  });
  const result = await coded<{ ids: string[]; project: SpeechProject }>(response);
  const invalid = new ApiError("invalid_response", "duplicate-blocks");
  if (response.headers.get("x-project-rev") !== String(revision + 1)
    || !Array.isArray(result?.ids) || result.ids.length !== ids.length
    || !readableProject(result.project) || "ipa_annotations" in result.project
    || result.project.chapters.length !== before.chapters.length) throw invalid;

  const used = new Set(before.chapters.flatMap(chapter => chapter.blocks.map(block => block.id)));
  const selected = new Set(ids);
  let index = 0;
  for (const [i, chapter] of before.chapters.entries()) {
    const next = result.project.chapters[i];
    if (chapter.id !== next.id) throw invalid;
    let at = 0;
    for (const source of chapter.blocks) {
      const original = next.blocks[at++];
      if (original?.id !== source.id || original.text !== source.text) throw invalid;
      if (!selected.has(source.id)) continue;
      const id = result.ids[index++];
      const copy = next.blocks[at++];
      if (typeof id !== "string" || !id.trim() || used.has(id) || copy?.id !== id
        || copy.text !== source.text || copy.speaker !== source.speaker || copy.direction !== source.direction
        || copy.voice !== source.voice || copy.engine !== source.engine || copy.lang !== source.lang
        || copy.fx !== source.fx || copy.seed_override !== source.seed_override
        || copy.takes.length || copy.active != null || copy.pinned != null || copy.approved_take != null
        || copy.approved_take_inferred || copy.review || copy.ab?.length || copy.error || copy.hidden
        || copy.start != null || copy.end != null || copy.mix || copy.pause_ms != null || copy.cut_previous
        || copy.match_previous || copy.own_ref || copy.note || copy.marker || copy.word_notes?.length) throw invalid;
      used.add(id);
    }
    if (at !== next.blocks.length) throw invalid;
  }
  if (index !== ids.length) throw invalid;
  return result;
}
