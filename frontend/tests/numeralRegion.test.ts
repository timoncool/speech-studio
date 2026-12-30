import { afterEach, expect, it, vi } from "vitest";
import type { EditorModel } from "../src/components/speech/ProjectEditor";

vi.mock("../src/lib/voices", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/voices")>(), useVoices: () => ({ listing: null }),
}));
vi.mock("../src/lib/engines", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/engines")>(), useEngines: () => null,
}));

const originalUrl = location.href;
const stored = localStorage.getItem("lang");
afterEach(() => {
  history.replaceState(null, "", originalUrl);
  if (stored === null) localStorage.removeItem("lang");
  else localStorage.setItem("lang", stored);
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function openWindow(language: string, search = "") {
  vi.resetModules();
  history.replaceState(null, "", "/" + search);
  vi.spyOn(navigator, "language", "get").mockReturnValue(language);
  vi.stubGlobal("fetch", vi.fn(async () => Response.json({})));
  return import("../src/lib/i18n");
}

it.each([
  ["en-GB", "en", "en-GB"],
  ["en-US", "en", "en-US"],
  ["zh-Hant-TW", "zh", "zh-Hant-TW"],
  ["de-DE", "en", "en"],
  ["en-GB-!", "en", "en"],
])("keeps the window region separate from UI keys on reopening %s", async (tag, base, locale) => {
  localStorage.removeItem("lang");
  for (let session = 0; session < 2; session++) {
    const { default: i18n, numeralLocale } = await openWindow(tag);
    expect(i18n.language).toBe(base);
    expect(document.documentElement.lang).toBe(base);
    expect(numeralLocale(i18n.language)).toBe(locale);
    expect(fetch).toHaveBeenCalledWith("/settings/ui-lang", expect.objectContaining({
      body: JSON.stringify({ lang: base }),
    }));
  }
});

it("honours explicit choices without borrowing the browser region", async () => {
  localStorage.setItem("lang", "ru");
  const linked = await openWindow("en-GB", "?lang=en");
  expect(linked.numeralLocale(linked.default.language)).toBe("en");
  const saved = await openWindow("en-GB");
  expect(saved.numeralLocale(saved.default.language)).toBe("ru");
  localStorage.removeItem("lang");
  const active = await openWindow("en-GB");
  active.setLang("en");
  expect(active.numeralLocale(active.default.language)).toBe("en");
  await active.default.changeLanguage("en-US");
  expect(active.numeralLocale(active.default.language)).toBe("en-US");
  active.setLang("fr");
  expect(active.numeralLocale(active.default.language)).toBe("fr");
  const reopened = await openWindow("en-GB");
  expect(reopened.numeralLocale(reopened.default.language)).toBe("fr");
});

it("posts the detected region and the independent block language on both editor actions", async () => {
  localStorage.removeItem("lang");
  await openWindow("en-GB");
  vi.stubGlobal("__APP_VERSION__", "0.0.0");
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const { act, createElement } = await import("react");
  const { createRoot } = await import("react-dom/client");
  const { settings } = await import("./support/factories");
  const { emptyBlock } = await import("../src/lib/blockEdits");
  const { speechApi } = await import("../src/lib/speech");
  const view = await import("../src/components/speech/EditorView");
  const { default: ProjectEditor } = await import("../src/components/speech/ProjectEditor");
  const date = "03/04/2026";
  const words = "the third of April twenty twenty-six";
  vi.spyOn(speechApi, "get").mockResolvedValue({
    kind: "speech", version: 1, name: "Book", created: 1, dictionary: [], cast: {},
    settings: settings({ lang: "ru", engine: "higgs" }),
    chapters: [{ id: "c", title: "", blocks: [{ ...emptyBlock("a", "A", date), lang: "en" }] }],
  });
  vi.spyOn(speechApi, "put").mockImplementation(async (_, project) => project);
  vi.spyOn(speechApi, "queue").mockResolvedValue({ queue: [] });
  const requests: unknown[] = [];
  vi.mocked(fetch).mockImplementation(async (url, init) => {
    if (!String(url).endsWith("/text/spell-numerals")) return Response.json({}, { status: 503 });
    requests.push(JSON.parse(String(init?.body)));
    return Response.json({ blocks: [words] });
  });
  let model!: EditorModel;
  const render = view.renderEditor;
  vi.spyOn(view, "renderEditor").mockImplementation(value => { model = value; return render(value); });
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  try {
    await act(async () => { root.render(createElement(ProjectEditor, { pid: "A", onBack: vi.fn() })); });
    await act(async () => { model.setSelected(["a"]); });
    for (const text of [date, words]) {
      const button = Array.from(host.querySelectorAll("button")).find(item => item.textContent === "Spell out numbers");
      await act(async () => { button!.click(); });
      expect(requests.shift()).toEqual({ locale: "en-GB", blocks: [{ text, lang: "en", engine: "higgs" }] });
      expect(model.blocks[0].text).toBe(words);
    }
    await act(async () => { model.undo(); });
    expect(model.blocks[0].text).toBe(date);
  } finally {
    await act(async () => { root.unmount(); });
    host.remove();
  }
});
