import "../support/initialLanguage";
import { act, useState } from "react";
import { expect, it, vi } from "vitest";
import { mount } from "../support/mounted";
import ListeningProfile from "../../src/components/listening/ListeningProfile";
import type { useListeningRoutes } from "../../src/components/listening/engines";
import type { Start } from "../../src/lib/listen";
import type { EngineRoute } from "../../src/lib/api";
import type { ModelRoute } from "../../src/lib/modelRoutes";
import i18n from "../../src/lib/i18n";

const route_id = "r1-" + "a".repeat(64);
const release_id = "647d39feaa0e91dca5ce355a95403837b76dff56";
const model = "nemotron_3_diar_q8_0";

function route(): ModelRoute {
  return {
    route_id, release_id, model, engine: "audio.cpp", family: "nemotron_3_diar", task: "diar", mode: "offline",
    profile_slug: "delta_nemo_diar", profile_stage: "asr", profile_params: { session: {}, request: {} },
    requested_backend: "cpu", planned_backend: "cpu", backend: "cpu", requested_device: null, actual_device: null,
    running: true, usable: true, generation: "first", identity_reason: null,
    selectable: true, selection_reason: null, reason: null,
    packages: [{
      route_id, release_id, unitId: model, variant: "q8_0", installed: true, selected: true,
      generation: "first", busy: false, downloadBytes: 0, package: null,
      files: [{ fileId: "weights", bytes: 106675136, missing: false }],
    }],
  };
}

function routes(row: ModelRoute): ReturnType<typeof useListeningRoutes> {
  const engine: EngineRoute = {
    ...row, family: "nemotron_3_diar", planned_backend: "cpu",
    selection_reason: row.selection_reason ?? undefined,
    requestedTargetId: row.requestedTargetId ?? undefined, plannedTargetId: row.plannedTargetId ?? undefined,
  };
  return { rows: [engine], legacy: [""], local: true, whisper: false, invalid: false, error: undefined, refresh: vi.fn() };
}

it("selects only diar in Listening, reports unavailable controls, restores the default and retries", async () => {
  const changed = vi.fn();
  const inventory = routes(route());
  function Editor() {
    const [value, setValue] = useState<Start>({ engine: "", lang: "auto" });
    return <ListeningProfile value={value} routes={inventory} onChange={next => {
      changed(next);
      setValue(next);
    }} />;
  }
  const { container } = await mount(<Editor />);
  const select = container.querySelector<HTMLOptionElement>(`option[value="${route_id}"]`)!.closest("select")!;
  const choose = (id: string) => act(async () => {
    select.value = id;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await choose(route_id);
  expect(changed).toHaveBeenLastCalledWith({ engine: "", lang: "auto", profiles: { diar: { route_id } } });
  expect(container.textContent).toContain(i18n.t("nemoDiar.missingContract"));
  await choose("");
  expect(changed).toHaveBeenLastCalledWith({ engine: "", lang: "auto", profiles: undefined });
  expect(container.textContent).not.toContain(i18n.t("nemoDiar.missingContract"));
  await choose(route_id);
  expect(container.textContent).toContain(i18n.t("nemoDiar.missingContract"));
});

it("withdraws the binding on a release or card switch without overwriting the saved selection", async () => {
  const changed = vi.fn();
  const row = route();
  row.targets = ["a", "b"].map(targetId => ({
    targetId, backend: "cpu", kind: "cpu", capability: "diar", state: "ready", reason: null,
    requiredBytes: null, availableBytes: null,
  }));
  row.requestedTargetId = row.plannedTargetId = row.runningTargetId = row.packages[0].targetId = "a";
  row.revision = row.packages[0].revision = "first";
  const value: Start = { engine: "", lang: "auto", profiles: { diar: { route_id, targetId: "a" } } };
  const editor = () => <ListeningProfile value={value} routes={routes(row)} onChange={changed} />;
  const { container, rerender } = await mount(editor());
  expect(container.textContent).toContain(i18n.t("nemoDiar.missingContract"));
  row.runningTargetId = "b";
  await rerender(editor());
  expect(container.textContent).toContain(i18n.t("speech.engineUnavailable"));
  row.runningTargetId = "a";
  row.release_id = row.packages[0].release_id = "other";
  await rerender(editor());
  expect(container.textContent).toContain(i18n.t("speech.engineUnavailable"));
  row.packages[0].installed = false;
  await rerender(editor());
  expect(container.querySelector<HTMLOptionElement>(`option[value="${route_id}"]`)!.disabled).toBe(true);
  expect(changed).not.toHaveBeenCalled();
});
