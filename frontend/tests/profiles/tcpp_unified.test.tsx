import "../support/initialLanguage";
import { act } from "react";
import { expect, it, vi } from "vitest";
import { mount } from "../support/mounted";
import ProfileSlot from "../../src/components/ProfileSlot";
import { Renderer } from "../../src/components/profiles/tcpp_unified";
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
    route_id, engine: "audio.cpp", model, family: "parakeet", task: "asr",
    mode: live ? "streaming" : "offline", profile_slug: "tcpp_unified",
    profile_stage: live ? "live" as const : "asr" as const,
    running: true, usable: true, selectable: true, selection_reason: null, reason: null, identity_reason: null,
    requested_backend: "cpu", backend: "cpu", planned_backend: "cpu",
    actual_device: "processor", requested_device: "processor",
    selectedReleaseId: revision, release_id: revision, generation: "g1",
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
  const routes = { rows: [row], legacy: [], unsupportedLanguage: false, whisper: false, local: true, invalid: false,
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

it("shows times, explains the tradeoff on focus and resets only an explicit choice", async () => {
  const row = route(true);
  const onChange = vi.fn().mockReturnValue(false);
  const screen = (session: ProfileSelection["session"], allowed = true) =>
    <Renderer stage="live" route_id={row.route_id} release_id={revision} rules={row.profile_params}
      session={session} request={{}} allowed={allowed} onChange={onChange} />;
  const { container, rerender } = await mount(screen({}));
  const field = container.querySelector("select")!;
  const reset = container.querySelector("button")!;
  const format = new Intl.NumberFormat(i18n.language, { style: "unit", unit: "millisecond" });
  expect(Array.from(field.options, option => option.text)).toEqual(
    [160, 240, 320, 560, 1120, 2080].map(ms => format.format(ms)));
  expect(reset.disabled).toBe(true);
  const hint = container.querySelector<HTMLElement>('[role="button"]')!;
  await act(async () => hint.focus());
  expect(document.querySelector('[role="tooltip"]')?.textContent).toBe(i18n.t("unified.context"));
  await act(async () => field.focus());
  expect(onChange).not.toHaveBeenCalled();
  await select(field, "160");
  expect(onChange).toHaveBeenCalledWith("session", key, 160);
  expect(field.value).toBe("2080");
  expect(container.querySelector('[role="alert"]')?.textContent).toBe(i18n.t("unified.rejected"));
  await rerender(screen({ [key]: 2080 }, false));
  expect(reset.disabled).toBe(true);
  await act(async () => reset.click());
  expect(onChange).toHaveBeenCalledTimes(1);
  await rerender(screen({ [key]: 2080 }));
  await act(async () => reset.click());
  expect(onChange).toHaveBeenLastCalledWith("session", key, undefined);
  expect(container.querySelector('[role="alert"]')).not.toBeNull();
  onChange.mockReturnValue(true);
  await act(async () => reset.click());
  expect(container.querySelector('[role="alert"]')).toBeNull();
});

it("keeps file recognition read-only and rejects incompatible rules or settings", async () => {
  const file = route(false);
  const live = route(true);
  const onChange = vi.fn();
  const screen = (row: ReturnType<typeof route>, rules: ModelRoute["profile_params"] = row.profile_params, session = {}, request = {}) =>
    <Renderer stage={row.profile_stage} route_id={row.route_id} release_id={revision} rules={rules}
      session={session} request={request} allowed onChange={onChange} />;
  const { container, rerender } = await mount(screen(file));
  expect(container.textContent).toContain(i18n.t("unified.file", { seconds: (120).toLocaleString(i18n.language) }));
  expect(container.querySelector("select, input, button")).toBeNull();
  for (const invalid of [
    screen(file, live.profile_params), screen(live, file.profile_params),
    screen(live, { session: { [key]: { type: "integer", enum: [160, 240, 320, 560, 1120, 1120] } }, request: {} }),
    screen(live, { ...live.profile_params, request: { seed: { type: "integer" } } }),
    screen(live, live.profile_params, { [key]: "160" }),
    screen(live, live.profile_params, { seed: 1 }),
    screen(live, live.profile_params, {}, { [key]: 160 }),
  ]) {
    await rerender(invalid);
    expect(container.querySelector('[role="alert"]')?.textContent).toBe(i18n.t("speech.engineUnavailable"));
    expect(container.querySelector("select, input, button")).toBeNull();
  }
  expect(onChange).not.toHaveBeenCalled();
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
