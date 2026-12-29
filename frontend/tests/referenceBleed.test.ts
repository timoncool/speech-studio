import { createInstance } from "i18next";
import { act, createElement } from "react";
import { I18nextProvider } from "react-i18next";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import QualityReport from "../src/components/speech/QualityReport";
import { api } from "../src/lib/api";
import { speechApi, type QualityReport as Report, type ReferenceHint } from "../src/lib/speech";
import { bundles } from "../src/locales/additions";
import { block, take } from "./support/factories";
import { mount } from "./support/mounted";

const i18n = createInstance();
await i18n.init({ lng: "en", fallbackLng: false, resources: { en: { translation: bundles.en } } });
const reference = { name: "Зореслав & ?", revision: "a+b&1", range: [3, 4.5] } satisfies ReferenceHint["reference"];
const hint: ReferenceHint = { block: "a", take: 7, kind: "possible", take_range: [1, 1.25], reference };
const report: Report = {
  total: 1, ready: 1, checked: 1, passed: 1, failed: 0, unchecked: [], worst: [], light: "green",
  green: 1, amber: 0.8, reference_hints: [hint],
};
const recording = take(7, { file: "original.wav", duration: 5, cut: [0.5, 4], text: "line" });
const blocks = [block("a", "line", [recording])];
const request = vi.fn<typeof fetch>();
const decode = vi.fn<() => Promise<{ duration: number }>>();
const start = vi.fn();
const stop = vi.fn();
class Context {
  destination = {};
  resume = async () => {};
  close = async () => {};
  decodeAudioData = decode;
  createBufferSource() { return { connect: vi.fn(), start, stop }; }
}

beforeEach(() => {
  vi.clearAllMocks();
  vi.spyOn(speechApi, "quality").mockResolvedValue(report);
  vi.stubGlobal("fetch", request.mockResolvedValue(new Response(new Uint8Array([1]))));
  vi.stubGlobal("AudioContext", Context);
  decode.mockResolvedValue({ duration: 5 });
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function openReport() {
  const props = { blocks, pid: "book", onJump: vi.fn(), onChanged: vi.fn(), onClose: vi.fn() };
  const view = (changes = {}) => createElement(I18nextProvider, { i18n }, createElement(QualityReport, { ...props, ...changes }));
  const mounted = await mount(view());
  const button = (label: string) => [...mounted.container.querySelectorAll("button")].find(b => b.textContent === label);
  const click = async (label: string) => {
    const target = button(label);
    expect(target, label).toBeDefined();
    await act(async () => target!.click());
  };
  return { ...mounted, props, button, click, update: (changes: object) => mounted.rerender(view(changes)) };
}

it("compares both original ranges on a green report without applying cut or changing QC", async () => {
  const { container, click, props } = await openReport();
  expect(container.querySelector('[style*="--color-good"]')).not.toBeNull();
  expect(container.textContent).not.toMatch(/Зореслав|original.wav/);
  expect(request).not.toHaveBeenCalled();
  await click("Play take excerpt");
  expect(request.mock.calls[0][0]).toBe(speechApi.takeUrl("book", recording.file));
  expect(start).toHaveBeenCalledWith(0, 1, 0.25);
  request.mockResolvedValueOnce(new Response(new Uint8Array([2])));
  await click("Play reference excerpt");
  expect(stop).toHaveBeenCalledTimes(1);
  expect(request.mock.calls[1][0]).toBe(api.voiceSampleUrl(reference.name) + "&expected_revision=a%2Bb%261");
  expect(start).toHaveBeenLastCalledWith(0, 3, 1.5);
  await click("Go to block 1, take 7");
  expect(stop).toHaveBeenCalledTimes(2);
  expect(props.onJump).toHaveBeenCalledWith("a");
  expect(props.onClose).toHaveBeenCalledOnce();
  expect(props.onChanged).not.toHaveBeenCalled();
  expect(request).toHaveBeenCalledTimes(2);
});

it.each([409, 404, 0])("never substitutes an unavailable sample (%i)", async status => {
  if (status) request.mockResolvedValueOnce(new Response(null, { status }));
  else request.mockRejectedValueOnce(new TypeError("offline"));
  const { click, container } = await openReport();
  await click("Play reference excerpt");
  expect(container.querySelector('[role="alert"]')?.textContent).toContain("Run the check again");
  expect(request).toHaveBeenCalledTimes(1);
  expect(start).not.toHaveBeenCalled();
});

it("keeps listen neutral and offers no guessed reference", async () => {
  vi.mocked(speechApi.quality).mockResolvedValue({ ...report, reference_hints: [{ ...hint, kind: "listen", reference: undefined }] });
  const { container, button, click } = await openReport();
  expect(container.textContent).toContain("Listen to this passage");
  expect(container.textContent).toContain("Run the check again");
  expect(button("Play reference excerpt")).toBeUndefined();
  await click("Play take excerpt");
  expect(start).toHaveBeenCalledOnce();
});

it("does not infer hints from scripts, numbers or noise in older reports", async () => {
  vi.mocked(speechApi.quality).mockResolvedValue({ ...report, reference_hints: undefined });
  const { container, update } = await openReport();
  await update({ blocks: ["Зореслав", "42", "[noise]"].map((text, i) => block(String(i), text, [recording])) });
  expect(container.textContent).not.toContain("Extra speech to review");
  expect(request).not.toHaveBeenCalled();
});

it("stops playback on explicit stop and when the recording changes", async () => {
  const { click, update } = await openReport();
  await click("Play take excerpt");
  await click("Stop");
  expect(stop).toHaveBeenCalledTimes(1);
  request.mockResolvedValueOnce(new Response(new Uint8Array([2])));
  await click("Play reference excerpt");
  await update({ blocks: [{ ...blocks[0], voice: "new" }] });
  expect(stop).toHaveBeenCalledTimes(2);
});

it.each(["file", "active", "project", "unmount", "switch"])("cancels late decoding on %s", async change => {
  let finish!: () => void;
  decode.mockReturnValueOnce(new Promise(resolve => { finish = () => resolve({ duration: 5 }); }));
  const { click, update, unmount, button } = await openReport();
  await click("Play reference excerpt");
  expect(decode).toHaveBeenCalledOnce();
  if (change === "unmount") await unmount();
  else if (change === "project") await update({ pid: "other" });
  else if (change === "switch") {
    request.mockResolvedValueOnce(new Response(new Uint8Array([2])));
    await click("Play take excerpt");
  } else {
    await update({ blocks: [change === "active" ? { ...blocks[0], active: 8 }
      : block("a", "line", [{ ...recording, file: "replacement.wav" }])] });
    expect(button("Play reference excerpt")).toBeUndefined();
  }
  expect(request.mock.calls[0][1]?.signal?.aborted).toBe(true);
  await act(async () => finish());
  expect(start).toHaveBeenCalledTimes(change === "switch" ? 1 : 0);
});
