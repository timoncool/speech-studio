import { ApiError } from "./api";
import type { SpeechProject } from "./speech";

export type ProjectConflict = {
  kind: "merge" | "unknownWrite" | "recognitionChanged";
  canKeepLocal: boolean;
  canUseServer: boolean;
  busy: boolean;
};

export type ConflictChoice = "local" | "server" | "retry";

// Coded errors do not retain the HTTP status. Only known pre-write rejections prove that the POST did not commit.
export function rejectedBeforeWrite(problem: unknown): boolean {
  return problem instanceof ApiError && (
    ["invalid_request", "invalid_text", "invalid_split", "project_changed", "project_not_found"].includes(problem.code)
    || /^http_4(?!08)\d\d$/.test(problem.code)
  );
}

export function readableProject(project: SpeechProject): boolean {
  const identified = (entry: { id: string }) => typeof entry?.id === "string" && !!entry.id;
  return project?.kind === "speech" && typeof project.name === "string" && !!project.cast
    && !!project.settings?.qc && Array.isArray(project.settings.normalize_off)
    && (project.dictionary === undefined || (Array.isArray(project.dictionary) && project.dictionary.every(identified)))
    && (project.tracks === undefined || (Array.isArray(project.tracks) && project.tracks.every(track =>
      identified(track) && Array.isArray(track.clips) && track.clips.every(identified))))
    && Array.isArray(project.chapters) && project.chapters.every(chapter =>
      identified(chapter) && Array.isArray(chapter.blocks) && chapter.blocks.every(block =>
        identified(block) && typeof block.text === "string" && Array.isArray(block.takes)
        && block.takes.every(take => Number.isSafeInteger(take?.n) && typeof take.file === "string")
        && (!block.ab || (Array.isArray(block.ab) && block.ab.every(vote =>
          Array.isArray(vote?.sides) && vote.sides.every(side => Number.isSafeInteger(side?.take)))))));
}
