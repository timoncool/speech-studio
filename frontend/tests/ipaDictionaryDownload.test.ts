import "./support/initialLanguage";
import { act, createElement } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import ModelsSection from "../src/components/setup/ModelsSection";
import i18n from "../src/lib/i18n";

const ids = ["ipa-stress-ru", "ipa-ruaccent-homographs", "ipa-ruaccent-yo-homographs"];
const sources = ["uccharan_stress_ru", "ruaccent_homographs", "ruaccent_yo_homographs"];
const rows = () => ids.map((id, index) => ({
  id, source: sources[index], version: "1.2.2", sha256: "a".repeat(64), size: 100,
  license: index ? "MIT" : "CC-BY-SA-4.0", installed: false, reason: null,
  attribution: index ? undefined : "Wiktionary contributors via kaikki.org",
  terms: index
    ? "https://github.com/alexeydott/uccharan/blob/ef1bd1f75824c6073b7e65e200464e51a1fb8e65/data/ruaccent-dictionaries/LICENSE.ruaccent"
    : "https://github.com/alexeydott/uccharan/blob/115092916e32e6c039ed80592dc710311d0654f0/DATA_LICENSES.md",
}));

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

async function open() {
  vi.stubGlobal("fetch", vi.fn(async (url: string) => Response.json(url.endsWith("/setup/status")
    ? { components: [], gpu: { cards: [] }, active: null, queue: { revision: 1, items: [] } }
    : { selection: {} })));
  const view = await mount(createElement(ModelsSection));
  const textTab = [...view.container.querySelectorAll<HTMLButtonElement>('[role="tab"]')]
    .find(tab => tab.textContent === i18n.t("settings.roleText"))!;
  await act(async () => textTab.click());
  expect(textTab.getAttribute("aria-selected")).toBe("true");
  await act(async () => {
    if (vi.isFakeTimers()) await vi.advanceTimersByTimeAsync(0);
    else await new Promise(resolve => setTimeout(resolve, 0));
  });
  return view;
}

it("shows exactly three licenses before consent and cancels without a write", async () => {
  const request = vi.fn(async () => ({ ipaDictionaries: rows(), queue: { revision: 1, items: [] }, active: null }));
  vi.stubGlobal("__SPEECH_DICTIONARIES__", request);
  const { container } = await open();
  const cards = Array.from(container.querySelectorAll<HTMLElement>("[data-dictionary]"));
  expect(cards.map(card => card.dataset.dictionary)).toEqual(ids);
  expect(cards[0].textContent).toContain("Wiktionary contributors via kaikki.org");
  expect(cards[1].textContent).not.toContain("Wiktionary");
  cards.forEach((card, index) => expect(card.querySelector("a")?.href).toBe(rows()[index].terms));
  const button = cards[1].querySelector("button")!;
  await act(async () => button.click());
  await act(async () => cards[1].querySelectorAll("button")[1].click());
  expect(document.activeElement).toBe(button);
  expect(request.mock.calls).toEqual([[null]]);
});

function fixture() {
  const dictionaries = rows();
  const { id, version, sha256 } = dictionaries[1];
  const pin = { id, version, sha256 };
  const job = {
    id: "opaque", attempt: 2, ids: ["ruaccent"], resumeTarget: "ipa:" + JSON.stringify(pin),
    status: "downloading", phase: "verify", downloaded: 50, total: 100, position: null as null | number,
    speedBps: 0, waitingS: 0, startedAt: 10, updatedAt: 11, parts: [], errorCode: "", error: "",
  };
  const queue = { revision: 2, items: [job] };
  const state = { ipaDictionaries: dictionaries, queue, active: job as typeof job | null };
  const request = vi.fn(async (action: unknown): Promise<unknown> => structuredClone(action ? { download: job } : state));
  vi.stubGlobal("__SPEECH_DICTIONARIES__", request);
  const writes = () => request.mock.calls.map(([body]) => body).filter(Boolean);
  return { dictionaries, state, queue, job, request, writes, pin };
}

const card = (container: HTMLElement) => container.querySelector<HTMLElement>(`[data-dictionary="${ids[1]}"]`)!;
const click = async (element: HTMLElement) => act(async () => element.click());

