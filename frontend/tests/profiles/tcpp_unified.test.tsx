import "../support/initialLanguage";
import { act } from "react";
import { expect, it, vi } from "vitest";
import { mount } from "../support/mounted";
import ProfileSlot from "../../src/components/ProfileSlot";
import ListeningProfile from "../../src/components/listening/ListeningProfile";
import i18n from "../../src/lib/i18n";
import { liveBinding } from "../../src/lib/liveModel";
import { profileRegistry, type ModelRoute, type ProfileSelection, type Target } from "../../src/lib/modelRoutes";

const revision = "b4e9896606dea32ab54d35ad8751e54864fb1af2";
const key = "parakeet.lookahead_ms";
const model = "nemotron-labs-unified-asr-0.6b";

function route(live: boolean) {
  const route_id = live ? "stream" : "offline";
  const session: ModelRoute["profile_params"]["session"] = {};
  if (live) session[key] = { type: "integer", enum: [160, 240, 320, 560, 1120, 2080] };
  return {
    route_id, engine: "transcribe.cpp", model, family: "parakeet", task: "asr",
    mode: live ? "streaming" : "offline", profile_slug: "tcpp_unified",
    profile_stage: live ? "live" as const : "asr" as const,
    running: true, usable: true, selectable: true, selection_reason: null, reason: null, identity_reason: null,
    requested_backend: "cpu", backend: "cpu", planned_backend: "cpu",
    actual_device: "processor", requested_device: "processor",
    release_id: revision, generation: "g1",
    packages: [{
      route_id, unitId: model, release_id: revision, generation: "g1", variant: "q8_0",
      installed: true, selected: true, busy: false, downloadBytes: 0, files: [], package: null,
    }],
    profile_params: { session, request: {} },
  } satisfies ModelRoute;
}

async function select(field: HTMLSelectElement, next: string) {
  await act(async () => {
    field.value = next;
    field.dispatchEvent(new Event("change", { bubbles: true }));
  });
}

it("selects Unified in ListeningProfile, retains the hint and rejects a different release", async () => {
  const modelRoute = route(false);
  const row = { ...modelRoute, selection_reason: modelRoute.selection_reason ?? undefined };
  const onChange = vi.fn();
  const routes = { rows: [row], legacy: [], whisper: false, local: true, invalid: false,
    error: undefined, refresh: vi.fn() };
  const screen = (chosen: boolean) => <ListeningProfile routes={routes} onChange={onChange}
    value={{ engine: "", lang: "fr", profiles: chosen ? { asr: { route_id: row.route_id } } : undefined }} />;
  const { container, rerender } = await mount(screen(false));
  const engine = container.querySelector<HTMLSelectElement>(`select[aria-label="${i18n.t("listen.engine")}"]`)!;
  await select(engine, row.route_id);
  expect(onChange).toHaveBeenCalledWith({ engine: "", lang: "fr", profiles: { asr: { route_id: row.route_id } } });
  await rerender(screen(true));
  expect(container.textContent).toContain(i18n.t("unified.language"));
  const lang = container.querySelector<HTMLSelectElement>(`select[aria-label="${i18n.t("speech.lang")}"]`)!;
  await select(lang, "ru");
  expect(onChange).toHaveBeenLastCalledWith({ engine: "", lang: "ru", profiles: { asr: { route_id: row.route_id } } });
  row.release_id = row.packages[0].release_id = "other";
  await rerender(screen(true));
  expect(container.querySelector('[role="alert"]')?.textContent).toBe(i18n.t("speech.engineUnavailable"));
});

it("changes only session lookahead, restores saved settings after cancellation and rejects stale values", async () => {
  const row = route(true);
  const binding = {
    Renderer: profileRegistry(row.profile_slug)!.Renderer, stage: "live" as const,
    route_id: row.route_id, release_id: row.release_id, rules: row.profile_params,
  };
  const onChange = vi.fn();
  const initial: ProfileSelection = { route_id: row.route_id, session: {}, request: {} };
  const slot = (values: ProfileSelection, allowed = true) =>
    <ProfileSlot binding={binding} values={values} allowed={allowed} onChange={onChange} />;
  const { container, rerender } = await mount(slot(initial));
  const field = () => container.querySelector("select")!;
  expect(field().value).toBe("2080");
  for (const ms of [160, 240, 320, 560, 1120, 2080]) {
    await select(field(), String(ms));
    expect(onChange).toHaveBeenLastCalledWith({ ...initial, session: { [key]: ms } });
  }
  const saved = { ...initial, session: { [key]: 560 } };
  await rerender(slot(saved, false));
  expect(field().disabled).toBe(true);
  await select(field(), "320");
  expect(onChange).toHaveBeenCalledTimes(6);
  await rerender(null);
  await rerender(slot(saved));
  expect(field().value).toBe("560");
  await select(field(), "320");
  expect(onChange).toHaveBeenLastCalledWith({ ...initial, session: { [key]: 320 } });
  await rerender(slot({ ...initial, session: { [key]: 161 } }));
  expect(field()).toBeNull();
  expect(container.querySelector('[role="alert"]')?.textContent).toBe(i18n.t("speech.engineUnavailable"));
});

it("rejects a switched or absent target and a stale package on the same backend", () => {
  const row: ModelRoute = route(true);
  const target = (targetId: string): Target => ({
    targetId, backend: "cpu", kind: "cpu", capability: "asr", state: "ready", reason: null,
    availableBytes: 20, requiredBytes: 10,
  });
  row.targets = [target("a"), target("b")];
  row.revision = row.packages[0].revision = "v1";
  expect(liveBinding([row], row)).toBeNull();
  row.requestedTargetId = row.plannedTargetId = row.runningTargetId = row.packages[0].targetId = "a";
  expect(liveBinding([row], row)).not.toBeNull();
  row.requestedTargetId = row.plannedTargetId = "b";
  expect(liveBinding([row], row)).toBeNull();
  row.runningTargetId = row.packages[0].targetId = "b";
  row.revision = "v2";
  expect(liveBinding([row], row)).toBeNull();
  row.packages[0].revision = "v2";
  expect(liveBinding([row], row)).not.toBeNull();
  row.profile_stage = "asr";
  expect(liveBinding([row], row)).toBeNull();
});
