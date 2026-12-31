import type { ExportProblem } from "./speech";

/** An acknowledged job without a valid result is not a downloadable file. */
export function exportAudioFiles(result: unknown): string[] {
  if (!result || typeof result !== "object") return [];
  const files = "file" in result ? [result.file] : "files" in result ? result.files : [];
  return Array.isArray(files) && files.every((f) => typeof f === "string" && f.trim()) ? files : [];
}

/** Export flows without an explicit override must stop for every preflight problem. */
export function exportGuardMessage(problems: ExportProblem[], stateName: (state: ExportProblem["state"]) => string) {
  const states = [...new Set(problems.map((problem) => stateName(problem.state)))].join(", ");
  return { count: problems.length, states };
}
