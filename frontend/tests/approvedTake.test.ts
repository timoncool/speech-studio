import "./support/initialLanguage";
import { expect, it } from "vitest";
import { cloneProject, duplicateBlocks, patchReviewedBlock, planSpeechSplit } from "../src/lib/blockEdits";
import { planProjectMerge, rebaseProject } from "../src/lib/projectMerge";
import type { Block, SpeechProject } from "../src/lib/speech";
import { block, project, take } from "./support/factories";

const explicit = { review: "approved", approved_take: 1, approved_take_inferred: false } as const;
const cleared = { review: "", approved_take: null, approved_take_inferred: false };
const line = (fields: Partial<Block> = {}) => block("a", "one two", [take(1), take(2)], fields);
const first = (p: SpeechProject) => p.chapters[0].blocks[0];

it("infers only the original legacy recording and distinguishes manual confirmation and withdrawal", () => {
  const base: SpeechProject = JSON.parse(JSON.stringify(project([line({ review: "approved" })])));
  const local = cloneProject(base);
  patchReviewedBlock(first(local), { text: "two" });
  const server = cloneProject(base);
  first(server).active = 2;
  const merged = rebaseProject(base, local, server);
  expect(first(merged)).toMatchObject({ ...explicit, active: 1, approved_take_inferred: true, text: "two" });
  expect(first(base)).not.toHaveProperty("approved_take");
  const confirmed = cloneProject(merged);
  patchReviewedBlock(first(confirmed), { review: "approved" });
  expect(first(confirmed)).toMatchObject(explicit);
  const removed = cloneProject(confirmed);
  patchReviewedBlock(first(removed), { review: "" });
  expect(first(removed)).toMatchObject(cleared);
  expect(first(JSON.parse(JSON.stringify(confirmed)))).toMatchObject(explicit);
  expect(first(merged).approved_take_inferred).toBe(true);
});

it("does not approve an absent, ambiguous, or pinned-away recording", () => {
  for (const b of [line({ active: null }), line({ active: 9 }), line({ pinned: 2 }),
    line({ takes: [take(1, { file: "" })] }), line({ takes: [take(1), take(1)] })]) {
    const before = structuredClone(b);
    patchReviewedBlock(b, { review: "approved" });
    expect(b).toEqual(before);
  }
});

it("keeps the approved sound through parameter edits, not reselection, replacement or loss", () => {
  for (const change of [{ active: 2 }, { pinned: 2 }, { takes: [take(2)] },
    { takes: [take(1, { file: "other.wav" })] }, { takes: [take(1, { created: 12 })] }]) {
    const b = line({ ...explicit, pinned: 1 });
    patchReviewedBlock(b, { text: "new words", direction: "soft" });
    expect(b).toMatchObject({ ...explicit, active: 1, pinned: 1 });
    patchReviewedBlock(b, change);
    expect(b).toMatchObject(cleared);
  }
});

it("retains the approved file and fresh QC across chapters, independently of another block and engine", () => {
  const base = project([line({ voice: "old" }), block("b", "two", [take(1, { file: "b.flac" })])]);
  const local = cloneProject(base);
  const moved = local.chapters[0].blocks.shift()!;
  patchReviewedBlock(moved, { review: "approved", text: "edited" });
  local.chapters.push({ id: "next", title: "", blocks: [moved] });
  const server = cloneProject(base);
  const job = first(server);
  job.engine = "supertonic";
  job.voice = "F1";
  job.takes[0].qc = { text_checked: true, wer: 0, words: 1, inserted: 0, deleted: 0, substituted: 0,
    heard: "one", passed: true, similarity: null, similar: null, issues: [] };
  job.takes.push(take(3));
  job.active = 3;
  const plan = planProjectMerge(base, local, server);
  expect(plan.conflicts).toEqual([]);
  expect(plan.project).toEqual(rebaseProject(base, local, server));
  expect(plan.project.chapters[1].blocks[0]).toMatchObject({ ...explicit, active: 1, engine: "supertonic",
    voice: "F1", text: "edited", takes: job.takes });
  expect(first(plan.project)).toEqual(server.chapters[0].blocks[1]);
  expect(job.active).toBe(3);
  expect(moved.takes).toHaveLength(2);
});

