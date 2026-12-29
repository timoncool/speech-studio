import "./support/initialLanguage";
import { expect, it } from "vitest";
import { clearUnsupportedSeeds, cloneProject, emptyBlock, patchReviewedBlock, unvoicedCopy } from "../src/lib/blockEdits";
import { planProjectMerge } from "../src/lib/projectMerge";
import type { EngineCaps, SpeechParams, SpeechProject } from "../src/lib/speech";
import "../src/lib/i18n";

const params: SpeechParams = {
  temperature: 1, top_k: 50, top_p: 0.95, seed_mode: "dec", seed: 37, max_tokens: 0, steps: 8, speed: 1,
};

function project() {
  return {
    settings: { params, engine: "higgs", qc: {}, normalize_off: [], voice: null },
    cast: {}, chapters: [{ id: "c", title: "", blocks: [
      { ...emptyBlock("a", "A"), params },
      { ...emptyBlock("b", "B"), params, seed_override: 0 },
    ] }],
  } as unknown as SpeechProject;
}

it.each([null, 0, 2147483647])("merges seed %s by block id without rewriting another window's sampling", seed_override => {
  const base = project();
  const local = cloneProject(base);
  const server = cloneProject(base);
  patchReviewedBlock(local.chapters[0].blocks[0], { seed_override });
  const [other, target] = server.chapters[0].blocks.reverse();
  target.params = { ...params, temperature: 0.7 };
  other.params = null;
  delete other.seed_override;
  const merged = planProjectMerge(base, local, server);
  expect(merged.conflicts).toEqual([]);
  expect(merged.project.chapters[0].blocks).toEqual([other, { ...target, seed_override }]);
  expect(target).not.toHaveProperty("seed_override");
  expect(unvoicedCopy(merged.project.chapters[0].blocks[1], "copy").seed_override).toBe(seed_override);
});

it("does not silently combine a concurrent params removal with an override", () => {
  const base = project();
  const local = cloneProject(base);
  const server = cloneProject(base);
  patchReviewedBlock(local.chapters[0].blocks[0], { seed_override: 0 });
  patchReviewedBlock(server.chapters[0].blocks[0], { params: null });
  const mine = planProjectMerge(base, local, server);
  expect(mine.conflicts).toContain("block.a.seed_override");
  expect(mine.project.chapters[0].blocks[0]).toMatchObject({ params, seed_override: 0 });
  const disabled = planProjectMerge(base, server, local);
  expect(disabled.conflicts).toContain("block.a.seed_override");
  expect(disabled.project.chapters[0].blocks[0]).not.toHaveProperty("seed_override");
});

it("distinguishes simultaneous explicit inheritance and zero from legacy", () => {
  const base = project();
  const local = cloneProject(base);
  const server = cloneProject(base);
  local.chapters[0].blocks[0].seed_override = null;
  server.chapters[0].blocks[0].seed_override = 0;
  expect(planProjectMerge(base, local, server).conflicts).toContain("block.a.seed_override");
});

it("drops an unsupported numeric base only where the effective engine changes", () => {
  const p = project();
  const [a, b] = p.chapters[0].blocks;
  a.seed_override = 7;
  p.cast_engines = { B: "openrouter" };
  clearUnsupportedSeeds(p, [{ id: "higgs", deterministic_seed: true }, { id: "openrouter", deterministic_seed: false }] as EngineCaps[]);
  expect(a.seed_override).toBe(7);
  expect(b.seed_override).toBeNull();
  expect(b.params).toEqual(params);
});
