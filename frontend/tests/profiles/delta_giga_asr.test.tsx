import "../support/initialLanguage";
import { act } from "react";
import { expect, it, vi } from "vitest";
import { mount } from "../support/mounted";
import i18n from "../../src/lib/i18n";
import ListeningProfile from "../../src/components/listening/ListeningProfile";
import ProfileSlot from "../../src/components/ProfileSlot";
import { liveBinding } from "../../src/lib/liveModel";
import type { EngineRoute } from "../../src/lib/api";
import type { Start } from "../../src/lib/listen";
import type { ModelRoute, ProfileProps } from "../../src/lib/modelRoutes";
import { Renderer } from "../../src/components/profiles/delta_giga_asr";

function route(live: boolean, multi = false): ModelRoute {
  const release_id = multi ? "900498822f139362454a97a487a9e9778ca57b01" : "442d9ac7b0e71f6db48ad8021600a51bf48509c8";
  const route_id = "r1-" + (multi ? "c" : live ? "a" : "b").repeat(64);
  const base = multi ? "gigaam-multilingual" : "gigaam-v4";
  const unitId = `asr-gguf-${base}`;
  return {
    route_id, release_id, generation: "g1", family: "gigaam_asr", engine: "audio.cpp", task: "asr",
    model: live ? base + "-live" : base, mode: live ? "streaming" : "offline",
    profile_slug: "delta_giga_asr", profile_stage: live ? "live" : "asr",
    requested_backend: "cpu", planned_backend: "cpu", backend: "cpu", running: true, usable: true,
    selectable: true, selection_reason: null, reason: null, identity_reason: null,
    actual_device: null, requested_device: null,
    packages: [{ route_id, release_id, generation: "g1", installed: true, selected: true, busy: false,
      unitId, variant: multi ? "q4_k_m" : "q6_k", downloadBytes: 0, package: null,
      files: [{ fileId: unitId + "-weights", bytes: multi ? 465101952 : 198385536, missing: false }] }],
    profile_params: live ? {
      session: { "gigaam_asr.future_context_ms": { type: "integer", enum: [160, 320, 640] } },
      request: { endpoint_silence_ms: { type: "integer", minimum: 0, maximum: 10000 } },
    } : { session: {}, request: { audio_chunk_mode: { type: "string", enum: ["auto", "vad"] } } },
  };
}

