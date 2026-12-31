// @vitest-environment happy-dom
import { act, createElement, type ComponentType } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { coveringLayerOpen, useEscapeLayer } from "../src/lib/escape";
import { applyUiScale } from "../src/lib/uiScale";
import { bundles, type Lang } from "../src/locales/additions";
import type { Kind } from "../src/lib/reportPreview";

const apiFetch = vi.hoisted(() => vi.fn());
const translation = vi.hoisted(() => ({ language: "en", localize: false }));
vi.mock("../src/lib/api", () => ({ apiFetch, BASE: "" }));
vi.hoisted(() => {
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    if (url !== "/settings/ui-lang" || init.method !== "PUT") throw new Error(`Unexpected fetch: ${url}`);
    return new Response(null, { status: 204 });
  });
});
vi.mock("react-i18next", async importOriginal => ({
  ...await importOriginal<typeof import("react-i18next")>(),
  useTranslation: () => ({
    i18n: translation,
    t: (key: string, params?: { minutes?: number }) => {
      if (params?.minutes) return key + ":" + params.minutes;
      if (!translation.localize) return key;
      return key.split(".").reduce<Record<string, unknown>>((node, part) => node[part] as Record<string, unknown>, bundles[translation.language as Lang]);
    },
  }),
}));

type DialogModule = { default: ComponentType<{ open: boolean; onClose: () => void }> };
const { default: Dialog } = await vi.importActual<DialogModule>("../src/components/settings/ProblemReportDialog.tsx");

const parentClose = vi.fn();
const onClose = vi.fn();
let root: Root;
let container: HTMLElement;

function Parent({ open }: { open: boolean }) {
  useEscapeLayer(parentClose, true, false);
  return createElement(Dialog, { open, onClose });
}

async function render(open: boolean) {
  await act(async () => { root.render(createElement(Parent, { open })); });
}

beforeEach(async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("__APP_VERSION__", "1.0.0");
  apiFetch.mockReset();
  translation.language = "en";
  translation.localize = false;
  parentClose.mockClear();
  onClose.mockClear();
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  await render(false);
});

afterEach(async () => {
  await act(async () => { root.unmount(); });
  container.remove();
  vi.unstubAllGlobals();
});

function escape() {
  window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", cancelable: true }));
}

function fill(...values: string[]) {
  const fields = container.querySelectorAll("textarea");
  expect(fields.length).toBe(values.length);
  const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
  act(() => {
    values.forEach((value, index) => {
      setter.call(fields[index], value);
      fields[index].dispatchEvent(new Event("input", { bubbles: true }));
    });
  });
}

function submit() {
  container.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
}

function button(key: string) {
  return Array.from(container.querySelectorAll("button")).find(button => button.textContent === key)!;
}

function preview(kind: Kind = "bug", token = "first", log?: string) {
  return Response.json({
    token,
    public: { kind, what: "Normalized <img src=x>\nSecond line", version: "1.2", os: "windows", gpu: { vendor: "amd" }, log },
    technical: { app: "speech", schema: 1, ui_lang: translation.language, gpu: { active: "cpu" }, install: false, machine: true },
  });
}

function requests() {
  return apiFetch.mock.calls.map(([url, init]) => {
    expect(url).toBe("/hub/report-problem");
    expect(init.method).toBe("POST");
    expect(init.headers).toEqual({ "Content-Type": "application/json" });
    return JSON.parse(init.body);
  });
}

function boxes() {
  return container.querySelectorAll<HTMLInputElement>('input[type="checkbox"]');
}

