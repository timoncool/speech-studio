import { recognitionGeneration, type ListenProject } from "./listen";

export function readableListening(project: ListenProject): boolean {
  return project?.kind === "listening" && typeof project.source === "string" && !!project.source
    && typeof project.name === "string" && !!project.settings && !!project.speakers
    && Array.isArray(project.lines) && project.lines.every(line => typeof line?.id === "string"
      && typeof line.text === "string" && Array.isArray(line.words) && line.words.every(word => typeof word?.text === "string"));
}

export function differentTranscript(base: ListenProject, server: ListenProject): boolean {
  return base.source !== server.source || base.created !== server.created || base.origin !== server.origin
    || recognitionGeneration(base) !== recognitionGeneration(server);
}

const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);
const record = (value: unknown): value is Record<string, unknown> =>
  value !== null && typeof value === "object" && !Array.isArray(value);

export function planListening(base: ListenProject, local: ListenProject, server: ListenProject) {
  const conflicts: string[] = [];
  // Only editable fields travel with a deliberate whole-transcript choice.
  const project = { ...server, name: local.name, settings: local.settings, reference: local.reference,
    fixes: local.fixes, speakers: local.speakers, lines: local.lines };
  if (!readableListening(local) || differentTranscript(base, local)) {
    return { project, conflicts: ["invalid:project"] };
  }
  if (differentTranscript(base, server)) {
    const sameSource = base.source === server.source && base.created === server.created && base.origin === server.origin;
    return { project, conflicts: [sameSource ? "recognition" : "invalid:source"] };
  }

  function merge(before: unknown, draft: unknown, remote: unknown, path: string): unknown {
    if (same(before, draft)) return remote;
    if (same(before, remote) || same(draft, remote)) return draft;
    if (record(before) && record(draft) && record(remote)) {
      const result = { ...remote };
      for (const key of new Set([...Object.keys(before), ...Object.keys(draft)])) {
        const value = merge(before[key], draft[key], remote[key], `${path}.${key}`);
        if (value === undefined) delete result[key];
        else result[key] = value;
      }
      return result;
    }
    if (Array.isArray(before) && Array.isArray(draft) && Array.isArray(remote)) {
      // A split or respacing breaks positional identity. Never attach cuts to a different word.
      const aligned = (items: unknown[]) => items.length === before.length && items.every((item, index) => {
        const old = before[index];
        return record(item) && record(old) && (path === "lines"
          ? item.id === old.id && item.start === old.start && item.end === old.end
          : path.endsWith(".words") && item.start === old.start && item.end === old.end);
      });
      if (aligned(draft) && aligned(remote)) {
        return draft.map((item, i) => merge(before[i], item, remote[i], `${path}.${i}`));
      }
    }
    conflicts.push(path);
    return draft;
  }

  for (const key of ["name", "settings", "reference", "fixes", "speakers", "lines"] as const) {
    Object.assign(project, { [key]: merge(base[key], local[key], server[key], key) });
  }
  if (conflicts.some(path => path.startsWith("lines"))) project.lines = local.lines;
  return { project, conflicts };
}
