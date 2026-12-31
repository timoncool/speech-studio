import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";

vi.stubGlobal("fetch", vi.fn().mockResolvedValue(new Response()));
const { default: i18n } = await import("../src/lib/i18n");
const { default: VoiceLibrary } = await import("../src/components/voices/VoiceLibrary");
await i18n.changeLanguage("en");
const t = i18n.t.bind(i18n);
vi.unstubAllGlobals();

const voice = {
  name: "Test", revision: "rev", audio_revision: "a".repeat(64), transcript: "sample", size: 12,
  card: { display: "Test", tags: [], gender: "", age: "", lang: "", source: "file", kind: "clone", consent: "own" },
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
  await key("End");
  expect(panel().textContent).toContain(t("uxvoices.loading"));
  expect(panel().textContent).not.toContain(t("voices.nothingFound"));
  await act(async () => finish(Response.json({ voices: [{ name: "CloudTest", url: "/test" }] })));
  await click(panel().querySelector<HTMLInputElement>('input[type="checkbox"]')!);
  edit(panel().querySelector<HTMLInputElement>('input[type="search"]')!, "absent");
  expect(panel().textContent).toContain(t("voices.nothingFound"));
  await click(tab("library"));
  await click(tab("cloud"));
  expect(panel().textContent).toContain(t("voices.downloadPicked", { n: "1" }));
  expect(document.querySelectorAll('[role="dialog"]')).toHaveLength(1);
  tab("cloud").focus();
  await key("Home");
  await click([...panel().querySelectorAll("button")].find(button => button.textContent === t("voices.pick"))!);
  expect(pick).toHaveBeenCalledWith(voice.name);
});