it.each([[375, 812, 150], [1440, 900, 100], [1440, 900, 150]])("contains review focus and restores the launcher at %i×%i@%i", async (width, height, scale) => {
  vi.stubGlobal("innerWidth", width);
  vi.stubGlobal("innerHeight", height);
  const zoom = document.documentElement.style.zoom;
  const launcher = document.createElement("button");
  document.body.appendChild(launcher);
  try {
    applyUiScale(scale);
    launcher.focus();
    await render(true);
    const close = container.querySelector("button")!;
    expect(document.activeElement).toBe(close);
    expect(container.querySelector('[role="radiogroup"]')?.classList.contains("flex-wrap")).toBe(true);
    fill("Playback stops", "", "");
    const log = "x".repeat(4096);
    apiFetch.mockResolvedValueOnce(preview("bug", "review", log));
    boxes()[0].focus();
    expect(Array.from(boxes(), box => box.checked)).toEqual([true, true]);
    expect(document.activeElement).toBe(boxes()[0]);
    button("report.review").focus();
    await act(async () => button("report.review").click());
    expect(document.activeElement).toBe(close);
    const excerpt = Array.from(container.querySelectorAll("pre")).find(node => node.textContent === log);
    expect(Array.from(container.querySelector("form")!.classList)).toEqual(expect.arrayContaining([
      "w-[94%]", "max-h-[94%]", "overflow-y-auto", "overscroll-contain",
    ]));
    expect(excerpt?.closest(".wrap-anywhere")).toBeTruthy();
    expect(excerpt?.classList.contains("whitespace-pre-wrap")).toBe(true);
    close.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", shiftKey: true, bubbles: true, cancelable: true }));
    const confirm = button("report.submit");
    expect(document.activeElement).toBe(confirm);
    expect(confirm.parentElement?.classList.contains("flex-wrap")).toBe(true);
    confirm.dispatchEvent(new MouseEvent("mousedown", { bubbles: true }));
    expect(requests().map(request => request.action)).toEqual(["preview"]);
    confirm.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true }));
    expect(document.activeElement).toBe(close);
    escape();
    expect(onClose).toHaveBeenCalledOnce();
    expect(parentClose).not.toHaveBeenCalled();
    await render(false);
    expect(document.activeElement).toBe(launcher);
    await render(true);
    expect(document.activeElement).toBe(container.querySelector("button"));
    expect(button("report.submit")).toBeUndefined();
    expect(boxes()[0].checked).toBe(true);
    await render(false);
    expect(document.activeElement).toBe(launcher);
  } finally {
    document.documentElement.style.zoom = zoom;
    launcher.remove();
  }
});

it.each(["bug", "idea", "question"] as const)("validates only the main %s field on review and returns focus there", async kind => {
  await render(true);
  act(() => button("report.kind." + kind).click());
  const areas = Array.from(container.querySelectorAll("textarea"));
  const main = areas[0];
  expect(areas.filter(area => area.required)).toEqual([main]);
  expect(container.querySelector(`label[for="${main.id}"]`)?.textContent).toContain("report.requiredNote");
  expect(main.hasAttribute("aria-invalid")).toBe(false);
  const type = (text: string) => fill(text, ...areas.slice(1).map(() => ""));
  type("a");
  expect(container.textContent).not.toContain("report.tooShort");
  for (const text of ["", "   ", "  12345678🙂  "]) {
    type(text);
    button("report.review").focus();
    await act(async () => button("report.review").click());
    expect(apiFetch).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(main);
    expect(main.getAttribute("aria-invalid")).toBe("true");
    const message = document.getElementById(main.getAttribute("aria-describedby")!);
    expect(message?.textContent).toBe("report.tooShort");
    expect(main.parentElement?.nextElementSibling).toBe(message);
  }
  type("  123456789🙂  ");
  expect(main.hasAttribute("aria-invalid")).toBe(false);
  expect(main.hasAttribute("aria-describedby")).toBe(false);
  apiFetch.mockResolvedValueOnce(preview(kind));
  await act(async () => button("report.review").click());
  expect(requests()).toMatchObject([{ action: "preview", what: "123456789🙂" }]);
});

