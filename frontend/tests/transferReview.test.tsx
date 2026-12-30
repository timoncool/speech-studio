// @vitest-environment happy-dom
import { act, StrictMode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import TransferReview from "../src/components/voices/TransferReview";
import { transferReviewReady } from "../src/lib/transferReview";
import { byPerson } from "../src/lib/person";

vi.mock("react-i18next", () => ({
  useTranslation: () => ({ i18n: { language: "en" }, t: (key: string, args?: object) => key + (args ? JSON.stringify(args) : "") }),
}));
vi.mock("../src/lib/person", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/person")>(), byPerson: vi.fn(() => true),
}));

const request = () => ({ id: crypto.randomUUID(), expires_in_s: 60, kind: "keep", name: "Voice" });
const suggest = () => ({
  id: crypto.randomUUID(), expires_in_s: 60, kind: "suggest",
  input: { provider: "server", text: "  Hello\n[private](https://example.org)  ",
    operation: { translate: { lang: "es", duration_s: 2.5 } } },
  recipient: { provider: "server", model: "Model 1", address: "https://example.org/v1" },
});
let rows: object[];
const decision = vi.fn<() => Promise<unknown>>();
const audio = vi.fn<() => Promise<unknown>>();
const invoke = vi.fn(async (operation: string, body: Record<string, unknown>) => {
  if (operation === "pending") return { requests: structuredClone(rows) };
  expect(Object.keys(body)).toEqual(["id"]);
  if (operation === "audio") return audio();
  return decision();
});
let root: Root;
let container: HTMLDivElement;
const render = () => act(async () => root.render(<StrictMode><TransferReview /></StrictMode>));
const buttons = () => [...container.querySelectorAll("button")];
const click = (index: number) => act(async () => buttons().at(index)!.click());
const tick = () => act(async () => { await vi.advanceTimersByTimeAsync(2000); });
beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.useFakeTimers();
  vi.clearAllMocks();
  container = document.body.appendChild(document.createElement("div"));
  root = createRoot(container);
  rows = [];
  decision.mockResolvedValue({ ok: true });
  audio.mockResolvedValue({ wav: btoa("RIFF0000WAVE" + "0".repeat(40)) });
});
afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

it("waits for protected IPC, never replaces it and excludes synthetic clicks", async () => {
  rows = [suggest()];
  await render();
  await tick();
  expect(container.textContent).toBe("");
  await act(async () => transferReviewReady(invoke));
  expect(() => transferReviewReady(vi.fn())).toThrow();
  expect(container.querySelector("[data-mcp-secret][data-person-only]")).toBeTruthy();
  expect(container.textContent).not.toContain("private");
  expect(document.activeElement).not.toBe(buttons()[0]);
  vi.mocked(byPerson).mockReturnValueOnce(false);
  await click(0);
  expect(buttons()).toHaveLength(1);
  expect(invoke.mock.calls).toEqual([["pending", {}]]);
});

it("reviews the precise external payload, decides once and advances to the next request", async () => {
  const first = suggest();
  const second = { ...request(), kind: "reference", source: "original", lang: "ru",
    rate: 16000, span: { start: 8000, end: 32000 }, draft: "Sample" };
  rows = [first, second];
  await render();
  await click(0);
  for (const value of [first.input.text, first.recipient.address, first.recipient.model, "es", "2.5", "transferReview.external"]) {
    expect(container.textContent).toContain(value);
  }
  expect(container.querySelector("a")).toBeNull();
  await act(async () => { buttons().at(-1)!.click(); buttons().at(-1)!.click(); });
  expect(invoke.mock.calls.filter(([op]) => op === "approve")).toEqual([["approve", { id: first.id }]]);
  expect(buttons()).toHaveLength(1);
  await click(0);
  for (const value of ["Voice", "original", "ru", "0.5", "Sample"]) expect(container.textContent).toContain(value);
  await click(-2);
  expect(invoke).toHaveBeenCalledWith("reject", { id: second.id });
  expect(audio).not.toHaveBeenCalled();
  expect(buttons()).toHaveLength(0);
});

