import { expect, it } from "vitest";
import { autoplayProject, autoplayRun, hasResult } from "../src/lib/autoplaySnapshot";
import { block, project, take } from "./support/factories";

it.each([null, 2, 1])("only accepts stale-to-ready reuse of the same active recording (active was %s)", active => {
  const base = project([block("a", "one", [take(1), take(2)], { active })], {
    status: { a: { state: "stale", key: "k1" } },
  });
  const fresh = structuredClone(base);
  fresh.status!.a.state = "ready";
  fresh.chapters[0].blocks[0].active = 1;
  const run = { ...autoplayRun("book", 1, "job", base, {}), fresh };
  expect(hasResult(run, autoplayProject(run, base))).toBe(active === 1);
});

it("matches a repeat by recording and block, including after local edits", () => {
  const base = project(["a", "b"].map(id => block(id, id, [take(1), take(2, { key: "k1" })])), {
    status: { a: { state: "ready", key: "k1" }, b: { state: "ready", key: "k1" } },
  });
  const fresh = structuredClone(base);
  fresh.chapters[0].blocks[0].takes[0].created = 42;
  const run = { ...autoplayRun("book", 1, "job", base, { force: true }), fresh };
  expect(hasResult(run, autoplayProject(run, base))).toBe(true);
  const live = structuredClone(base);
  live.chapters[0].blocks[0].active = 2;
  live.chapters[0].blocks[1].takes[0].created = 42;
  expect(hasResult(run, autoplayProject(run, live))).toBe(false);
});

it("intersects ids with the suffix and protects inherited cloud approvals", () => {
  const base = project(["a", "b", "c", "d"].map(id =>
    block(id, id, [take(1)], { review: "approved", approved_take: 1, speaker: id })), {
    cast_engines: { b: "google" },
    status: Object.fromEntries(["a", "b", "c", "d"].map(id => [id, { state: "ready" as const, key: "k1" }])),
  });
  const scope = { ids: ["a", "b", "c"], from: "b", force: true };
  const run = autoplayRun("book", 1, "job", base, scope);
  expect([...run.candidates]).toEqual(["c"]);
  expect([...run.included.keys()]).toEqual(["c"]);
  expect(autoplayRun("book", 1, "job", base, { ...scope, from: "gone" }).included.size).toBe(0);
});
