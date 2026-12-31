// @vitest-environment happy-dom
import { act } from "react";
import { afterEach, expect, test, vi } from "vitest";
import QuickListen from "../../src/components/listening/QuickListen";
import { api, type Capabilities } from "../../src/lib/api";
import * as jobs from "../../src/lib/followJob";
import i18n from "../../src/lib/i18n";
import { listenApi, type ListenProject, type Start } from "../../src/lib/listen";
import { resolveProfile, type ModelRoute, type Package } from "../../src/lib/modelRoutes";
import { mount } from "../support/mounted";

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function probe(): ModelRoute {
  const route_id = "r1-" + "1".repeat(64);
  const pkg: Package = {
    route_id, unitId: "tinyasr-en-ru-uk", release_id: "a".repeat(40), variant: "q4_0", generation: "g1",
    protocol: "tinyasr", abi: "gguf",
    installed: true, selected: true, busy: false, downloadBytes: 0, package: null,
    files: [{ fileId: "weights", role: "weights", bytes: 32, missing: false }], session: {}, request: {},
  };
  return {
    route_id, model: pkg.unitId, family: "tinyasr", engine: "tinyasr", task: "asr", mode: "offline",
    profile_slug: "tinyasr", profile_stage: "asr", profile_params: { session: {}, request: {} },
    requested_backend: "cpu", planned_backend: "cpu", backend: "cpu", requested_device: null, actual_device: null,
    protocol: "tinyasr", abi: "gguf", acppOnDemand: true, languages: ["en", "ru", "uk"],
    running: false, usable: true, selectable: true, reason: null, selection_reason: null, identity_reason: null,
    release_id: pkg.release_id, generation: pkg.generation, packages: [pkg],
  };
}

function inventory(row: ModelRoute) {
  return {
    asr_engines: ["parakeet"], engine_capabilities: { schema: 1, routes: [row] },
  } as unknown as Capabilities;
}

function capabilities(row: ModelRoute) {
  return vi.spyOn(api, "capabilities").mockResolvedValue(inventory(row));
}

async function choose(select: HTMLSelectElement, value: string) {
  await act(async () => {
    select.value = value;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
}

test("Quick mounts the offline slot and retains the language and route across cancellation and retry", async () => {
  const row = probe();
  capabilities(row);
  const project = { kind: "listening", settings: { engine: "parakeet", lang: "auto" } } as ListenProject;
  vi.spyOn(listenApi, "upload").mockResolvedValue({ pid: "tinyfile", project });
  vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify(project), {
    headers: { "x-project-rev": "7", "content-type": "application/json" },
  })));
  const put = vi.spyOn(listenApi, "put").mockResolvedValue(project);
  const start = vi.spyOn(listenApi, "transcribe").mockResolvedValue({ job_id: "offline" });
  vi.spyOn(jobs, "followJob").mockRejectedValueOnce(new Error("cancelled"))
    .mockRejectedValueOnce(new Error("generation_changed")).mockResolvedValueOnce(undefined);
  const output = vi.spyOn(listenApi, "export").mockResolvedValue({
    file: "one.txt", text: "Привіт, світе!", too_fast: null, digits_unknown: null,
  });
  const { container } = await mount(<QuickListen start={{ engine: "", lang: "auto" }}
    onOpen={vi.fn()} onClose={vi.fn()} />);
  const selects = container.querySelectorAll("select");
  await choose(selects[0], row.route_id);
  expect(container.textContent).toContain(i18n.t("modelTinyAsr.file"));
  await choose(Array.from(selects).find(s => s.getAttribute("aria-label") === i18n.t("speech.lang"))!, "uk");
  const input = container.querySelector<HTMLInputElement>('input[type="file"]')!;
  Object.defineProperty(input, "files", { value: [new File(["pcm"], "one.wav")] });
  for (const reason of ["cancelled", "generation_changed"]) {
    await act(async () => { input.dispatchEvent(new Event("change", { bubbles: true })); });
    expect(container.querySelector('[role="alert"]')?.textContent).toContain(reason);
    expect(put).toHaveBeenLastCalledWith("tinyfile", {
      kind: "listening",
      settings: { engine: "", lang: "uk", profiles: { asr: { route_id: row.route_id, session: {}, request: {} } } },
    }, 7);
  }
  expect(put).toHaveBeenCalledTimes(2);
  expect(output).not.toHaveBeenCalled();
  await act(async () => { input.dispatchEvent(new Event("change", { bubbles: true })); });
  expect(start).toHaveBeenCalledTimes(3);
  expect(output).toHaveBeenCalledWith("tinyfile", "txt", true, true);
  expect(container.querySelector("pre")?.textContent).toBe("Привіт, світе!");
  await choose(selects[0], "parakeet");
  expect(container.textContent).not.toContain(i18n.t("modelTinyAsr.file"));
});

test("reopening Quick does not present another recognizer's request rules as TinyASR settings", async () => {
  const row = probe();
  row.profile_params.request.return_timestamps = { type: "boolean" };
  capabilities(row);
  const start: Start = { engine: "", lang: "en", profiles: { asr: { route_id: row.route_id } } };
  const { container } = await mount(<QuickListen start={start} onOpen={vi.fn()} onClose={vi.fn()} />);
  expect(container.querySelector('[role="alert"]')?.textContent).toBe(i18n.t("speech.engineUnavailable"));
  expect(container.textContent).not.toContain(i18n.t("modelTinyAsr.file"));
});