it("does not carry validation errors between drafts or across closing the dialog", async () => {
  await render(true);
  act(() => submit());
  expect(container.textContent).toContain("report.tooShort");
  act(() => button("report.kind.idea").click());
  expect(container.textContent).not.toContain("report.tooShort");
  act(() => submit());
  expect(container.textContent).toContain("report.tooShort");
  await render(false);
  await render(true);
  expect(container.textContent).not.toContain("report.tooShort");
  expect(apiFetch).not.toHaveBeenCalled();
});

it("leaves Escape to the parent only while hidden", async () => {
  expect(coveringLayerOpen()).toBe(false);
  escape();
  expect(parentClose).toHaveBeenCalledTimes(1);
  expect(onClose).not.toHaveBeenCalled();
  await render(true);
  expect(coveringLayerOpen()).toBe(true);
  escape();
  expect(onClose).toHaveBeenCalledTimes(1);
  expect(parentClose).toHaveBeenCalledTimes(1);
  await render(false);
  expect(coveringLayerOpen()).toBe(false);
  escape();
  expect(parentClose).toHaveBeenCalledTimes(2);
  expect(onClose).toHaveBeenCalledTimes(1);
});

it("keeps a refused draft through cancellation and starts fresh after success", async () => {
  apiFetch.mockResolvedValueOnce(preview("idea"))
    .mockResolvedValueOnce(Response.json({ error: "report_refused" }, { status: 400 }))
    .mockResolvedValueOnce(preview("idea", "second", "stage=tts"))
    .mockResolvedValueOnce(Response.json({ number: 42, url: "https://github.com/timoncool/speech-studio/issues/42" }))
    .mockResolvedValueOnce(preview("bug", "third"))
    .mockResolvedValueOnce(Response.json({ number: 43, url: "https://github.com/timoncool/speech-studio/issues/43" }));
  await render(true);
  act(() => container.querySelectorAll<HTMLButtonElement>('[role="radio"]')[1].click());
  const draft = ["  Add a shortcut  ", "Press F2", "Rename"];
  fill(...draft);
  act(() => boxes()[0].click());
  await act(async () => submit());
  await act(async () => button("report.submit").click());
  expect(container.querySelector('[role="alert"]')?.textContent).toBe("report.error.refused");
  const cancel = Array.from(container.querySelectorAll("button")).find(button => button.textContent === "common.cancel");
  act(() => cancel!.click());
  expect(onClose).toHaveBeenCalledTimes(1);
  await render(false);
  await render(true);
  expect(container.querySelector('[aria-checked="true"]')?.textContent).toBe("report.kind.idea");
  expect(Array.from(container.querySelectorAll("textarea"), field => field.value)).toEqual(draft);
  expect(boxes()[0].checked).toBe(false);
  act(() => boxes()[0].click());
  await act(async () => submit());
  await act(async () => button("report.submit").click());
  const link = container.querySelector("a")!;
  expect(link.textContent).toBe("#42");
  expect(link.href).toBe("https://github.com/timoncool/speech-studio/issues/42");
  link.addEventListener("click", event => event.preventDefault());
  act(() => {
    link.click();
    container.querySelector("h2")!.click();
  });
  expect(onClose).toHaveBeenCalledTimes(1);
  act(() => container.querySelector<HTMLButtonElement>('button[aria-label="a11y.close"]')!.click());
  expect(onClose).toHaveBeenCalledTimes(2);
  await render(false);
  await render(true);
  expect(container.querySelector('[aria-checked="true"]')?.textContent).toBe("report.kind.bug");
  expect(Array.from(container.querySelectorAll("textarea"), field => field.value)).toEqual(["", "", ""]);
  expect(boxes()[0].checked).toBe(true);
  expect(container.querySelector('[role="alert"], a[href="https://github.com/timoncool/speech-studio/issues/42"]')).toBeNull();
  fill("Playback stops", "", "");
  await act(async () => submit());
  await act(async () => button("report.submit").click());
  expect(container.querySelector("a")?.textContent).toBe("#43");
  expect(container.querySelector("a")?.href).toBe("https://github.com/timoncool/speech-studio/issues/43");
  const first = { kind: "idea", what: "Add a shortcut", steps: "Press F2", expected: "Rename" };
  expect(requests()).toEqual([
    { action: "preview", ...first, includeLog: false }, { action: "confirm", token: "first" },
    { action: "preview", ...first, includeLog: true }, { action: "confirm", token: "second" },
    { action: "preview", kind: "bug", what: "Playback stops", includeLog: true }, { action: "confirm", token: "third" },
  ]);
});

