import "../support/initialLanguage";
import { act } from "react";
import { expect, it, vi } from "vitest";
import { mount } from "../support/mounted";
import i18n from "../../src/lib/i18n";
import ListeningProfile from "../../src/components/listening/ListeningProfile";
import { prepare, VAD_DEFAULTS, type ListenProject, type Start } from "../../src/lib/listen";
import { resetProjectRevisions, type EngineRoute } from "../../src/lib/api";

function route(nano = false) {
  const model = nano ? "cohere-transcribe-2.0-nano" : "cohere-transcribe-2.0";
  const release_id = nano ? "e964315c3683c5c767418452ccce0819f455ac11" : "c5ee570b152bafdede71a08da15a10526d889209";
  const route_id = "r1-" + (nano ? "a" : "b").repeat(64);
  return {
    model, route_id, release_id, family: "cohere_v2", engine: "transcribe.cpp", task: "asr", mode: "offline",
    profile_slug: "tcpp_cohere", profile_stage: "asr", profile_params: { session: {}, request: {} },
    running: true, usable: true, selectable: true, generation: "g1", backend: "cpu", planned_backend: "cpu",
    packages: [{ unitId: model, route_id, release_id, variant: "q8_0", installed: true, selected: true, generation: "g1" }],
  };
}

const refresh = vi.fn();
function screen(row: EngineRoute, value: Start, onChange: (next: Start) => void) {
  return <ListeningProfile value={value} onChange={onChange}
    routes={{ rows: [row], legacy: [""], whisper: false, local: true, invalid: false, error: undefined, refresh }} />;
}

async function select(container: HTMLElement, label: string, value: string) {
  const control = Array.from(container.querySelectorAll("select")).find(s => s.getAttribute("aria-label") === label)!;
  await act(async () => {
    control.value = value;
    control.dispatchEvent(new Event("change", { bubbles: true }));
  });
}

it.each([false, true])("keeps the explicit language on reopening and never fills Auto (nano=%s)", async nano => {
  const row = route(nano);
  const change = vi.fn<(value: Start) => void>();
  const { container, rerender } = await mount(screen(row, { engine: "", lang: "auto" }, change));
  await select(container, i18n.t("listen.engine"), row.route_id);
  const chosen = change.mock.calls[0][0];
  expect(chosen).toEqual({ engine: "", lang: "auto", profiles: { asr: { route_id: row.route_id } } });
  await rerender(screen(row, chosen, change));
  expect(container.textContent).toContain(nano ? i18n.t("tcppCohere.nano") : i18n.t("tcppCohere.full"));
  expect(container.textContent).toContain(i18n.t("tcppCohere.offline"));
  await select(container, i18n.t("speech.lang"), "fr");
  const saved = change.mock.calls[1][0];
  expect(saved).toEqual({ ...chosen, lang: "fr" });
  const project: ListenProject = {
    kind: "listening", version: 1, name: "short", created: 1, source: "short.wav", origin: "file",
    duration: 0.1, speakers: {}, lines: [], fixes: [], reference: "", made: null, recognition_generation: 1,
    settings: { engine: "", lang: "auto", cloud_model: "", speakers: 1, separate: false, filter: false,
      prompt: "", denoise: false, denoise_db: 18, vad: VAD_DEFAULTS },
  };
  const writes: ListenProject[] = [];
  vi.stubGlobal("fetch", async (_url: string, init: RequestInit) => {
    if (init.method === "PUT") {
      expect(new Headers(init.headers).get("x-project-rev")).toBe("7");
      writes.push(JSON.parse(String(init.body)));
      return Response.json(writes[0], { headers: { "x-project-rev": "8" } });
    }
    return Response.json(project, { headers: { "x-project-rev": "7" } });
  });
  try {
    await prepare("cohere", project, saved);
    expect(writes).toEqual([{ ...project, settings: { ...project.settings, ...saved } }]);
  } finally {
    vi.unstubAllGlobals();
    resetProjectRevisions();
  }
  await rerender(null);
  await rerender(screen(row, writes[0].settings, change));
  expect(Array.from(container.querySelectorAll("select")).some(s => s.value === "fr")).toBe(true);
  await rerender(screen({ ...row, selectable: false }, saved, change));
  const retry = container.querySelector<HTMLButtonElement>("[role=alert] button")!;
  await act(async () => retry.click());
  expect(refresh).toHaveBeenCalled();
  await rerender(screen(row, saved, change));
  expect(container.textContent).toContain(i18n.t("tcppCohere.offline"));
  expect(change).toHaveBeenCalledTimes(2);
});

it("rejects unknown releases, stages and stale package generations", async () => {
  const row = route();
  const value: Start = { engine: "", lang: "de", profiles: { asr: { route_id: row.route_id } } };
  const change = vi.fn();
  const { container, rerender } = await mount(screen(row, value, change));
  const pkg = row.packages[0];
  for (const changed of [
    { ...row, release_id: "other", packages: [{ ...pkg, release_id: "other" }] },
    { ...row, profile_stage: "live" },
    { ...row, packages: [{ ...pkg, generation: "g2" }] },
    { ...row, packages: [{ ...pkg, installed: false }] },
    { ...row, plannedTargetId: "missing", targets: [] },
  ]) {
    await rerender(screen(changed, value, change));
    expect(container.textContent).not.toContain(i18n.t("tcppCohere.offline"));
    expect(container.querySelector("[role=alert], [role=status]")).not.toBeNull();
  }
  expect(change).not.toHaveBeenCalled();
});

it("does not apply a late device change or overwrite the selected target", async () => {
  const row = route();
  const revision = "rev1";
  const targets = ["one", "two"].map(targetId => ({
    targetId, backend: "cpu", kind: "cpu", capability: "asr", state: "ready",
    reason: null, requiredBytes: null, availableBytes: null,
  }));
  const active = {
    ...row, revision, targets, plannedTargetId: "one", requestedTargetId: "one", runningTargetId: "one",
    packages: [{ ...row.packages[0], targetId: "one", revision }],
  };
  const change = vi.fn<(value: Start) => void>();
  const { container, rerender } = await mount(screen(active, { engine: "", lang: "fr" }, change));
  await select(container, i18n.t("listen.engine"), row.route_id);
  const saved = change.mock.calls[0][0];
  expect(saved.profiles?.asr?.targetId).toBe("one");
  await rerender(screen(active, saved, change));
  expect(container.textContent).toContain(i18n.t("tcppCohere.offline"));
  const switched = { ...active, runningTargetId: "two" };
  await rerender(screen(switched, saved, change));
  expect(container.textContent).not.toContain(i18n.t("tcppCohere.offline"));
  await rerender(screen(active, saved, change));
  expect(container.textContent).toContain(i18n.t("tcppCohere.offline"));
  expect(change).toHaveBeenCalledTimes(1);
});
