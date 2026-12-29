import "./support/initialLanguage";
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import OwnParams from "../src/components/speech/OwnParams";
import { blockSeed, emptyBlock, patchReviewedBlock } from "../src/lib/blockEdits";
import i18n from "../src/lib/i18n";
import type { Block, SpeechProject } from "../src/lib/speech";
import { useSpeechProject } from "../src/lib/useSpeechProject";

vi.mock("../src/lib/engines", () => ({
  useEngines: () => [
    { id: "higgs", deterministic_seed: true, seed_modes: ["random", "fixed", "inc", "dec"], params: [] },
    { id: "cloud", deterministic_seed: false, seed_modes: ["random"], params: [] },
  ],
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const host = document.createElement("div");
const root = createRoot(host);
afterEach(async () => {
  await act(async () => root.unmount());
  vi.restoreAllMocks();
});

it("renders server forecasts only for confirmed snapshots and commits each seed action as one undo step", async () => {
  const params = { temperature: 1, top_k: 50, top_p: 0.95, seed_mode: "inc", seed: 37, max_tokens: 0, steps: 8, speed: 1 };
  const initial = {
    kind: "speech", name: "book", version: 1, created: 0, cast: {}, dictionary: [],
    settings: { engine: "higgs", params: { ...params, seed: 91 }, qc: {}, normalize_off: [] },
    cast_params: { A: { ...params, seed: 67 } },
    chapters: [{ id: "c", title: "", blocks: [{ ...emptyBlock("b", "A"), params }] }],
  };
  let revision = 0;
  let confirm: (() => void) | undefined;
  const writes: SpeechProject[] = [];
  vi.spyOn(globalThis, "fetch").mockImplementation(async (url, init) => {
    expect(String(url)).toContain("/projects/seedtest");
    const body = init?.body ? JSON.parse(String(init.body)) : initial;
    if (init?.body) {
      writes.push(body);
      if (writes.length === 1) await new Promise<void>(resolve => { confirm = resolve; });
    }
    const next_seed = revision === 0 ? { base: 37, mode: "inc", take: 3, seed: 7654 }
      : { base: 0, mode: "inc", take: 8, seed: 8765 };
    return new Response(JSON.stringify({ ...body, status: { b: { state: "pending", key: "k", next_seed } } }),
      { headers: { "content-type": "application/json", "x-project-rev": String(++revision) } });
  });
  let editor!: ReturnType<typeof useSpeechProject>;
  const errors = vi.fn();
  function Panel({ engine, role }: { engine: string; role: boolean }) {
    editor = useSpeechProject("seedtest");
    const p = editor.project;
    if (!p) return null;
    const b = p.chapters[0].blocks[0];
    const patch = (change: Partial<Block>) => editor.edit(draft => {
      patchReviewedBlock(draft.chapters[0].blocks[0], change);
      return draft;
    });
    return createElement(OwnParams, {
      engine, label: "params", value: b.params, inherited: p.cast_params!.A,
      seed: role ? undefined : blockSeed(p, b, editor.isDiagnosticCurrent(), patch, editor.flushStrict, errors),
      onChange: params => patch({ params }),
    });
  }
  const render = async (engine = "higgs", role = false) => {
    await act(async () => root.render(createElement(Panel, { engine, role })));
  };
  const block = () => editor.project!.chapters[0].blocks[0];
  const field = () => host.querySelector<HTMLInputElement>("input[inputmode]")!;
  const type = (value: string) => act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field(), value);
    field().dispatchEvent(new Event("input", { bubbles: true }));
  });
  const click = async (key: "fk009.set" | "fk009.reset") => {
    const button = Array.from(host.querySelectorAll("button")).find(el => el.textContent === i18n.t(key, { seed: "91" }));
    await act(async () => button!.click());
  };
  await render();
  expect(field().value).toBe("37");
  expect(host.textContent).toContain(i18n.t("fk009.next", { take: "3", seed: "7654" }));
  for (const value of ["", "-1", "0.5", "1e2", "2147483648"]) {
    await type(value);
    expect(host.querySelector("[role=alert]")).not.toBeNull();
    await click("fk009.set");
    expect(writes).toHaveLength(0);
  }
  await type("0");
  await click("fk009.set");
  expect(block().seed_override).toBe(0);
  expect(host.querySelector("[role=status]")).toBeNull();
  expect(writes[0]).not.toHaveProperty("status");
  await act(async () => { confirm!(); await editor.flushStrict(); });
  expect(host.textContent).toContain(i18n.t("fk009.next", { take: "8", seed: "8765" }));
  await act(async () => editor.undo());
  expect(block()).not.toHaveProperty("seed_override");
  await act(async () => editor.redo());
  expect(block().seed_override).toBe(0);
  await type("2147483647");
  await click("fk009.set");
  expect(block().seed_override).toBe(2147483647);
  await click("fk009.reset");
  expect(block().seed_override).toBeNull();
  expect(field().value).toBe("91");
  await act(async () => editor.undo());
  expect(block().seed_override).toBe(2147483647);
  await act(async () => editor.redo());
  expect(block().seed_override).toBeNull();
  const toggle = async () => { await act(async () => host.querySelector<HTMLInputElement>("input[type=checkbox]")!.click()); };
  await toggle();
  expect(block()).not.toHaveProperty("seed_override");
  await toggle();
  expect(block().params?.seed).toBe(67);
  expect(block().seed_override).toBeNull();
  expect(field().value).toBe("91");
  await type("0");
  await click("fk009.set");
  await act(async () => {
    const select = host.querySelector("select")!;
    select.value = "random";
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(host.textContent).toContain(i18n.t("fk009.random"));
  expect(host.textContent).not.toContain("8765");
  await render("cloud");
  expect(field()).toBeNull();
  await render("higgs", true);
  expect(field()).toBeNull();
  expect(errors).not.toHaveBeenCalled();
});