it.each(["done", "background", "Escape"])("blocks actions while pending, then closes once via %s", async action => {
  let resolve!: (response: Response) => void;
  apiFetch.mockReturnValueOnce(new Promise<Response>(finish => { resolve = finish; }));
  await render(true);
  fill("Playback stops", "", "");
  act(() => {
    submit();
    submit();
  });
  const background = container.firstElementChild as HTMLElement;
  expect(document.activeElement).toBe(background);
  act(() => {
    submit();
    container.querySelectorAll("button").forEach(button => button.click());
    background.click();
    escape();
  });
  expect(apiFetch).toHaveBeenCalledTimes(1);
  expect(onClose).not.toHaveBeenCalled();
  expect(parentClose).not.toHaveBeenCalled();
  await act(async () => { resolve(preview()); });
  act(() => submit());
  expect(apiFetch).toHaveBeenCalledTimes(1);
  expect(container.textContent).toContain("Normalized <img src=x>\nSecond line");
  expect(container.querySelector("img")).toBeNull();
  expect(container.textContent).toContain("active: cpu");
  expect(container.textContent).toContain("report.machineId: report.included");
  expect(container.textContent).toContain("report.installId: report.excluded");
  apiFetch.mockReturnValueOnce(new Promise<Response>(finish => { resolve = finish; }));
  act(() => {
    button("report.submit").click();
    button("report.submit").click();
  });
  act(() => {
    submit();
    container.querySelectorAll("button").forEach(button => button.click());
    background.click();
    escape();
  });
  expect(apiFetch).toHaveBeenCalledTimes(2);
  expect(onClose).not.toHaveBeenCalled();
  expect(parentClose).not.toHaveBeenCalled();
  await act(async () => { resolve(Response.json({ number: 42, url: "https://github.com/timoncool/speech-studio/issues/42" })); });
  expect(container.querySelector("a")?.textContent).toBe("#42");
  expect(document.activeElement).toBe(container.querySelector('button[aria-label="a11y.close"]'));
  act(() => {
    if (action === "Escape") escape();
    else if (action === "background") background.click();
    else container.querySelector<HTMLButtonElement>("button:not([aria-label])")!.click();
  });
  expect(onClose).toHaveBeenCalledTimes(1);
  expect(parentClose).not.toHaveBeenCalled();
});

it("retains both opt-outs across edits, navigation and reopening an unfinished draft", async () => {
  await render(true);
  fill("Playback stops", "Press play", "Sound");
  act(() => boxes().forEach(box => box.click()));
  const move = (name: string, key: string) => act(() => {
    button("report.kind." + name).dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true }));
  });
  move("bug", "ArrowRight");
  expect(document.activeElement).toBe(button("report.kind.idea"));
  expect(Array.from(container.querySelectorAll("textarea"), t => t.value)).toEqual(["", "", ""]);
  fill("Add a shortcut", "Press F2", "Rename");
  move("idea", "ArrowLeft");
  expect(document.activeElement).toBe(button("report.kind.bug"));
  expect(Array.from(container.querySelectorAll("textarea"), t => t.value)).toEqual(["Playback stops", "Press play", "Sound"]);
  expect(Array.from(boxes()).every(box => !box.checked)).toBe(true);
  await render(false);
  await render(true);
  expect(Array.from(boxes(), box => box.checked)).toEqual([false, false]);
  apiFetch.mockResolvedValueOnce(preview());
  await act(async () => button("report.review").click());
  expect(requests()[0].includeLog).toBe(false);
  expect(container.querySelector('a')).toBeNull();
  act(() => button("report.editDraft").click());
  expect(Array.from(boxes(), box => box.checked)).toEqual([false, false]);
  expect(requests()).toHaveLength(1);
});

