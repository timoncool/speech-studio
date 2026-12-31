// @vitest-environment happy-dom
import "./support/initialLanguage";
import { act, createRef } from "react";
import { expect, it, vi } from "vitest";
import DeliveryDialog from "../src/components/speech/DeliveryDialog";
import { ActingContext } from "../src/lib/performance/editor";
import { pronunciationLease } from "../src/lib/performance/transport";
import { block, project, take } from "./support/factories";
import { mount } from "./support/mounted";

vi.mock("../src/lib/performance/transport", () => ({ pronunciationLease: vi.fn() }));
const caps = vi.hoisted(() => ({ id: "supertonic", name: "Supertonic", direction: true, unavailable: null as string | null }));
vi.mock("../src/lib/engines", () => ({ useEngines: () => [caps] }));
vi.mock("../src/components/speech/TagPalette", () => ({ default: () => null }));
vi.mock("../src/components/performance/ActingHelp", () => ({ default: () => null }));
vi.mock("react-i18next", async original => ({
  ...await original<typeof import("react-i18next")>(),
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: "ru" } }),
}));

const source = "замок";
const base = { rev: 7, block_id: "b", take: 1, source, reason: null };
const preview = { ...base, method: "supertonic", engine_text: "зам+ок", preview_token: "first" };
const ready = { status: "ready", candidate: { engine_text: preview.engine_text } };

async function setup(unavailable: string | null = null) {
  caps.unavailable = unavailable;
  const book = project(["b", "next"].map(id => block(id, source, [take(1, { text: source, engine: "supertonic:int8" })])));
  const original = structuredClone(book);
  const installed = { project: book, revision: 7, current: () => true };
  const stress = vi.fn().mockResolvedValueOnce({ ...base, words: [
    { start: 0, end: 5, literal: source, vowels: [1, 3], reason: null },
  ] }).mockResolvedValueOnce(preview);
  const reload = vi.fn();
  const patch = vi.fn();
  vi.mocked(pronunciationLease).mockReturnValue({ ...installed, pid: "p", stress, pronunciation: vi.fn() });
  const dialog = createRef<HTMLDialogElement>();
  const view = (index: number) => <ActingContext.Provider value={{ pid: "p", revision: 7,
    scopes: new Map([["b", { role: null, source: "off", linkedTakes: [], actions: [] }]]) }}>
    <DeliveryDialog pid="p" block={book.chapters[0].blocks[index]} engine={caps.id} voice="voice" lang="ru"
      index={index} initial={{ value: source, from: 0, to: 5 }} dialog={dialog} patch={patch}
      close={vi.fn()} stressEditor={{ installed, reload }} />
  </ActingContext.Provider>;
  const { rerender } = await mount(view(0));
  const root = dialog.current!;
  const button = (key: string) => Array.from(root.querySelectorAll("button")).find(item => item.textContent === key)!;
  const click = (key: string) => act(async () => button(key).click());
  const inspect = async () => {
    await click("stressPanel.open");
    await act(async () => root.querySelector<HTMLButtonElement>("button[data-start]")!.click());
    await click("о (3)");
    await click("stressTrial.preview");
  };
  return { root, button, click, inspect, stress, reload, patch, original, book, switchBlock: () => rerender(view(1)) };
}

it("explains a missing engine without starting a trial", async () => {
  const { button, root, stress } = await setup("offline");
  expect(root.textContent).toContain("uxdelivery.unavailable offline");
  expect(button("stressPanel.open").disabled).toBe(true);
  expect(stress).not.toHaveBeenCalled();
});

it.each(["close", "switch"])("ignores late trial audio after %s", async action => {
  const { inspect, click, switchBlock, root, stress, patch, reload, original, book } = await setup();
  let finish!: (value: unknown) => void;
  stress.mockResolvedValueOnce(ready).mockReturnValueOnce(new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce({ status: "cancelled" });
  await inspect();
  await click("stressTrial.render");
  expect(stress.mock.calls.at(-1)?.[3]).toBe("audio");
  if (action === "close") await click("common.cancel");
  else await switchBlock();
  await act(async () => finish({ audio: "YQ==" }));
  expect(root.querySelector("audio")).toBeNull();
  expect(root.textContent).not.toContain("stressTrial.adopt");
  expect(patch).not.toHaveBeenCalled();
  expect(reload).not.toHaveBeenCalled();
  expect(book).toEqual(original);
});

it("recovers from a failed render and only adopts the new trial once", async () => {
  const { inspect, click, button, root, stress, patch, reload, original, book } = await setup();
  stress.mockResolvedValueOnce({ status: "failed" })
    .mockResolvedValueOnce({ ...preview, preview_token: "second" })
    .mockResolvedValueOnce(ready).mockResolvedValueOnce({ audio: "YQ==" })
    .mockResolvedValueOnce({ status: "adopted", take: 2 });
  await inspect();
  expect(root.textContent).toContain("uxdelivery.trial");
  expect(button("speech.deliveryApply").disabled).toBe(true);
  await click("stressTrial.render");
  expect(root.querySelector('[role="alert"]')?.textContent).toBe("stressTrial.rejected");
  await click("stressTrial.cancel");
  await click("stressTrial.preview");
  await click("stressTrial.render");
  expect(Array.from(root.querySelectorAll("audio"), player => player.getAttribute("aria-label")))
    .toEqual(["stressTrial.original", "stressTrial.candidate"]);
  expect(reload).not.toHaveBeenCalled();
  expect(book).toEqual(original);
  await act(async () => {
    const adopt = button("stressTrial.adopt");
    adopt.click();
    adopt.click();
  });
  expect(stress.mock.calls.filter(call => call[3] === "adopt")).toEqual([["p", "b", 7, "adopt", { preview_token: "second" }]]);
  expect(reload).toHaveBeenCalledOnce();
  expect(patch).not.toHaveBeenCalled();
});
