import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import VoiceCatalog from "../src/components/voices/VoiceCatalog";
import { api, type VoiceCatalogSnapshot } from "../src/lib/api";
import strings from "../src/locales/additions/r34cloudset.json";
import { mount, unmountAll } from "./support/mounted";

vi.mock("../src/lib/i18n", () => ({ default: {}, DUB_LANGS: [] }));
vi.mock("../src/store", () => ({ useStore: () => vi.fn() }));
vi.mock(import("../src/lib/api"), async (importOriginal) => {
  const actual = await importOriginal();
  return {
    ...actual,
    api: { ...actual.api, voicesCatalog: vi.fn(), voicesGet: vi.fn() },
  };
});
const t = (key: string, args?: { n?: string; error?: string }) => {
  if (key.startsWith("r34cloudset.")) {
    const field = key.split(".")[1] as keyof typeof strings.en.r34cloudset;
    return strings.en.r34cloudset[field].replace("{{n}}", String(args?.n));
  }
  if (args?.error) return key + ":" + args.error;
  return args?.n === undefined ? key : key + ":" + args.n;
};
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t, i18n: { language: "en" } }) }));

const voices = ["A", "B", "C"].map(name => ({
  name, displayName: name, url: "", gender: name === "B" ? "male" : "female",
}));
const get = vi.mocked(api.voicesGet);
const list = vi.mocked(api.voicesCatalog);
const onGot = vi.fn();
const have = new Set<string>();
const catalog = (active = true) => <VoiceCatalog active={active} have={have} onGot={onGot} />;
const boxes = () => document.querySelectorAll<HTMLInputElement>('input[type="checkbox"]');
const status = () => document.querySelector('[role="status"]')?.textContent;
const findButton = (name: string) => Array.from(document.querySelectorAll("button"))
  .find(button => (button.getAttribute("aria-label") ?? button.textContent) === name);
const button = (name: string) => {
  const result = findButton(name);
  if (!result) throw new Error("Missing button: " + name);
  return result;
};
const click = async (element: HTMLElement) => { await act(async () => element.click()); };

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  list.mockResolvedValue({ voices });
  get.mockResolvedValue({ ok: true });
});

afterEach(async () => {
  await unmountAll();
  vi.resetAllMocks();
  vi.unstubAllGlobals();
});

it.each([
  { action: "voices.downloadPicked:2", expected: ["A", "B"], remaining: 1 },
  { action: "Download by filter (2)", expected: ["A", "C"], remaining: 0 },
])("downloads the named set for $action after hiding B", async ({ action, expected, remaining }) => {
  const { container, rerender } = await mount(catalog());
  await click(boxes()[0]);
  await click(boxes()[1]);
  await click(button("voices.gender_female"));
  expect(container.textContent).toContain("voices.pickedN:2");
  expect(status()).toBe("Included in selection but hidden by filters: 1");
  const description = button("voices.downloadPicked:2").getAttribute("aria-describedby");
  expect(document.getElementById(description!)).toBe(container.querySelector('[role="status"]'));
  await rerender(catalog(false));
  await rerender(catalog());
  expect(get).not.toHaveBeenCalled();
  await click(button(action));
  expect(get.mock.calls.map(([name]) => name)).toEqual(expected);
  expect(onGot).toHaveBeenCalledOnce();
  expect(status()).toBeUndefined();
  expect(button("voices.downloadPicked:0").disabled).toBe(true);
  expect(button(`Download by filter (${remaining})`).disabled).toBe(remaining === 0);
});

it("keeps picks at zero matches and clears them independently without losing focus", async () => {
  const { container } = await mount(catalog());
  await click(boxes()[1]);
  await click(button("voices.age_child"));
  expect(container.textContent).toContain("voices.nothingFound");
  expect(container.textContent).not.toContain("uxvoices.empty");
  expect(status()).toBe("Included in selection but hidden by filters: 1");
  expect(button("voices.downloadPicked:1").disabled).toBe(false);
  expect(button("Download by filter (0)").disabled).toBe(true);
  await click(button("Download by filter (0)"));
  await click(button("voices.resetFilters"));
  expect(boxes()[1].checked).toBe(true);
  expect(status()).toBeUndefined();
  await click(button("voices.gender_female"));
  const clear = button("Clear selection");
  clear.focus();
  await click(clear);
  expect(document.activeElement).toBe(clear);
  expect(clear.getAttribute("aria-disabled")).toBe("true");
  expect(status()).toBeUndefined();
  expect(button("voices.gender_female").getAttribute("aria-pressed")).toBe("true");
  expect(button("voices.downloadPicked:0").disabled).toBe(true);
  await click(button("voices.resetFilters"));
  expect(boxes()[1].checked).toBe(false);
  expect(get).not.toHaveBeenCalled();
});

it("counts eligible matches beyond the render limit, not just the displayed rows", async () => {
  const entries = Array.from({ length: 402 }, (_, i) => ({ name: String(i), url: "" }));
  list.mockResolvedValue({ voices: entries });
  await mount(<VoiceCatalog active have={new Set(["0"])} onGot={onGot} />);
  expect(document.querySelectorAll("label")).toHaveLength(400);
  expect(button("Download by filter (401)").disabled).toBe(false);
  expect(get).not.toHaveBeenCalled();
});

it("locks selection and both actions while a download is pending", async () => {
  let finish!: (value: { ok: boolean }) => void;
  get.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await mount(catalog());
  await click(boxes()[0]);
  await click(button("voices.downloadPicked:1"));
  expect(boxes()[1].disabled).toBe(true);
  expect(findButton("Clear selection")).toBeUndefined();
  expect(findButton("voices.downloadPicked:1")).toBeUndefined();
  expect(findButton("Download by filter (3)")).toBeUndefined();
  expect(button("voices.stop").disabled).toBe(false);
  await act(async () => finish({ ok: true }));
  expect(get).toHaveBeenCalledOnce();
  expect(boxes()[0].disabled).toBe(false);
});

it.each(["empty", "error"])("distinguishes loading from %s without starting a download", async state => {
  let finish!: (value: VoiceCatalogSnapshot) => void;
  let fail!: (error: Error) => void;
  list.mockReturnValueOnce(new Promise((resolve, reject) => { finish = resolve; fail = reject; }));
  const { container } = await mount(catalog());
  expect(status()).toBe("uxvoices.loading");
  expect(container.querySelector('[role="alert"]')).toBeNull();
  expect(button("Download by filter (0)").disabled).toBe(true);
  await act(async () => {
    if (state === "empty") finish({ voices: [] });
    else fail(new Error("offline"));
  });
  expect(status()).toBe(state === "empty" ? "uxvoices.empty" : undefined);
  expect(container.querySelector('[role="alert"]')?.textContent)
    .toBe(state === "error" ? "voice.catalogFailed:offline" : undefined);
  expect(button("Download by filter (0)").disabled).toBe(true);
  expect(button("voices.downloadPicked:0").disabled).toBe(true);
  expect(get).not.toHaveBeenCalled();
});