it.each([
  { number: 42, url: "https://example.invalid/42" },
  { number: 42, url: "https://github.com/timoncool/art-studio/issues/42" },
  { number: 42, url: "https://github.com/timoncool/speech-studio/issues/41" },
  { number: 0, url: "https://github.com/timoncool/speech-studio/issues/0" },
])("never presents a false success for $url", async receipt => {
  apiFetch.mockResolvedValueOnce(preview()).mockResolvedValueOnce(Response.json(receipt));
  await render(true);
  fill("Playback stops", "Press play", "Sound");
  await act(async () => button("report.review").click());
  await act(async () => button("report.submit").click());
  expect(container.querySelector('[role="alert"]')?.textContent).toBe("report.error.hubUnreachable");
  expect(container.querySelector("textarea")?.value).toBe("Playback stops");
  const fallback = new URL(container.querySelector("a")!.href);
  expect(fallback.origin + fallback.pathname).toBe("https://github.com/timoncool/speech-studio/issues/new");
  expect(fallback.searchParams.get("template")).toBe("1-bug.yml");
  expect(fallback.searchParams.get("what")).toBe("Playback stops");
  expect(fallback.searchParams.has("log")).toBe(false);
});

it("reviews the selected excerpt, allows removal, and resets irrelevant fields on kind changes", async () => {
  apiFetch.mockResolvedValueOnce(preview("bug", "with-log", "stage=tts"))
    .mockResolvedValueOnce(preview("bug", "without-log"))
    .mockResolvedValueOnce(preview("question", "new-kind"));
  await render(true);
  fill("Playback stops", "Press play", "Sound");
  expect(boxes()[0].checked).toBe(true);
  await act(async () => button("report.review").click());
  expect(container.textContent).toContain("stage=tts");
  act(() => button("report.editDraft").click());
  act(() => boxes()[0].click());
  await act(async () => button("report.review").click());
  expect(container.textContent).not.toContain("stage=tts");
  act(() => button("report.editDraft").click());
  expect(boxes()[0].checked).toBe(false);
  act(() => button("report.kind.question").click());
  expect(boxes()[0].checked).toBe(false);
  fill("How can I play audio");
  await act(async () => button("report.review").click());
  expect(requests().map(r => r.includeLog)).toEqual([true, false, false]);
  expect(requests()[2]).toEqual({ action: "preview", kind: "question", what: "How can I play audio", includeLog: false });
});

it.each(["close", "language"])("ignores late previews after %s", async change => {
  let finish!: (r: Response) => void;
  apiFetch.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await render(true);
  fill("Playback stops", "", "");
  act(() => submit());
  if (change === "close") await render(false);
  else translation.language = "fr";
  await render(true);
  await act(async () => finish(preview()));
  expect(button("report.submit")).toBeUndefined();
  expect(button("report.review").disabled).toBe(false);
  expect(apiFetch).toHaveBeenCalledTimes(1);
});

it("invalidates an already displayed review when the language changes", async () => {
  apiFetch.mockResolvedValueOnce(preview());
  await render(true);
  fill("Playback stops", "", "");
  await act(async () => submit());
  expect(button("report.submit")).toBeDefined();
  translation.language = "fr";
  await render(true);
  expect(button("report.submit")).toBeUndefined();
  expect(requests()).toHaveLength(1);
});

