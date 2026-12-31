// @vitest-environment happy-dom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import DictionaryDialog from "../src/components/speech/DictionaryDialog";
import { resetProjectRevisions } from "../src/lib/api";
import { newEntry, type DictEntry, type SpeechProject } from "../src/lib/speech";
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }) }));
vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key }, DUB_LANGS: [] }));
vi.mock("../src/lib/voices", () => ({ errorText: String }));
vi.mock("../src/components/speech/VoicePicker", () => ({ default: () => null }));
vi.mock("../src/components/Hint", () => ({ default: () => null, Tip: ({ children }: { children: unknown }) => children }));
it("keeps 50003 global rules pageable, searchable, editable and durable without rendering the whole list", async () => {
  vi.useFakeTimers(); vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true); resetProjectRevisions();
  const base = newEntry("", "");
  const original: DictEntry[] = Array.from({ length: 50003 }, (_, i) => ({ ...base, id: `rule-${i}`,
    find: `Word ${i}`, say: i === 50002 ? "Needle Replacement" : `Say ${i}`, review: i === 50002 ? "approved" : "" }));
  let stored = original; let writes = 0;
  vi.stubGlobal("fetch", async (url: string, init: RequestInit = {}) => {
    const path = new URL(url, location.href).pathname;
    if (path.endsWith("dictionary-counts")) return Response.json({ counts: {} });
    if (path === "/dictionary") {
      if (init.method === "PUT") { stored = JSON.parse(String(init.body)).entries; writes++; }
      return Response.json({ entries: stored }, { headers: { "x-dictionary-rev": (writes ? "b" : "a").repeat(64) } });
    }
    return Response.json({ entries: [] }, { headers: { "x-project-rev": "1" } });
  });
  const host = document.body.appendChild(document.createElement("div")); const root = createRoot(host);
  const project = { chapters: [] } as unknown as SpeechProject;
  const render = () => act(async () => { root.render(<DictionaryDialog pid="A" project={project} onSaved={vi.fn()} onClose={vi.fn()} />); });
  const click = (name: string) => act(async () => { const b = Array.from(host.querySelectorAll<HTMLButtonElement>("button"))
    .find(e => e.textContent?.startsWith(name) || e.getAttribute("aria-label") === name); if (!b) throw Error(name); b.click(); });
  const change = (name: string, value: string) => act(async () => { const el = host.querySelector<HTMLInputElement | HTMLSelectElement>(`[aria-label="dict.${name}"]`)!;
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el), "value")!.set!.call(el, value);
    el.dispatchEvent(new Event(el.tagName === "SELECT" ? "change" : "input", { bubbles: true })); });
  const rows = () => host.querySelectorAll("ol li");
  const value = (name: string) => host.querySelector<HTMLInputElement>(`[aria-label="dict.${name}"]`)!.value;
  try {
    await render(); await click("dict.global"); expect(rows()).toHaveLength(50);
    await change("search", "wOrD 50002"); expect(rows()).toHaveLength(1); expect(value("say")).toBe("Needle Replacement");
    await change("search", "REPLACEMENT"); expect(rows()).toHaveLength(1); expect(value("find")).toBe("Word 50002");
    await change("reviewShow", "fix"); expect(rows()).toHaveLength(0);
    await change("reviewShow", "approved"); expect(rows()).toHaveLength(1);
    await change("reviewShow", "all"); await change("search", "");
    await click("dict.lastPage"); expect(rows()).toHaveLength(3); expect(value("find")).toBe("Word 50000");
    const last = rows()[2].querySelector<HTMLInputElement>('[aria-label="dict.say"]')!;
    await act(async () => { Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(last, "Edited final rule"); last.dispatchEvent(new Event("input", { bubbles: true })); });
    await act(async () => { await vi.advanceTimersByTimeAsync(600); });
    expect(writes).toBe(1); expect(stored).toHaveLength(50003); expect(stored.slice(0, -1)).toEqual(original.slice(0, -1));
    expect(stored.at(-1)).toEqual({ ...original.at(-1), say: "Edited final rule" });
    await act(async () => { root.render(null); }); await render(); await click("dict.global"); await click("dict.lastPage");
    expect(rows()).toHaveLength(3); expect(rows()[2].querySelector<HTMLInputElement>('[aria-label="dict.say"]')!.value).toBe("Edited final rule");
  } finally { await act(async () => root.unmount()); host.remove(); vi.unstubAllGlobals(); vi.useRealTimers(); }
});

// Optional diagnostic, not a timing assertion: DICT_BENCH=1 node_modules/.bin/vitest.cmd run dictionaryLarge.test.tsx --reporter=verbose --silent=false
it.skipIf(process.env.DICT_BENCH !== "1")("reports a repeatable 100k-rule filter workload", async () => {
  const { createDictionarySearch, dictionaryReviewCounts } = await import("../src/lib/dictionaryPages");
  const base = newEntry();
  const rows: DictEntry[] = Array.from({ length: 100000 }, (_, i) => ({ ...base, id: String(i),
    find: `Word Number ${i} TEST Кириллица ${"x".repeat(24)}`,
    say: `Pronunciation ${i} PHRASE ${"y".repeat(24)}`, review: i % 3 ? "" : "approved" }));
  const queries = ["w", "wo", "word", "word number", "word number 9", "word number 99", "pron", "pronunciation 9", "phrase"];
  const old = (query: string) => {
    const q = query.trim().toLowerCase();
    const matches = rows.filter(e => e.find.toLowerCase().includes(q) || e.say.toLowerCase().includes(q));
    let statusTotal = 0;
    for (const review of ["none", "approved", "fix"]) statusTotal += rows.filter(e => (e.review || "none") === review).length;
    if (statusTotal !== rows.length) throw Error("Unexpected review counts");
    return matches;
  };
  const search = createDictionarySearch();
  dictionaryReviewCounts(rows);
  const measure = (fn: (q: string) => readonly DictEntry[]) => {
    const start = performance.now();
    const counts = queries.map(q => fn(q).length);
    return { ms: Math.round((performance.now() - start) * 100) / 100, counts };
  };
  const runs = Array.from({ length: 6 }, () => ({ old: measure(old), indexed: measure(q => search(rows, q, "all")) }));
  for (const run of runs) expect(run.indexed.counts).toEqual(run.old.counts);
  console.info("dictionary-filter-benchmark", JSON.stringify({ entries: rows.length, queries, runs }));
});
