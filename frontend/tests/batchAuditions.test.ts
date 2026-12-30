import { act, createElement } from "react";
import { beforeAll, beforeEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import { connectActing, type ActingAdapter } from "../src/acting-editor";
import { ActingContext } from "../src/lib/performance/editor";
import { useActingSession } from "../src/lib/performance/session";
import { currentWindow, ownerFor } from "../src/lib/performance/transport";
import BatchAuditions from "../src/components/performance/BatchAuditions";
import type { Block, SpeechProject } from "../src/lib/speech";
import strings from "../src/locales/additions/fk043.json";

vi.mock("../src/store", () => ({ useStore: {
  subscribe: vi.fn(), getState: () => ({ stage: "ready", mode: "speech" }),
} }));
vi.mock("../src/lib/mcpBridge", () => ({ PROJECT_CHANGED: "project-changed" }));
vi.mock("../src/lib/speech", () => ({}));
vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    i18n: { language: "en" },
    t: (key: string, args: Record<string, string>) => {
      const label = strings.en.fk043[key.slice(6) as keyof typeof strings.en.fk043] ?? key;
      return label.replace(/{{(\w+)}}/g, (_, name) => args[name]);
    },
  }),
}));

const batch = vi.fn<NonNullable<ActingAdapter["batch"]>>();
const blocks = Array.from({ length: 35 }, (_, i): Block => ({
  id: "b" + i, text: "text" + i, hidden: i === 2, review: i === 3 ? "approved" : undefined,
  speaker: "a", voice: null, direction: "", pause_ms: null, takes: [], active: null,
  pinned: null, error: null, note: "", marker: "", start: null, end: null,
}));
const chapters = [{ id: "one", title: "One", blocks }];
const selected = blocks.map(b => b.id).reverse();
let enabled: boolean | undefined;
const open = vi.fn(async (pid: string, _editor: string, rev?: number) => ({
  pid, rev, batchEnabled: enabled, capture: false, m1: true, m2: false, ttl_seconds: 600, roles: [],
  blocks: blocks.filter(b => !b.hidden).map(b => ({ id: b.id, role_id: null })),
}));
beforeAll(() => connectActing({ read: vi.fn(), save: vi.fn(), open, close: vi.fn(), unlink: vi.fn(), batch }));
beforeEach(() => {
  enabled = true;
  batch.mockReset();
});

function screen(revision = 1, pid = "book", ids = selected, content = chapters) {
  const installed = { revision, project: { chapters: content } as SpeechProject, current: () => true, sending: () => false };
  return createElement(Editor, { installed, pid, ids, key: pid });
}
function Editor({ installed, pid, ids }: {
  installed: NonNullable<Parameters<typeof useActingSession>[1]>; pid: string; ids: string[];
}) {
  const session = useActingSession(pid, installed);
  return createElement(ActingContext.Provider, { value: session?.context ?? null },
    createElement(BatchAuditions, { pid, selected: ids, chapters: installed.project.chapters }));
}
function click(label: string) {
  const control = Array.from(document.querySelectorAll("button")).find(b => b.textContent?.startsWith(label));
  expect(control, label).toBeDefined();
  expect(control!.disabled).toBe(false);
  return act(async () => control!.click());
}
const ready = (id: string) => ({ id, binding: id, role: "a", status: "ready", cost: 7, losses: ["tempo", "focus"] });
const plan = { batch_plan_id: "plan", revision: 1, rows: [
  ready("b0"), ready("b1"),
  { id: "b2", role: "a", binding: null, status: "blocked", reason: "hidden" },
  { id: "b3", role: "a", binding: null, status: "blocked", reason: "approved" },
  { id: "b4", role: "a", binding: "b4", status: "current", take: 3, qc: "passed" },
  ready("b5"),
] };
const first = selected.slice(-6);
const requests = () => batch.mock.calls.map(call => [call[3], call[4]]);
async function begin() {
  const view = await mount(screen(1, "book", first));
  await click("Batch auditions");
  batch.mockResolvedValueOnce(plan);
  await click("Review");
  expect(view.container.textContent).toContain("cost: 7");
  expect(view.container.textContent).toContain('["tempo","focus"]');
  expect(view.container.textContent).toContain("Hidden line");
  expect(view.container.textContent).toContain("Already approved");
  expect(view.container.textContent).toContain("Current take 3");
  const inputs = view.container.querySelectorAll<HTMLInputElement>("input");
  expect(inputs).toHaveLength(3);
  await act(async () => { inputs[1].click(); inputs[0].click(); });
  expect(batch).toHaveBeenCalledTimes(1);
  return view;
}