async function choose(select: HTMLSelectElement, value: string) {
  await act(async () => {
    select.value = value;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
}

it.each([false, true])("keeps one language picker and the selected file release without options: multi=%s", async multi => {
  const rows = [route(false), route(false, true)];
  const row = rows[multi ? 1 : 0];
  row.profile_params = { session: {}, request: {} };
  const onChange = vi.fn<(next: Start) => void>();
  const render = (value: Start) => <ListeningProfile value={value} onChange={onChange}
    routes={{ rows: rows as (EngineRoute & ModelRoute)[], legacy: [""], unsupportedLanguage: false, invalid: false, error: undefined,
      whisper: false, local: true, refresh: vi.fn() }} />;
  const { container, rerender } = await mount(render({ engine: "", lang: "ru" }));
  const select = (name: string) => container.querySelector<HTMLSelectElement>(`select[aria-label="${name}"]`)!;
  await choose(select(i18n.t("listen.engine")), row.route_id);
  const chosen = onChange.mock.calls[0][0];
  expect(chosen).toEqual({ engine: "", lang: "ru", profiles: { asr: { route_id: row.route_id } } });
  await rerender(render(chosen));
  const description = i18n.t(multi ? "gigaProfile.multilingual" : "gigaProfile.v4");
  expect(container.textContent).toContain(description);
  expect(container.querySelectorAll(`select[aria-label="${i18n.t("speech.lang")}"]`)).toHaveLength(1);
  expect(container.querySelector("legend")!.closest("fieldset")!.querySelector("select,input")).toBeNull();
  await choose(select(i18n.t("speech.lang")), "en");
  expect(onChange.mock.calls[1][0]).toEqual({ ...chosen, lang: "en" });
  row.packages[0].generation = "other";
  await rerender(render(chosen));
  expect(container.textContent).toContain(i18n.t("speech.engineUnavailable"));
  row.packages[0].generation = "g1";
  await rerender(render(chosen));
  expect(container.textContent).toContain(description);
});

it("keeps the selected file target while the running card is stale and then restored", async () => {
  const row = route(false);
  row.targets = ["card-a", "card-b"].map(targetId => ({ targetId, kind: "gpu", backend: "cuda",
    state: "ready", capability: "asr", reason: null, requiredBytes: 100, availableBytes: 200 }));
  row.planned_backend = row.backend = row.requested_backend = "cuda";
  row.revision = row.packages[0].revision = "rev";
  row.runningTargetId = row.requestedTargetId = row.plannedTargetId = row.packages[0].targetId = "card-a";
  const onChange = vi.fn<(next: Start) => void>();
  const render = (value: Start) => <ListeningProfile value={value} onChange={onChange}
    routes={{ rows: [row as EngineRoute & ModelRoute], legacy: [""], unsupportedLanguage: false, invalid: false, error: undefined,
      whisper: false, local: true, refresh: vi.fn() }} />;
  const { container, rerender } = await mount(render({ engine: "", lang: "en" }));
  await choose(container.querySelector("select")!, row.route_id);
  const selected = onChange.mock.calls[0][0];
  expect(selected.profiles?.asr?.targetId).toBe("card-a");
  row.runningTargetId = "card-b";
  await rerender(render(selected));
  expect(container.textContent).toContain(i18n.t("speech.engineUnavailable"));
  row.runningTargetId = "card-a";
  await rerender(render(selected));
  expect(container.textContent).toContain(i18n.t("gigaProfile.v4"));
  expect(onChange).toHaveBeenCalledTimes(1);
});

function props(live: boolean): ProfileProps {
  const row = route(live);
  return { model: row.model, selectedReleaseId: row.release_id!, route_id: row.route_id, release_id: row.packages[0].release_id, stage: live ? "live" : "asr",
    allowed: true, rules: row.profile_params, session: {}, request: {}, onChange: vi.fn(() => true) };
}

async function enter(input: HTMLInputElement, value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

it("limits file controls to advertised options and clears overrides", async () => {
  const profile = props(false);
  const rules: ProfileProps["rules"] = { session: {}, request: {
    audio_chunk_mode: { type: "string", enum: ["auto"] },
    audio_chunk_duration_sec: { type: "number", minimum: 0.02, maximum: 25 },
    return_timestamps: { type: "boolean" },
  } };
  const { container } = await mount(<Renderer {...profile} rules={rules}
    request={{ audio_chunk_mode: "auto", audio_chunk_duration_sec: 10, return_timestamps: true }} />);
  expect(container.querySelector('option[value="vad"]')).toBeNull();
  expect(container.textContent).toContain(i18n.t("gigaProfile.unavailable"));
  const duration = container.querySelector<HTMLInputElement>('input[type="number"]')!;
  await enter(duration, "26");
  await enter(duration, "0.01");
  expect(profile.onChange).not.toHaveBeenCalled();
  await enter(duration, "0.02");
  await enter(duration, "25");
  await enter(duration, "");
  await choose(container.querySelector("select")!, "");
  await act(async () => { container.querySelector<HTMLInputElement>('input[type="checkbox"]')!.click(); });
  expect(vi.mocked(profile.onChange).mock.calls).toEqual([
    ["request", "audio_chunk_duration_sec", 0.02], ["request", "audio_chunk_duration_sec", 25],
    ["request", "audio_chunk_duration_sec", undefined], ["request", "audio_chunk_mode", undefined],
    ["request", "return_timestamps", undefined],
  ]);
});

it("keeps Live lookahead separate from verified endpoint detection", async () => {
  const profile = props(true);
  const { container, rerender } = await mount(<Renderer {...profile} request={{ endpoint_silence_ms: 500 }} />);
  const silence = container.querySelector("input")!;
  await enter(silence, "10001");
  await enter(silence, "1.5");
  await enter(silence, "0");
  await enter(silence, "10000");
  await enter(silence, "");
  await choose(container.querySelector("select")!, "640");
  await choose(container.querySelector("select")!, "");
  expect(vi.mocked(profile.onChange).mock.calls).toEqual([
    ["request", "endpoint_silence_ms", 0], ["request", "endpoint_silence_ms", 10000],
    ["request", "endpoint_silence_ms", undefined], ["session", "gigaam_asr.future_context_ms", 640],
    ["session", "gigaam_asr.future_context_ms", undefined],
  ]);
  await rerender(<Renderer {...profile} rules={{ session: profile.rules.session, request: {} }} />);
  expect(container.querySelector("input")).toBeNull();
  expect(container.textContent).toContain(i18n.t("gigaProfile.unavailable"));
});

it("rejects old releases, wrong modes, unverified VAD and invalid saved values", async () => {
  const file = props(false);
  const live = props(true);
  const cases: ProfileProps[] = [
    { ...file, release_id: "v3" }, { ...live, release_id: "unknown" }, { ...file, allowed: false },
    { ...file, stage: "tts" }, { ...file, rules: live.rules }, { ...live, rules: file.rules },
    { ...live, rules: { session: { "gigaam_asr.future_context_ms": { type: "integer", enum: [80] } }, request: {} } },
    { ...file, rules: { session: {}, request: {} }, request: { audio_chunk_mode: "vad" } },
    { ...live, request: { endpoint_silence_ms: -1 } },
  ];
  const { container, rerender } = await mount(null);
  for (const profile of cases) {
    await rerender(<Renderer {...profile} />);
    expect(container.textContent).toContain(i18n.t("speech.engineUnavailable"));
    expect(container.querySelector("select,input")).toBeNull();
    expect(profile.onChange).not.toHaveBeenCalled();
  }
});

it("keeps the file mode through Listening, rejects a changed receipt and retries", async () => {
  const row = route(false);
  let value: Start = { engine: "", lang: "ru" };
  const render = () => <ListeningProfile value={value} onChange={next => { value = next; }}
    routes={{ rows: [row as EngineRoute & ModelRoute], legacy: [""], unsupportedLanguage: false, error: undefined, invalid: false,
      local: true, whisper: false, refresh: vi.fn() }} />;
  const view = await mount(render());
  await choose(view.container.querySelector("select")!, row.route_id);
  await view.rerender(render());
  const chunk = () => view.container.querySelector<HTMLOptionElement>('option[value="vad"]')!.parentElement as HTMLSelectElement;
  await choose(chunk(), "vad");
  await view.rerender(render());
  expect(value.profiles?.asr).toMatchObject({ route_id: row.route_id, session: {}, request: { audio_chunk_mode: "vad" } });
  expect(chunk().value).toBe("vad");
  row.generation = "changed";
  await view.rerender(render());
  expect(view.container.textContent).toContain(i18n.t("speech.engineUnavailable"));
  row.generation = "g1";
  await view.rerender(render());
  expect(chunk().value).toBe("vad");
  await choose(chunk(), "auto");
  expect(value.profiles?.asr?.request).toEqual({ audio_chunk_mode: "auto" });
});

it("passes only Live context and discards edits on cancellation or a changed card", async () => {
  const row = route(true);
  const change = vi.fn();
  const saved = { route_id: row.route_id, session: {}, request: {} };
  const render = () => <ProfileSlot binding={liveBinding([row], row)} allowed values={saved} onChange={change} />;
  const view = await mount(render());
  await choose(view.container.querySelector("select")!, "160");
  expect(change).toHaveBeenCalledWith({ ...saved, session: { "gigaam_asr.future_context_ms": 160 } });
  await view.rerender(null);
  await view.rerender(render());
  expect(view.container.querySelector("select")!.value).toBe("320");
  row.targets = ["one", "two"].map(targetId => ({ targetId, kind: "cpu", capability: "cpu", backend: "cpu",
    state: "ready", reason: null, requiredBytes: 1, availableBytes: 2 }));
  expect(liveBinding([row], row)).toBeNull();
  row.revision = row.packages[0].revision = "rev";
  row.plannedTargetId = row.requestedTargetId = row.packages[0].targetId = "one";
  expect(liveBinding([row], row)).not.toBeNull();
  row.plannedTargetId = row.requestedTargetId = "two";
  await view.rerender(render());
  expect(view.container.textContent).toContain(i18n.t("speech.engineUnavailable"));
  expect(change).toHaveBeenCalledTimes(1);
});