test("missing release stays disabled without mounting a profile", async () => {
  const row = probe();
  delete row.profile_slug;
  delete row.profile_stage;
  capabilities({ ...row, packages: [], generation: null, release_id: null, backend: null, running: false,
    usable: false, selectable: false, selection_reason: "missing_release", reason: "missing_release" });
  const { container } = await mount(<QuickListen start={{ engine: "", lang: "ru" }}
    onOpen={vi.fn()} onClose={vi.fn()} />);
  const option = container.querySelector<HTMLOptionElement>(`option[value="${row.route_id}"]`)!;
  expect(option.disabled).toBe(true);
  expect(option.textContent).toContain("missing_release");
  expect(container.textContent).not.toContain(i18n.t("modelTinyAsr.file"));
});

test("Quick refuses a changed CPU target and retries the saved selection only when it returns", async () => {
  const row = probe();
  const first = "t1-" + "1".repeat(64);
  const second = "t1-" + "2".repeat(64);
  row.targets = [first, second].map(targetId => ({
    targetId, kind: "cpu", backend: "cpu", capability: "cpu", state: "ready",
    reason: null, requiredBytes: 1, availableBytes: 2,
  }));
  row.requestedTargetId = row.plannedTargetId = row.packages[0].targetId = first;
  row.revision = row.packages[0].revision = "v1";
  const changed = structuredClone(row);
  changed.requestedTargetId = changed.plannedTargetId = changed.packages[0].targetId = second;
  changed.revision = changed.packages[0].revision = "v2";
  const read = capabilities(row).mockResolvedValueOnce(inventory(changed));
  const saved: Start = { engine: "", lang: "ru", profiles: {
    asr: { route_id: row.route_id, targetId: first, session: {}, request: {} },
  } };
  const upload = vi.spyOn(listenApi, "upload").mockRejectedValue(new Error("cancelled"));
  const { container } = await mount(<QuickListen start={saved} onOpen={vi.fn()} onClose={vi.fn()} />);
  const input = container.querySelector<HTMLInputElement>('input[type="file"]')!;
  Object.defineProperty(input, "files", { value: [new File(["pcm"], "one.wav")] });
  await act(async () => { input.dispatchEvent(new Event("change", { bubbles: true })); });
  expect(upload).not.toHaveBeenCalled();
  const retry = container.querySelector<HTMLButtonElement>('[role="alert"] button')!;
  await act(async () => { retry.click(); });
  expect(read).toHaveBeenCalledTimes(2);
  expect(container.querySelector('[role="alert"]')).toBeNull();
  expect(container.textContent).toContain(i18n.t("modelTinyAsr.file"));
  await act(async () => { input.dispatchEvent(new Event("change", { bubbles: true })); });
  expect(upload).toHaveBeenCalledTimes(1);
  expect(container.querySelector('[role="alert"]')?.textContent).toContain("cancelled");
  expect(saved.profiles?.asr?.targetId).toBe(first);
});

test.each(["cpu", "cuda", "metal", "vulkan"])("cold GGUF startup on %s requires on-demand readiness", backend => {
  const row = probe();
  row.requested_backend = row.planned_backend = row.backend = backend;
  const pkg = row.packages[0];
  expect(resolveProfile([row], row, pkg, "asr")?.stage).toBe("asr");
  row.acppOnDemand = false;
  expect(resolveProfile([row], row, pkg, "asr")).toBeNull();
});

test.each([false, true])("rejects damaged weights, foreign packs and native ABI when running=%s", running => {
  const row = probe();
  row.running = running;
  if (running) row.runningReleaseId = row.release_id;
  const pkg = row.packages[0];
  const resolve = () => resolveProfile([row], row, pkg, "asr");
  expect(resolve()?.stage).toBe("asr");
  const weights = pkg.files[0];
  for (const change of [{ missing: true }, { bytes: 0 }, { bytes: 1.5 }, { role: "vad" }, { fileId: "int4" }]) {
    pkg.files = [{ ...weights, ...change }];
    expect(resolve()).toBeNull();
  }
  pkg.files = [weights, weights];
  expect(resolve()).toBeNull();
  pkg.files = [weights];
  pkg.unitId = "tinyasr-fr-de";
  expect(resolve()).toBeNull();
  row.model = pkg.unitId = "tinyasr-unknown";
  expect(resolve()).toBeNull();
  row.model = pkg.unitId = "tinyasr-en-ru-uk";
  row.engine = "audio.cpp";
  expect(resolve()).toBeNull();
  row.engine = "tinyasr";
  row.abi = "10";
  expect(resolve()).toBeNull();
  pkg.variant = "cpu";
  pkg.files = ["library", "int4", "vad"].map(fileId => ({ fileId, bytes: 10, missing: false }));
  expect(resolve()).toBeNull();
});

test("binding rejects wrong stage, release, missing target and stale device plan", () => {
  const row = probe();
  const pkg = row.packages[0];
  const resolve = () => resolveProfile([row], row, pkg, "asr");
  expect(resolveProfile([row], row, pkg, "live")).toBeNull();
  row.release_id = "other";
  expect(resolve()).toBeNull();
  row.release_id = pkg.release_id;
  row.targets = [];
  expect(resolve()).toBeNull();
  row.targets = ["first", "second"].map(targetId => ({
    targetId, kind: "cpu", backend: "cpu", capability: "cpu", state: "ready",
    reason: null, requiredBytes: 1, availableBytes: 2,
  }));
  row.requestedTargetId = row.plannedTargetId = pkg.targetId = "first";
  row.revision = pkg.revision = "v1";
  expect(resolve()).not.toBeNull();
  row.requestedTargetId = row.plannedTargetId = "second";
  row.revision = "v2";
  expect(resolve()).toBeNull();
  expect(pkg.targetId).toBe("first");
});
