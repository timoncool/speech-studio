import "../support/initialLanguage";
import { act, useState } from "react";
import { expect, it, vi } from "vitest";
import { mount } from "../support/mounted";
import ListeningProfile from "../../src/components/listening/ListeningProfile";
import type { useListeningRoutes } from "../../src/components/listening/engines";
import type { Start } from "../../src/lib/listen";
import type { EngineRoute } from "../../src/lib/api";
import type { Fields, ModelRoute, ProfileProps } from "../../src/lib/modelRoutes";
import { Renderer } from "../../src/components/profiles/delta_nemo_diar";
import i18n from "../../src/lib/i18n";

const route_id = "r1-" + "a".repeat(64);
const release_id = "catalog-test-revision";
const model = "nemotron_3_diar_q8_0";

const modes = ["very_high", "low", "very_low", "ultra_low", "asr_la0", "asr_la3", "asr_la6", "asr_la13"];

function binding() {
  const rules: ModelRoute["profile_params"] = {
    session: {
      pre_encode_block_frames: { type: "integer", minimum: 0, maximum: 2147483647 },
      graph_arena_mb: { type: "integer", minimum: 1, maximum: 2147483647 },
      weight_context_mb: { type: "integer", minimum: 1, maximum: 2147483647 },
      latency_profile: { type: "string", enum: [...modes] },
    },
    request: { speaker_threshold: { type: "number", minimum: 0, maximum: 1 } },
  };
  const session: Fields = {};
  const request: Fields = {};
  return {
    stage: "asr", route_id, release_id, selectedReleaseId: release_id, allowed: true, rules, session, request,
    onChange: vi.fn<ProfileProps["onChange"]>().mockReturnValue(true),
  } satisfies ProfileProps;
}

async function typeNumber(input: HTMLInputElement, text: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, text);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

async function press(input: HTMLInputElement, key: string) {
  await act(async () => {
    input.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true }));
  });
}

