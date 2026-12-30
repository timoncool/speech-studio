import "./support/initialLanguage";
import { act, createElement } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import { take } from "./support/factories";
import PrepareView from "../src/components/speech/PrepareView";
import { BASE, projectRev } from "../src/lib/api";

vi.mock("../src/lib/api", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/api")>(), projectRev: vi.fn(() => 3),
}));

const text = "В этот тёплый весенний вечер мы решили отправиться на творческий вечер.";
const wire = text.replaceAll("вечер", "<|phoneme_start|>ˈvʲet͡ɕɪr<|phoneme_end|>");
const forecast = wire.replaceAll("t͡ɕ", "tʃʲ");
const response = { id: "evening-pair", mode: "compat", source: text, engine_text: wire,
  expected_effective_text: forecast, available: true, delivery: null, quality: null, reason: null, dll_sha256: "a".repeat(64) };
const receipt = { schema: "drama-ru-fixture/2", pid: "p", mode: "compat" as const, id: response.id,
  wire, delivery: "sent", effective_text: null, quality: null, dll_version: "1.2", expected_effective_text: forecast };
const trial = { mode: "compat" as const, revision: 3, start: null, end: null, pause_ms: null,
  take: take(1, { text, file: "b-1.flac", drama_ipa_receipt: receipt }) };
const props = { pid: "p", block: "b", engine: "drama3", text, trial };

afterEach(() => { vi.restoreAllMocks(); vi.useRealTimers(); });

it("keeps both phonemes, the wire, forecast and selected delivery separate", async () => {
  const fetch = vi.spyOn(globalThis, "fetch").mockImplementation(async () => Response.json(response));
  const { container, rerender } = await mount(createElement(PrepareView, props));
  expect(fetch).toHaveBeenCalledTimes(1);
  const [url, init] = fetch.mock.calls[0];
  expect(url).toBe(BASE + "/text/drama-ipa/preview");
  expect(init?.method).toBe("POST");
  expect(new Headers(init?.headers).get("x-project-rev")).toBe("3");
  expect(JSON.parse(String(init?.body))).toEqual({ pid: "p", bid: "b" });
  expect([...container.querySelectorAll("pre")].map(node => node.textContent)).toEqual([text, wire, forecast, wire]);
  expect(container.textContent).toContain("1.2");
  await rerender(createElement(PrepareView, { ...props, trial: { ...trial, take: null } }));
  expect(container.textContent).not.toContain("1.2");
});

it("drops late responses and rejects changed timing, edited text and obsolete contracts", async () => {
  let resolve!: (response: Response) => void;
  const pending = new Promise<Response>(done => { resolve = done; });
  const fetch = vi.spyOn(globalThis, "fetch").mockReturnValueOnce(pending)
    .mockResolvedValueOnce(Response.json({ ...response, engine_text: "<img src=x onerror=alert(1)>" }))
    .mockResolvedValueOnce(Response.json(response)).mockResolvedValueOnce(Response.json({}));
  const { container, rerender } = await mount(createElement(PrepareView, props));
  vi.mocked(projectRev).mockReturnValue(4);
  await rerender(createElement(PrepareView, { ...props, block: "c", trial: { ...trial, revision: 4, take: null } }));
  await act(async () => resolve(Response.json(response)));
  expect(container.textContent).toContain("<img");
  expect(container.querySelector("img")).toBeNull();
  expect(container.textContent).not.toContain("1.2");
  vi.mocked(projectRev).mockReturnValue(3);
  await rerender(createElement(PrepareView, { ...props, trial: { ...trial, start: 0 } }));
  expect(fetch).toHaveBeenCalledTimes(2);
  expect(container.querySelector('[role="alert"]')).toBeTruthy();
  for (const source of [text + "!", text]) {
    await rerender(createElement(PrepareView, { ...props, text: source }));
    expect(container.querySelector("pre")).toBeNull();
    expect(container.querySelector('[role="alert"]')).toBeTruthy();
  }
});

it("rejects a successful reply when the saved revision advances in flight", async () => {
  let resolve!: (response: Response) => void;
  const pending = new Promise<Response>(done => { resolve = done; });
  vi.spyOn(globalThis, "fetch").mockReturnValueOnce(pending);
  const { container } = await mount(createElement(PrepareView, props));
  vi.mocked(projectRev).mockReturnValue(5);
  await act(async () => resolve(Response.json(response)));
  expect(container.querySelector('[role="alert"]')).toBeTruthy();
  expect(container.querySelector("pre")).toBeNull();
  vi.mocked(projectRev).mockReturnValue(3);
});

it("shows no compat prediction when the server cannot verify the DLL", async () => {
  vi.spyOn(globalThis, "fetch").mockResolvedValue(Response.json({ ...response, available: false,
    dll_sha256: null, expected_effective_text: null, reason: "missing_contract" }));
  const { container } = await mount(createElement(PrepareView, { ...props, trial: { ...trial, take: null } }));
  expect(container.textContent).toContain("missing_contract");
  expect([...container.querySelectorAll("pre")].map(node => node.textContent)).toEqual([text, wire]);
});

it("uses ordinary preparation for an old project even with the same text and engine", async () => {
  vi.useFakeTimers();
  const fetch = vi.spyOn(globalThis, "fetch").mockRejectedValue(new Error("offline"));
  await mount(createElement(PrepareView, { ...props, trial: undefined }));
  await act(async () => { await vi.advanceTimersByTimeAsync(400); });
  expect(fetch.mock.calls.map(([url]) => url)).toEqual([BASE + "/text/prepare"]);
});