it.each([
  [400, "report_refused", "report.error.refused"],
  [409, "report_stale", "report.stale"],
  [429, "report_rate_limited", "report.error.rateLimited:3"],
  [502, "hub_unreachable", "report.error.hubUnreachable"],
  [503, "hub_busy", "report.error.hubBusy"],
  [0, "", "report.error.hubUnreachable"],
] as const)("preserves a correctable draft but no token on %s", async (status, error, message) => {
  apiFetch.mockResolvedValueOnce(preview("idea"));
  if (status) apiFetch.mockResolvedValueOnce(Response.json({ error, detail: "private proxy", retry_after_s: 125 }, { status }));
  else apiFetch.mockRejectedValueOnce(new Error("private proxy"));
  await render(true);
  act(() => button("report.kind.idea").click());
  fill("Playback stops", "Press play", "Sound");
  await act(async () => button("report.review").click());
  await act(async () => button("report.submit").click());
  const alert = container.querySelector('[role="alert"]')!;
  expect(alert.textContent).toBe(message);
  expect(alert.compareDocumentPosition(container.querySelector("textarea")!) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  expect(container.textContent).not.toContain("private");
  expect(requests()).toHaveLength(2);
  await render(false);
  await render(true);
  expect(button("report.submit")).toBeUndefined();
  expect(container.querySelector('[aria-checked="true"]')?.textContent).toBe("report.kind.idea");
  expect(Array.from(container.querySelectorAll("textarea"), field => field.value)).toEqual(["Playback stops", "Press play", "Sound"]);
  fill("Play audio stops", "", "");
  apiFetch.mockResolvedValueOnce(preview("idea", "updated"));
  await act(async () => button("report.review").click());
  expect(requests()[2]).toEqual({ action: "preview", kind: "idea", what: "Play audio stops", includeLog: true });
});

it("offers an explicit safe template with no Hub and leaves the draft intact", async () => {
  apiFetch.mockResolvedValueOnce(Response.json({ error: "hub_not_configured" }, { status: 503 }));
  await render(true);
  fill("Playback stops", "Press play", "Sound");
  expect(Array.from(boxes(), box => box.checked)).toEqual([true, true]);
  await act(async () => button("report.review").click());
  const link = () => new URL(container.querySelector("a")!.href);
  expect(link().searchParams.get("steps")).toBe("Press play");

  expect(link().searchParams.get("what")).toBe("Playback stops");
  expect(link().searchParams.has("log")).toBe(false);
  fill("Playback stops", "me@example.com", "Sound");
  expect(boxes()[1].checked).toBe(true);

  expect(link().search).toBe("?template=1-bug.yml");
  expect(container.querySelector('[role="status"]')?.textContent).toBe("report.cleanTemplate");
  expect(container.querySelectorAll("textarea")[1].value).toBe("me@example.com");
  act(() => boxes()[1].click());
  fill("Playback stops", "Press play", "Sound");
  expect(boxes()[1].checked).toBe(false);
  expect(link().search).toBe("?template=1-bug.yml");
  act(() => boxes()[1].click());
  expect(link().searchParams.get("steps")).toBe("Press play");
  expect(container.querySelector('[role="status"]')).toBeNull();
  expect(requests()).toHaveLength(1);
});

for (const lang of ["en", "ru", "zh", "es", "pt", "fr"] as const) {
  it.each(["bug", "idea", "question"] as const)("shows a localized %s review in " + lang, async kind => {
    translation.language = lang;
    translation.localize = true;
    const labels = bundles[lang].report as Record<string, string>;
    apiFetch.mockResolvedValueOnce(preview(kind));
    await render(true);
    act(() => container.querySelectorAll<HTMLButtonElement>('[role="radio"]')[["bug", "idea", "question"].indexOf(kind)].click());
    if (kind === "question") fill("How can I play audio");
    else fill("Playback stops", "", "");
    await act(async () => button(labels.review).click());
    expect(container.textContent).toContain(labels.publicContent);
    expect(container.textContent).toContain(labels.hubOnly);
    expect(button(labels.submit)).toBeDefined();
    expect(requests().map(r => r.action)).toEqual(["preview"]);
    expect(requests()[0].kind).toBe(kind);
  });
}