it("deduplicates consent, reconciles a lost response and never enables suggestions", async () => {
  const { state, queue, request, job, writes, pin, dictionaries } = fixture();
  state.active = null;
  queue.items = [];
  request.mockImplementation(async action => {
    if (!action) return structuredClone(state);
    queue.revision++;
    queue.items.push(job);
    throw new Error("lost");
  });
  vi.useFakeTimers();
  const { container } = await open();
  const row = card(container);
  await click(row.querySelector("button")!);
  const confirm = row.querySelectorAll("button")[2];
  await act(async () => { confirm.click(); confirm.click(); });
  expect(writes()).toEqual([pin]);
  expect(row.textContent).toContain(i18n.t("downloads.phaseVerify"));
  job.status = "completed";
  queue.revision++;
  dictionaries[1].installed = true;
  await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
  expect(row.textContent).toContain(i18n.t("ipaLocal.verified"));
  expect(writes()).toEqual([pin]);
  expect(vi.mocked(fetch).mock.calls.every(([, init]) => !init?.method || init.method === "GET")).toBe(true);
});

it("restores by consent and attempt despite foreign active, stops only that job and retries with consent", async () => {
  const { job, queue, state, writes, request, pin } = fixture();
  const other = { ...job, id: "other", resumeTarget: "generation:foreign" };
  state.active = other;
  job.position = 1;
  job.status = "queued";
  queue.items = [{ ...job, attempt: 1, position: null, status: "failed" }, job, other];
  const first = await open();
  expect(card(first.container).textContent).toContain(i18n.t("queue84.position", { n: "1" }));
  await first.unmount();
  const { container } = await open();
  const row = card(container);
  expect(row.textContent).toContain(i18n.t("queue84.attempt", { n: "2" }));
  expect(row.querySelector('[role="progressbar"]')).toBeNull();
  request.mockImplementation(async action => {
    if (!action) return structuredClone(state);
    queue.revision++;
    job.status = "cancelled";
    job.position = null;
    return { download: job };
  });
  await click(row.querySelector("button")!);
  expect(writes()).toEqual([{ id: "opaque", attempt: 2, action: "cancel" }]);
  expect(row.textContent).toContain(i18n.t("ipaLocal.cancelled"));
  await click(row.querySelector("button")!);
  expect(writes()).toHaveLength(1);
  await click(row.querySelectorAll("button")[2]);
  expect(writes()[1]).toEqual(pin);
});

it.each(["hash_mismatch", "cleanup_failed"])("waits for cancellation and surfaces %s without paths", async code => {
  vi.useFakeTimers();
  const { job, queue, request, state } = fixture();
  request.mockImplementation(async action => {
    if (!action) return structuredClone(state);
    queue.revision++;
    job.phase = "cancelling";
    return { download: job };
  });
  const { container } = await open();
  const row = card(container);
  expect(row.querySelectorAll('[role="progressbar"]')).toHaveLength(1);
  await click(row.querySelector("button")!);
  expect(row.textContent).toContain(i18n.t("ipaInstall.stopping"));
  queue.revision++;
  Object.assign(job, { status: "failed", errorCode: code, error: "private/path" });
  await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
  expect(row.textContent).toContain(i18n.t(code === "cleanup_failed" ? "ipaInstall.cleanup" : "downloads.errHash"));
  expect(row.textContent).not.toContain("private/path");
  expect(row.textContent).not.toContain(i18n.t("downloads.completed"));
});

it("rejects stale revisions and changed pins before retry", async () => {
  const { job, queue, dictionaries, writes } = fixture();
  job.status = "failed";
  const { container } = await open();
  const row = card(container);
  await click(row.querySelector("button")!);
  dictionaries[1].version = "2.0";
  queue.revision--;
  await click(row.querySelectorAll("button")[2]);
  expect(row.textContent).not.toContain("2.0");
  queue.revision += 2;
  await click(row.closest("section")!.querySelector('[role="alert"] button')!);
  await click(row.querySelector("button")!);
  dictionaries[1].sha256 = "b".repeat(64);
  await click(row.querySelectorAll("button")[2]);
  expect(row.textContent).toContain("b".repeat(64));
  expect(writes()).toEqual([]);
});

it("keeps ordinary setup on old servers and rejects untrusted terms", async () => {
  const { request, dictionaries } = fixture();
  request.mockResolvedValueOnce({ queue: { revision: 1, items: [] }, active: null });
  const old = await open();
  expect(old.container.querySelector('[role="tablist"]')).not.toBeNull();
  expect(card(old.container)).toBeNull();
  await old.unmount();
  dictionaries[1].terms = "https://example.com";
  const { container } = await open();
  expect(card(container)).toBeNull();
  expect(container.querySelector('a[href="https://example.com"]')).toBeNull();
});
