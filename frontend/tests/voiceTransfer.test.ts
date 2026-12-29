// @vitest-environment happy-dom
import { act, createElement } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import type { VoiceEntry } from "../src/lib/api";

vi.mock("../src/lib/sfx", () => ({ playSfx: vi.fn() }));

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function setup() {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const request = vi.fn(async (url: string, init?: RequestInit): Promise<Response> => {
    const path = new URL(url, location.href).pathname;
    if (path === "/settings/ui-lang" || path === "/journal") return Response.json({});
    if (path === "/voices/transfer") return Response.json({ job_id: JSON.parse(String(init?.body)).source });
    if (path === "/voices/transfer/sample" || path === "/voices/transfer/reference") {
      return new Response(new Blob(["test"], { type: "audio/wav" }));
    }
    if (path === "/voices/transfer/keep") return Response.json({ voice: { name: "Saved" } });
    throw new Error(path);
  });
  vi.stubGlobal("fetch", request);
  const { api, JobCancelledError } = await import("../src/lib/api");
  const { default: VoiceTransfer } = await import("../src/components/voices/VoiceTransfer");
  const { default: i18n } = await import("../src/lib/i18n");
  const onKept = vi.fn();
  const screen = (name: string) => createElement(VoiceTransfer, {
    source: { name, card: { lang: "zh", variant_of: "" } } as VoiceEntry, onClose: vi.fn(), onKept,
  });
  const { container, rerender } = await mount(screen("First"));
  const click = async (label: string) => {
    const button = [...container.querySelectorAll("button")].find(b => b.textContent === label);
    expect(button?.disabled).toBe(false);
    await act(async () => button!.click());
  };
  const generate = () => click(i18n.t("voices.transferGenerate"));
  const keep = () => click(i18n.t("voices.designKeep"));
  return { api, JobCancelledError, request, container, generate, keep, onKept, click, i18n, change: () => rerender(screen("Second")) };
}

it("keeps the clip and quick preview anonymous and stable until reveal", async () => {
  const { api, request, container, generate, keep, click, i18n } = await setup();
  const binding = { reference_id: "secretClip", generation: "cut1" };
  const choice = { engine: "privateEngine", mode: "ref_text" };
  vi.spyOn(api, "watchJob").mockResolvedValue({ id: "secretSample", recipe: { ...binding, ...choice } });
  await click(i18n.t("clipCompare.add"));
  const end = container.querySelectorAll<HTMLInputElement>('input[type="number"]')[1];
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(end, "16000");
    end.dispatchEvent(new Event("input", { bubbles: true }));
  });
  request.mockResolvedValueOnce(Response.json({
    ...binding, name: "First", source: "current", lang: "en", span: { start: 0, end: 16000 },
    draft: "privateDraft", modes: [{ engine: "privateEngine", mode: "ref_text", max_samples: 32000 }],
    rate: 16000, max_samples: 32000, expires_in_s: 60,
  }));
  await click(i18n.t("clipCompare.prepare"));
  expect(container.textContent).toContain("privateEngine");
  await click(i18n.t("clipCompare.use"));
  await generate();
  const transfer = request.mock.calls.find(([url]) => url.endsWith("/voices/transfer"))!;
  expect(JSON.parse(String(transfer[1]?.body))).toMatchObject({ ...binding, ...choice, lang: "en", source: "First" });
  expect(request.mock.calls.some(([url]) => url.includes("reference?reference_id=secretClip"))).toBe(true);
  expect(request.mock.calls.some(([url]) => url.includes("sample?id=secretSample"))).toBe(true);
  const sources = () => [...container.querySelectorAll("audio")].map(player => player.src);
  const order = sources();
  expect(new Set(order).size).toBe(2);
  expect(container.innerHTML).not.toMatch(/First|secretClip|secretSample|privateDraft|privateEngine|Qwen|WeSpeaker/);
  expect(container.textContent).not.toContain(i18n.t("voices.designKeep"));
  await click(i18n.t("clipCompare.reveal"));
  expect(sources()).toEqual(order);
  expect(container.textContent).toContain(i18n.t("clipCompare.limits"));
  expect(request.mock.calls.some(([url]) => url.endsWith("/keep"))).toBe(false);
  await keep();
  const saves = request.mock.calls.filter(([url]) => url.endsWith("/keep"));
  expect(saves).toHaveLength(1);
  expect(JSON.parse(String(saves[0][1]?.body))).toMatchObject({ id: "secretSample", ...binding });
});

