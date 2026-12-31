import "./support/initialLanguage";
import { act, createElement } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import ListenEditor from "../src/components/listening/ListenEditor";
import ProcessPreview from "../src/components/listening/ProcessPreview";
import { api, resetProjectRevisions } from "../src/lib/api";
import i18n from "../src/lib/i18n";
import { listenApi } from "../src/lib/listen";
import { mount } from "./support/mounted";

const preview_id = "a".repeat(32);
const source = {
  kind: "listening", name: "Test", source: "a.wav", duration: 10, speakers: {}, settings: {}, created: 1,
  lines: [2, 4, 6, 8].map((start, i) => ({
    id: String(i), start, end: start + 1, speaker: "a", text: "name", approx: !i, hidden: false,
    words: [{ text: "name", start, end: start + 1, cut: i === 2 }],
  })),
};
const bodies: { operation: string; regions: unknown[]; start: number }[] = [];
const players: Player[] = [];
class Player extends EventTarget {
  currentTime = 0;
  play = async () => { players.push(this); };
  pause = vi.fn();
  removeAttribute = vi.fn();
}
let refused = 0;
function result() {
  const start = Math.round(bodies.at(-1)!.start * 8000) / 8000;
  return {
    project_id: "original", rev: 7, preview_id, expires_at_ms: Date.now() + 60000,
    rate: 8000, start, end: 10, tracks: [{ index: 0, frames: Math.round((10 - start) * 8000) }],
    regions: bodies.at(-1)!.regions, warnings: [{ index: 0, code: "energy_without_words" }],
  };
}
beforeEach(async () => {
  resetProjectRevisions();
  refused = 0;
  bodies.length = players.length = 0;
  vi.stubGlobal("__APP_VERSION__", "0.3.5");
  vi.stubGlobal("Audio", Player);
  vi.stubGlobal("EventSource", class {
    constructor(url: string) { throw new Error(url); }
  });
  vi.stubGlobal("OfflineAudioContext", class {
    async decodeAudioData() {
      const samples = new Float32Array(80000);
      for (const second of [3.1, 3.3, 5.1, 6.3, 7.2]) samples[Math.round(second * 8000)] = 0.1;
      return { duration: 10, sampleRate: 8000, numberOfChannels: 1, getChannelData: () => samples };
    }
  });
  vi.spyOn(listenApi, "audioUrl").mockReturnValue("data:audio/wav;base64,UklGRg==");
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    if (url.endsWith("/settings/ui-lang") || url.endsWith("/setup/catalogue")) return Response.json({});
    if (url.includes("/setup/status")) return Response.json({ components: [{ id: "dpdfnet", installed: false }] });
    if (url.startsWith("data:") || url.endsWith("/process/" + preview_id + "/0")) return new Response("audio");
    if (url.endsWith("/listen/original/process")) {
      const body = JSON.parse(String(init.body));
      bodies.push(body);
      if (refused) return new Response(null, { status: refused });
      return Response.json({ job_id: body.operation });
    }
    if (/\/listen\/(original|copy)$/.test(url) && init.method !== "PUT") {
      return Response.json(source, { headers: { "x-project-rev": "7" } });
    }
    throw new Error(url);
  });
  vi.spyOn(api, "watchJob").mockImplementation(async id => id === "region_keep" ? { project_id: "copy" } : result());
  await i18n.changeLanguage("en");
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function button(label: string) {
  const found = Array.from(document.querySelectorAll("button")).find(node => node.textContent?.includes(label));
  expect(found, label + ": " + document.querySelector("dialog")?.textContent).toBeDefined();
  return found!;
}
async function click(element: HTMLElement) {
  await act(async () => element.click());
}
async function change(input: HTMLInputElement, value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

it("requires both approximate edges to be refined, drops only the second pause, switches at the same offset and returns to the original", async () => {
  const onOpen = vi.fn();
  const editor = (pid: string) => createElement(ListenEditor, { pid, key: pid, onOpen, onBack: vi.fn() });
  const view = await mount(editor("original"));
  const list = view.container.querySelector("ol")!;
  await act(async () => { list.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowLeft", bubbles: true })); });
  await click(document.querySelector<HTMLButtonElement>(`button[aria-haspopup="menu"][aria-label="${i18n.t("nav.editorMore")}"]`)!);
  await click(button(i18n.t("idea10.title")));
  const dialog = view.container.querySelector("dialog")!;
  expect(dialog.querySelector<HTMLOptionElement>("option[value=denoise]")!.disabled).toBe(true);
  const [start, end] = Array.from(dialog.querySelectorAll<HTMLInputElement>("input[type=number]"));
  expect([start.value, end.value]).toEqual(["2", "3"]);
  expect(button("Create preview").disabled).toBe(true);
  await change(start, "2.2");
  expect(button("Create preview").disabled).toBe(true);
  await change(end, "9");
  await change(start, "3.01");
  expect(button("Create preview").disabled).toBe(false);
  const [, first, second, third] = Array.from(dialog.querySelectorAll<HTMLInputElement>("input[type=checkbox]"));
  for (const item of [first, second, third]) await click(item);
  await click(button("Create preview"));
  expect(dialog.textContent).toContain("With effect");
  expect(button("Save a copy").disabled).toBe(true);
  await click(second);
  expect(dialog.textContent).not.toContain("With effect");
  await click(button("Create preview"));
  expect(bodies[1]).toEqual({
    operation: "region_preview", rev: 7, start: 2.01, end: 10,
    regions: [{ start: 3.01, end: 4, effect: "level", gain_db: -6 }, { start: 7, end: 8, effect: "level", gain_db: -6 }],
  });
  expect(dialog.textContent).toContain("Fade at each edge: 5 ms");
  await click(button("Original"));
  players[0].currentTime = 3.51;
  await click(button("With effect"));
  expect(players[0].pause).toHaveBeenCalled();
  expect(players[1].currentTime).toBeCloseTo(1.5);
  const save = button("Save a copy");
  expect(save.disabled).toBe(false);
  await act(async () => { save.click(); save.click(); });
  expect(bodies.slice(2)).toEqual([{ operation: "region_keep", rev: 7, preview_id }]);
  expect(onOpen).toHaveBeenCalledWith("copy");
  await view.rerender(editor("copy"));
  await click(button("Return to original"));
  expect(onOpen.mock.calls).toEqual([["copy"], ["original"]]);
  await view.unmount();
});

async function openPreview() {
  const project = await listenApi.get("original");
  const props = { pid: "original", project, rev: 7, limit: 10, time: 2, initial: { start: 2.2, end: 9 }, onClose: vi.fn(), onCopy: vi.fn() };
  const view = await mount(createElement(ProcessPreview, props));
  return { view, props };
}

it.each([409, 410])("does not retry failed publication (%i)", async status => {
  const { props } = await openPreview();
  await click(button("Create preview"));
  await click(button("With effect"));
  refused = status;
  await click(button("Save a copy"));
  expect(button("Save a copy").disabled).toBe(true);
  expect(document.querySelector("dialog [role=alert]")).not.toBeNull();
  expect(bodies.map(item => item.operation)).toEqual(["region_preview", "region_keep"]);
  expect(props.onCopy).not.toHaveBeenCalled();
});

it("aborts a late preview after a new edit", async () => {
  const { props, view } = await openPreview();
  let finish!: (value: unknown) => void;
  vi.mocked(api.watchJob).mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  const cancel = vi.spyOn(api, "cancelJob").mockResolvedValue({ id: "region_preview", status: "cancelled" });
  await click(button("Create preview"));
  await view.rerender(createElement(ProcessPreview, { ...props, project: { ...props.project, name: "Edited" } }));
  await act(async () => finish(result()));
  expect(cancel).toHaveBeenCalledWith("region_preview");
  expect(view.container.querySelector("[role=alert]")).not.toBeNull();
  expect(view.container.textContent).not.toContain("Save a copy");
});