it("keeps defaults implicit and edits only the speaker latency profile", async () => {
  const props = binding();
  const { container, rerender } = await mount(<Renderer {...props} />);
  expect(container.querySelector("legend")?.textContent).toBe(i18n.t("nemoDiar.title"));
  expect(container.textContent).toContain(i18n.t("nemoDiar.scope"));
  expect(container.textContent).not.toContain("asr_la");
  const inputs = [...container.querySelectorAll("input")];
  expect(inputs.map(input => input.value)).toEqual(["", "", "", ""]);
  expect(inputs.map(input => input.placeholder)).toEqual(["0", "64", "8", "0.5"]);
  const select = container.querySelector("select")!;
  expect(select.value).toBe("");
  expect([...select.options].map(option => option.value)).toEqual(["", ...modes]);
  expect(props.onChange).not.toHaveBeenCalled();
  for (const mode of [...modes, ""]) {
    await act(async () => {
      select.value = mode;
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(props.onChange).toHaveBeenLastCalledWith("session", "latency_profile", mode || undefined);
    if (mode) props.session.latency_profile = mode;
    else delete props.session.latency_profile;
    await rerender(<Renderer {...props} />);
    expect(select.value).toBe(mode);
  }
});

it.each([
  ["session", "pre_encode_block_frames", "block", 1024, 0, ["-1", "0.1", "2147483648"]],
  ["session", "graph_arena_mb", "graph", 64, 2147483647, ["0", "-2", "2.2"]],
  ["session", "weight_context_mb", "weight", 8, 1, ["0", "1e2", "2147483648"]],
  ["request", "speaker_threshold", "threshold", 0, 0.123456789, ["-0.1", "1.01", "1.00000000000000001"]],
] as const)("validates, applies and resets %s.%s", async (scope, key, label, saved, next, invalid) => {
  const props = binding();
  props[scope][key] = saved;
  const { container } = await mount(<Renderer {...props} />);
  const input = [...container.querySelectorAll("input")].find(element =>
    element.labels?.[0].textContent === i18n.t(`nemoDiar.${label}`))!;
  expect(input.value).toBe(String(saved));
  for (const text of ["", ".", "1.", "1e-", "9007199254740993", ...invalid]) {
    await typeNumber(input, text);
    await press(input, "Enter");
    expect(input.getAttribute("aria-invalid")).toBe("true");
    expect(container.querySelector('[role="alert"]')).not.toBeNull();
  }
  await press(input, "Escape");
  expect(input.value).toBe(String(saved));
  expect(props.onChange).not.toHaveBeenCalled();
  await typeNumber(input, String(next));
  props.onChange.mockReturnValueOnce(false);
  await press(input, "Enter");
  expect(props.onChange).toHaveBeenCalledWith(scope, key, next);
  expect(input.value).toBe(String(next));
  expect(container.textContent).toContain(i18n.t("speech.engineUnavailable"));
  const button = (text: string) => [...container.querySelectorAll("button")].find(node => node.textContent === text)!;
  await act(async () => button(i18n.t("nemoDiar.apply")).click());
  expect(props.onChange).toHaveBeenCalledTimes(2);
  expect(container.querySelector('[role="alert"]')).toBeNull();
  await act(async () => button(i18n.t("nemoDiar.reset")).click());
  expect(props.onChange).toHaveBeenLastCalledWith(scope, key, undefined);
});

it("withdraws controls for a foreign, incomplete or damaged binding", async () => {
  const props = binding();
  const { container, rerender } = await mount(<Renderer {...props} />);
  const { session, request } = props.rules;
  const broken: ProfileProps[] = [
    { ...props, stage: "tts" }, { ...props, release_id: "old" },
    { ...props, rules: { session, request: {} } },
    { ...props, rules: { session: {}, request } },
  ];
  const badRules: ModelRoute["profile_params"][] = [
    { session, request: { speaker_threshold: { type: "number", minimum: 0, maximum: 2 } } },
    { session: { ...session, latency_profile: { type: "string", enum: modes.slice(1) } }, request },
    { session: { ...session, graph_arena_mb: { type: "integer", minimum: 0, maximum: 2147483647 } }, request },
    { session: { ...session, extra: { type: "boolean" } }, request },
  ];
  for (const rules of badRules) broken.push({ ...props, rules });
  const invalidSessions: Fields[] = [
    { latency_profile: "other" }, { weight_context_mb: 0 }, { pre_encode_block_frames: "1024" },
    { graph_arena_mb: Number.NaN }, { speaker_threshold: 0.4 },
  ];
  for (const session of invalidSessions) broken.push({ ...props, session });
  const badRequest: Fields = { speaker_threshold: Infinity };
  broken.push({ ...props, request: badRequest });
  for (const binding of broken) {
    await rerender(<Renderer {...binding} />);
    expect(container.querySelector("input,select,button")).toBeNull();
    expect(container.querySelector('[role="alert"],[role="status"]')).not.toBeNull();
  }
  expect(props.onChange).not.toHaveBeenCalled();
});

it("discards drafts on route change and disables editing when not allowed", async () => {
  const props = binding();
  const { container, rerender } = await mount(<Renderer {...props} />);
  await typeNumber(container.querySelector("input")!, "17");
  await rerender(<Renderer {...props} route_id={"r1-" + "b".repeat(64)} />);
  expect(container.querySelector("input")!.value).toBe("");
  await rerender(<Renderer {...props} allowed={false} />);
  expect(container.querySelectorAll("input:disabled,select:disabled")).toHaveLength(5);
  expect(props.onChange).not.toHaveBeenCalled();
});

function route(): ModelRoute {
  return {
    route_id, release_id, selectedReleaseId: release_id, model, engine: "audio.cpp", family: "nemotron_3_diar", task: "diar", mode: "offline",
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
  return { rows: [engine], legacy: [""], unsupportedLanguage: false, local: true, whisper: false, invalid: false, error: undefined, refresh: vi.fn() };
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