it("ignores a late job after changing source and saves only the current preview on request", async () => {
  const { api, request, container, change, generate, keep, onKept } = await setup();
  let finish!: (value: unknown) => void;
  vi.spyOn(api, "watchJob").mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce({ id: "new" });
  await generate();
  await change();
  await generate();
  await act(async () => finish({ id: "old" }));
  expect(container.querySelector("audio")?.src).toMatch(/^blob:/);
  const samples = request.mock.calls.filter(([url]) => url.includes("/sample?"));
  expect(samples).toHaveLength(1);
  expect(samples[0][0]).toContain("?id=new");
  expect(new Headers(samples[0][1]?.headers).get("x-speech-window")).toBeTruthy();
  expect(onKept).not.toHaveBeenCalled();
  await keep();
  const saves = request.mock.calls.filter(([url]) => url.endsWith("/keep"));
  expect(saves).toHaveLength(1);
  expect(JSON.parse(String(saves[0][1]?.body))).toEqual({ id: "new", name: "Second EN" });
  expect(onKept).toHaveBeenCalledWith("Saved");
});

it("cancels the active job without publishing a preview", async () => {
  const { api, JobCancelledError, container, generate } = await setup();
  let cancel!: (reason: Error) => void;
  vi.spyOn(api, "watchJob").mockImplementation(() => new Promise((_, reject) => { cancel = reject; }));
  const stop = vi.spyOn(api, "cancelJob").mockImplementation(async id => {
    cancel(new JobCancelledError());
    return { id, status: "cancelled" };
  });
  await generate();
  const { default: i18n } = await import("../src/lib/i18n");
  await act(async () => [...container.querySelectorAll("button")].find(b => b.textContent === i18n.t("jobs.cancel"))!.click());
  expect(stop).toHaveBeenCalledWith("First");
  expect(container.querySelector("audio")).toBeNull();
});

it("links a variant only with an explicit label", async () => {
  const { api, request, container, generate, keep } = await setup();
  vi.spyOn(api, "watchJob").mockResolvedValue({ id: "chosen" });
  await generate();
  await act(async () => container.querySelector<HTMLInputElement>('input[type="checkbox"]')!.click());
  const label = container.querySelector<HTMLInputElement>('input[maxlength="32"]')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(label, "Soft");
    label.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await keep();
  const saves = request.mock.calls.filter(([url]) => url.endsWith("/keep"));
  expect(saves).toHaveLength(1);
  expect(JSON.parse(String(saves[0][1]?.body))).toEqual({
    id: "chosen", name: "First EN", variant_of: "First", variant: "Soft",
  });
});

it("shows expiry and name collisions without retrying keep", async () => {
  const { api, request, container, generate, keep, onKept } = await setup();
  vi.spyOn(api, "watchJob").mockResolvedValue({ id: "preview" });
  request.mockResolvedValueOnce(Response.json({ job_id: "one" }))
    .mockResolvedValueOnce(Response.json({ error: "transfer_gone", detail: "Expired" }, { status: 404 }));
  await generate();
  expect(container.querySelector('[role="alert"]')?.textContent).toBe("Expired");
  expect(container.querySelector("audio")).toBeNull();
  await generate();
  request.mockResolvedValueOnce(Response.json({ error: "bad_request", detail: "Taken" }, { status: 400 }));
  await keep();
  expect(container.querySelector('[role="alert"]')?.textContent).toBe("Taken");
  expect(request.mock.calls.filter(([url]) => url.endsWith("/keep"))).toHaveLength(1);
  expect(onKept).not.toHaveBeenCalled();
});