it.each(["https://user:secret@example.org", "file:///tmp", "https://example.org?key=secret", "https://ex ample.org"])(
  "blocks unsafe address %s", async address => {
    const row = suggest();
    row.recipient.address = address;
    rows = [row];
    await render();
    expect(container.querySelector("[role=alert]")).toBeTruthy();
    expect(container.textContent).not.toContain(address);
    expect(buttons()).toHaveLength(0);
  });

it("rechecks identity and cancellation immediately before consent", async () => {
  const row = suggest();
  rows = [row];
  await render();
  await click(0);
  row.recipient.model = "different";
  await click(-1);
  expect(buttons()).toHaveLength(0);
  rows = [suggest()];
  await tick();
  await click(0);
  rows = [];
  await click(-1);
  expect(decision).not.toHaveBeenCalled();
});

it("does not poll or extend the original deadline while hidden", async () => {
  rows = [{ ...request(), expires_in_s: 1 }];
  await render();
  expect(buttons()).toHaveLength(1);
  const visibility = vi.spyOn(document, "visibilityState", "get");
  const change = (state: DocumentVisibilityState) => act(async () => {
    visibility.mockReturnValue(state);
    document.dispatchEvent(new Event("visibilitychange"));
  });
  await change("hidden");
  await tick();
  expect(invoke).toHaveBeenCalledTimes(1);
  await change("visible");
  expect(buttons()).toHaveLength(0);
});

it("requires actual playback for each keep, releases media and ignores late events", async () => {
  const revoke = vi.spyOn(URL, "revokeObjectURL");
  const first = request();
  rows = [first];
  await render();
  await click(0);
  expect(buttons().at(-1)!.disabled).toBe(true);
  await click(1);
  expect(invoke).toHaveBeenCalledWith("audio", { id: first.id });
  const player = container.querySelector("audio")!;
  expect(player.controls).toBe(true);
  expect(buttons().at(-1)!.disabled).toBe(true);
  Object.defineProperties(player, { paused: { value: false }, currentTime: { value: 1 } });
  const play = () => act(async () => {
    player.dispatchEvent(new Event("playing"));
    player.dispatchEvent(new Event("timeupdate"));
  });
  await play();
  expect(buttons().at(-1)!.disabled).toBe(false);
  await click(-1);
  expect(invoke).toHaveBeenCalledWith("approve", { id: first.id });
  expect(revoke).toHaveBeenCalledTimes(1);
  rows = [request()];
  await tick();
  await click(0);
  await play();
  expect(buttons().at(-1)!.disabled).toBe(true);
});

it("discards a clip cancelled during loading and blocks a mismatched recipient", async () => {
  let finish!: (value: unknown) => void;
  audio.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  rows = [request()];
  await render();
  await click(0);
  await click(1);
  rows = [];
  await act(async () => finish({ wav: btoa("RIFF0000WAVE" + "0".repeat(40)) }));
  expect(container.querySelector("audio")).toBeNull();
  expect(buttons()).toHaveLength(0);
  const row = suggest();
  row.input.provider = "local";
  rows = [row];
  await tick();
  expect(buttons()).toHaveLength(0);
  expect(decision).not.toHaveBeenCalled();
});

it("drops late audio after unmount and hides raw decision errors without retrying", async () => {
  let finish!: (value: unknown) => void;
  audio.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  rows = [request()];
  await render();
  await click(0);
  await click(1);
  await act(async () => root.render(null));
  rows = [suggest()];
  await render();
  await click(0);
  await act(async () => finish({ wav: "private" }));
  expect(container.querySelector("audio")).toBeNull();
  decision.mockRejectedValueOnce(Error("sensitive"));
  await click(-1);
  expect(container.querySelector("[role=alert]")).toBeTruthy();
  expect(container.textContent).not.toContain("sensitive");
  await tick();
  expect(buttons()).toHaveLength(0);
  expect(decision).toHaveBeenCalledTimes(1);
});