it("does not approve a reused number or infer over a mismatched explicit number", () => {
  const base = project([line()]);
  const local = project([line(explicit)]);
  for (const replacement of [take(1, { file: "new.flac" }), take(1, { key: "new", created: 10 })]) {
    const server = project([line({ takes: [replacement, take(2)] })]);
    const plan = planProjectMerge(base, local, server);
    expect(plan.conflicts).toContain("block.a.review");
    expect(first(plan.project)).toMatchObject({ ...cleared, takes: first(server).takes });
  }
  const stale = project([line({ ...explicit, active: 2 })]);
  const plan = planProjectMerge(base, base, stale);
  expect(first(plan.project)).toMatchObject({ ...cleared, active: 2 });
  expect(plan.conflicts).toContain("block.a.review");
});

it("merges decisions as a unit, including reapproval and a pin overriding an incoming approval", () => {
  const base = project([line(explicit)]);
  const local = cloneProject(base);
  patchReviewedBlock(first(local), { review: "fix" });
  const server = project([line({ active: 3, takes: [take(1), take(2), take(3)], ...explicit })]);
  const fixed = planProjectMerge(base, local, server);
  expect(fixed.conflicts).toEqual([]);
  expect(first(fixed.project)).toMatchObject({ ...cleared, review: "fix", active: 3, takes: first(server).takes });
  const other = project([line({ ...explicit, active: 2, approved_take: 2 })]);
  const conflict = planProjectMerge(base, local, other);
  expect(conflict.conflicts).toContain("block.a.review");
  expect(first(conflict.project)).toMatchObject({ ...cleared, review: "fix" });
  expect(first(rebaseProject(base, base, other))).toMatchObject({ ...explicit, active: 2, approved_take: 2 });
  const pin = planProjectMerge(project([line()]), project([line({ pinned: 1 })]), other);
  expect(pin.conflicts).toContain("block.a.review");
  expect(first(pin.project)).toMatchObject({ ...cleared, active: 1, pinned: 1 });
});

it("does not let an inferred binding compete with a manual decision in either window", () => {
  const base = project([line()]);
  const inferred = project([line({ review: "approved", approved_take: 1, approved_take_inferred: true })]);
  for (const fields of [explicit, { ...cleared, review: "fix" as const }]) {
    const manual = project([line(fields)]);
    for (const plan of [planProjectMerge(base, inferred, manual), planProjectMerge(base, manual, inferred)]) {
      expect(plan.conflicts).toEqual([]);
      expect(first(plan.project)).toMatchObject(fields);
    }
  }
});

it("never copies review or audio references to a new id, even from a fix", async () => {
  const original = line({ ...explicit, pinned: 1, ab: [{ picked: 0, sides: [{ engine: "higgs", voice: null, take: 1 }] }] });
  const p = project([original]);
  duplicateBlocks(p, ["a"], () => "copy");
  expect(first(p)).toEqual(original);
  const split = project([line({ speaker: "", review: "fix", approved_take: null, approved_take_inferred: false })]);
  const plan = await planSpeechSplit(split, null, async () => ({ speaker: "Ann",
    parts: [{ text: "one", speech: false }, { text: "two", speech: true }] }), () => "tail");
  expect(plan.apply(split)).toBe(1);
  expect(first(split).review).toBe("fix");
  for (const part of [p.chapters[0].blocks[1], split.chapters[0].blocks[1]]) {
    expect(part).toMatchObject({ takes: [], active: null, pinned: null });
    expect(part.review).toBeUndefined();
    expect(part.approved_take).toBeUndefined();
    expect(part.approved_take_inferred).toBeUndefined();
    expect(part.ab).toBeUndefined();
  }
});
