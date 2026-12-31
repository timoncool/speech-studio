import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import { resetProjectRevisions } from "../src/lib/api";
import { createDictionarySearch, dictionaryPage, dictionaryReviewCounts } from "../src/lib/dictionaryPages";
import { newEntry, type SpeechProject } from "../src/lib/speech";
import DictionaryDialog from "../src/components/speech/DictionaryDialog";

vi.mock("react-i18next", () => ({ useTranslation: () => ({
  t: (key: string, args?: { n: string }) => args?.n ? key + ":" + args.n : key,
  i18n: { language: "en" },
}) }));
vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key }, DUB_LANGS: [] }));
vi.mock("../src/lib/voices", () => ({ errorText: String }));
vi.mock("../src/components/speech/VoicePicker", () => ({ default: () => null }));
vi.mock("../src/components/Hint", () => ({ default: () => null, Tip: ({ children }: { children: unknown }) => children }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const host = document.createElement("div");
const rows = () => Array.from(host.querySelectorAll("ol li"));
const field = (name: string, scope: ParentNode = host) =>
  scope.querySelector<HTMLInputElement>(`[aria-label="dict.${name}"]`)!;
const click = (name: string, scope: ParentNode = host) => act(async () => {
  const button = Array.from(scope.querySelectorAll("button")).findLast(b =>
    b.textContent?.startsWith(name) || b.getAttribute("aria-label") === name);
  if (!button) throw Error(name);
  button.click();
});
const change = (name: string, value: string) => act(async () => {
  const input = field(name);
  Object.getOwnPropertyDescriptor(Object.getPrototypeOf(input), "value")!.set!.call(input, value);
  input.dispatchEvent(new Event(input.tagName === "SELECT" ? "change" : "input", { bubbles: true }));
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

it("bounds a 295097-rule dictionary without dropping the partial last page", () => {
  const rule = newEntry();
  const entries = Array.from({ length: 295097 }, (_, i) => ({ ...rule, id: String(i) }));
  const first = dictionaryPage(entries, 0);
  expect(first.page).toBe(1);
  expect(first.rows).toHaveLength(50);
  const last = dictionaryPage(entries, 6000);
  expect(last.page).toBe(5902);
  expect(last.rows).toHaveLength(47);
  expect(last.rows[0].id).toBe("295050");
  expect(last.rows.at(-1)).toBe(entries[295096]);
  expect(entries).toHaveLength(295097);
  expect(dictionaryPage([], 10).page).toBe(1);
});

it("moves across pages, filters the whole draft, clamps after removal and saves hidden rules after a conflict", async () => {
  resetProjectRevisions();
  vi.useFakeTimers();
  const entries = Array.from({ length: 51 }, (_, i) => newEntry(String(i), i === 50 ? "Tail" : ""));
  entries[50].review = "approved";
  entries[49].review = "fix";
  const imported = newEntry("import");
  const writes: unknown[] = [];
  vi.stubGlobal("fetch", async (url: string, init: RequestInit = {}) => {
    const path = new URL(url, location.href).pathname;
    if (path.endsWith("dictionary-counts")) return Response.json({ counts: {} });
    if (path === "/dictionary/import") return Response.json({ entries: [imported] });
    if (path === "/dictionary") return Response.json({ entries: [] }, { headers: { "x-dictionary-rev": "1".repeat(64) } });
    if (init.method === "PUT") {
      writes.push(JSON.parse(String(init.body)).entries);
      if (writes.length === 1) return Response.json({ error: "project_changed" }, { status: 409 });
    }
    return Response.json({ entries: writes[1] ?? entries }, { headers: { "x-project-rev": String(writes.length + 1) } });
  });
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => {
      root.render(createElement(DictionaryDialog, { pid: "A", project: { chapters: [] } as unknown as SpeechProject, onClose: vi.fn(), onSaved: vi.fn() }));
    });
    expect(rows()).toHaveLength(50);
    expect(host.textContent).toContain("dict.reviewShow_approved:1");
    await click("dict.nextPage");
    expect(field("find").value).toBe("50");
    await change("say", "Tail edited");
    await click("dict.up");
    await click("dict.firstPage");
    expect(field("find", rows()[49]).value).toBe("50");
    await click("dict.down", rows()[49]);
    await click("dict.lastPage");
    await change("search", "TAIL");
    expect(rows()).toHaveLength(1);
    expect(field("say").value).toBe("Tail edited");
    await change("reviewShow", "fix");
    expect(rows()).toHaveLength(0);
    await change("search", "");
    expect(field("find").value).toBe("49");
    await change("reviewShow", "none");
    expect(rows()).toHaveLength(49);
    await change("reviewShow", "approved");
    expect(field("find").value).toBe("50");
    await change("reviewShow", "all");
    await click("dict.nextPage");
    await click("dict.remove");
    expect(rows()).toHaveLength(50);
    await act(async () => {
      const input = host.querySelector("input[type=file]")!;
      Object.defineProperty(input, "files", { value: [new File(["a"], "a.dic")] });
      input.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await click("dict.lastPage");
    expect(field("find").value).toBe("import");
    await change("say", "edited import");
    await click("dict.add");
    expect(field("find").value).toBe("");
    await change("find", "added");
    await act(async () => { await vi.advanceTimersByTimeAsync(600); });
    await click("speech.conflictLocal");
    await click("speech.conflictLocal");
    const expected = [expect.objectContaining({ find: "added" }), ...entries.slice(0, 50), { ...imported, say: "edited import" }];
    expect(writes).toEqual([expected, expected]);
  } finally {
    await act(async () => { root.unmount(); });
    host.remove();
  }
});


it("preserves both-field, case and status semantics across query and immutable entry changes", () => {
  const source = [newEntry("ALPHA", "First"), newEntry("Other", "aLpHa"), newEntry("Alpha", "last"), newEntry("z", "x")];
  source[0].review = "approved"; source[1].review = "fix";
  const search = createDictionarySearch();
  for (const query of ["A", "al", "ALP", "alpha", "", " x ", "other", "AL"]) {
    for (const status of ["all", "none", "approved", "fix"] as const) {
      const q = query.trim().toLowerCase();
      expect(search(source, query, status)).toEqual(source.filter(e =>
        (!q || e.find.toLowerCase().includes(q) || e.say.toLowerCase().includes(q)) &&
        (status === "all" || (e.review || "none") === status)));
    }
  }
  search(source, "alpha", "all");
  const edited = source.map((e, i) => i === 3 ? { ...e, say: "ALPHA added", review: "approved" as const } : e);
  expect(search(edited, "alpha", "all")).toEqual(edited);
  expect(dictionaryReviewCounts(edited)).toEqual({ all: 4, none: 1, approved: 2, fix: 1 });
});
