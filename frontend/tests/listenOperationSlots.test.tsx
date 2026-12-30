import "./support/initialLanguage";
import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import ProcessPreview from "../src/components/listening/ProcessPreview";
import { api, resetProjectRevisions } from "../src/lib/api";
import { listenApi } from "../src/lib/listen";
import { keepRegion, previewAudio, processSelection, type Preview } from "../src/lib/listenProcess";
import i18n from "../src/lib/i18n";

const range = { start: 1, end: 2 };
const slot = { operation: "beat", model: "route" } as const;
const identity = () => ({
  ...range, preview_id: "b".repeat(32), project_id: "p", rev: 5, rate: 100,
  expires_at_ms: Date.now() + 1000,
});
const preview = () => ({ ...identity(), tracks: [], markers: [0, 99] });
const transport = vi.fn(async (input: string, init: RequestInit) => {
  const path = new URL(input, location.href).pathname;
  if (path === "/listen/p") return Response.json({ kind: "listening", duration: 3, lines: [] },
    { headers: { "x-project-rev": "5" } });
  if (path === "/listen/p/process" && init.method === "POST") return Response.json({ job_id: "job" });
  throw new Error(path);
});

beforeEach(() => {
  vi.spyOn(api, "setupStatus").mockResolvedValue({
    engine_capabilities: { schema: 1, routes: [] },
  } as unknown as Awaited<ReturnType<typeof api.setupStatus>>);
  resetProjectRevisions();
  transport.mockClear();
  vi.stubGlobal("fetch", transport);
});
afterEach(() => { vi.useRealTimers(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });

async function panel(result: unknown) {
  const project = await listenApi.get("p");
  vi.spyOn(api, "watchJob").mockResolvedValue(result);
  const ui = (pid: string) => <ProcessPreview pid={pid} project={project} rev={5} initial={range}
    limit={3} time={0} onClose={vi.fn()} />;
  const view = await mount(ui("p"));
  const run = [...view.container.querySelectorAll("button")].find(b => b.textContent === i18n.t("listenProcess.run"));
  await act(async () => run!.click());
  return { ...view, ui };
}

it("rejects markers from the audio-only operation in the real panel", async () => {
  const { container } = await panel(preview());
  expect(JSON.parse(String(transport.mock.calls.at(-1)![1].body))).toEqual({
    ...range, operation: "isolate_speech", model: "roformer", rev: 5,
  });
  expect(container.querySelector('[role="alert"]')?.textContent).toBe(i18n.t("listenProcess.invalidResult"));
  expect(container.querySelectorAll("button[aria-pressed]")).toHaveLength(1);
});

it("discards two valid tracks on project switch, even at the same revision", async () => {
  const { container, rerender, ui } = await panel({
    ...identity(), tracks: [0, 1].map(index => ({ index, frames: 100 })),
  });
  expect(container.querySelectorAll("button[aria-pressed]")).toHaveLength(3);
  await rerender(ui("q"));
  expect(container.querySelector("button[aria-pressed]")).toBeNull();
  expect(container.querySelector('[role="alert"]')?.textContent).toBe(i18n.t("speech.changedElsewhere"));
});

it("keeps marker offsets relative to selection and never requests audio or a saved copy", async () => {
  vi.useFakeTimers();
  const project = await listenApi.get("p");
  const result = preview();
  vi.spyOn(api, "watchJob").mockResolvedValue(result);
  const signal = new AbortController().signal;
  const run = () => processSelection("p", project, 5, range, signal, vi.fn(), undefined, slot);
  const markers = await run();
  expect(markers.markers).toEqual([0, 99]);
  expect(JSON.parse(String(transport.mock.calls.at(-1)![1].body))).toEqual({ ...range, ...slot, rev: 5 });
  await expect(previewAudio(markers, 0, signal)).rejects.toThrow("invalid_preview");
  await expect(keepRegion(project, markers, signal, vi.fn())).rejects.toThrow("invalid_preview");
  expect(transport).toHaveBeenCalledTimes(2);
  vi.advanceTimersByTime(999);
  await expect(run()).resolves.toEqual(result);
  vi.advanceTimersByTime(1);
  await expect(run()).rejects.toThrow("expired");
});

it("rejects mixed formats, unsorted, fractional and out-of-window markers and unequal tracks", async () => {
  const project = await listenApi.get("p");
  const watch = vi.spyOn(api, "watchJob");
  const tracks = [{ index: 0, frames: 100 }];
  for (const fields of [
    { markers: [] }, { markers: [100] }, { markers: [-1] }, { markers: [2, 1] },
    { markers: [1, 1] }, { markers: [0.5] }, { tracks, markers: [1] },
    { tracks: [...tracks, { index: 1, frames: 99 }] },
  ]) {
    watch.mockResolvedValueOnce({ ...identity(), tracks: [], ...fields });
    await expect(processSelection("p", project, 5, range, new AbortController().signal, vi.fn(), undefined, slot))
      .rejects.toThrow("invalid_preview");
  }
});

it("distinguishes conflict and expiry and rejects a blob completed after cancellation", async () => {
  const result: Preview = { ...identity(), tracks: [{ index: 0, frames: 100 }] };
  const controller = new AbortController();
  for (const [status, reason] of [[409, "project_changed"], [410, "expired"]] as const) {
    transport.mockResolvedValueOnce(new Response(null, { status }));
    await expect(previewAudio(result, 0, controller.signal)).rejects.toThrow(reason);
  }
  const response = new Response();
  vi.spyOn(response, "blob").mockImplementation(async () => {
    controller.abort();
    return new Blob();
  });
  transport.mockResolvedValueOnce(response);
  await expect(previewAudio(result, 0, controller.signal)).rejects.toMatchObject({ name: "AbortError" });
});