it("requires both explicit discovery and the private IPC method", async () => {
  enabled = undefined;
  const view = await mount(screen());
  expect(view.container.textContent).toBe("");
  enabled = false;
  await view.rerender(screen(2));
  expect(view.container.textContent).toBe("");
  enabled = true;
  const window = currentWindow()!;
  const method = window.ipc.batch;
  try {
    delete window.ipc.batch;
    await view.rerender(screen(3));
    expect(view.container.textContent).toBe("");
  } finally {
    window.ipc.batch = method;
  }
  expect(batch).not.toHaveBeenCalled();
});

it("retains selected IDs outside the visible filter and requires explicit portions and start", async () => {
  const view = await mount(screen());
  await click("Batch auditions");
  await click("Batch auditions");
  await click("Batch auditions");
  expect(batch).not.toHaveBeenCalled();
  const ids = blocks.map(b => b.id);
  batch.mockResolvedValueOnce({ ...plan, rows: [...plan.rows, ...ids.slice(6, 32).map(ready)] })
    .mockResolvedValueOnce({ ...plan, rows: ids.slice(32).map(ready) });
  await click("Review one · part 1/2");
  expect(view.container.textContent).toContain("text31");
  await click("Review one · part 2/2");
  expect(view.container.textContent).toContain("text34");
  expect(requests()).toEqual([ids.slice(0, 32), ids.slice(32)].map(selected_ids =>
    ["preview", { expected_revision: 1, request_id: expect.any(String), chapter: "one", selected_ids }]));
});

it("replays the exact lost start, polls after cancel and reviews only unpublished lines at the new revision", async () => {
  const view = await begin();
  batch.mockRejectedValueOnce(Error("lost")).mockResolvedValueOnce({ batch_id: "run" });
  await click("Confirm plan");
  await click("Retry same");
  expect(batch.mock.calls[1]).toEqual(batch.mock.calls[2]);
  expect(requests()[1]).toEqual(["start", { request_id: expect.any(String), expected_revision: 1, batch_plan_id: "plan",
    accepted: ["b0", "b1"].map(block => ({ block, losses: ["tempo", "focus"] })) }]);
  batch.mockResolvedValueOnce({ running: true, cancel_requested: true, outcome: { reason: null, revision: 1, next: "b0" } })
    .mockResolvedValueOnce({ running: false, cancel_requested: true, outcome: { reason: "cancelled", revision: 2, next: "b1" } });
  await click("speech.stop");
  await click("Check status");
  expect(requests().slice(3)).toEqual(["cancel", "status"].map(op => [op, {
    batch_id: "run", expected_revision: 1, request_id: expect.any(String),
  }]));
  expect(view.container.textContent).toContain("Published: 1");
  expect(view.container.textContent).not.toContain("Review again");
  await view.rerender(screen(2, "book", first));
  expect(view.container.textContent).toContain("Published: 1");
  batch.mockResolvedValueOnce({ batch_plan_id: "fresh", revision: 2, rows: [ready("b1")] });
  await click("Review again from b1");
  expect(requests()[5]).toEqual(["preview", { request_id: expect.any(String), expected_revision: 2,
    chapter: "one", selected_ids: ["b1"], resume: "b1" }]);
  expect(view.container.querySelector("input")?.checked).toBe(false);
  const hidden = [{ ...chapters[0], blocks: blocks.map(b => b.id === "b1" ? { ...b, hidden: true } : b) }];
  await view.rerender(screen(3, "book", first, hidden));
  expect(view.container.textContent).not.toContain("Review again");
  expect(batch).toHaveBeenCalledTimes(6);
});

it("drops reviews on revision or project change and rejects a closed editor", async () => {
  const view = await begin();
  await view.rerender(screen(2));
  expect(view.container.textContent).not.toContain("Confirm plan");
  await view.rerender(screen(1, "other"));
  expect(view.container.textContent).not.toContain("Review one");
  const owner = ownerFor("book", currentWindow()!);
  await owner.open(1);
  const driver = owner.batch(1, () => true, vi.fn())!;
  owner.close();
  await expect(driver.request("status", { expected_revision: 1, batch_id: "x", request_id: "y" })).rejects.toThrow("stale_source");
  expect(batch).toHaveBeenCalledTimes(1);
});
