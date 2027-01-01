import { act, useState } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";

vi.stubGlobal("fetch", vi.fn().mockResolvedValue(new Response()));
const { default: i18n } = await import("../src/lib/i18n");
const { default: VoiceLibrary } = await import("../src/components/voices/VoiceLibrary");
const { VOICES_CHANGED } = await import("../src/lib/mcpBridge");
const copies = await import("../src/components/voices/VoiceCopies");
await i18n.changeLanguage("en");
const t = i18n.t.bind(i18n);
vi.unstubAllGlobals();

const voice = {
  name: "Test", revision: "rev", audio_revision: "a".repeat(64), transcript: "sample", size: 12,
  card: { display: "Studio Reader", tags: [], gender: "", age: "", lang: "", source: "file", kind: "clone", consent: "own" },
};
let catalog: Promise<Response>;
const requests = vi.fn(async (url: string) => {
  const path = new URL(url, location.href).pathname;
  if (path === "/voices") return Response.json({ voices: [voice], broken: [] });
  if (path === "/engine/capabilities") return Response.json({ selection: {} });
  if (path === "/engines") return Response.json({ engines: [] });
  if (path === "/voices/catalog") return catalog;
  throw Error(path);
});
beforeEach(() => {
  requests.mockClear();
  vi.stubGlobal("fetch", requests);
  vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(() => {});
  vi.spyOn(HTMLMediaElement.prototype, "load").mockImplementation(() => {});
  vi.spyOn(HTMLMediaElement.prototype, "play").mockResolvedValue(undefined);
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  for (const [url] of requests.mock.calls) {
    expect(["/voices", "/engine/capabilities", "/engines", "/voices/catalog"]).toContain(new URL(url, location.href).pathname);
  }
});
const tab = (mode: string) => document.querySelector<HTMLButtonElement>("#tab-" + mode)!;
const panel = () => document.querySelector<HTMLElement>('[role="tabpanel"]:not([hidden])')!;
const button = (label: string) => [...panel().querySelectorAll("button")].find(node => node.textContent === label && !node.closest("[hidden]"));
const click = (element: HTMLElement) => act(async () => element.click());
const key = (key: string) => act(async () => {
  document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
});
function edit(field: HTMLTextAreaElement | HTMLInputElement, value: string) {
  act(() => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(field), "value")!.set!.call(field, value);
    field.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

it("manages voices without assigning them and restores the same record after a search miss", async () => {
  const close = vi.fn();
  await mount(<VoiceLibrary onClose={close} />);
  expect(document.getElementById("voices-title")?.textContent).toBe(t("voices.title"));
  expect(button(t("voices.pick"))).toBeUndefined();
  expect(button(t("voices.importFiles"))).toBeTruthy();
  expect(button(t("voices.importZip"))).toBeUndefined();
  expect(button(t("voices.transfer"))).toBeUndefined();
  const search = panel().querySelector<HTMLInputElement>('input[type="search"]')!;
  expect(search.getAttribute("aria-label")).toBe(t("voices.searchAll"));
  const calls = requests.mock.calls.length;
  edit(search, "absent");
  expect(panel().textContent).toContain(t("voices.nothingFound"));
  expect(panel().textContent).not.toContain(t("voices.emptyTitle"));
  expect(button(voice.card.display)).toBeUndefined();
  const reset = panel().querySelector<HTMLButtonElement>('[role="status"] button')!;
  expect(reset.textContent).toBe(t("voices.resetFilters"));
  await click(reset);
  expect(document.activeElement).toBe(search);
  expect(search.value).toBe("");
  expect(button(voice.card.display)?.title).toBe(voice.name);
  expect(requests).toHaveBeenCalledTimes(calls);
  const tools = button(t("r34library.tools"))!;
  await click(tools);
  expect(tools.getAttribute("aria-expanded")).toBe("true");
  expect(button(t("voices.importZip"))).toBeTruthy();
  expect(button(t("voices.transfer"))).toBeTruthy();
  await click(button(t("voiceviews.create"))!);
  expect(document.activeElement?.getAttribute("aria-label")).toBe(t("voiceviews.name"));
  await key("Escape");
  expect(document.activeElement).toBe(button(t("voiceviews.create")));
  await key("Escape");
  expect(document.activeElement).toBe(tools);
  expect(tools.getAttribute("aria-expanded")).toBe("false");
  expect(close).not.toHaveBeenCalled();
  await key("Escape");
  expect(close).toHaveBeenCalledTimes(1);
  expect(HTMLMediaElement.prototype.play).not.toHaveBeenCalled();
});

it("drops the saved-view editor on collapse and dismisses the focused filters before tools", async () => {
  const close = vi.fn();
  await mount(<VoiceLibrary onClose={close} />);
  const tools = button(t("r34library.tools"))!;
  const filters = button(t("r34library.filters"))!;
  await click(tools);
  await click(filters);
  expect(document.activeElement?.getAttribute("aria-label")).toBe(t("voices.searchAll"));
  await key("Escape");
  expect(document.activeElement).toBe(filters);
  expect(filters.getAttribute("aria-expanded")).toBe("false");
  expect(tools.getAttribute("aria-expanded")).toBe("true");
  await click(button(t("voiceviews.create"))!);
  expect(document.activeElement?.getAttribute("aria-label")).toBe(t("voiceviews.name"));
  await click(tools);
  tools.focus();
  await key("Escape");
  expect(close).toHaveBeenCalledTimes(1);
});

it("collapses disclosures above a copy check before cancelling the check", async () => {
  const cancel = vi.fn();
  vi.spyOn(copies, "default").mockImplementation(function CopyCheck({ closeRef, onStart }) {
    const [running, setRunning] = useState(false);
    return running
      ? <>
          <button ref={closeRef} onClick={() => { cancel(); setRunning(false); }}>{t("voices.cancel")}</button>
          <button>{t("voices.edit")}</button>
        </>
      : <button onClick={() => { onStart(); setRunning(true); }}>{t("voicecopies.reload")}</button>;
  });
  const close = vi.fn();
  await mount(<VoiceLibrary onClose={close} />);
  await click(button(t("voicecopies.reload"))!);
  const filters = button(t("r34library.filters"))!;
  const tools = button(t("r34library.tools"))!;
  await click(filters);
  await click(tools);
  await key("Escape");
  expect(document.activeElement).toBe(tools);
  expect(cancel).not.toHaveBeenCalled();
  await key("Escape");
  expect(document.activeElement).toBe(filters);
  expect(filters.getAttribute("aria-expanded")).toBe("false");
  expect(cancel).not.toHaveBeenCalled();
  await key("Escape");
  expect(cancel).toHaveBeenCalledTimes(1);
  await click(button(t("voicecopies.reload"))!);
  await click(tools);
  const reportEdit = button(t("voices.edit"))!;
  reportEdit.focus();
  expect(document.activeElement).toBe(reportEdit);
  await key("Escape");
  expect(cancel).toHaveBeenCalledTimes(2);
  expect(tools.getAttribute("aria-expanded")).toBe("true");
  await key("Escape");
  expect(document.activeElement).toBe(tools);
  expect(close).not.toHaveBeenCalled();
});

it("keeps a long custom source readable in the collapsed picker summary", async () => {
  const source = "x".repeat(200);
  const custom = { ...voice, card: { ...voice.card, source } };
  vi.stubGlobal("fetch", (url: string) => new URL(url, location.href).pathname === "/voices"
    ? Promise.resolve(Response.json({ voices: [custom], broken: [] })) : requests(url));
  await mount(<VoiceLibrary onClose={vi.fn()} onPick={vi.fn()} />);
  const filters = button(t("r34library.filters"))!;
  await click(filters);
  const select = panel().querySelector<HTMLSelectElement>(`select[aria-label="${t("voices.source")}"]`)!;
  await act(async () => {
    select.value = source;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await click(filters);
  expect(filters.getAttribute("aria-expanded")).toBe("false");
  expect([...panel().querySelectorAll("span")].some(span => span.textContent === source)).toBe(true);
  expect(button(t("voices.pick"))).toBeTruthy();
});

it.each(["uncheck", "refresh"])("moves focus to the pick action when the last batch checkbox disappears: %s", async reason => {
  const pick = vi.fn();
  await mount(<VoiceLibrary onClose={vi.fn()} onPick={pick} />);
  const tools = button(t("r34library.tools"))!;
  await click(tools);
  const checkbox = panel().querySelector<HTMLInputElement>('li input[type="checkbox"]')!;
  await click(checkbox);
  await click(tools);
  expect(checkbox.checked).toBe(true);
  await act(async () => checkbox.focus());
  const action = button(t("voices.pick"))!;
  if (reason === "uncheck") {
    await click(checkbox);
  } else {
    const added = { ...voice, name: "Another", card: { ...voice.card, display: "Another Reader" } };
    vi.stubGlobal("fetch", (url: string) => new URL(url, location.href).pathname === "/voices"
      ? Promise.resolve(Response.json({ voices: [added, voice], broken: [] })) : requests(url));
    await act(async () => { window.dispatchEvent(new CustomEvent(VOICES_CHANGED)); });
    expect(button(added.card.display)).toBeTruthy();
  }
  expect(checkbox.isConnected).toBe(false);
  expect(document.activeElement).toBe(action);
  expect(pick).not.toHaveBeenCalled();
  expect(HTMLMediaElement.prototype.play).not.toHaveBeenCalled();
});

it("shows active filters when collapsed and resets them without reloading", async () => {
  await mount(<VoiceLibrary onClose={vi.fn()} />);
  const filters = button(t("r34library.filters"))!;
  await click(filters);
  await click(button(t("voices.favorites"))!);
  await key("Escape");
  expect(document.activeElement).toBe(filters);
  expect(filters.getAttribute("aria-expanded")).toBe("false");
  expect([...panel().querySelectorAll("span")].some(span => span.textContent === t("voices.favorites"))).toBe(true);
  expect(panel().textContent).toContain(t("voices.nothingFound"));
  await click(panel().querySelector<HTMLButtonElement>('[role="status"] button')!);
  expect(button(voice.card.display)).toBeTruthy();
});

it("offers ways to add a voice instead of reporting a filter miss for an empty library", async () => {
  vi.stubGlobal("fetch", (url: string) => new URL(url, location.href).pathname === "/voices"
    ? Promise.resolve(Response.json({ voices: [], broken: [] })) : requests(url));
  await mount(<VoiceLibrary onClose={vi.fn()} />);
  expect(panel().textContent).toContain(t("voices.emptyTitle"));
  expect(panel().textContent).not.toContain(t("voices.nothingFound"));
  expect(button(t("voices.record"))).toBeTruthy();
  expect(button(t("voices.pack"))).toBeTruthy();
});

it("navigates one workspace with the keyboard and preserves both drafts and library selection", async () => {
  const close = vi.fn();
  await mount(<VoiceLibrary onClose={close} />);
  expect(document.activeElement).toBe(tab("library"));
  expect(requests.mock.calls.some(([url]) => url.endsWith("/catalog"))).toBe(false);
  const checked = panel().querySelector<HTMLInputElement>('li input[type="checkbox"]')!;
  await click(checked);
  tab("library").focus();
  await key("ArrowRight");
  expect(document.activeElement).toBe(tab("sample"));
  const select = panel().querySelector("select")!;
  act(() => {
    select.value = voice.name;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  edit(panel().querySelector("textarea")!, "edited");
  const audio = panel().querySelector("audio")!;
  await key("ArrowRight");
  expect(audio.pause).toHaveBeenCalled();
  expect(document.activeElement).toBe(tab("design"));
  edit(panel().querySelector("textarea")!, "calm");
  await key("ArrowLeft");
  expect(panel().querySelector("textarea")!.value).toBe("edited");
  expect(document.querySelectorAll('[role="dialog"]')).toHaveLength(1);
  await key("Escape");
  expect(document.activeElement).toBe(tab("library"));
  expect(checked.checked).toBe(true);
  await key("Escape");
  expect(document.querySelector('[role="alertdialog"]')).toBeTruthy();
  await key("Escape");
  expect(close).not.toHaveBeenCalled();
  await click(tab("design"));
  expect(panel().querySelector("textarea")!.value).toBe("calm");
});

it("waits for explicit cloud actions, keeps picks across filters and returns to the role picker", async () => {
  const pick = vi.fn();
  let finish!: (response: Response) => void;
  catalog = new Promise(resolve => { finish = resolve; });
  await mount(<VoiceLibrary onClose={vi.fn()} onPick={pick} />);
  expect(document.getElementById("voices-title")?.textContent).toBe(t("r34library.choose"));
  await key("End");
  expect(panel().textContent).toContain(t("uxvoices.loading"));
  expect(panel().textContent).not.toContain(t("voices.nothingFound"));
  await act(async () => finish(Response.json({ voices: [{ name: "CloudTest", url: "/test" }] })));
  await click(panel().querySelector<HTMLInputElement>('input[type="checkbox"]')!);
  edit(panel().querySelector<HTMLInputElement>('input[type="search"]')!, "absent");
  expect(panel().textContent).toContain(t("voices.nothingFound"));
  await click(tab("library"));
  await click(tab("cloud"));
  expect(panel().querySelector<HTMLInputElement>('input[type="search"]')!.value).toBe("absent");
  expect(panel().textContent).toContain(t("r34cloudset.hidden", { n: "1" }));
  expect(panel().textContent).toContain(t("voices.downloadPicked", { n: "1" }));
  expect(document.querySelectorAll('[role="dialog"]')).toHaveLength(1);
  await click(button(t("voices.resetFilters"))!);
  expect(panel().textContent).not.toContain(t("r34cloudset.hidden", { n: "1" }));
  expect(panel().querySelector<HTMLInputElement>('input[type="checkbox"]')!.checked).toBe(true);
  expect(panel().textContent).toContain(t("voices.downloadPicked", { n: "1" }));
  expect(document.querySelectorAll('[role="dialog"]')).toHaveLength(1);
  tab("cloud").focus();
  await key("Home");
  expect(document.activeElement).toBe(tab("library"));
  expect(pick).not.toHaveBeenCalled();
  expect(HTMLMediaElement.prototype.play).not.toHaveBeenCalled();
  expect(button(t("voices.pick"))?.getAttribute("aria-label")).toBe(`${t("voices.pick")}: ${voice.card.display}`);
  await click([...panel().querySelectorAll("button")].find(button => button.textContent === t("voices.pick"))!);
  expect(pick).toHaveBeenCalledTimes(1);
  expect(pick).toHaveBeenCalledWith(voice.name);
});
